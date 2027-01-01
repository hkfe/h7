#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The error codes envelope on the wire (error codes spec 9.2): every failed
//! call carries `problem`, the old fields stay filled, and a renamed code
//! keeps its old name in `code` while `problem.code` has the new one.

use h7_errors::{Class, FROM_SERVER, Fixer, H7Error, Problem, Retry, codes};
use h7_services_api::errors::NotifyError;
use h7_services_api::pb::{common, gateway, problems};
use h7_services_api::problem::{self, from_wire, h7_error, service_error};
use h7_services_api::rt;
use prost::Message;

#[test]
fn an_h7_error_with_fields_crosses_the_wire_and_back() {
    let e = H7Error::new(codes::PLUGIN_FLOOD, "git asks for too much")
        .with_next("update the plugin")
        .with_cause("200 calls waiting")
        .with_field("plugin", "git");
    let wire: common::ServiceError = service_error(&e).into();
    let bytes = wire.encode_to_vec();
    let wire = common::ServiceError::decode(bytes.as_slice()).unwrap();
    // The old fields stay filled.
    assert_eq!(wire.code, "h7/plugin_flood");
    assert_eq!(wire.message, "git asks for too much");
    assert_eq!(wire.next, "update the plugin");
    assert_eq!(wire.cause, "200 calls waiting");
    let p = wire
        .problem
        .clone()
        .expect("every failed call has a problem");
    assert_eq!(p.code, "h7/plugin_flood");
    assert_eq!(p.class, problems::ErrorClass::Plugin as i32);
    assert_eq!(p.fixer, problems::Fixer::Author as i32);
    assert_eq!(p.from, "server");
    assert_eq!(
        p.fix.as_deref(),
        Some("look for a loop that calls without waiting; /plugin log git shows it")
    );
    assert_eq!(p.cause.as_deref(), Some("200 calls waiting"));
    // And back.
    let back = h7_error(from_wire(wire));
    assert_eq!(back.code(), codes::PLUGIN_FLOOD);
    assert_eq!(back.message(), "git asks for too much");
    assert_eq!(back.next_step(), Some("update the plugin"));
    assert_eq!(back.cause_text().as_deref(), Some("200 calls waiting"));
}

#[test]
fn a_typed_service_error_brings_its_fields() {
    let typed = NotifyError::NotifyBadUrgency {
        urgency: "loud".into(),
    };
    let e: rt::ServiceError = typed.clone().into();
    assert_eq!(e.fields, [("urgency".to_string(), "loud".to_string())]);
    let as_h7: H7Error = typed.into();
    assert_eq!(as_h7.code(), codes::NOTIFY_BAD_URGENCY);
    assert_eq!(
        as_h7.fields().to_vec(),
        vec![("urgency".to_string(), "loud".to_string())]
    );
    let wire: common::ServiceError = e.into();
    let p = wire.problem.unwrap();
    assert_eq!(p.message, "loud is not an urgency");
    assert_eq!(p.fix.as_deref(), Some("use low, normal or critical"));
    assert_eq!(p.class, problems::ErrorClass::Input as i32);
}

#[test]
fn a_renamed_code_keeps_its_old_name_in_the_old_field() {
    let new = h7_errors::renamed("h7/conflict").unwrap().new;
    let wire: common::ServiceError = rt::ServiceError::new(new.as_str(), "it changed", "").into();
    assert_eq!(wire.code, "h7/conflict");
    assert_eq!(wire.problem.as_ref().unwrap().code, new.as_str());
    // A new peer reads the new name from the envelope.
    assert_eq!(from_wire(wire).code, new.as_str());
    // An older peer sends only the old name; it is read as the new code.
    let old = common::ServiceError {
        code: "h7/conflict".into(),
        message: "it changed".into(),
        ..Default::default()
    };
    assert_eq!(from_wire(old).code, new.as_str());
}

#[test]
fn a_busy_wait_is_also_the_retry_time() {
    let mut e = rt::ServiceError::new(codes::BUSY.as_str(), "busy", "wait");
    e.details = gateway::Busy {
        retry_after_ms: 1500,
    }
    .encode_to_vec();
    let wire: common::ServiceError = e.into();
    assert_eq!(wire.problem.unwrap().retry_after_ms, Some(1500));
}

#[test]
fn a_problem_round_trips_through_the_wire_type() {
    let x = Problem::new(codes::WIRE_BUSY.as_str(), "busy", "", &[], FROM_SERVER)
        .with_cause("a queue is full")
        .with_retry_after(20);
    let wire: problems::Problem = x.clone().into();
    let back: Problem = problems::Problem::decode(wire.encode_to_vec().as_slice())
        .unwrap()
        .into();
    assert_eq!(back, x);
    // A value this build does not know is a bug shown by its title.
    let odd = problems::Problem {
        code: "h7/x".into(),
        class: 999,
        fixer: 0,
        retry: 0,
        ..Default::default()
    };
    let read: Problem = odd.into();
    assert_eq!(
        (read.class, read.fixer, read.retry),
        (Class::H7, Fixer::H7, Retry::No)
    );
    assert_eq!(
        problem::wire_problem("h7/wire_busy", "busy", "", "client").from,
        "client"
    );
}
