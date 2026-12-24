//! The Luau toolchain that `h7 plugin check` runs: luau-lsp (its types
//! stage, and editors), StyLua and selene (spec §13.3, decision D6).
//! luau-analyze is pinned too, for the docs' example check
//! (`devtools/docs/examples.py`); `h7 plugin check` never runs it.
//!
//! H7 never bundles them. `tools/plugin-toolchain.toml`, embedded here,
//! pins each tool's version and, per platform, its release archive's URL
//! and SHA-256. On first use [`Toolchain::ensure`] downloads the archive,
//! refuses it unless the hash matches, and keeps only the tool's binary:
//! `<home>/tools/<tool>-<version>-<platform>-<hash>/<tool>[.exe]`. A
//! later use finds it there; another platform or archive gets its own
//! folder. [`Toolchain::install_offline`] (`h7-server plugin tools --offline
//! <dir>`) does the same from archives already on disk, for machines
//! without network. Next to each binary is its own SHA-256
//! (`.<tool>[.exe].sha256`): a binary changed since its install is
//! installed again. [`Toolchain::runs`] starts a tool once to tell a
//! system that lacks what the build `needs` (a newer glibc, the Visual
//! C++ Redistributable, a newer macOS) from a tool that works.
//!
//! [`write_configs`] writes H7's StyLua and selene configs into
//! `<home>/tools/`: selene's `h7` standard library (`h7.yml`) and its
//! config for plugin code, and for tests (`selene-tests.toml`) the test
//! harness's globals on top (`h7test.yml`). selene 0.33 looks for a
//! standard library first in its working folder, then in the folder of
//! its `--config`. So it must run with `<home>/tools` as its working
//! folder and get absolute paths to the files it checks: run from a
//! plugin's folder, the plugin's own `h7.yml` or `h7.toml` would replace
//! H7's.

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
    (
        "selene-tests.toml",
        include_str!("../../../tools/plugin-toolchain/selene-tests.toml"),
    ),
    (
        "h7test.yml",
        include_str!("../../../tools/plugin-toolchain/h7test.yml"),
    ),
];

/// The most an archive or a binary in it may be. Today's are under 30 MiB.
const MAX_BYTES: u64 = 128 << 20;

/// The tools `h7 plugin check` runs (`plugin_cmd::check` uses this list):
/// `plugin tools` fails when one cannot be installed or cannot start.
/// luau-lsp runs the types stage, as luau-analyze cannot load definition
/// files. luau-analyze is optional: nothing in H7 runs it.
pub const CHECK_TOOLS: [&str; 3] = ["luau-lsp", "stylua", "selene"];

