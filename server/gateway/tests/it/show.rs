#![allow(clippy::unwrap_used, clippy::expect_used)]

//! What a window gets when a call fails (error codes spec 6.4, 6.6 and
//! 9.4): the caller is a client, so a `caller_fault` code is H7's to fix,
//! and `show` holds the raise site's text back from the envelope and the
//! old fields alike.

use h7_gateway::codec::{caller_of, failure_of, service_reply, service_reply_for, window_error};
use h7_services_api::pb::{common as c, problems as p};
use h7_services_api::problem::Caller;
use h7_services_api::rt;

/// The error of a reply.
fn error_of(reply: c::Reply) -> c::ServiceError {
    match reply.result {
        Some(c::reply::Result::Error(e)) => e,
        other => panic!("not an error: {other:?}"),
    }
}

/// A bad argument from a TUI call is H7's to fix: a client is H7's.
#[test]
fn a_bad_argument_from_a_client_is_h7s_to_fix() {
    let e = rt::ServiceError::new(
        h7_errors::codes::BAD_ARGUMENT.as_str(),
        "folder is a number",
        "",
    );
    let wire = error_of(service_reply(Err(e)));
    let problem = wire.problem.expect("a failed call has a problem");
    assert_eq!(problem.fixer, p::Fixer::H7 as i32);
    assert_eq!(wire.message, "folder is a number");
}

/// A `/command` the person typed is theirs to fix when it is wrong: a
/// failed `commands.run` answers with `fixer = "person"`.
#[test]
fn a_typed_commands_bad_argument_is_the_persons_to_fix() {
    assert_eq!(caller_of("commands", "run"), Caller::Person);
    assert_eq!(caller_of("commands", "list"), Caller::Client);
    assert_eq!(caller_of("git", "status"), Caller::Client);
    for code in [
        h7_errors::codes::BAD_ARGUMENT,
        h7_errors::codes::TOOL_NOT_GRANTED,
    ] {
        let e = rt::ServiceError::new(code.as_str(), "/model: no such model", "");
        let wire = error_of(service_reply_for(Err(e), caller_of("commands", "run")));
        let problem = wire.problem.expect("a failed call has a problem");
        assert_eq!(problem.fixer, p::Fixer::Person as i32, "{code:?}");
    }
}

/// A code without `caller_fault` keeps its fixer for a client too.
#[test]
fn consent_needed_stays_the_persons() {
    let e = rt::ServiceError::new(
        h7_errors::codes::CONSENT_NEEDED.as_str(),
        "git needs your permission",
        "",
    );
    let problem = window_error(e).problem.unwrap();
    assert_eq!(problem.fixer, p::Fixer::Person as i32);
}

/// A `show = "title"` code: its raise-site text reaches no window, in the
/// envelope or in any old field.
#[test]
fn a_title_codes_text_never_reaches_a_window() {
    let raw = "the map at 0x7f00 is empty";
    let title = h7_errors::global()
        .get(h7_errors::codes::INTERNAL)
        .unwrap()
        .title;
    let e = rt::ServiceError::new(h7_errors::codes::INTERNAL.as_str(), raw, "")
        .with_cause("inner detail");
    let wire = window_error(e.clone());
    let problem = wire.problem.clone().unwrap();
    assert_eq!(problem.message, title);
    assert_eq!(wire.message, title);
    assert_eq!(problem.cause, None);
    assert_eq!(wire.cause, "");
    let all = format!("{wire:?}");
    assert!(!all.contains(raw), "{all}");
    assert!(!all.contains("inner detail"), "{all}");
    // The in-stream refusal and the stream close send no more.
    let f = failure_of(e.clone());
    assert_eq!(f.message, title);
    assert!(!format!("{f:?}").contains(raw));
    // The text is kept for server.log.
    let kept = h7_services_api::problem::withheld(&e).unwrap();
    assert!(kept.contains(raw), "{kept}");
}

/// A `show = "log"` code a call fails with answers with its title.
#[test]
fn a_log_code_answers_a_call_with_its_title() {
    let e = rt::ServiceError::new(
        h7_errors::codes::GATEWAY_CLIENT_GONE.as_str(),
        "client/tui-9 left at 12:00",
        "",
    );
    let wire = error_of(service_reply(Err(e)));
    let title = h7_errors::global()
        .get(h7_errors::codes::GATEWAY_CLIENT_GONE)
        .unwrap()
        .title;
    assert_eq!(wire.message, title);
    assert!(!format!("{wire:?}").contains("12:00"));
}

/// A code shown in full is sent as raised.
#[test]
fn a_message_code_is_sent_as_raised() {
    let e = rt::ServiceError::new(h7_errors::codes::WIRE_BUSY.as_str(), "the link is busy", "");
    let wire = window_error(e);
    assert_eq!(wire.message, "the link is busy");
    assert_eq!(wire.problem.unwrap().message, "the link is busy");
}
