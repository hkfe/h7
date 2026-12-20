//! `h7-server --self-test`: `h7 update` runs it on a new build before it
//! switches to it. The server starts in a temporary home of its own, must
//! listen, then stops and deletes that home. The H7 home is never touched,
//! nor are Claude's folder and program.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// How long a self-test may take: one that went on to serve must fail the
/// test, not hang it.
const DEADLINE: Duration = Duration::from_secs(60);

/// A temporary folder with a short path: a socket path must be short, and
/// a macOS `TMPDIR` is too long for one.
fn short_tempdir() -> tempfile::TempDir {
    if cfg!(unix) {
        tempfile::Builder::new()
            .prefix("h7t-")
            .tempdir_in("/tmp")
            .unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

/// Runs `h7-server --self-test` (with `dir` after it) from `temp/work`, with
/// an empty H7 home, a Claude folder of its own, a fake `claude` first on
/// `PATH`, `TMPDIR` (`TMP`, `TEMP`) at `tmp`, and a relative `H7_TRACE_DIR`.
/// It is killed, and the test fails, if it does not end within
/// [`DEADLINE`]. Returns what it printed and those three folders.
fn run_self_test(temp: &Path, dir: Option<&Path>, tmp: &Path) -> (Output, [PathBuf; 3]) {
    let folders = [temp.join("home"), temp.join("claude"), temp.join("work")];
    for folder in &folders {
        fs::create_dir(folder).unwrap();
    }
    let [home, claude, work] = &folders;
    let bin = support::fake_tools(temp, &["claude"]);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("--self-test")
        .args(dir)
        .current_dir(work)
        .env("H7_HOME", home)
        .env("CLAUDE_CONFIG_DIR", claude)
        .env("PATH", path)
        .env("TMPDIR", tmp)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .env("H7_TRACE_DIR", "trace")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let stdout = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let stderr = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + DEADLINE;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("h7-server --self-test did not end within {DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    };
    (out, folders)
}

/// Runs the self-test (see [`run_self_test`]) and checks that it passed and
/// touched none of those folders: `claude` never ran (fake-cli would log to
/// its working folder), and no trace was written.
fn self_test(temp: &Path, dir: Option<&Path>, tmp: &Path) {
    let (out, folders) = run_self_test(temp, dir, tmp);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("self-test ok"), "{stdout}");
    for folder in &folders {
        assert!(is_empty(folder), "{}", folder.display());
    }
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).unwrap().next().is_none()
}

#[test]
fn starts_listens_and_stops_in_a_home_of_its_own_in_the_folder_given() {
    let temp = short_tempdir();
    let given = temp.path().join("given");
    let tmp = temp.path().join("tmp");
    fs::create_dir(&given).unwrap();
    fs::create_dir(&tmp).unwrap();
    self_test(temp.path(), Some(&given), &tmp);
    assert!(is_empty(&given));
    assert!(is_empty(&tmp));
}

#[test]
fn a_long_temp_folder_does_not_stop_it() {
    // As long as a macOS TMPDIR, and more: a socket path there would not
    // fit. On Windows the home is made there, and deleted.
    let temp = short_tempdir();
    let tmp = temp
        .path()
        .join("a-temp-folder-with-a-rather-long-name-".repeat(2));
    fs::create_dir(&tmp).unwrap();
    self_test(temp.path(), None, &tmp);
    assert!(is_empty(&tmp));
}

// Linux only: macOS refuses such a name, and on Windows the H7 home itself
// must be Unicode (its path is converted), which h7 update's folder is.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_whose_name_is_not_unicode_is_used() {
    use std::os::unix::ffi::OsStringExt;
    // It panicked: its arguments were read as Unicode.
    let name = std::ffi::OsString::from_vec(b"not-\xff-unicode".to_vec());
    let temp = short_tempdir();
    let given = temp.path().join(name);
    let tmp = temp.path().join("tmp");
    fs::create_dir(&given).unwrap();
    fs::create_dir(&tmp).unwrap();
    self_test(temp.path(), Some(&given), &tmp);
    assert!(is_empty(&given));
}

// Unix only: a socket path longer than the system allows cannot be bound.
// On Windows the pipe's name does not depend on the folder's length.
#[cfg(unix)]
#[test]
fn a_server_that_cannot_listen_fails_and_leaves_nothing() {
    let temp = short_tempdir();
    let given = temp
        .path()
        .join("a-folder-too-long-for-a-socket-".repeat(5));
    let tmp = temp.path().join("tmp");
    fs::create_dir(&given).unwrap();
    fs::create_dir(&tmp).unwrap();
    let (out, folders) = run_self_test(temp.path(), Some(&given), &tmp);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(!stdout.contains("self-test ok"), "{stdout}");
    assert!(stderr.contains("cannot listen"), "{stderr}");
    assert!(is_empty(&given));
    assert!(is_empty(&tmp));
    for folder in &folders {
        assert!(is_empty(folder), "{}", folder.display());
    }
}

/// The updater's own self-test (`tools/h7up`, as `h7 update` runs it) on
/// this h7-server, copied into a version folder of an H7 home: it passes,
/// and the H7 home it runs with (`H7_HOME`) and its Claude folder are left
/// as they were. As in [`run_self_test`], a fake `claude` comes first on
/// `PATH`, never the real one.
#[test]
fn h7_update_self_tests_this_server() {
    // On Windows `python3` can be the Store's stand-in, which opens a window.
    let names: &[&str] = if cfg!(windows) {
        &["python"]
    } else {
        &["python3", "python"]
    };
    let Some(python) = names.iter().copied().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    }) else {
        eprintln!("no Python: skipped");
        return;
    };
    let temp = short_tempdir();
    let install = temp.path().join("install");
    let live = temp.path().join("live");
    let claude = temp.path().join("claude");
    let suffix = std::env::consts::EXE_SUFFIX;
    let version = install.join("versions").join("new");
    fs::create_dir_all(&version).unwrap();
    fs::create_dir(&live).unwrap();
    fs::create_dir(&claude).unwrap();
    let bin = support::fake_tools(temp.path(), &["claude"]);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    fs::copy(
        env!("CARGO_BIN_EXE_h7-server"),
        version.join(format!("h7-server{suffix}")),
    )
    .unwrap();
    // The rest of a build, which the self-test also checks: an `h7` (a
    // stand-in that says this server's version: h7 is another crate's
    // binary) and the updater.
    fs::create_dir(version.join("h7up")).unwrap();
    fs::write(version.join("h7up").join("__main__.py"), "").unwrap();
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools");
    let script = r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from h7up import core

class System(core.System):
    def tool(self, folder, name):
        if name == "h7":
            return [sys.executable, "-c", f"print('h7 {sys.argv[3]}')"]
        return super().tool(folder, name)

home = core.Home(Path(sys.argv[2]))
core.self_test(home, core.State(current="old"), "new", System(), print)
"#;
    let out = Command::new(python)
        .arg("-c")
        .arg(script)
        .arg(&tools)
        .arg(&install)
        .arg(env!("CARGO_PKG_VERSION"))
        .env("H7_HOME", &live)
        .env("CLAUDE_CONFIG_DIR", &claude)
        .env("PATH", path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("self-test passed"), "{stdout}");
    assert!(stdout.contains("self-test ok"), "{stdout}");
    assert!(is_empty(&live));
    assert!(is_empty(&claude));
    assert!(version.join(format!("h7-server{suffix}")).is_file());
}