/// How long one download may take, all of it.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// How long [`Toolchain::runs`] waits for a tool's probe (from the
/// manifest: `--version`, or `--help` for luau-analyze).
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
    /// The argument [`Toolchain::runs`] starts the tool with: `--version`
    /// when unset.
    #[serde(default)]
    pub probe: Option<String>,
    /// What the tool prints to stdout for `probe`: its version when unset.
    #[serde(default)]
    pub probe_prints: Option<String>,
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
        if intact(&path) {
            return Ok(path);
        }
        let archive = download(&build.url).map_err(|e| format!("cannot download {tool}: {e}"))?;
        install(&path, tool, build, &archive)?;
        Ok(path)
    }

    /// The path of `tool`'s pinned build for this platform, when it is
    /// installed and unchanged since; never another version's or
    /// platform's folder. Nothing is downloaded.
    pub fn installed(&self, home: &Path, tool: &str) -> Option<PathBuf> {
        let (spec, build) = self.build(tool).ok()?;
        Some(binary_path(home, tool, spec, build)).filter(|path| intact(path))
    }

    /// Installs every tool built for this platform whose archive is in
    /// `dir` (named as its URL ends). Tools already installed, and
    /// unchanged since, are kept. Fails, naming every archive missing,
    /// when a tool in [`CHECK_TOOLS`] is still not installed, or when its
    /// archive is there but refused; a refused archive of another tool is
    /// in [`Installs::failed`], and in the error when there is one.
    pub fn install_offline(&self, home: &Path, dir: &Path) -> Result<Installs, String> {
        let mut done = Installs::default();
        let mut missing: Vec<(&str, &str)> = Vec::new();
        let mut errors = Vec::new();
        for (tool, spec) in &self.tools {
            let Some(build) = spec.builds.get(&platform()) else {
                continue;
            };
            let path = binary_path(home, tool, spec, build);
            if !intact(&path) {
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
        // Once it fails, every missing archive is named, the editor-only
        // ones too.
        let check_missing = missing.iter().any(|(tool, _)| CHECK_TOOLS.contains(tool));
        if !missing.is_empty() && (check_missing || !errors.is_empty()) {
            let files: Vec<&str> = missing.iter().map(|(_, file)| *file).collect();
            errors.insert(0, format!("{} lacks {}", dir.display(), files.join(", ")));
        }
        if errors.is_empty() {
            return Ok(done);
        }
        errors.extend(failed_lines(&done.failed));
        Err(errors.join("\n"))
    }

    /// Starts `tool`'s binary at `path` once with its probe (`--version`
    /// unless the manifest names another): it passes when it exits 0 and
    /// prints what the probe expects (its version unless the manifest
    /// says). Otherwise an error says why: the system lacks what the build
    /// needs, so the loader refused it; it crashed, failed, printed
    /// something else, or did not finish within [`PROBE_TIMEOUT`].
    pub fn runs(&self, tool: &str, path: &Path) -> Result<(), String> {
        let spec = self.tools.get(tool);
        let needs = spec
            .and_then(|spec| spec.builds.get(&platform()))
            .and_then(|build| build.needs.as_deref());
        let arg = spec
            .and_then(|spec| spec.probe.as_deref())
            .unwrap_or("--version");
        let prints = spec
            .map(|spec| spec.probe_prints.as_deref().unwrap_or(&spec.version))
            .unwrap_or_default();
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
        command.arg(arg);
        (start_once(command, PROBE_TIMEOUT))
            .and_then(|ran| ran.verdict(arg, prints))
            .map_err(|why| cannot(&why))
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

/// How a tool [`start_once`] started exited, and what it printed.
#[derive(Debug)]
struct Ran {
    /// None: a signal killed it.
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ran {
    /// Ok when the tool exited 0 and printed `prints` for `arg`; otherwise
    /// why not.
    fn verdict(&self, arg: &str, prints: &str) -> Result<(), String> {
        if let Some(why) = start_failure(self.code, &self.stderr) {
            return Err(why);
        }
        let said = (self.stderr.lines())
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| format!(": {line}"))
            .unwrap_or_default();
        match self.code {
            Some(0) => {}
            Some(code) => return Err(format!("`{arg}` exited with code {code}{said}")),
            None => return Err("it crashed: a signal killed it".to_string()),
        }
        if !self.stdout.contains(prints) {
            return Err(format!("`{arg}` did not print {prints:?}{said}"));
        }
        Ok(())
    }
}

/// The first 64 KiB `reader` gives, sent when it ends.
fn drain(reader: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(reader) = reader {
            let _ = reader.take(64 << 10).read_to_end(&mut text);
        }
        let _ = send.send(String::from_utf8_lossy(&text).into_owned());
    });
    receive
}

/// Starts `command` and waits up to `timeout` for it: how it exited and
/// what it printed, or why it never started or did not finish in time (it
/// is then killed).
fn start_once(mut command: Command, timeout: Duration) -> Result<Ran, String> {
    (command.stdin(Stdio::null()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = without_error_dialogs(|| command.spawn()).map_err(|e| e.to_string())?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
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
                let args: Vec<String> = (command.get_args())
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                return Err(format!(
                    "`{}` did not finish in {} s",
                    args.join(" "),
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
    // A child of the tool could keep a pipe open: do not wait for it long.
    let wait = |receive: mpsc::Receiver<String>| {
        receive
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or_default()
    };
    Ok(Ran {
        code: status.code(),
        stdout: wait(stdout),
        stderr: wait(stderr),
    })
}

/// Why a tool that exited with `code` (None: a signal killed it) and
/// printed `stderr` did not really run: the system's loader refused it, or
/// it crashed. None when neither is known, or when it exited 0 (a loader
/// warning then says nothing): [`Ran::verdict`] still checks its exit
/// code and output.
fn start_failure(code: Option<i32>, stderr: &str) -> Option<String> {
    if code == Some(0) {
        return None;
    }
    // The loaders' own words. glibc's: "version `GLIBC_2.34' not found
    // (required by ...)", "error while loading shared libraries: ...",
    // "symbol lookup error: ...". macOS's dyld: "dyld[123]: Library not
    // loaded: ...", "dyld: Symbol not found: ...", or a binary built for a
    // newer macOS.
    let loader = (stderr.lines())
        .map(str::trim)
        .find(|line| {
            line.contains("not found (required by")
                || line.contains("error while loading shared libraries")
                || line.contains("symbol lookup error")
                || line.starts_with("dyld[")
                || line.starts_with("dyld:")
        })
        .map(str::to_string);
    let Some(code) = code else {
        return Some(loader.unwrap_or_else(|| "it crashed: a signal killed it".to_string()));
    };
    // Windows' NTSTATUS codes for a DLL that is missing, lacks an entry
    // point or ordinal, is for another machine, or failed to start, and
    // for a crash.
    const WINDOWS: [(u32, &str); 12] = [
        (0xC000_0135, "a DLL it needs is missing"),
        (0xC000_0138, "a DLL it needs lacks an ordinal it uses"),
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
    loader
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

/// Runs `spawn` with Windows' error dialogs off, so that a child that
/// cannot start (a missing DLL) or that crashes (the fault box) fails with
/// an exit code instead: the child inherits this process's error mode.
/// `CREATE_NO_WINDOW` does not hide these. The mode is process-wide, so it
/// is set back after the spawn, and one spawn at a time changes it.
#[cfg(windows)]
fn without_error_dialogs<T>(spawn: impl FnOnce() -> T) -> T {
    let _only = ERROR_MODE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    dialogs_off_while(spawn)
}

#[cfg(not(windows))]
fn without_error_dialogs<T>(spawn: impl FnOnce() -> T) -> T {
    spawn()
}

/// Held while this process's error mode is changed.
#[cfg(windows)]
static ERROR_MODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`without_error_dialogs`] without its lock.
#[cfg(windows)]
fn dialogs_off_while<T>(spawn: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };
    // SAFETY: these only read and set this process's error mode.
    let old = unsafe { GetErrorMode() };
    // SAFETY: as above.
    unsafe { SetErrorMode(old | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let result = spawn();
    // SAFETY: as above.
    unsafe { SetErrorMode(old) };
    result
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

/// Where the SHA-256 of the binary at `path` is kept: `.<file>.sha256`
/// next to it.
fn digest_path(path: &Path) -> PathBuf {
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{file}.sha256"))
}

/// Whether the binary at `path` is there and is still what [`install`]
/// wrote: a binary damaged since, or without its SHA-256, is installed
/// again. One that lost its executable bit is made executable again (not
/// intact when that fails); one its owner can run keeps its mode.
fn intact(path: &Path) -> bool {
    let Ok(expected) = fs::read_to_string(digest_path(path)) else {
        return false;
    };
    let Ok(binary) = fs::read(path) else {
        return false;
    };
    format!("{:x}", Sha256::digest(&binary)) == expected.trim() && runnable(path)
}

/// Whether the file at `path` can be run, after making it executable when
/// it is not.
fn runnable(path: &Path) -> bool {
    executable(path).is_ok()
}

/// Checks `archive` against `build`'s hash, then writes the tool's binary
/// from it to `path`, whole or not at all, and its SHA-256 next to it.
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
    let written = (fs::write(&part, &binary))
        .and_then(|()| executable(&part))
        .and_then(|()| {
            let digest = format!("{:x}\n", Sha256::digest(&binary));
            h7_core::write_replacing(&digest_path(path), digest.as_bytes())
        });
    if let Err(e) = written {
        let _ = fs::remove_file(&part);
        return Err(fail(e));
    }
    if let Err(e) = rename_retrying(&part, path) {
        let _ = fs::remove_file(&part);
        // Another install of the same version won the race.
        if intact(path) {
            return Ok(());
        }
        return Err(fail(e));
    }
    Ok(())
}

/// [`fs::rename`], tried again a few times on Windows while the file is
/// busy: an antivirus that has the new binary open for a moment makes the
/// rename fail with access denied or a sharing violation.
fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    // ERROR_SHARING_VIOLATION, which std has no ErrorKind for.
    const SHARING_VIOLATION: i32 = 32;
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(e)
                if cfg!(windows)
                    && tries < 10
                    && (e.kind() == io::ErrorKind::PermissionDenied
                        || e.raw_os_error() == Some(SHARING_VIOLATION)) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20 * tries));
            }
            result => return result,
        }
    }
}

/// Makes the file at `path` executable unless its owner can run it
/// already (its mode is then kept): adds the execute bit for its owner and
/// for whoever may read it (0644 becomes 0755, 0600 becomes 0700).
#[cfg(unix)]
fn executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)?.permissions().mode();
    if mode & 0o100 != 0 {
        return Ok(());
    }
    let mode = (mode & 0o7777) | 0o100 | ((mode & 0o044) >> 2);
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn executable(_: &Path) -> io::Result<()> {
    Ok(())
}

