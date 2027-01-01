#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::json::{Json, JsonError};
use h7_services_gen_sample::pb;
use prost::Message;

fn json() -> Json {
    Json::new(pb::DESCRIPTORS).unwrap()
}

#[test]
fn items_follow_the_canonical_rules() {
    let item = pb::sample::Item {
        id: "a".into(),
        flag: true,
        small: -3,
        big: -4,
        count: 5,
        total: u64::MAX,
        ratio: 0.5,
        data: vec![0xde, 0xad],
        owner: "h7://you/laptop/thread/1".into(),
        at: 1_735_084_800_000,
        phase: pb::sample::Phase::Running as i32,
        tags: vec!["x".into()],
        labels: [
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ]
        .into(),
        ..Default::default()
    };
    assert_eq!(
        json()
            .message("h7.svc.sample.Item", &item.encode_to_vec())
            .unwrap(),
        r#"{"id":"a","flag":true,"small":-3,"big":"-4","count":5,"total":"18446744073709551615","ratio":0.5,"data":"dead","owner":"h7://you/laptop/thread/1","at":"1735084800000","phase":"running","note":null,"tags":["x"],"labels":{"a":"1","b":"2"},"blob":null,"children":[]}"#
    );
}

#[test]
fn framing_messages_render_their_oneof() {
    let args = pb::sample::GetRequest { id: "a".into() }.encode_to_vec();
    let call = pb::common::Call {
        target: Some(pb::common::call::Target::Method("get".into())),
        args,
    };
    assert_eq!(
        json()
            .message("h7.svc.common.Call", &call.encode_to_vec())
            .unwrap(),
        r#"{"method":"get","args":"0a0161","remote":null}"#
    );
}

#[test]
fn unknown_names_and_bad_bytes_are_errors() {
    assert!(matches!(
        json().message("h7.svc.sample.Nope", &[]),
        Err(JsonError::UnknownMessage(_))
    ));
    assert!(matches!(
        json().message("h7.svc.sample.Item", &[0xff, 0xff]),
        Err(JsonError::Decode { .. })
    ));
    let real = Json::services().unwrap();
    assert_eq!(
        real.message("h7.svc.common.ServiceError", &[]).unwrap(),
        r#"{"code":"","message":"","next":"","cause":"","details":"","problem":null}"#
    );
}

#[test]
fn errors_carry_codec_codes() {
    use h7_errors::{Coded, H7Error, codes};
    let bad = json()
        .message("h7.svc.sample.Item", &[0xff, 0xff])
        .unwrap_err();
    assert_eq!(bad.code(), codes::CODEC_BAD_PAYLOAD);
    assert_eq!(H7Error::from(bad).code().as_str(), "h7/codec_bad_payload");
    let unknown = json().message("h7.svc.sample.Nope", &[]).unwrap_err();
    assert_eq!(unknown.code(), codes::CODEC_UNKNOWN_MESSAGE);
    let Err(descriptors) = Json::new(&[0xff]) else {
        panic!("a bad descriptor set decoded");
    };
    assert_eq!(descriptors.code(), codes::CODEC_DESCRIPTORS);
}

#[test]
fn a_secret_field_prints_hidden_at_any_depth() {
    let child = pb::sample::Item {
        id: "inner".into(),
        ..Default::default()
    };
    let item = pb::sample::Item {
        id: "outer".into(),
        children: vec![child],
        ..Default::default()
    };
    let secret = |m: &str, f: &str| m == "h7.svc.sample.Item" && f == "id";
    let text = json()
        .redacted("h7.svc.sample.Item", &item.encode_to_vec(), &secret)
        .unwrap();
    assert!(!text.contains("outer") && !text.contains("inner"), "{text}");
    assert_eq!(text.matches(r#""id":"[secret]""#).count(), 2, "{text}");
    let unset = json().redacted("h7.svc.sample.Item", &[], &secret).unwrap();
    assert!(
        unset.starts_with(r#"{"id":"","#),
        "an unset field shows unset: {unset}"
    );
}

/// A state-tree property reads through the `<Type>Node` message that
/// declares it: a list of messages by their type, an enum by its names.
#[test]
fn a_node_property_names_its_message_and_enum_values() {
    let real = Json::services().unwrap();
    assert_eq!(
        real.prop_message("Mount", 7).as_deref(),
        Some("h7.svc.plugins.UiNode")
    );
    assert_eq!(real.prop_message("Mount", 3), None, "title is a string");
    assert_eq!(real.prop_enum("Mount", 1, 2).as_deref(), Some("sidebar"));
    assert_eq!(real.prop_enum("Mount", 1, 99), None);
    assert_eq!(real.prop_message("NoSuchType", 1), None);
}
