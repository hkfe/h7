//! `h7-server --self-test`: `h7 update` runs it on a new build before it
//! switches to it. The server starts in a temporary home of its own, must
//! listen, then stops and deletes that home. The H7 home is never touched.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::process::Command;

#[test]
fn starts_listens_and_stops_in_a_home_of_its_own() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let scratch = temp.path().join("tmp");
    fs::create_dir(&scratch).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_h7-server"))
        .arg("--self-test")
        .env("H7_HOME", &home)
        .env("TMP", &scratch)
        .env("TEMP", &scratch)
        .env("TMPDIR", &scratch)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout: {stdout}\nstderr: {stderr}");
    assert!(stdout.contains("self-test ok"), "{stdout}");
    // The H7 home is left as it was, and the test's own home is gone.
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    let left: Vec<_> = fs::read_dir(&scratch)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
