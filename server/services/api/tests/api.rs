#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{error_specs, pb, registry, rt};
use prost::Message;

#[test]
fn the_shared_parts_exist_before_any_service() {
    assert!(registry::error("h7/busy").is_some());
    assert!(registry::error("h7/bad_argument").is_some());
    let reply = rt::reply(Err(rt::ServiceError::unknown_method("files", "nope")));
    assert_eq!(
        pb::common::Reply::decode(&reply.encode_to_vec()[..]).unwrap(),
        reply
    );
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("read".into())),
        args: Vec::new(),
    };
    assert_eq!(
        pb::common::Call::decode(&call.encode_to_vec()[..]).unwrap(),
        call
    );
    assert!(!pb::DESCRIPTORS.is_empty());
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
