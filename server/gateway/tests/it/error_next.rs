#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 8 Task 15: a gateway error's next step is the same text as the
//! registry's `next` for its code, so a client sees one next step.

use std::time::Duration;

use h7_errors::{BUILTIN, Code, Registry};
use h7_gateway::error::GatewayError;
use h7_services_api::error_specs::SPECS;

#[test]
fn every_next_step_matches_the_registry() {
    let reg = Registry::from_parts(&[BUILTIN, SPECS]).unwrap();
    let s = || "x".to_owned();
    let all = [
        GatewayError::BadRequest(s()),
        GatewayError::UnknownRemote(s()),
        GatewayError::WrongDirection(s()),
        GatewayError::NoHandler(s()),
        GatewayError::NotGranted(s()),
        GatewayError::Busy {
            retry_after: Duration::from_millis(1),
        },
        GatewayError::TooManySubs(1),
        GatewayError::AlreadyAttached,
        GatewayError::NotAttached,
        GatewayError::PromptAnswered,
        GatewayError::PromptExpired,
        GatewayError::PromptUnknown(s()),
        GatewayError::ClientGone(s()),
        GatewayError::Grant(s()),
        GatewayError::Refused {
            code: "h7/gateway_refused",
            message: s(),
        },
        GatewayError::SessionFailed(s()),
        GatewayError::CallerGone(s()),
    ];
    assert_eq!(all.len(), GatewayError::CODES.len());
    for e in all {
        let spec = reg
            .get(Code::new(e.code()))
            .unwrap_or_else(|| panic!("{} is not registered", e.code()));
        assert_eq!(e.next_step(), spec.next, "{}", e.code());
    }
}
