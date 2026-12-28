//! Golden canonical JSON: these strings are the wire-dump format.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{DecodeError, Envelope, Grant, Hash, HashError, Kind, LogEntry, MsgId, MsgIdError};

fn envelope() -> Envelope {
    Envelope {
        ver: 1,
        kind: Kind::Call,
        id: MsgId::from_u128((1 << 80) | 2),
        from: "h7://you/laptop/client/tui-1".parse().unwrap(),
        to: "h7://you/laptop/svc/files".parse().unwrap(),
        grant: Grant::Ref(3),
        cause: Some(MsgId::from_u128((1 << 80) | 1)),
        payload: Bytes::from_static(&[0xde, 0xad]),
    }
}

const ENVELOPE_JSON: &str = r#"{"ver":1,"kind":"call","id":"00000000000100000000000000000002","from":"h7://you/laptop/client/tui-1","to":"h7://you/laptop/svc/files","grant":{"ref":"3"},"cause":"00000000000100000000000000000001","payload_hex":"dead"}"#;

fn log_entry() -> LogEntry {
    LogEntry {
        seq: 1,
        prev_hash: Hash::ZERO,
        time_ms: 1_735_084_800_000,
        cause: None,
        actor: "h7://you/laptop/thread/42".parse().unwrap(),
        kind: "user_message".into(),
        taint: 0,
        payload: Bytes::from_static(b"hi"),
    }
}

fn log_entry_json() -> String {
    format!(
        r#"{{"seq":"1","prev_hash":"{}","time_ms":"1735084800000","cause":null,"actor":"h7://you/laptop/thread/42","kind":"user_message","taint":0,"payload_hex":"6869"}}"#,
        "0".repeat(64)
    )
}

#[test]
fn envelope_golden() {
    assert_eq!(envelope().to_canonical_json(), ENVELOPE_JSON);
    assert_eq!(
        Envelope::from_canonical_json(ENVELOPE_JSON).unwrap(),
        envelope()
    );
}

