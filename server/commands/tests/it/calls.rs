#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use h7_commands::calls::{CONSENT_TIMEOUT, timeout_for};

/// `/plugin install` and `/plugin update` ask the person first (an install
/// prompt open for up to 10 minutes): their calls wait that long, every
/// other call the commands' own timeout.
#[test]
fn calls_that_ask_the_person_wait_for_the_prompt() {
    let default = Duration::from_secs(30);
    let rows = [
        ("plugins", "install", CONSENT_TIMEOUT),
        ("plugins", "update", CONSENT_TIMEOUT),
        ("plugins", "list", default),
        ("plugins", "remove", default),
        ("commands", "log", default),
    ];
    for (service, method, want) in rows {
        assert_eq!(
            timeout_for(service, method, default),
            want,
            "{service}.{method}"
        );
    }
    // A longer default is kept.
    let long = CONSENT_TIMEOUT * 2;
    assert_eq!(timeout_for("plugins", "install", long), long);
}
