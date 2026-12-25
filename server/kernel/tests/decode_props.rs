//! Property tests over hostile input: every decoder and parser in the
//! kernel returns an error rather than panicking on arbitrary bytes or
//! text, every text form it accepts is already canonical (parse then
//! `Display` gives the input back, so one value has one spelling as a
//! store key or dedupe key), and the pattern glob agrees with a naive
//! recursive matcher. The quality nightly runs these with many more cases
//! (`*_props` binaries), which makes this file the kernel's fuzz harness.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use bytes::Bytes;
use h7_kernel::{
    AddrPattern, Address, ChainHead, Envelope, Grant, Hash, Kind, LogEntry, MsgId, WorkspaceRef,
    verify_chain,
};
use proptest::prelude::*;

/// Text close to the kernel's grammars: schemes, separators, wildcards,
/// dots, `@` and a few segment bytes, so the parsers get past their first
/// check often.
const NEAR_TEXT: &str = "(h7://|ws://|h7:/|)([a-zA-Z0-9.*@~_:-]{0,4}/){0,7}[a-zA-Z0-9.*@~_:-]{0,4}";

/// Lowercase and uppercase hex of the lengths ids and hashes use, plus
/// near misses.
const NEAR_HEX: &str = "[0-9a-fA-F+-]{30,34}|[0-9a-fA-F+-]{62,66}";

fn text() -> impl Strategy<Value = String> {
    prop_oneof![any::<String>(), NEAR_TEXT, NEAR_HEX]
}

/// Parse `s`; if it parses, its `Display` must be exactly `s`.
fn canonical<T>(s: &str) -> Result<(), TestCaseError>
where
    T: std::str::FromStr + std::fmt::Display,
{
    if let Ok(value) = s.parse::<T>() {
        prop_assert_eq!(value.to_string(), s);
    }
    Ok(())
}

/// The spec's glob, written the obvious exponential way.
fn reference_glob(pattern: &[&str], segs: &[&str]) -> bool {
    match pattern.split_first() {
        None => segs.is_empty(),
        Some((&"**", rest)) => (0..=segs.len()).any(|i| reference_glob(rest, &segs[i..])),
        Some((&"*", rest)) => !segs.is_empty() && reference_glob(rest, &segs[1..]),
        Some((lit, rest)) => segs.first() == Some(lit) && reference_glob(rest, &segs[1..]),
    }
}

fn base() -> Address {
    "h7://you/laptop/thread/42".parse().unwrap()
}

fn envelope() -> impl Strategy<Value = Envelope> {
    (
        any::<u32>(),
        0..Kind::ALL.len(),
        any::<u128>(),
        prop::option::of(any::<u128>()),
        prop_oneof![
            Just(Grant::None),
            prop::collection::vec(any::<u8>(), 0..8).prop_map(|t| Grant::Token(Bytes::from(t))),
            any::<u64>().prop_map(Grant::Ref),
        ],
        prop::collection::vec(any::<u8>(), 0..16),
    )
        .prop_map(|(ver, k, id, cause, grant, payload)| Envelope {
            ver,
            kind: Kind::ALL[k],
            id: MsgId::from_u128(id),
            from: "h7://you/laptop/thread/1".parse().unwrap(),
            to: "h7://you/laptop/thread/2/agent/7".parse().unwrap(),
            grant,
            cause: cause.map(MsgId::from_u128),
            payload: Bytes::from(payload),
        })
}

fn log_entry() -> impl Strategy<Value = LogEntry> {
    (
        any::<u64>(),
        any::<[u8; 32]>(),
        any::<u64>(),
        prop::option::of(any::<u128>()),
        "[a-z_]{0,12}",
        any::<u32>(),
        prop::collection::vec(any::<u8>(), 0..16),
    )
        .prop_map(
            |(seq, prev, time_ms, cause, kind, taint, payload)| LogEntry {
                seq,
                prev_hash: Hash(prev),
                time_ms,
                cause: cause.map(MsgId::from_u128),
                actor: base(),
                kind,
                taint,
                payload: Bytes::from(payload),
            },
        )
}

/// `json` with the char at `at` replaced by `with`.
fn corrupt(json: &str, at: prop::sample::Index, with: char) -> String {
    let mut chars: Vec<char> = json.chars().collect();
    let i = at.index(chars.len());
    chars[i] = with;
    chars.into_iter().collect()
}

