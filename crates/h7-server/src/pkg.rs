//! `/plugin <command>`: runs the Python install handler (`tools/h7pkg`),
//! the same engine as `h7 plugin <command>`. Both find Python the same
//! way: `py -3`, then `python3`, then `python` on `PATH`, trying the
//! `WindowsApps` aliases last (Microsoft Store Python and the Python
//! install manager live there, next to the stubs that only point to the
//! Store and fail when run), and taking the first that runs and is
//! Python 3.9 or later.
//!
//! `reset-defaults` needs no Python: the default plugins ship in this
//! binary, so it runs [`seed::reset`] here.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::seed;

/// The ways to start Python, in the order they are tried.
pub const CANDIDATES: &[(&str, &[&str])] = &[("py", &["-3"]), ("python3", &[]), ("python", &[])];

pub const NO_PYTHON: &str = "/plugin needs Python 3.9 or later, and none was found (tried py -3, \
     python3 and python). Install it from https://www.python.org/downloads/ or the Microsoft \
     Store and try again; if it is installed, check that it is on PATH or that its app \
     execution aliases are turned on in Windows settings. The default plugins work without it, and so does /plugin reset-defaults.";

/// What a command printed, and whether it failed.
pub struct Output {
    pub lines: Vec<String>,
    pub failed: bool,
}

impl Output {
    fn failed(text: impl Into<String>) -> Output {
        Output {
            lines: vec![text.into()],
            failed: true,
        }
    }
}

/// The branch this binary was built from: where the handler looks for the
/// registry unless told otherwise (`build.rs`; `master` without one).
pub const REGISTRY_REF: &str = env!("H7_REGISTRY_REF");

/// Held while a `/plugin` command runs: each reads the whole lockfile
/// first and writes it back last, so two at once would lose one's change.
static RUNNING: Mutex<()> = Mutex::new(());

/// Runs `/plugin <args>` for the H7 home `home`, after any other running.
pub fn run(home: &Path, args: &str) -> Output {
    let _one_at_a_time = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    let words: Vec<String> = args.split_whitespace().map(String::from).collect();
    if words.first().map(String::as_str) == Some("reset-defaults") {
        return reset_defaults(home, &words[1..]);
    }
    let Some(python) = find_python(env::var_os("PATH")) else {
        return Output::failed(NO_PYTHON);
    };
    let Some(handler) = find_handler() else {
        return Output::failed(
            "the plugin handler (h7pkg) is missing: it belongs next to h7-server, \
             or set H7_PKG to its folder",
        );
    };
    let mut command = python.command();
    command.args(["-I", "-B"]).arg(&handler).args(&words);
    command
        .env("H7_HOME", home)
        .env("H7_VERSION", env!("CARGO_PKG_VERSION"))
        .env("H7_DEFAULT_REF", REGISTRY_REF)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    if let Ok(exe) = env::current_exe() {
        command.env("H7_SERVER", exe);
    }
    match command.stdin(Stdio::null()).output() {
        Ok(out) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            Output {
                lines: text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(String::from)
                    .collect(),
                failed: !out.status.success(),
            }
        }
        Err(e) => Output::failed(format!("could not run {}: {e}", python.describe())),
    }
}

/// `/plugin reset-defaults [--force] [name...]`, without Python.
fn reset_defaults(home: &Path, words: &[String]) -> Output {
    let force = words.iter().any(|w| w == "--force");
    let names: Vec<String> = words.iter().filter(|w| *w != "--force").cloned().collect();
    match seed::reset(home, &names, force) {
        Ok(lines) => Output {
            lines,
            failed: false,
        },
        Err(e) => Output::failed(format!("error: {e}")),
    }
}

/// A way to start Python: a program and the arguments before the script.
#[derive(Debug, Clone, PartialEq)]
pub struct Python {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl Python {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        no_window(&mut command);
        command
    }

    fn describe(&self) -> String {
        let mut text = self.program.display().to_string();
        for arg in &self.args {
            text.push(' ');
            text.push_str(arg);
        }
        text
    }

