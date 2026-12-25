#![allow(clippy::unwrap_used, clippy::expect_used)]

/// The protobuf-es and tsc check (`tests/ts/check.sh`). It downloads a pinned
/// Node and npm packages, so it is ignored by default; the devbox runs it
/// with `--include-ignored`.
#[test]
#[ignore = "downloads node and npm packages: run with --include-ignored on the devbox"]
fn golden_ts_type_checks_against_protobuf_es() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ts/check.sh");
    let status = std::process::Command::new("bash")
        .arg(&script)
        .status()
        .unwrap();
    assert!(status.success(), "tests/ts/check.sh failed");
}