proptest! {
    #[test]
    fn protobuf_decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = Envelope::decode(&bytes);
        let _ = LogEntry::decode(&bytes);
    }

    #[test]
    fn verify_chain_never_panics(
        seq in any::<u64>(),
        hash in any::<[u8; 32]>(),
        stored in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..4),
    ) {
        let _ = verify_chain(ChainHead { seq, hash: Hash(hash) }, &stored);
    }

    #[test]
    fn accepted_text_is_canonical(s in text()) {
        canonical::<Address>(&s)?;
        canonical::<AddrPattern>(&s)?;
        canonical::<WorkspaceRef>(&s)?;
        canonical::<MsgId>(&s)?;
        canonical::<Hash>(&s)?;
    }

    #[test]
    fn relative_patterns_never_panic(s in text()) {
        if let Ok(pattern) = AddrPattern::parse(&s, &base()) {
            // A resolved pattern is absolute and reads back as itself.
            prop_assert_eq!(pattern.to_string().parse::<AddrPattern>().unwrap(), pattern);
        }
    }

    #[test]
    fn canonical_json_decoders_never_panic(s in text()) {
        let _ = Envelope::from_canonical_json(&s);
        let _ = LogEntry::from_canonical_json(&s);
    }

    #[test]
    fn corrupted_envelope_json_is_rejected_or_stable(
        e in envelope(),
        at in any::<prop::sample::Index>(),
        with in any::<char>(),
    ) {
        let json = corrupt(&e.to_canonical_json(), at, with);
        if let Ok(decoded) = Envelope::from_canonical_json(&json) {
            let again = Envelope::from_canonical_json(&decoded.to_canonical_json()).unwrap();
            prop_assert_eq!(again, decoded);
        }
    }

    #[test]
    fn corrupted_log_entry_json_is_rejected_or_stable(
        e in log_entry(),
        at in any::<prop::sample::Index>(),
        with in any::<char>(),
    ) {
        let json = corrupt(&e.to_canonical_json(), at, with);
        if let Ok(decoded) = LogEntry::from_canonical_json(&json) {
            let again = LogEntry::from_canonical_json(&decoded.to_canonical_json()).unwrap();
            prop_assert_eq!(again, decoded);
        }
    }

    #[test]
    fn corrupted_protobuf_is_rejected_or_stable(
        e in envelope(),
        at in any::<prop::sample::Index>(),
        with in any::<u8>(),
    ) {
        let mut bytes = e.encode_to_vec();
        let i = at.index(bytes.len());
        bytes[i] = with;
        if let Ok(decoded) = Envelope::decode(&bytes) {
            prop_assert_eq!(Envelope::decode(&decoded.encode_to_vec()).unwrap(), decoded);
        }
    }

    /// Small alphabets so patterns and addresses collide often.
    #[test]
    fn glob_agrees_with_the_reference(
        owner in prop_oneof![Just("x"), Just("y")],
        node in prop_oneof![Just("x"), Just("y")],
        pairs in prop::collection::vec((prop_oneof![Just("a"), Just("b")], prop_oneof![Just("a"), Just("b")]), 0..4),
        p_owner in prop_oneof![Just("x"), Just("*")],
        p_node in prop_oneof![Just("y"), Just("*")],
        p_path in prop::collection::vec(prop_oneof![Just("a"), Just("b"), Just("*"), Just("**")], 0..7),
    ) {
        let addr = pairs.iter().fold(Address::new(owner, node).unwrap(), |a, (k, i)| a.child(k, i).unwrap());
        let mut text = format!("h7://{p_owner}/{p_node}");
        for seg in &p_path {
            text.push('/');
            text.push_str(seg);
        }
        // Odd literal-only paths are rejected as unmatchable; the
        // reference agrees they match nothing.
        let segs: Vec<&str> = addr.segments().collect();
        let head = (p_owner == "*" || p_owner == owner) && (p_node == "*" || p_node == node);
        let expected = head && reference_glob(&p_path, &segs);
        match text.parse::<AddrPattern>() {
            Ok(pattern) => prop_assert_eq!(pattern.matches(&addr), expected, "{} vs {}", text, addr),
            Err(_) => prop_assert!(!expected, "rejected {} but it matches {}", text, addr),
        }
    }
}
