#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

/// The protobuf-es and tsc check (`tests/ts/check.sh`): the emitted TS
/// clients type-check against protobuf-es output from the emitted .proto
/// files. It downloads a pinned Node and npm packages, so it runs nightly.
#[test]
#[ignore = "nightly"]
fn emitted_ts_type_checks_against_protobuf_es() {
    let out = tempfile::tempdir().unwrap();
    common::generate_sample(out.path());
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ts/check.sh");
    let status = std::process::Command::new("bash")
        .arg(&script)
        .arg(out.path())
        .status()
        .unwrap();
    assert!(status.success(), "tests/ts/check.sh failed");
}
