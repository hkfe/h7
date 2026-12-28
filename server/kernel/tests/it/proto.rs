//! The ProtoWire field numbers are frozen: these bytes must never change.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::pb;
use prost::Message;

#[test]
fn kind_numbers_are_frozen() {
    let kinds = [
        (pb::Kind::Unspecified, 0),
        (pb::Kind::Call, 1),
        (pb::Kind::Reply, 2),
        (pb::Kind::Event, 3),
        (pb::Kind::StreamOpen, 4),
        (pb::Kind::StreamChunk, 5),
        (pb::Kind::StreamClose, 6),
        (pb::Kind::Ack, 7),
        (pb::Kind::Busy, 8),
        (pb::Kind::Cancel, 9),
    ];
    for (kind, number) in kinds {
        assert_eq!(kind as i32, number, "{kind:?}");
    }
}

fn envelope_without_grant() -> pb::Envelope {
    pb::Envelope {
        ver: 1,
        kind: pb::Kind::Call as i32,
        id: Bytes::from_static(&[0xaa]),
        from: "f".into(),
        to: "t".into(),
        grant: None,
        cause: Bytes::from_static(&[0xcc]),
        payload: Bytes::from_static(&[0xdd]),
    }
}

#[test]
fn envelope_field_numbers_are_frozen() {
    let bytes = vec![
        0x08, 0x01, // 1 ver
        0x10, 0x01, // 2 kind
        0x1a, 0x01, 0xaa, // 3 id
        0x22, 0x01, b'f', // 4 from
        0x2a, 0x01, b't', // 5 to
        0x42, 0x01, 0xcc, // 8 cause
        0x4a, 0x01, 0xdd, // 9 payload
    ];
    assert_eq!(envelope_without_grant().encode_to_vec(), bytes);
    assert_eq!(
        pb::Envelope::decode(&bytes[..]).unwrap(),
        envelope_without_grant()
    );
}

#[test]
fn grant_field_numbers_are_frozen() {
    let token = pb::Envelope::decode(&[0x32, 0x01, 0xee][..]).unwrap();
    assert_eq!(
        token.grant,
        Some(pb::envelope::Grant::GrantToken(Bytes::from_static(&[0xee])))
    );
    let reference = pb::Envelope::decode(&[0x38, 0x05][..]).unwrap();
    assert_eq!(reference.grant, Some(pb::envelope::Grant::GrantRef(5)));
    assert_eq!(token.encode_to_vec(), [0x32, 0x01, 0xee]);
    assert_eq!(reference.encode_to_vec(), [0x38, 0x05]);
}

#[test]
fn log_entry_field_numbers_are_frozen() {
    let entry = pb::LogEntry {
        seq: 1,
        prev_hash: Bytes::from_static(&[0x11]),
        time_ms: 2,
        cause: Bytes::from_static(&[0x33]),
        actor: "a".into(),
        kind: "k".into(),
        taint: 4,
        payload: Bytes::from_static(&[0x55]),
    };
    let bytes = vec![
        0x08, 0x01, // 1 seq
        0x12, 0x01, 0x11, // 2 prev_hash
        0x18, 0x02, // 3 time_ms
        0x22, 0x01, 0x33, // 4 cause
        0x2a, 0x01, b'a', // 5 actor
        0x32, 0x01, b'k', // 6 kind
        0x38, 0x04, // 7 taint
        0x42, 0x01, 0x55, // 8 payload
    ];
    assert_eq!(entry.encode_to_vec(), bytes);
    assert_eq!(pb::LogEntry::decode(&bytes[..]).unwrap(), entry);
}
