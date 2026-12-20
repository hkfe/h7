//! The Luau toolchain that `h7 plugin check` runs: luau-analyze, StyLua and
//! selene, and luau-lsp for editors (spec §13.3, decision D6).
//!
//! H7 never bundles them. `tools/plugin-toolchain.toml`, embedded here,
//! pins each tool's version and, per platform, its release archive's URL
//! and SHA-256. On first use [`Toolchain::ensure`] downloads the archive,
//! refuses it unless the hash matches, and keeps only the tool's binary:
//! `<home>/tools/<tool>-<version>-<platform>-<hash>/<tool>[.exe]`. A
//! later use finds it there; another platform or archive gets its own
//! folder. [`Toolchain::install_offline`] (`h7-server plugin tools --offline
//! <dir>`) does the same from archives already on disk, for machines
//! without network. [`Toolchain::runs`] starts a tool once to tell a
//! system that lacks what the build `needs` (a newer glibc, the Visual
//! C++ Redistributable) from a tool that works.
//!
//! [`write_configs`] writes H7's StyLua and selene configs (and selene's
//! `h7` standard library, `h7.yml`) into `<home>/tools/`; selene finds
//! `h7.yml` in its working folder.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

/// How long [`Toolchain::runs`] waits for a tool's `--version`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// What an install did.
#[derive(Debug, Default)]
pub struct Installs {
    /// Each installed tool's binary.
    pub installed: Vec<(String, PathBuf)>,
    /// Tools outside [`CHECK_TOOLS`] that could not be installed, with why.
    pub failed: Vec<(String, String)>,
}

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
    /// What the build needs from the system that H7 does not, in words.
    #[serde(default)]
    pub needs: Option<String>,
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
            h7_core::write_replacing(&path, text.as_bytes())?;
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
        let path = binary_path(home, tool, spec, build);
        if path.is_file() {
            return Ok(path);
        }
        let archive = download(&build.url).map_err(|e| format!("cannot download {tool}: {e}"))?;
        install(&path, tool, build, &archive)?;
        Ok(path)
    }

    /// Installs every tool built for this platform whose archive is in
    /// `dir` (named as its URL ends). Tools already installed are kept.
    /// Fails, naming every archive missing, when a tool in [`CHECK_TOOLS`]
    /// is still not installed, or when its archive is there but refused; a
    /// refused archive of another tool is only in [`Installs::failed`].
    pub fn install_offline(&self, home: &Path, dir: &Path) -> Result<Installs, String> {
        let mut done = Installs::default();
        let mut missing: Vec<(&str, &str)> = Vec::new();
        let mut errors = Vec::new();
        for (tool, spec) in &self.tools {
            let Some(build) = spec.builds.get(&platform()) else {
                continue;
            };
            let path = binary_path(home, tool, spec, build);
            if !path.is_file() {
                let file = archive_name(&build.url).unwrap_or_default();
                let result = match read_archive(&dir.join(file)) {
                    Ok(archive) => install(&path, tool, build, &archive),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        missing.push((tool.as_str(), file));
                        continue;
                    }
                    Err(e) => Err(format!("cannot read {file} in {}: {e}", dir.display())),
                };
                match result {
                    Ok(()) => {}
                    Err(e) if CHECK_TOOLS.contains(&tool.as_str()) => {
                        errors.push(e);
                        continue;
                    }
                    Err(e) => {
                        done.failed.push((tool.clone(), e));
                        continue;
                    }
                }
            }
            done.installed.push((tool.clone(), path));
        }
        if missing.iter().any(|(tool, _)| CHECK_TOOLS.contains(tool)) {
            let files: Vec<&str> = missing.iter().map(|(_, file)| *file).collect();
            errors.insert(0, format!("{} lacks {}", dir.display(), files.join(", ")));
        }
        if errors.is_empty() {
            Ok(done)
        } else {
            Err(errors.join("\n"))
        }
    }

    /// Starts `tool`'s binary at `path` once (`--version`): an error when
    /// the system lacks what the build needs, so the tool cannot start, or
    /// when it crashes or does not finish within [`PROBE_TIMEOUT`]. A tool
    /// that starts and exits passes, whatever code it exits with.
    pub fn runs(&self, tool: &str, path: &Path) -> Result<(), String> {
        let needs = (self.tools.get(tool))
            .and_then(|spec| spec.builds.get(&platform()))
            .and_then(|build| build.needs.as_deref());
        let cannot = |why: &str| match needs {
            Some(needs) => format!(
                "{tool} cannot run here ({why}); this build needs {needs}. It is at {}",
                path.display()
            ),
            None => format!(
                "{tool} cannot run here ({why}). It is at {}",
                path.display()
            ),
        };
        let mut command = Command::new(path);
        command.arg("--version");
        start_once(command, PROBE_TIMEOUT).map_err(|why| cannot(&why))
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

/// `<home>/tools/<tool>-<version>-<platform>-<hash>/<tool>[.exe]`, where
/// `<hash>` starts the archive's SHA-256: a home shared by two platforms,
/// or a changed archive, never finds the wrong binary.
fn binary_path(home: &Path, tool: &str, spec: &Tool, build: &Build) -> PathBuf {
    let file = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    let hash = build.sha256.get(..12).unwrap_or(&build.sha256);
    home.join("tools")
        .join(format!("{tool}-{}-{}-{hash}", spec.version, platform()))
        .join(file)
}

/// Starts `command` and waits up to `timeout` for it: why it never really
/// started, crashed, or did not finish in time (it is then killed).
fn start_once(mut command: Command, timeout: Duration) -> Result<(), String> {
    (command.stdin(Stdio::null()))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    no_window(&mut command);
    no_error_dialogs();
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let stderr = child.stderr.take();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(stderr) = stderr {
            let _ = stderr.take(64 << 10).read_to_end(&mut text);
        }
        let _ = send.send(String::from_utf8_lossy(&text).into_owned());
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`--version` did not finish in {} s",
                    timeout.as_secs()
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };
    // A child of the tool could keep stderr open: do not wait for it long.
    let stderr = receive
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    match start_failure(status.code(), &stderr) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// Why a tool that exited with `code` (None: a signal killed it) and
/// printed `stderr` did not really run: the system's loader refused it, or
/// it crashed. None when it ran, whatever code it exited with.
fn start_failure(code: Option<i32>, stderr: &str) -> Option<String> {
    let Some(code) = code else {
        return Some("it crashed: a signal killed it".to_string());
    };
    // Windows' NTSTATUS codes for a DLL that is missing, lacks an entry
    // point, is for another machine, or failed to start, and for a crash.
    const WINDOWS: [(u32, &str); 11] = [
        (0xC000_0135, "a DLL it needs is missing"),
        (0xC000_0139, "a DLL it needs is too old"),
        (0xC000_007B, "a DLL it loads is not for this machine"),
        (0xC000_0142, "a DLL it needs failed to start"),
        (0xC000_0005, "it crashed: access violation"),
        (0xC000_0006, "it crashed: in-page error"),
        (0xC000_001D, "it crashed: illegal instruction"),
        (0xC000_0096, "it crashed: privileged instruction"),
        (0xC000_00FD, "it crashed: stack overflow"),
        (0xC000_0374, "it crashed: heap corruption"),
        (0xC000_0409, "it crashed: stack buffer overrun"),
    ];
    let windows = (WINDOWS.iter()).find(|(c, _)| *c == code.cast_unsigned());
    if let Some((_, why)) = windows {
        return Some((*why).to_string());
    }
    // glibc's loader: "version `GLIBC_2.34' not found (required by ...)",
    // "error while loading shared libraries: ...".
    (stderr.lines())
        .find(|line| {
            line.contains("not found (required by")
                || line.contains("error while loading shared libraries")
        })
        .map(|line| line.trim().to_string())
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

/// Keeps Windows' loader from showing a dialog (a missing DLL) for a child
/// that cannot start: the child inherits this process's error mode, and
/// fails with an exit code instead. `CREATE_NO_WINDOW` does not hide it.
#[cfg(windows)]
fn no_error_dialogs() {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetErrorMode, SEM_FAILCRITICALERRORS, SetErrorMode,
    };
    // SAFETY: both only read and set this process's error mode.
    unsafe {
        SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS);
    }
}

