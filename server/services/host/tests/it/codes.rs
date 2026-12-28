#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_errors::Registry;
use h7_services_host::codes;

#[test]
fn every_host_code_is_registered() {
    let reg = Registry::builtin();
    for code in codes::ALL {
        assert!(
            reg.by_text(code).is_some(),
            "{code} is not in h7_errors::BUILTIN"
        );
    }
}
