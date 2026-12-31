//! Envelope: constructors, protobuf conversion, property round trips.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{Address, DecodeError, Envelope, Grant, Kind, MsgId, PROTOWIRE_VERSION, pb};
use proptest::prelude::*;

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(n)
}

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

#[test]
fn new_fills_defaults() {
    let e = Envelope::new(
        Kind::Call,
        a("h7://you/laptop/client/tui-1"),
        a("h7://you/laptop/svc/files"),
        Bytes::from_static(b"x"),
    );
    assert_eq!(e.ver, PROTOWIRE_VERSION);
    assert_eq!(e.ver, 1);
    assert!(!e.id.is_nil());
    let other = Envelope::new(Kind::Call, e.from.clone(), e.to.clone(), Bytes::new());
    assert_ne!(other.id, e.id, "each new envelope gets a fresh id");
    assert_eq!(e.grant, Grant::None);
    assert_eq!(e.cause, None);
    let cause = MsgId::generate();
    let e = e.caused_by(cause).with_grant(Grant::Ref(3));
    assert_eq!(e.cause, Some(cause));
    assert_eq!(e.grant, Grant::Ref(3));
}

/// One id follows a request: a call it led to passes it on, and an answer
/// is its own (its cause names the call it answers).
#[test]
fn a_trace_is_the_request_a_call_came_from() {
    let client = a("h7://you/laptop/client/tui-1");
    let commands = a("h7://you/laptop/svc/commands");
    let first = Envelope::new(Kind::Call, client.clone(), commands.clone(), ());
    assert_eq!(first.trace(), first.id, "a request starts its own trace");
    let on = Envelope::new(
        Kind::Call,
        commands.clone(),
        a("h7://you/laptop/thread/3"),
        (),
    )
    .caused_by(first.trace());
    assert_eq!(on.trace(), first.id);
    let open =
        Envelope::new(Kind::StreamOpen, commands.clone(), client.clone(), ()).caused_by(on.trace());
    assert_eq!(open.trace(), first.id);
    let reply = Envelope::new(Kind::Reply, commands, client, ()).caused_by(first.id);
    assert_eq!(reply.trace(), reply.id);
}

#[test]
fn map_payload_keeps_header() {
    let e = Envelope::new(
        Kind::Event,
        a("h7://you/laptop/thread/1"),
        a("h7://you/laptop/svc/files"),
        7u32,
    );
    let id = e.id;
    let mapped = e.map_payload(|n| Bytes::from(n.to_string()));
    assert_eq!(mapped.id, id);
    assert_eq!(mapped.payload, Bytes::from_static(b"7"));
}

#[test]
fn kind_names() {
    let names = [
        "call",
        "reply",
        "event",
        "stream_open",
        "stream_chunk",
        "stream_close",
        "ack",
        "busy",
        "cancel",
    ];
    for (kind, name) in Kind::ALL.into_iter().zip(names) {
        assert_eq!(kind.as_str(), name);
        assert_eq!(Kind::from_name(name), Some(kind));
        assert_eq!(Kind::try_from(pb::Kind::from(kind)).unwrap(), kind);
    }
    assert_eq!(Kind::from_name("nope"), None);
}

#[test]
fn rejects_bad_protobuf() {
    let good = Envelope::new(
        Kind::Ack,
        a("h7://you/laptop"),
        a("h7://you/desktop"),
        Bytes::new(),
    );
    let mut p = pb::Envelope::from(&good);
    p.kind = 0;
    assert!(matches!(Envelope::try_from(p), Err(DecodeError::Kind(0))));
    let mut p = pb::Envelope::from(&good);
    p.kind = 99;
    assert!(matches!(Envelope::try_from(p), Err(DecodeError::Kind(99))));
    let mut p = pb::Envelope::from(&good);
    p.id = Bytes::from_static(&[1, 2]);
    assert!(matches!(Envelope::try_from(p), Err(DecodeError::Id(_))));
    let mut p = pb::Envelope::from(&good);
    p.from = "nope".into();
    assert!(matches!(
        Envelope::try_from(p),
        Err(DecodeError::Address(_))
    ));
    let mut p = pb::Envelope::from(&good);
    p.cause = Bytes::from_static(&[1]);
    assert!(matches!(Envelope::try_from(p), Err(DecodeError::Id(_))));
    assert!(matches!(
        Envelope::decode(&[0xff]),
        Err(DecodeError::Protobuf(_))
    ));
}

fn address() -> impl Strategy<Value = Address> {
    (
        "[a-z0-9]{1,8}",
        "[a-z0-9]{1,8}",
        prop::collection::vec("[0-9]{1,6}", 0..3),
    )
        .prop_map(|(o, n, ids)| {
            ids.iter().fold(Address::new(&o, &n).unwrap(), |x, id| {
                x.child("thread", id).unwrap()
            })
        })
}

fn grant() -> impl Strategy<Value = Grant> {
    prop_oneof![
        Just(Grant::None),
        prop::collection::vec(any::<u8>(), 0..32).prop_map(|t| Grant::Token(Bytes::from(t))),
        any::<u64>().prop_map(Grant::Ref),
    ]
}

fn envelope() -> impl Strategy<Value = Envelope> {
    (
        any::<u32>(),
        0..Kind::ALL.len(),
        any::<u128>(),
        address(),
        address(),
        grant(),
        prop::option::of(any::<u128>()),
        prop::collection::vec(any::<u8>(), 0..64),
    )
        .prop_map(|(ver, k, id, from, to, grant, cause, payload)| Envelope {
            ver,
            kind: Kind::ALL[k],
            id: MsgId::from_u128(id),
            from,
            to,
            grant,
            cause: cause.map(MsgId::from_u128),
            payload: Bytes::from(payload),
        })
}

proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(cases(32)))]

    #[test]
    fn protobuf_round_trips(e in envelope()) {
        prop_assert_eq!(Envelope::decode(&e.encode_to_vec()).unwrap(), e);
    }

    #[test]
    fn json_round_trips(e in envelope()) {
        let json = e.to_canonical_json();
        prop_assert_eq!(Envelope::from_canonical_json(&json).unwrap(), e.clone());
        prop_assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
    }
}

#[test]
fn debug_never_prints_grant_tokens() {
    let secret = b"SECRET-BISCUIT-TOKEN";
    let grant = Grant::Token(Bytes::from_static(secret));
    let debug = format!("{grant:?}");
    let short = &h7_kernel::Hash::of(secret).to_string()[..8];
    assert_eq!(debug, format!("Token(20 bytes, blake3 {short})"));
    let mut e = Envelope::new(
        Kind::Call,
        a("h7://you/laptop/client/tui-1"),
        a("h7://you/laptop/svc/files"),
        Bytes::new(),
    );
    e.grant = grant;
    let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    for text in [debug, format!("{e:?}"), format!("{e:#?}")] {
        assert!(!text.contains("SECRET"), "{text}");
        assert!(!text.contains(&hex), "{text}");
        assert!(!text.contains("83, 69, 67"), "{text}");
    }
    assert_eq!(format!("{:?}", Grant::Ref(7)), "Ref(7)");
    assert_eq!(format!("{:?}", Grant::None), "None");
}