#[test]
fn envelope_grant_and_cause_forms() {
    let e = Envelope {
        grant: Grant::None,
        cause: None,
        payload: Bytes::new(),
        kind: Kind::StreamOpen,
        ..envelope()
    };
    let json = e.to_canonical_json();
    assert!(json.contains(r#""kind":"stream_open""#), "{json}");
    assert!(
        json.contains(r#""grant":null,"cause":null,"payload_hex":"""#),
        "{json}"
    );
    assert_eq!(Envelope::from_canonical_json(&json).unwrap(), e);
    let e = Envelope {
        grant: Grant::Token(Bytes::from_static(&[0x0b, 0x1c])),
        ..envelope()
    };
    let json = e.to_canonical_json();
    assert!(json.contains(r#""grant":{"token":"0b1c"}"#), "{json}");
    assert_eq!(Envelope::from_canonical_json(&json).unwrap(), e);
}

#[test]
fn u64_values_are_strings() {
    let e = Envelope {
        grant: Grant::Ref(u64::MAX),
        ..envelope()
    };
    let json = e.to_canonical_json();
    assert!(
        json.contains(r#""grant":{"ref":"18446744073709551615"}"#),
        "{json}"
    );
    assert_eq!(Envelope::from_canonical_json(&json).unwrap(), e);
    let entry = LogEntry {
        seq: u64::MAX,
        time_ms: u64::MAX,
        ..log_entry()
    };
    let json = entry.to_canonical_json();
    assert!(json.contains(r#""seq":"18446744073709551615""#), "{json}");
    assert_eq!(LogEntry::from_canonical_json(&json).unwrap(), entry);
}

#[test]
fn log_entry_golden() {
    assert_eq!(log_entry().to_canonical_json(), log_entry_json());
    assert_eq!(
        LogEntry::from_canonical_json(&log_entry_json()).unwrap(),
        log_entry()
    );
}

#[test]
fn strings_are_escaped() {
    let e = LogEntry {
        seq: 2,
        prev_hash: Hash::of(b"x"),
        time_ms: 0,
        cause: Some(MsgId::from_u128(6)),
        kind: "a\"b\\c\nd\u{1}e".into(),
        payload: Bytes::new(),
        ..log_entry()
    };
    let json = e.to_canonical_json();
    assert!(json.contains(r#""kind":"a\"b\\c\nd\u0001e""#), "{json}");
    assert_eq!(LogEntry::from_canonical_json(&json).unwrap(), e);
}

#[test]
fn rejects_bad_json() {
    let bad_kind = ENVELOPE_JSON.replace(r#""call""#, r#""shout""#);
    assert!(
        matches!(Envelope::from_canonical_json(&bad_kind), Err(DecodeError::KindName(k)) if k == "shout")
    );
    let bad_payload = ENVELOPE_JSON.replace(r#""dead""#, r#""DEAD""#);
    assert!(matches!(
        Envelope::from_canonical_json(&bad_payload),
        Err(DecodeError::Hex("payload_hex"))
    ));
    let bad_id = ENVELOPE_JSON.replace("00000000000100000000000000000002", "xyz");
    assert!(matches!(
        Envelope::from_canonical_json(&bad_id),
        Err(DecodeError::Id(_))
    ));
    for token in ["DEAD", "abc", "zz"] {
        let bad_token =
            ENVELOPE_JSON.replace(r#"{"ref":"3"}"#, &format!(r#"{{"token":"{token}"}}"#));
        assert!(
            matches!(
                Envelope::from_canonical_json(&bad_token),
                Err(DecodeError::Hex("grant.token"))
            ),
            "{bad_token}"
        );
    }
    // Decision 7: uppercase hex in an id or cause is an error.
    let upper_id = ENVELOPE_JSON.replace(
        "00000000000100000000000000000002",
        "0000000000010000000000000000000A",
    );
    assert!(matches!(
        Envelope::from_canonical_json(&upper_id),
        Err(DecodeError::Id(MsgIdError::Hex))
    ));
    let upper_cause = ENVELOPE_JSON.replace(
        "00000000000100000000000000000001",
        "0000000000010000000000000000000B",
    );
    assert!(matches!(
        Envelope::from_canonical_json(&upper_cause),
        Err(DecodeError::Id(MsgIdError::Hex))
    ));
    let bad_ref = ENVELOPE_JSON.replace(r#"{"ref":"3"}"#, r#"{"ref":"03"}"#);
    assert!(matches!(
        Envelope::from_canonical_json(&bad_ref),
        Err(DecodeError::Int("grant.ref"))
    ));
    // Strict shape: unknown key, missing keys, a numeric u64, the old key name.
    for bad in [
        ENVELOPE_JSON.replace(r#"{"ver":1"#, r#"{"extra":0,"ver":1"#),
        ENVELOPE_JSON.replace(r#""grant":{"ref":"3"},"#, ""),
        ENVELOPE_JSON.replace(r#""cause":"00000000000100000000000000000001","#, ""),
        ENVELOPE_JSON.replace(r#"{"ref":"3"}"#, r#"{"ref":3}"#),
        ENVELOPE_JSON.replace("payload_hex", "payload"),
    ] {
        assert!(
            matches!(
                Envelope::from_canonical_json(&bad),
                Err(DecodeError::Json(_))
            ),
            "{bad}"
        );
    }
    assert!(matches!(
        LogEntry::from_canonical_json("{}"),
        Err(DecodeError::Json(_))
    ));
    let numeric_seq = log_entry_json().replace(r#""seq":"1""#, r#""seq":1"#);
    assert!(matches!(
        LogEntry::from_canonical_json(&numeric_seq),
        Err(DecodeError::Json(_))
    ));
    for time_ms in ["01", "-1", "", "18446744073709551616"] {
        let bad = log_entry_json().replace(
            r#""time_ms":"1735084800000""#,
            &format!(r#""time_ms":"{time_ms}""#),
        );
        assert!(
            matches!(
                LogEntry::from_canonical_json(&bad),
                Err(DecodeError::Int("time_ms"))
            ),
            "{bad}"
        );
    }
    let upper_prev = log_entry_json().replace(&"0".repeat(64), &format!("A{}", "0".repeat(63)));
    assert!(matches!(
        LogEntry::from_canonical_json(&upper_prev),
        Err(DecodeError::Hash(HashError::Hex))
    ));
    let upper_cause = log_entry_json().replace(
        r#""cause":null"#,
        r#""cause":"0000000000010000000000000000000A""#,
    );
    assert!(matches!(
        LogEntry::from_canonical_json(&upper_cause),
        Err(DecodeError::Id(MsgIdError::Hex))
    ));
    for seq in ["01", "+1", "", "1e3"] {
        let bad = log_entry_json().replace(r#""seq":"1""#, &format!(r#""seq":"{seq}""#));
        assert!(
            matches!(
                LogEntry::from_canonical_json(&bad),
                Err(DecodeError::Int("seq"))
            ),
            "{bad}"
        );
    }
}
