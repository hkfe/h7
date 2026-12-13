//! `h7 --dev` (or `H7_DEV=1`): the UI restarts itself when its binary is
//! rebuilt, and attaches again to the session it showed. The server and the
//! sessions are not touched: only the thin client is replaced.
//!
//! The process started as `h7 --dev` is a launcher. It runs the UI as a
//! child, from a copy of the binary (`shadow`), because Windows will not
//! let `cargo build` replace an executable that is running; on Unix the copy
//! costs nothing and keeps one code path. The child watches the real binary
//! (`EXE_ENV`); when it changes, the child writes the id of its session to
//! `SESSION_ENV`'s file and exits with `RESTART`. The launcher then starts a
//! fresh copy with `--session <id>`. On Windows the launcher moves its own
//! executable aside first (a running .exe may be renamed, not replaced) and
//! puts a copy back, so the build can replace it too.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use h7_server::file_watch::{self, FileWatcher};
use tokio::sync::watch;

/// Set (to `1`) in the child the launcher runs.
pub const CHILD_ENV: &str = "H7_DEV_CHILD";
/// The binary the child watches: the one `cargo build` writes.
pub const EXE_ENV: &str = "H7_DEV_EXE";
/// Where the child leaves the id of its session for the next one.
pub const SESSION_ENV: &str = "H7_DEV_SESSION";
/// The child's exit status that asks for a restart (EX_TEMPFAIL).
pub const RESTART: u8 = 75;

/// How long the binary must be quiet before it counts as rebuilt: a linker
/// writes it in pieces.
const SETTLE: Duration = Duration::from_millis(300);

/// Whether this process is the launcher: `--dev` or `H7_DEV=1`, and not
/// already the child.
pub fn is_launcher(flag: bool, var: impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| var(k).is_some_and(|v| !v.is_empty() && v != "0");
    (flag || set("H7_DEV")) && !set(CHILD_ENV)
}

/// `args` (without the program) with `--session` set to `session`, any
/// earlier `--session` dropped.
pub fn with_session(args: &[OsString], session: Option<&str>) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        let text = arg.to_string_lossy();
        if text == "--session" {
            skip = true;
            continue;
        }
        if text.starts_with("--session=") {
            continue;
        }
        out.push(arg.clone());
    }
    if let Some(id) = session {
        out.push("--session".into());
        out.push(id.into());
    }
    out
}

