#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::time::Duration;

use h7_gateway::{GatewayConfig, GatewayError};
use h7_kernel::Address;

#[test]
fn the_gateway_address_is_under_its_node() {
    for (from, gateway) in [
        ("h7://you/laptop", "h7://you/laptop/gateway/main"),
        ("h7://you/laptop/thread/1", "h7://you/laptop/gateway/main"),
        (
            "h7://you/laptop/thread/1/prompt/1",
            "h7://you/laptop/gateway/main",
        ),
        ("h7://me/desk/client/tui-1", "h7://me/desk/gateway/main"),
    ] {
        let at: Address = from.parse().unwrap();
        let c = GatewayConfig::new(&at).unwrap();
        assert_eq!(c.address.to_string(), gateway, "from {from}");
    }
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
    assert_eq!(codes.len(), all.len(), "codes are unique");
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
    for e in &all {
        if !matches!(e, GatewayError::Refused { .. }) {
            assert!(listed.contains(e.code()), "{}", e.code());
        }
    }
    assert_ne!(
        GatewayError::Grant("bad".into()).next_step(),
        GatewayError::NotGranted("x".into()).next_step(),
        "a mint failure is not a missing permission"
    );
}

#[test]
fn only_busy_carries_a_retry_after() {
    let busy = GatewayError::Busy {
        retry_after: Duration::from_millis(7),
    };
    assert_eq!(busy.retry_after(), Some(Duration::from_millis(7)));
    for e in [
        GatewayError::PromptAnswered,
        GatewayError::TooManySubs(64),
        GatewayError::NotGranted("x".into()),
    ] {
        assert_eq!(e.retry_after(), None, "{e:?}");
    }
}

#[test]
fn refused_carries_the_wardens_code() {
    let refused = GatewayError::Refused {
        code: "h7/unknown_cause",
        message: "no".into(),
    };
    assert_eq!(refused.code(), "h7/unknown_cause");
    assert_eq!(
        GatewayError::CODES[14],
        "h7/gateway_refused",
        "the fallback"
    );
}
