//! LogEntry: protobuf conversion, the hash chain, property tests for log
//! hashing (spec section 18).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{
    Address, ChainError, ChainHead, DecodeError, Hash, HashError, LogEntry, MsgId, entry_hash,
    genesis_hash, pb, taint, verify_chain,
};
use proptest::prelude::*;

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(n)
}

fn thread() -> Address {
    "h7://you/laptop/thread/42".parse().unwrap()
}

fn entry(seq: u64, prev_hash: Hash) -> LogEntry {
    LogEntry {
        seq,
        prev_hash,
        time_ms: 1_735_084_800_000 + seq,
        cause: None,
        actor: thread(),
        kind: "user_message".into(),
        taint: taint::CLEAN,
        payload: Bytes::from_static(b"hi"),
    }
}

/// Three linked entries, as stored bytes.
fn chain() -> Vec<Vec<u8>> {
    let mut prev = genesis_hash(&thread());
    (1..=3)
        .map(|seq| {
            let bytes = entry(seq, prev).encode_to_vec();
            prev = entry_hash(&bytes);
            bytes
        })
        .collect()
}

#[test]
fn entry_hash_is_blake3_of_the_stored_bytes() {
    let bytes = entry(1, genesis_hash(&thread())).encode_to_vec();
    assert_eq!(entry_hash(&bytes), Hash::of(&bytes));
}

#[test]
fn genesis_is_bound_to_the_thread() {
    let g = genesis_hash(&thread());
    assert_eq!(
        g,
        Hash(blake3::derive_key(
            "h7 2026-12-25 log genesis v1",
            b"h7://you/laptop/thread/42"
        ))
    );
    assert_ne!(g, Hash::ZERO);
    assert_ne!(
        g,
        genesis_hash(&"h7://you/laptop/thread/43".parse().unwrap())
    );
    assert_eq!(ChainHead::genesis(&thread()), ChainHead { seq: 0, hash: g });
}

#[test]
fn taint_bits_are_frozen() {
    assert_eq!(taint::CLEAN, 0);
    assert_eq!(
        [
            taint::WEB,
            taint::OUTSIDE_WORKSPACE,
            taint::OTHER_AGENT,
            taint::PLUGIN
        ],
        [1, 2, 4, 8]
    );
}

#[test]
fn verify_chain_accepts_a_linked_log() {
    let stored = chain();
    let head = verify_chain(ChainHead::genesis(&thread()), &stored).unwrap();
    assert_eq!(
        head,
        ChainHead {
            seq: 3,
            hash: entry_hash(&stored[2])
        }
    );
    // Catch-up: "I have up to #1 with hash h".
    let after_one = ChainHead {
        seq: 1,
        hash: entry_hash(&stored[0]),
    };
    assert_eq!(verify_chain(after_one, &stored[1..]).unwrap(), head);
    assert_eq!(verify_chain(head, &Vec::<Vec<u8>>::new()).unwrap(), head);
}

#[test]
fn a_log_does_not_verify_as_another_thread() {
    let other: Address = "h7://you/laptop/thread/43".parse().unwrap();
    assert!(matches!(
        verify_chain(ChainHead::genesis(&other), &chain()),
        Err(ChainError::PrevHash { seq: 1 })
    ));
}

#[test]
fn verify_chain_detects_every_field_change() {
    let stored = chain();
    let two = LogEntry::decode(&stored[1]).unwrap();
    for changed in [
        LogEntry {
            seq: 9,
            ..two.clone()
        },
        LogEntry {
            prev_hash: Hash::of(b"x"),
            ..two.clone()
        },
        LogEntry {
            time_ms: two.time_ms + 1,
            ..two.clone()
        },
        LogEntry {
            cause: Some(MsgId::from_u128(1)),
            ..two.clone()
        },
        LogEntry {
            actor: thread().child("agent", "7").unwrap(),
            ..two.clone()
        },
        LogEntry {
            kind: "turn_end".into(),
            ..two.clone()
        },
        LogEntry {
            taint: taint::WEB,
            ..two.clone()
        },
        LogEntry {
            payload: Bytes::from_static(b"ho"),
            ..two.clone()
        },
    ] {
        let mut tampered = stored.clone();
        tampered[1] = changed.encode_to_vec();
        let err = verify_chain(ChainHead::genesis(&thread()), &tampered).unwrap_err();
        assert!(
            matches!(err, ChainError::Seq { .. } | ChainError::PrevHash { .. }),
            "{changed:?}: {err}"
        );
    }
}

#[test]
fn verify_chain_reports_bad_bytes() {
    let mut stored = chain();
    stored[1] = vec![0xff];
    assert!(matches!(
        verify_chain(ChainHead::genesis(&thread()), &stored),
        Err(ChainError::Decode { index: 1, .. })
    ));
}

