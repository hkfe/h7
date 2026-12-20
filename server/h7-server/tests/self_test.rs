//! `h7-server --self-test`: `h7 update` runs it on a new build before it
//! switches to it. The server starts in a temporary home of its own, must
//! listen, then stops and deletes that home. The H7 home is never touched,
//! nor are Claude's folder and program.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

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
/// `PATH`, and `TMPDIR` (`TMP`, `TEMP`) at `tmp`. Checks that it passed and
/// touched none of those: `claude` never ran (fake-cli would log to its
/// working folder).
fn self_test(temp: &Path, dir: Option<&Path>, tmp: &Path) {
    let home = temp.join("home");
    let claude = temp.join("claude");
    let work = temp.join("work");
    for folder in [&home, &claude, &work] {
        fs::create_dir(folder).unwrap();
    }
    let bin = support::fake_tools(temp, &["claude"]);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("--self-test")
        .args(dir)
        .current_dir(&work)
        .env("H7_HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &claude)
        .env("PATH", path)
        .env("TMPDIR", tmp)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("self-test ok"), "{stdout}");
    for folder in [&home, &claude, &work] {
        let left: Vec<_> = fs::read_dir(folder).unwrap().collect();
        assert!(left.is_empty(), "{}: {left:?}", folder.display());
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

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_folder_whose_name_is_not_unicode_is_used() {
    // It panicked: its arguments were read as Unicode.
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"not-\xff-unicode".to_vec())
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0x6e, 0x6f, 0xd800, 0x74])
    };
    let temp = short_tempdir();
    let given = temp.path().join(name);
    let tmp = temp.path().join("tmp");
    fs::create_dir(&given).unwrap();
    fs::create_dir(&tmp).unwrap();
    self_test(temp.path(), Some(&given), &tmp);
    assert!(is_empty(&given));
}
