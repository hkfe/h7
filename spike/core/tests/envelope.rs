use prost::Message;
use spike_core::pb;

#[test]
fn envelope_round_trips_and_skips_unknown() {
    let e = pb::Envelope {
        ver: 1,
        kind: pb::Kind::Call as i32,
        id: vec![7; 16],
        from: "h7://a/b/client/1".into(),
        to: "h7://a/b/thread/1".into(),
        grant: vec![],
        cause: vec![],
        payload: b"hi".to_vec(),
    };
    let mut buf = e.encode_to_vec();
    buf.extend_from_slice(&[0x98, 0x06, 0x01]); // unknown field 99, varint 1
    let d = pb::Envelope::decode(&buf[..]).unwrap();
    assert_eq!(d.payload, b"hi");
    assert_eq!(d.to, e.to);
}

#[test]
fn log_entry_round_trips() {
    let e = pb::LogEntry {
        seq: 3,
        prev_hash: vec![1; 32],
        time_ms: 1_700_000_000_000,
        cause: vec![9; 16],
        actor: "h7://a/b/thread/1".into(),
        kind: "user_message".into(),
        taint: 1,
        payload: b"hello".to_vec(),
    };
    assert_eq!(pb::LogEntry::decode(&e.encode_to_vec()[..]).unwrap(), e);
}

#[test]
fn entry_hash_chains() {
    let first = pb::LogEntry {
        seq: 1,
        prev_hash: vec![0; 32],
        kind: "user_message".into(),
        ..Default::default()
    };
    let h = spike_core::entry_hash(&first);
    assert_eq!(h, spike_core::entry_hash(&first.clone()), "deterministic");
    let mut changed = first.clone();
    changed.payload = b"x".to_vec();
    assert_ne!(h, spike_core::entry_hash(&changed));
}
