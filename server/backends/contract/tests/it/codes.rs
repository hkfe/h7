#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::{BackendManifest, codes};
use h7_errors::{Coded, H7Error, Registry};

#[test]
fn a_manifest_error_is_coded() {
    let e = BackendManifest::parse("not toml [").unwrap_err();
    assert_eq!(Coded::code(&e), codes::typed::MANIFEST);
    assert_eq!(Coded::code(&e).as_str(), codes::MANIFEST);
    let next = Registry::builtin()
        .get(codes::typed::MANIFEST)
        .unwrap()
        .next;
    assert_eq!(Coded::next_step(&e).as_deref(), Some(next));
}

#[test]
fn a_manifest_error_becomes_an_h7_error_with_its_cause() {
    let e = BackendManifest::parse("not toml [").unwrap_err();
    let h: H7Error = e.into();
    assert_eq!(h.code(), codes::typed::MANIFEST);
    // The cause text is on the cause line only, not in the message.
    assert_eq!(h.message(), "backend.toml is not valid");
    assert!(h.cause_text().is_some());
    assert!(h.next_step().is_some());
}