    /// It runs, and is Python 3.9 or later.
    fn works(&self) -> bool {
        let check = "import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)";
        self.command()
            .args(["-c", check])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// The first of [`CANDIDATES`] on `path` that works.
pub fn find_python(path: Option<OsString>) -> Option<Python> {
    candidates(path).into_iter().find(Python::works)
}

/// Every candidate found on `path`, in order, with the `WindowsApps`
/// aliases after all the others: they may be real installs (Microsoft
/// Store Python, the Python install manager) or stubs, which
/// [`Python::works`] turns down because they exit with an error.
pub fn candidates(path: Option<OsString>) -> Vec<Python> {
    let dirs: Vec<PathBuf> = path
        .map(|p| env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut found = Vec::new();
    let mut aliases = Vec::new();
    for (name, args) in CANDIDATES {
        let file = format!("{name}{}", env::consts::EXE_SUFFIX);
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let hits: Vec<PathBuf> = dirs
            .iter()
            .map(|d| d.join(&file))
            .filter(|p| present(p))
            .collect();
        if let Some(program) = hits.iter().find(|p| !windows_apps(p)) {
            found.push(Python {
                program: program.clone(),
                args,
            });
        } else if let Some(program) = hits.into_iter().next() {
            aliases.push(Python { program, args });
        }
    }
    found.extend(aliases);
    found
}

/// A file, or an app execution alias (a reparse point that a plain
/// `is_file` may fail to open).
fn present(path: &Path) -> bool {
    path.is_file() || path.symlink_metadata().is_ok_and(|m| !m.is_dir())
}

/// In a `WindowsApps` folder, where Windows keeps app execution aliases.
fn windows_apps(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("WindowsApps")
    })
}

/// The handler's folder: `$H7_PKG`, else `h7pkg` next to this executable,
/// else, in a development build only, the repo's `tools/h7pkg`. A release
/// build never looks there: that is a folder of the machine it was built
/// on (`D:\a\h7\h7\tools\h7pkg` on CI).
fn find_handler() -> Option<PathBuf> {
    let set = env::var_os("H7_PKG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let beside = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("h7pkg")));
    let repo = cfg!(debug_assertions)
        .then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/h7pkg"));
    [set, beside, repo]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("__main__.py").is_file())
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_: &mut Command) {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }

    fn exe(name: &str) -> String {
        format!("{name}{}", env::consts::EXE_SUFFIX)
    }

    #[test]
    fn candidates_come_in_order_with_the_windows_apps_aliases_last() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("Microsoft").join("WindowsApps");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        touch(&store.join(exe("python3")));
        touch(&a.join(exe("python")));
        touch(&b.join(exe("py")));
        touch(&b.join(exe("python")));
        let path = env::join_paths([&store, &a, &b]).unwrap();
        let found = candidates(Some(path));
        assert_eq!(
            found,
            [
                Python {
                    program: b.join(exe("py")),
                    args: vec!["-3".into()]
                },
                Python {
                    program: a.join(exe("python")),
                    args: vec![]
                },
                Python {
                    program: store.join(exe("python3")),
                    args: vec![]
                },
            ]
        );
        assert_eq!(candidates(None), []);
    }

    #[test]
    fn store_python_alone_is_a_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("Microsoft").join("WindowsApps");
        touch(&store.join(exe("python3")));
        touch(&store.join(exe("python")));
        let found = candidates(Some(store.clone().into()));
        assert_eq!(
            found,
            [
                Python {
                    program: store.join(exe("python3")),
                    args: vec![]
                },
                Python {
                    program: store.join(exe("python")),
                    args: vec![]
                },
            ]
        );
    }

    #[test]
    fn without_python_the_message_is_clear() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(find_python(Some(temp.path().into())), None);
        assert!(NO_PYTHON.contains("python.org"));
    }

    #[test]
    fn reset_defaults_needs_no_python() {
        let home = tempfile::tempdir().unwrap();
        seed::seed(home.path()).unwrap();
        fs::remove_dir_all(home.path().join("scripts/saver")).unwrap();
        seed::seed(home.path()).unwrap();
        let out = run(home.path(), "reset-defaults saver");
        assert!(!out.failed);
        assert_eq!(out.lines, ["restored saver"]);
        let out = run(home.path(), "reset-defaults nope");
        assert!(out.failed);
        assert!(out.lines[0].starts_with("error: nope is not a default plugin"));
    }

    // Each `/plugin` ran on its own thread with no lock: two that overlapped
    // each wrote back the lockfile they had read.
    #[test]
    fn one_plugin_command_runs_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        seed::seed(home.path()).unwrap();
        fs::remove_dir_all(home.path().join("scripts/saver")).unwrap();
        seed::seed(home.path()).unwrap();
        let running = RUNNING.lock().unwrap();
        let path = home.path().to_path_buf();
        let second = std::thread::spawn(move || run(&path, "reset-defaults saver"));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!second.is_finished());
        assert!(!home.path().join("scripts/saver").exists());
        drop(running);
        assert_eq!(second.join().unwrap().lines, ["restored saver"]);
    }
}
