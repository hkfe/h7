//! A program a plugin runs (`h7.run`): an executable found on `PATH` by
//! its bare name, started directly with its arguments (never through a
//! shell), with a time limit, capped output, and no window or prompt.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// What a plugin asks to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// A bare program name: `gh`, `git`.
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Written to its stdin, which is then closed; without it stdin is empty.
    pub input: Option<String>,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The exit code; `None` when it has none (killed by a signal).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The time limit when a plugin gives none, and the most it may give.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// The most of stdout and of stderr kept; the rest is read and dropped.
pub const MAX_OUTPUT: usize = 1 << 20;

/// Whether `cmd` is a bare program name: no path, no shell syntax.
pub fn bare(cmd: &str) -> bool {
    !cmd.is_empty()
        && cmd.len() <= 64
        && cmd
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        && !cmd.starts_with('.')
}

/// The executable `cmd` names on `path`: on Windows only an `.exe` (a
/// `.cmd` or `.bat` would run through `cmd.exe`), elsewhere an executable
/// file. Store stubs (`WindowsApps`) are skipped.
pub fn find(cmd: &str, path: Option<OsString>) -> Option<PathBuf> {
    if !bare(cmd) {
        return None;
    }
    let file = if cfg!(windows) {
        let lower = cmd.to_ascii_lowercase();
        if lower.ends_with(".exe") {
            cmd.to_string()
        } else {
            format!("{cmd}.exe")
        }
    } else {
        cmd.to_string()
    };
    let dirs: Vec<PathBuf> = path.map(|p| std::env::split_paths(&p).collect())?;
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .filter(|dir| {
            !dir.components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
        })
        .map(|dir| dir.join(&file))
        .find(|candidate| executable(candidate))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    path.is_file()
}

/// Runs `program` (found with [`find`]) as `run` asks.
pub fn run(program: &Path, run: &Run) -> Result<Output, String> {
    if !run.cwd.is_dir() {
        return Err(format!("no folder {}", run.cwd.display()));
    }
    let mut command = Command::new(program);
    command
        .args(&run.args)
        .current_dir(&run.cwd)
        .stdin(if run.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Nothing may wait for a person: there is no terminal to ask in,
        // and a credential window would steal the user's focus.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("NO_COLOR", "1");
    hide_console(&mut command);
    let child = command
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", run.cmd))?;
    let mut child = Reaped(child);
    if let (Some(mut stdin), Some(input)) = (child.0.stdin.take(), run.input.clone()) {
        // On its own thread: a program that does not read its input must
        // not block the time limit.
        thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let stdout = read_capped(child.0.stdout.take());
    let stderr = read_capped(child.0.stderr.take());
    let timeout = run.timeout.min(MAX_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.0.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                return Err(format!(
                    "{} took longer than {}s and was stopped",
                    run.cmd,
                    timeout.as_secs()
                ));
            }
            Err(e) => return Err(format!("{}: {e}", run.cmd)),
        }
    };
    Ok(Output {
        code: status.code(),
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Reads a pipe to its end on a thread, keeping the first [`MAX_OUTPUT`]
/// bytes.
fn read_capped(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let Some(mut pipe) = pipe else {
            return String::new();
        };
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            let room = MAX_OUTPUT.saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

/// A child that is stopped and reaped however the run ends.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        if let Ok(None) = self.0.try_wait() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bare_names_are_programs() {
        assert!(bare("gh"));
        assert!(bare("git"));
        assert!(bare("gh.exe"));
        for bad in [
            "",
            "../gh",
            "C:\\gh.exe",
            "/usr/bin/gh",
            "gh;rm",
            "gh args",
            ".hidden",
            "a|b",
        ] {
            assert!(!bare(bad), "{bad}");
        }
    }

    #[test]
    fn find_takes_the_first_on_path_and_skips_store_stubs_and_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let (a, b, store) = (
            temp.path().join("a"),
            temp.path().join("b"),
            temp.path().join("Microsoft").join("WindowsApps"),
        );
        for dir in [&a, &b, &store] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let exe = if cfg!(windows) { "gh.exe" } else { "gh" };
        std::fs::write(store.join(exe), "").unwrap();
        std::fs::write(b.join(exe), "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(b.join(exe), mode).unwrap();
        }
        if cfg!(windows) {
            // A batch file runs through cmd.exe: never taken.
            std::fs::write(a.join("gh.cmd"), "").unwrap();
        }
        let path = std::env::join_paths([&store, &a, &b]).unwrap();
        assert_eq!(find("gh", Some(path.clone())), Some(b.join(exe)));
        assert_eq!(find("../gh", Some(path.clone())), None);
        assert_eq!(find("nope", Some(path)), None);
        assert_eq!(find("gh", None), None);
    }
}