/// Runs the UI as a child until it exits for good; restarts it on
/// `RESTART`. Returns the child's last exit status.
pub fn launch() -> anyhow::Result<ExitCode> {
    let exe = std::env::current_exe().context("cannot find the h7 binary")?;
    free_for_rebuilds(&exe);
    let scratch = std::env::temp_dir().join(format!("h7-dev-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)
        .with_context(|| format!("cannot create {}", scratch.display()))?;
    let session_file = scratch.join("session");
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut round = 0u32;
    let code = loop {
        round += 1;
        let shadow = scratch.join(format!(
            "h7-{round}{}",
            exe.extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default()
        ));
        std::fs::copy(&exe, &shadow)
            .with_context(|| format!("cannot copy {} for --dev", exe.display()))?;
        let _ = std::fs::remove_file(&session_file);
        let status = std::process::Command::new(&shadow)
            .args(&args)
            .env(CHILD_ENV, "1")
            .env(EXE_ENV, &exe)
            .env(SESSION_ENV, &session_file)
            .status()
            .with_context(|| format!("cannot start {}", shadow.display()))?;
        // A server the child started may still run from it (Windows keeps it then).
        let _ = std::fs::remove_file(&shadow);
        match status.code() {
            Some(code) if code == i32::from(RESTART) => {
                let session = std::fs::read_to_string(&session_file).ok();
                let session = session.as_deref().map(str::trim).filter(|s| !s.is_empty());
                args = with_session(&args, session);
                eprintln!("h7 --dev: the binary changed; restarting the UI");
            }
            Some(code) => break u8::try_from(code).unwrap_or(1),
            None => break 1,
        }
    };
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(ExitCode::from(code))
}

/// On Windows, moves the running executable aside and puts a copy in its
/// place, so a build can replace it while this process runs. Best effort.
fn free_for_rebuilds(exe: &Path) {
    if !cfg!(windows) {
        return;
    }
    let aside = exe.with_extension("dev-old");
    let _ = std::fs::remove_file(&aside);
    if std::fs::rename(exe, &aside).is_ok() && std::fs::copy(&aside, exe).is_err() {
        let _ = std::fs::rename(&aside, exe);
    }
}

/// What the child needs: the watch of the real binary and where to leave
/// its session. `None` outside a `--dev` child.
#[derive(Debug, Clone)]
pub struct Dev {
    /// Counts rebuilds of the binary.
    pub rebuilt: watch::Receiver<u64>,
    pub session_file: PathBuf,
}

impl Dev {
    /// In a `--dev` child, starts watching the binary. The watcher must be
    /// kept for as long as the UI runs.
    pub fn from_env() -> Option<(Dev, FileWatcher)> {
        std::env::var_os(CHILD_ENV)?;
        let exe = PathBuf::from(std::env::var_os(EXE_ENV)?);
        let session_file = PathBuf::from(std::env::var_os(SESSION_ENV)?);
        let (rebuilt, watcher) = watch_binary(exe)?;
        Some((
            Dev {
                rebuilt,
                session_file,
            },
            watcher,
        ))
    }

    /// Leaves `session` for the next UI.
    pub fn hand_over(&self, session: Option<&str>) {
        let _ = std::fs::write(&self.session_file, session.unwrap_or_default());
    }

    /// Whether the binary was rebuilt (so the UI ended to restart).
    pub fn restarting(&self) -> bool {
        *self.rebuilt.borrow() > 0
    }
}

/// The file's identity: a rebuild changes it.
fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn watch_binary(exe: PathBuf) -> Option<(watch::Receiver<u64>, FileWatcher)> {
    let dir = exe.parent()?.to_path_buf();
    let name = exe.file_name()?.to_owned();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let watcher = file_watch::watch(&[(dir, false)], tx).ok()?;
    let (rebuilt_tx, rebuilt) = watch::channel(0);
    let mut seen = stamp(&exe);
    tokio::spawn(file_watch::debounced(
        rx,
        SETTLE,
        SETTLE * 10,
        move |batch| {
            let touched = batch
                .iter()
                .any(|p| p.file_name() == Some(name.as_os_str()));
            let now = stamp(&exe);
            // Present (not mid-replace) and different from the binary that runs.
            if touched && now.is_some() && now != seen {
                seen = now;
                rebuilt_tx.send_modify(|n| *n += 1);
            }
            std::future::ready(())
        },
    ));
    Some((rebuilt, watcher))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_is_the_first_process_only() {
        let none = |_: &str| None;
        assert!(is_launcher(true, none));
        assert!(!is_launcher(false, none));
        assert!(is_launcher(false, |k: &str| (k == "H7_DEV").then(|| "1".into())));
        assert!(!is_launcher(false, |k: &str| (k == "H7_DEV").then(|| "0".into())));
        let child = |k: &str| matches!(k, "H7_DEV" | CHILD_ENV).then(|| "1".into());
        assert!(!is_launcher(true, child));
    }

    #[test]
    fn a_restart_attaches_to_the_session_it_showed() {
        let args: Vec<OsString> = ["--dev", "--session", "old", "--backend", "codex"]
            .into_iter()
            .map(Into::into)
            .collect();
        let next = with_session(&args, Some("s42"));
        assert_eq!(next, ["--dev", "--backend", "codex", "--session", "s42"]);
        let args: Vec<OsString> = vec!["--session=old".into()];
        assert_eq!(with_session(&args, None), Vec::<OsString>::new());
    }
}