#[test]
fn verify_chain_stops_at_the_last_seq() {
    let start = ChainHead {
        seq: u64::MAX - 1,
        hash: genesis_hash(&thread()),
    };
    // `entry` adds seq to time_ms, so build these at seq 1 and move them.
    let at_max = |prev_hash| LogEntry {
        seq: u64::MAX,
        ..entry(1, prev_hash)
    };
    let last = at_max(start.hash).encode_to_vec();
    let head = verify_chain(start, &[&last]).unwrap();
    assert_eq!(head.seq, u64::MAX);
    // A second entry at u64::MAX that links to the first must not verify:
    // seqs strictly increase, so nothing can follow u64::MAX.
    let again = at_max(entry_hash(&last)).encode_to_vec();
    assert!(matches!(
        verify_chain(start, &[&last, &again]),
        Err(ChainError::Seq {
            expected: u64::MAX,
            got: u64::MAX
        })
    ));
    assert!(matches!(
        verify_chain(head, &[&again]),
        Err(ChainError::Seq { .. })
    ));
}

#[test]
fn unknown_fields_keep_the_stored_hash() {
    // An entry from a later version that added field 15 (varint 1).
    let mut first = entry(1, genesis_hash(&thread())).encode_to_vec();
    first.extend_from_slice(&[0x78, 0x01]);
    let decoded = LogEntry::decode(&first).unwrap();
    assert_eq!(decoded, entry(1, genesis_hash(&thread())));
    assert_ne!(
        entry_hash(&first),
        entry_hash(&decoded.encode_to_vec()),
        "re-encoding drops field 15, so the chain must hash the stored bytes"
    );
    let second = entry(2, entry_hash(&first)).encode_to_vec();
    verify_chain(ChainHead::genesis(&thread()), &[first, second]).unwrap();
}

#[test]
fn rejects_bad_protobuf() {
    let mut p = pb::LogEntry::from(&entry(1, Hash::ZERO));
    p.prev_hash = Bytes::from_static(&[1, 2, 3]);
    assert!(matches!(LogEntry::try_from(p), Err(DecodeError::Hash(_))));
    let mut p = pb::LogEntry::from(&entry(1, Hash::ZERO));
    p.prev_hash = Bytes::new();
    assert!(matches!(
        LogEntry::try_from(p),
        Err(DecodeError::Hash(HashError::Length(0)))
    ));
    let mut p = pb::LogEntry::from(&entry(1, Hash::ZERO));
    p.actor = "x".into();
    assert!(matches!(
        LogEntry::try_from(p),
        Err(DecodeError::Address(_))
    ));
    let mut p = pb::LogEntry::from(&entry(1, Hash::ZERO));
    p.cause = Bytes::from_static(&[9]);
    assert!(matches!(LogEntry::try_from(p), Err(DecodeError::Id(_))));
}

fn any_entry() -> impl Strategy<Value = LogEntry> {
    (
        any::<u64>(),
        any::<[u8; 32]>(),
        any::<u64>(),
        prop::option::of(any::<u128>()),
        "[0-9]{1,6}",
        any::<String>(),
        any::<u32>(),
        prop::collection::vec(any::<u8>(), 0..64),
    )
        .prop_map(
            |(seq, prev, time_ms, cause, id, kind, taint, payload)| LogEntry {
                seq,
                prev_hash: Hash(prev),
                time_ms,
                cause: cause.map(MsgId::from_u128),
                actor: Address::new("you", "laptop")
                    .unwrap()
                    .child("thread", &id)
                    .unwrap(),
                kind,
                taint,
                payload: Bytes::from(payload),
            },
        )
}

proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(cases(32)))]

    #[test]
    fn protobuf_round_trips(e in any_entry()) {
        let bytes = e.encode_to_vec();
        let back = LogEntry::decode(&bytes).unwrap();
        prop_assert_eq!(back.encode_to_vec(), bytes, "this crate's encoding is stable");
        prop_assert_eq!(back, e);
    }

    #[test]
    fn json_round_trips(e in any_entry()) {
        let json = e.to_canonical_json();
        prop_assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok());
        prop_assert_eq!(LogEntry::from_canonical_json(&json).unwrap(), e);
    }

    #[test]
    fn chain_verifies_and_any_flip_breaks_it(
        entries in prop::collection::vec(any_entry(), 1..8),
        pick in any::<prop::sample::Index>(),
        bit in 0u8..8,
    ) {
        let mut prev = genesis_hash(&thread());
        let stored: Vec<Vec<u8>> = entries
            .into_iter()
            .zip(1u64..)
            .map(|(e, seq)| {
                let bytes = LogEntry { seq, prev_hash: prev, ..e }.encode_to_vec();
                prev = entry_hash(&bytes);
                bytes
            })
            .collect();
        let head = verify_chain(ChainHead::genesis(&thread()), &stored).unwrap();
        prop_assert_eq!(head, ChainHead { seq: stored.len() as u64, hash: prev });
        let mut tampered = stored.clone();
        let i = pick.index(tampered.len());
        let j = pick.index(tampered[i].len());
        tampered[i][j] ^= 1 << bit;
        if let Ok(other) = verify_chain(ChainHead::genesis(&thread()), &tampered) {
            prop_assert_ne!(other, head, "a flipped last entry changes the head");
        }
    }
}
