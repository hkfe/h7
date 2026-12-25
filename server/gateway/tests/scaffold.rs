#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::time::Duration;

use h7_gateway::{GatewayConfig, GatewayError};
use h7_kernel::Address;

#[test]
fn config_defaults() {
    let node: Address = "h7://you/laptop".parse().unwrap();
    let c = GatewayConfig::new(&node).unwrap();
    assert_eq!(c.address.to_string(), "h7://you/laptop/gateway/main");
    assert_eq!(c.mailbox, 1024);
    assert_eq!(c.control_queue, 256);
    assert_eq!(c.page, 256);
    assert_eq!(c.log_page, 256);
    assert_eq!(c.max_subs, 64);
    assert_eq!(c.summary_min, Duration::from_millis(100));
    assert_eq!(c.summary_default, Duration::from_millis(250));
    assert_eq!(c.busy_retry, Duration::from_millis(10));
    assert_eq!(c.link_retry_min, Duration::from_millis(5));
    assert_eq!(c.decided_cap, 4096);
    assert_eq!(c.held_cap, 256);
    assert_eq!(c.client_grant_ttl, Duration::from_secs(24 * 3600));
}

#[test]
fn every_error_has_a_unique_listed_code_and_a_next_step() {
    let all = [
        GatewayError::BadRequest("x".into()),
        GatewayError::UnknownRemote("a.b".into()),
        GatewayError::WrongDirection("a.b".into()),
        GatewayError::NoHandler("a.b".into()),
        GatewayError::NotGranted("prompt:answer".into()),
        GatewayError::Busy {
            retry_after: Duration::from_millis(7),
        },
        GatewayError::TooManySubs(64),
        GatewayError::AlreadyAttached,
        GatewayError::NotAttached,
        GatewayError::PromptAnswered,
        GatewayError::PromptExpired,
        GatewayError::PromptUnknown("h7://you/laptop/thread/1/prompt/1".into()),
        GatewayError::ClientGone("h7://you/laptop/client/tui-1".into()),
        GatewayError::Grant("bad".into()),
        GatewayError::Refused {
            code: "h7/unknown_cause",
            message: "no".into(),
        },
        GatewayError::SessionFailed("panic".into()),
    ];
    let codes: BTreeSet<&str> = all.iter().map(GatewayError::code).collect();
    assert_eq!(
        codes.len(),
        all.len(),
        "Refused carries the Warden's own code"
    );
    for e in &all {
        assert!(e.code().starts_with("h7/"));
        assert!(!e.next_step().is_empty());
    }
    let listed: BTreeSet<&str> = GatewayError::CODES.into_iter().collect();
    assert_eq!(
        listed.len(),
        GatewayError::CODES.len(),
        "CODES has duplicates"
    );
    assert_eq!(GatewayError::CODES[14], "h7/gateway_refused");
    for e in &all {
        if !matches!(e, GatewayError::Refused { .. }) {
            assert!(listed.contains(e.code()), "{}", e.code());
        }
    }
    assert_eq!(
        GatewayError::Busy {
            retry_after: Duration::from_millis(7)
        }
        .retry_after(),
        Some(Duration::from_millis(7))
    );
    assert_eq!(GatewayError::PromptAnswered.retry_after(), None);
    assert_ne!(
        GatewayError::Grant("bad".into()).next_step(),
        GatewayError::NotGranted("x".into()).next_step(),
        "a mint failure is not a missing permission"
    );
    assert_eq!(
        GatewayError::Refused {
            code: "h7/unknown_cause",
            message: "no".into()
        }
        .code(),
        "h7/unknown_cause"
    );
}
