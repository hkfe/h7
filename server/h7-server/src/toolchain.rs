//! The Luau toolchain that `h7 plugin check` runs: luau-analyze, StyLua and
//! selene, and luau-lsp for editors (spec §13.3, decision D6).
//!
//! H7 never bundles them. `tools/plugin-toolchain.toml`, embedded here,
//! pins each tool's version and, per platform, its release archive's URL
//! and SHA-256. On first use [`Toolchain::ensure`] downloads the archive,
//! refuses it unless the hash matches, and keeps only the tool's binary:
//! `<home>/tools/<tool>-<version>/<tool>[.exe]`. A later use finds it
//! there. [`Toolchain::install_offline`] (`h7-server plugin tools --offline
//! <dir>`) does the same from archives already on disk, for machines
//! without network.
//!
//! [`write_configs`] writes H7's StyLua and selene configs (and selene's
//! `h7` standard library, `h7.yml`) into `<home>/tools/`; selene finds
//! `h7.yml` in its working folder.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use flate2::read::DeflateDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The pinned toolchain.
const PINNED: &str = include_str!("../../../tools/plugin-toolchain.toml");

/// H7's configs, written into `<home>/tools/` by [`write_configs`].
const CONFIGS: &[(&str, &str)] = &[
    (
        "stylua.toml",
        include_str!("../../../tools/plugin-toolchain/stylua.toml"),
    ),
    (
        "selene.toml",
        include_str!("../../../tools/plugin-toolchain/selene.toml"),
    ),
    (
        "h7.yml",
        include_str!("../../../tools/plugin-toolchain/h7.yml"),
    ),
];

/// The most an archive or a binary in it may be. Today's are under 30 MiB.
const MAX_BYTES: u64 = 128 << 20;

/// The tools `h7 plugin check` runs. luau-lsp is for editors only.
pub const CHECK_TOOLS: &[&str] = &["luau-analyze", "stylua", "selene"];

/// How long one download may take, all of it.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// Tools by name.
#[derive(Debug)]
pub struct Toolchain {
    pub tools: BTreeMap<String, Tool>,
}

/// One tool: its pinned version, and its archive per platform.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub version: String,
    pub builds: BTreeMap<String, Build>,
}

/// A release archive: a zip with the tool's binary at its root.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub url: String,
    /// Lowercase hex.
    pub sha256: String,
}

/// The toolchain this H7 pins.
pub fn pinned() -> Toolchain {
    // The embedded file is checked by a test; it cannot fail to parse.
    Toolchain::parse(PINNED).unwrap_or_else(|_| Toolchain {
        tools: BTreeMap::new(),
    })
}

/// This machine's platform as the manifest names it: `<os>-<arch>`.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Writes H7's StyLua and selene configs into `<home>/tools/`.
pub fn write_configs(home: &Path) -> io::Result<()> {
    let dir = home.join("tools");
    fs::create_dir_all(&dir)?;
    for (name, text) in CONFIGS {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(*text) {
            fs::write(path, text)?;
        }
    }
    Ok(())
}

