#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::{BackendManifest, codes};
use h7_errors::{Coded, H7Error, Registry};

#[test]
fn every_backend_code_is_registered_with_a_next_step() {
    let registry = Registry::builtin();
    for code in codes::ALL {
        let spec = registry
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in h7_errors::BUILTIN"));
        assert!(!spec.title.is_empty(), "{code}");
        assert!(!spec.next.is_empty(), "{code}");
    }
}

#[test]
fn typed_codes_match_the_text_codes() {
    let typed: Vec<&str> = codes::typed::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(typed, codes::ALL);
}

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