#[cfg(not(windows))]
fn no_error_dialogs() {}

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
    // On Windows an antivirus that has the new binary open for a moment
    // makes the rename fail: it is tried again a few times.
    let mut tries = 0;
    loop {
        match fs::rename(&part, path) {
            Ok(()) => return Ok(()),
            Err(e)
                if cfg!(windows) && tries < 10 && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20 * tries));
            }
            Err(e) => {
                let _ = fs::remove_file(&part);
                // Another install of the same version won the race.
                if path.is_file() {
                    return Ok(());
                }
                return Err(fail(e));
            }
        }
    }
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
    let mut config = ureq::config::Config::builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .user_agent(concat!("h7/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls);
    // This machine (the tests' fake server) is never behind a proxy;
    // everything else keeps the system's.
    if url.starts_with("http://127.0.0.1:") {
        config = config.proxy(None);
    }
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

/// `h7-server plugin tools --help`: what the command does, and for this
/// platform each archive `--offline` reads, where to get it, and what it
/// needs.
pub fn usage(chain: &Toolchain) -> String {
    let platform = platform();
    let mut text = format!(
        "usage: h7-server plugin tools [--offline <dir>]

Installs the Luau tools `h7 plugin check` runs (luau-analyze, StyLua,
selene) and luau-lsp for editors into <home>/tools, checking each
archive's SHA-256. With --offline, reads the archives from <dir>, named
as their URLs end, instead of downloading them. On {platform}:
"
    );
    for (tool, spec) in &chain.tools {
        match spec.builds.get(&platform) {
            None => text.push_str(&format!("\n  {tool} {}: no build\n", spec.version)),
            Some(build) => {
                let optional = if CHECK_TOOLS.contains(&tool.as_str()) {
                    ""
                } else {
                    " (optional, for editors)"
                };
                text.push_str(&format!(
                    "\n  {tool} {}{optional}\n    {}\n",
                    spec.version, build.url
                ));
                if let Some(needs) = &build.needs {
                    text.push_str(&format!("    needs {needs}\n"));
                }
            }
        }
    }
    text
}

/// `h7-server plugin tools [--offline <dir>]`: see [`usage`]. Prints where
/// each tool is. Fails when a tool `h7 plugin check` needs has no build
/// for this platform (after installing the tools that do have one), is not
/// installed, or cannot run here.
pub fn command(args: &[OsString]) -> ExitCode {
    let chain = pinned();
    let offline = match args {
        [] => None,
        [flag] if flag == "--help" || flag == "-h" => {
            print!("{}", usage(&chain));
            return ExitCode::SUCCESS;
        }
        [flag, dir] if flag == "--offline" => Some(PathBuf::from(dir)),
        _ => {
            eprint!("{}", usage(&chain));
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
    match run(&chain, &home, offline.as_deref(), |tool, path| {
        chain.runs(tool, path)
    }) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7-server: {e}");
            ExitCode::FAILURE
        }
    }
}

/// [`command`] without the terminal: installs, writes the configs, starts
/// each tool with `probe`, and returns a line per tool. When `h7 plugin
/// check` cannot run here, it still installs the tools built here, then
/// fails naming the missing ones, followed by the lines.
fn run(
    chain: &Toolchain,
    home: &Path,
    offline: Option<&Path>,
    probe: impl Fn(&str, &Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let ready = chain.check_ready(&platform());
    match (ready, install_and_probe(chain, home, offline, probe)) {
        (Ok(()), result) => result,
        (Err(e), Ok(lines)) => Err([e].into_iter().chain(lines).collect::<Vec<_>>().join("\n")),
        (Err(e), Err(more)) => Err(format!("{e}\n{more}")),
    }
}

/// [`run`] after its check that `h7 plugin check` can run here.
fn install_and_probe(
    chain: &Toolchain,
    home: &Path,
    offline: Option<&Path>,
    probe: impl Fn(&str, &Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let platform = platform();
    let Installs { installed, failed } = match offline {
        Some(dir) => chain.install_offline(home, dir)?,
        None => {
            let mut done = Installs::default();
            let mut errors = Vec::new();
            for (tool, spec) in &chain.tools {
                if !spec.builds.contains_key(&platform) {
                    continue;
                }
                match chain.ensure(home, tool) {
                    Ok(path) => done.installed.push((tool.clone(), path)),
                    Err(e) if CHECK_TOOLS.contains(&tool.as_str()) => errors.push(e),
                    Err(e) => done.failed.push((tool.clone(), e)),
                }
            }
            if !errors.is_empty() {
                return Err(errors.join("\n"));
            }
            done
        }
    };
    write_configs(home).map_err(|e| format!("cannot write the configs: {e}"))?;
    let mut lines = Vec::new();
    let mut broken = Vec::new();
    for (tool, spec) in &chain.tools {
        let Some(build) = spec.builds.get(&platform) else {
            lines.push(format!("{tool}: no build for {platform}"));
            continue;
        };
        let Some((_, path)) = installed.iter().find(|(name, _)| name == tool) else {
            match failed.iter().find(|(name, _)| name == tool) {
                Some((_, e)) => lines.push(format!("{tool}: {e}")),
                None => {
                    let file = archive_name(&build.url).unwrap_or_default();
                    lines.push(format!("{tool}: not installed, no {file}"));
                }
            }
            continue;
        };
        match probe(tool, path) {
            Ok(()) => lines.push(format!("{tool}: {}", path.display())),
            Err(e) if CHECK_TOOLS.contains(&tool.as_str()) => broken.push(e),
            Err(e) => lines.push(format!("{tool}: {e}")),
        }
    }
    if broken.is_empty() {
        Ok(lines)
    } else {
        Err(broken.join("\n"))
    }
}

#[cfg(test)]
mod tests;