impl Toolchain {
    /// Reads a manifest in `tools/plugin-toolchain.toml`'s form.
    pub fn parse(text: &str) -> Result<Toolchain, String> {
        let tools: BTreeMap<String, Tool> =
            toml::from_str(text).map_err(|e| format!("the toolchain manifest: {e}"))?;
        for (name, tool) in &tools {
            let plain = |s: &str| {
                !s.is_empty()
                    && (s.chars())
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            if !plain(name) || !plain(&tool.version) {
                return Err(format!(
                    "the toolchain manifest: {name:?} {:?}",
                    tool.version
                ));
            }
            for (platform, build) in &tool.builds {
                let hex = build.sha256.len() == 64
                    && (build.sha256.bytes())
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                if !hex {
                    return Err(format!(
                        "the toolchain manifest: {name} on {platform}: sha256 is not 64 lowercase hex digits"
                    ));
                }
                if archive_name(&build.url).is_none() {
                    return Err(format!(
                        "the toolchain manifest: {name} on {platform}: bad url"
                    ));
                }
            }
        }
        Ok(Toolchain { tools })
    }

    /// The path of `tool`'s binary, downloading and installing it first if
    /// it is not installed yet.
    pub fn ensure(&self, home: &Path, tool: &str) -> Result<PathBuf, String> {
        let (spec, build) = self.build(tool)?;
        let path = binary_path(home, tool, &spec.version);
        if path.is_file() {
            return Ok(path);
        }
        let archive = download(&build.url).map_err(|e| format!("cannot download {tool}: {e}"))?;
        install(&path, tool, build, &archive)?;
        Ok(path)
    }

    /// Installs every tool built for this platform from the archives in
    /// `dir` (named as their URLs end), and returns each tool's binary.
    /// Tools already installed are kept.
    pub fn install_offline(
        &self,
        home: &Path,
        dir: &Path,
    ) -> Result<Vec<(String, PathBuf)>, String> {
        let mut installed = Vec::new();
        for (tool, spec) in &self.tools {
            let Some(build) = spec.builds.get(&platform()) else {
                continue;
            };
            let path = binary_path(home, tool, &spec.version);
            if !path.is_file() {
                let file = archive_name(&build.url).unwrap_or_default();
                let archive = read_archive(&dir.join(file))
                    .map_err(|e| format!("cannot read {file} in {}: {e}", dir.display()))?;
                install(&path, tool, build, &archive)?;
            }
            installed.push((tool.clone(), path));
        }
        Ok(installed)
    }

    /// Whether `h7 plugin check` can run on `platform`: an error naming
    /// the tools it needs that have no build there.
    pub fn check_ready(&self, platform: &str) -> Result<(), String> {
        let missing: Vec<&str> = (CHECK_TOOLS.iter().copied())
            .filter(|tool| {
                !(self.tools.get(*tool)).is_some_and(|spec| spec.builds.contains_key(platform))
            })
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!(
            "`h7 plugin check` cannot run on {platform}: no build of {}",
            missing.join(", ")
        ))
    }

    fn build(&self, tool: &str) -> Result<(&Tool, &Build), String> {
        let spec =
            (self.tools.get(tool)).ok_or_else(|| format!("{tool} is not in H7's toolchain"))?;
        let platform = platform();
        let build = (spec.builds.get(&platform))
            .ok_or_else(|| format!("{tool} {} has no build for {platform}", spec.version))?;
        Ok((spec, build))
    }
}

/// `<home>/tools/<tool>-<version>/<tool>[.exe]`.
fn binary_path(home: &Path, tool: &str, version: &str) -> PathBuf {
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    home.join("tools")
        .join(format!("{tool}-{version}"))
        .join(file)
}

/// An archive on disk, refused over [`MAX_BYTES`] as a download is.
fn read_archive(path: &Path) -> io::Result<Vec<u8>> {
    let too_big = || io::Error::other(format!("it is over {} MiB", MAX_BYTES >> 20));
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Err(too_big());
    }
    let mut archive = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut archive)?;
    if archive.len() as u64 > MAX_BYTES {
        return Err(too_big());
    }
    Ok(archive)
}

/// The archive's file name: the URL's last part.
fn archive_name(url: &str) -> Option<&str> {
    let name = url.rsplit('/').next()?;
    let plain = !name.is_empty()
        && name != ".."
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    plain.then_some(name)
}

