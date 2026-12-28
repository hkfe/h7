#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{error_specs, registry};

#[test]
fn the_shared_errors_exist_before_any_service() {
    for code in ["h7/busy", "h7/bad_argument"] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}

#[test]
fn every_error_is_in_the_h7_errors_registry() {
    let reg = h7_errors::Registry::from_parts(&[h7_errors::BUILTIN, error_specs::SPECS]).unwrap();
    for e in registry::ERRORS {
        assert!(
            reg.by_text(e.code).is_some(),
            "{} is not in h7_errors",
            e.code
        );
    }
}
