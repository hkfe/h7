//! The `h7-services-gen` binary's contract: exit 2 with the usage on bad
//! arguments, 0 when it writes or finds the outputs current, 1 with a
//! rendered diagnostic on any error.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::ffi::OsStr;
use std::process::{Command, Output};

fn cli(args: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_h7-services-gen"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn the_cli_exit_codes() {
    let usage = cli(&["--help".as_ref()]);
    assert_eq!(usage.status.code(), Some(2), "{usage:?}");
    assert!(String::from_utf8_lossy(&usage.stderr).contains("usage: h7-services-gen"));

    let schema = common::fixtures().join("sample");
    let lock = schema.join("fields.lock");
    let out = tempfile::tempdir().unwrap();
    let args: [&OsStr; 6] = [
        "--schema".as_ref(),
        schema.as_os_str(),
        "--lock".as_ref(),
        lock.as_os_str(),
        "--out".as_ref(),
        out.path().as_os_str(),
    ];
    let wrote = cli(&args);
    assert_eq!(wrote.status.code(), Some(0), "{wrote:?}");
    assert!(String::from_utf8_lossy(&wrote.stdout).starts_with("wrote "));
    // The sample's service and shared errors have no class keys yet.
    assert!(
        String::from_utf8_lossy(&wrote.stdout).contains("2 error codes have no class keys yet"),
        "{wrote:?}"
    );

    let mut check = args.to_vec();
    check.push("--check".as_ref());
    let current = cli(&check);
    assert_eq!(current.status.code(), Some(0), "{current:?}");
    assert!(String::from_utf8_lossy(&current.stdout).contains("generated files are current"));

    let missing = out.path().join("no-such-schema");
    let failed = cli(&[
        "--schema".as_ref(),
        missing.as_os_str(),
        "--lock".as_ref(),
        lock.as_os_str(),
        "--out".as_ref(),
        out.path().as_os_str(),
    ]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).starts_with("error[h7::gen::"));
}