/// Checks `archive` against `build`'s hash, then writes the tool's binary
/// from it to `path`, whole or not at all.
fn install(path: &Path, tool: &str, build: &Build, archive: &[u8]) -> Result<(), String> {
    let got = format!("{:x}", Sha256::digest(archive));
    if got != build.sha256 {
        return Err(format!(
            "refused {tool}: its archive's SHA-256 is {got}, H7 expects {}",
            build.sha256
        ));
    }
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    let binary = extract(archive, &file).map_err(|e| format!("{tool}: {e}"))?;
    let dir = path.parent().ok_or_else(|| format!("{tool}: no folder"))?;
    let fail = |e: io::Error| format!("cannot install {tool} in {}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(fail)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let part = dir.join(format!(
        ".{file}.{}.{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::write(&part, &binary).and_then(|()| executable(&part));
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(fail(e));
    }
    if let Err(e) = fs::rename(&part, path) {
        let _ = fs::remove_file(&part);
        // Another install of the same version won the race.
        if !path.is_file() {
            return Err(fail(e));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn executable(_: &Path) -> io::Result<()> {
    Ok(())
}

/// The body of `url`, following redirects (GitHub's release assets
/// redirect to its storage).
fn download(url: &str) -> Result<Vec<u8>, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crate::net::crypto())
        .build();
    let config = ureq::config::Config::builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .user_agent(concat!("h7/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls);
    // The tests' fake server is on 127.0.0.1: never send it to a proxy.
    #[cfg(test)]
    let config = config.proxy(None);
    let config = config.build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    (response
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec())
    .map_err(|e| e.to_string())
}

/// The file `name` at the root of the zip `archive`. Stored and deflated
/// entries only (release archives use deflate); no ZIP64.
pub fn extract(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let bad = || "the archive is not a zip H7 can read".to_string();
    let u16_at = |at: usize| -> Result<usize, String> {
        let b = archive.get(at..at + 2).ok_or_else(bad)?;
        Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
    };
    let u32_at = |at: usize| -> Result<usize, String> {
        let b = archive.get(at..at + 4).ok_or_else(bad)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    // The end of central directory record: 22 bytes and a comment of up to
    // 64 KiB, at the very end.
    let min = archive.len().saturating_sub(22 + 0xFFFF);
    let end = (min..archive.len().saturating_sub(21))
        .rev()
        .find(|&at| archive[at..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))
        .ok_or_else(bad)?;
    let entries = u16_at(end + 10)?;
    let mut at = u32_at(end + 16)?;
    for _ in 0..entries {
        if u32_at(at)? != 0x0201_4b50 {
            return Err(bad());
        }
        let method = u16_at(at + 10)?;
        let packed = u32_at(at + 20)?;
        let size = u32_at(at + 24)?;
        let name_len = u16_at(at + 28)?;
        let skip = u16_at(at + 30)? + u16_at(at + 32)?;
        let local = u32_at(at + 42)?;
        let entry = archive.get(at + 46..at + 46 + name_len).ok_or_else(bad)?;
        at += 46 + name_len + skip;
        if entry != name.as_bytes() {
            continue;
        }
        if size as u64 > MAX_BYTES {
            return Err(format!("{name} in the archive is too big"));
        }
        if u32_at(local)? != 0x0403_4b50 {
            return Err(bad());
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = archive.get(start..start + packed).ok_or_else(bad)?;
        let out = match method {
            0 => data.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(size);
                (DeflateDecoder::new(data).take(size as u64 + 1))
                    .read_to_end(&mut out)
                    .map_err(|_| bad())?;
                out
            }
            _ => {
                return Err(format!(
                    "{name} in the archive uses a compression H7 cannot read"
                ));
            }
        };
        if out.len() != size {
            return Err(bad());
        }
        return Ok(out);
    }
    Err(format!("the archive does not hold {name}"))
}

/// `h7-server plugin tools [--offline <dir>]`: installs every tool built
/// for this platform (from `<dir>`'s archives with `--offline`) and H7's
/// configs, and prints where each tool is. Fails when a tool `h7 plugin
/// check` needs has no build for this platform.
pub fn command(args: &[OsString]) -> ExitCode {
    let offline = match args {
        [] => None,
        [flag, dir] if flag == "--offline" => Some(PathBuf::from(dir)),
        _ => {
            eprintln!("usage: h7-server plugin tools [--offline <dir>]");
            return ExitCode::from(2);
        }
    };
    let home = match h7_protocol::transport::canonical_home(&h7_protocol::transport::resolve_home())
    {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    let chain = pinned();
    let installed = match offline {
        Some(dir) => chain.install_offline(&home, &dir),
        None => (chain.tools.iter())
            .filter(|(_, spec)| spec.builds.contains_key(&platform()))
            .map(|(tool, _)| chain.ensure(&home, tool).map(|path| (tool.clone(), path)))
            .collect(),
    };
    let installed =
        match installed.and_then(|v| write_configs(&home).map(|()| v).map_err(|e| e.to_string())) {
            Ok(installed) => installed,
            Err(e) => {
                eprintln!("h7-server: {e}");
                return ExitCode::FAILURE;
            }
        };
    for (tool, path) in installed {
        println!("{tool}: {}", path.display());
    }
    for (tool, spec) in &chain.tools {
        if !spec.builds.contains_key(&platform()) {
            println!("{tool}: no build for {}", platform());
        }
    }
    if let Err(e) = chain.check_ready(&platform()) {
        eprintln!("h7-server: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests;
