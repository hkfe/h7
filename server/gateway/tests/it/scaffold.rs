#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Registry membership and next-step text are checked in `error_next.rs`.

use std::collections::BTreeSet;
use std::time::Duration;

use h7_gateway::{GatewayConfig, GatewayError};
use h7_kernel::Address;

fn all_errors() -> Vec<GatewayError> {
    vec![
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
        GatewayError::CallerGone("h7://you/laptop/client/tui-1".into()),
    ]
}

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
fn every_error_has_its_own_listed_code() {
    let all = all_errors();
    let codes: BTreeSet<&str> = all.iter().map(GatewayError::code).collect();
    assert_eq!(codes.len(), all.len(), "codes are unique");
    let listed: BTreeSet<&str> = GatewayError::CODES.into_iter().collect();
    assert_eq!(
        listed.len(),
        GatewayError::CODES.len(),
        "CODES has duplicates"
    );
    for e in all
        .iter()
        .filter(|e| !matches!(e, GatewayError::Refused { .. }))
    {
        assert!(listed.contains(e.code()), "{} is not in CODES", e.code());
    }
}

#[test]
fn only_busy_carries_a_retry_after() {
    for e in all_errors() {
        let want = match e {
            GatewayError::Busy { .. } => Some(Duration::from_millis(7)),
            _ => None,
        };
        assert_eq!(e.retry_after(), want, "{e:?}");
    }
}

#[test]
fn refused_carries_the_wardens_code() {
    let refused = GatewayError::Refused {
        code: "h7/unknown_cause",
        message: "no".into(),
    };
    assert_eq!(refused.code(), "h7/unknown_cause");
}