/// The body of `url`, following redirects (GitHub's release assets
/// redirect to its storage).
pub(crate) fn download(url: &str) -> Result<Vec<u8>, String> {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crate::net::crypto())
        .build();
    let mut config = ureq::config::Config::builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .user_agent(concat!("h7/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls);
    // This machine (the tests' fake server) is never behind a proxy;
    // everything else uses the proxy in the environment (ALL_PROXY,
    // HTTPS_PROXY and the like; SOCKS works too). Windows' own proxy
    // setting is not read.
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

Installs the Luau tools for checking plugins (luau-lsp, which editors
use too, StyLua and selene) into <home>/tools, checking each archive's
SHA-256, and prints where each one is. With --offline, reads the archives from <dir>, named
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
                    " (optional, not used by h7 plugin check)"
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
                errors.extend(failed_lines(&done.failed));
                return Err(errors.join("\n"));
            }
            done
        }
    };
    if let Err(e) = write_configs(home) {
        let first = format!("cannot write the configs: {e}");
        return Err(([first].into_iter())
            .chain(failed_lines(&failed))
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let mut lines = Vec::new();
    let mut broken = Vec::new();
    // Lines of optional tools that failed: kept when the command fails.
    let mut optional = Vec::new();
    for (tool, spec) in &chain.tools {
        let Some(build) = spec.builds.get(&platform) else {
            lines.push(format!("{tool}: no build for {platform}"));
            continue;
        };
        let Some((_, path)) = installed.iter().find(|(name, _)| name == tool) else {
            let line = match failed.iter().find(|(name, _)| name == tool) {
                Some((_, e)) => format!("{tool}: {e}"),
                None => {
                    let file = archive_name(&build.url).unwrap_or_default();
                    format!("{tool}: not installed, no {file}")
                }
            };
            optional.push(line.clone());
            lines.push(line);
            continue;
        };
        match probe(tool, path) {
            Ok(()) => lines.push(format!("{tool}: {}", path.display())),
            Err(e) if CHECK_TOOLS.contains(&tool.as_str()) => broken.push(e),
            Err(e) => {
                optional.push(format!("{tool}: {e}"));
                lines.push(format!("{tool}: {e}"));
            }
        }
    }
    if broken.is_empty() {
        Ok(lines)
    } else {
        broken.extend(optional);
        Err(broken.join("\n"))
    }
}

/// A `<tool>: <why>` line per tool in [`Installs::failed`].
fn failed_lines(failed: &[(String, String)]) -> impl Iterator<Item = String> + '_ {
    (failed.iter()).map(|(tool, e)| format!("{tool}: {e}"))
}

#[cfg(test)]
mod tests;
