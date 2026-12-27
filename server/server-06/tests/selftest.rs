#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server_06::selftest::{endpoint, home_of, ok_line, self_test};

#[test]
fn the_self_test_serves_its_own_home_and_says_ok() {
    let dir = tempfile::tempdir().unwrap();
    let said = self_test(dir.path()).unwrap();
    assert_eq!(said, ok_line());
    assert_eq!(
        said,
        format!("h7-server {}: self-test ok", env!("CARGO_PKG_VERSION"))
    );
    assert!(home_of(dir.path()).join("logs").is_dir());
    // It stopped and freed the home: a second run in the same folder passes.
    assert_eq!(self_test(dir.path()).unwrap(), ok_line());
}

#[test]
fn the_self_test_pipe_is_its_own_never_the_default_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(dir.path());
    assert!(ep.starts_with("pipe:"), "{ep}");
    assert!(ep.contains("h7st-"), "{ep}");
    if !cfg!(windows) {
        assert!(
            ep.starts_with(&format!("pipe:{}", dir.path().display())),
            "{ep}"
        );
    }
    let defaults = h7_server_06::serve::default_endpoints(&home_of(dir.path()));
    assert!(!defaults.contains(&ep));
}
