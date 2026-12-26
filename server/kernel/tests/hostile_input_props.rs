//! Hostile input: every kernel decoder, parser and validator, fed random
//! bytes, grammar-shaped text and corrupted valid encodings. The checks
//! are `fuzz/checks.rs`, shared with the nightly cargo-fuzz targets
//! (`kernel_<check>` in devtools/fuzz). The rules guarded here:
//!
//! - decoders and `verify_chain` return errors, never panic;
//! - accepted text is canonical (one value, one spelling as a store or
//!   dedupe key);
//! - a corrupted JSON or protobuf encoding is rejected or round-trips
//!   stably;
//! - `AddrPattern::matches` agrees with a reference glob, and a pattern
//!   is refused exactly when no address can match it.
//!
//! The PR gate runs a few cases; the nightly runs this `*_props` binary
//! with `PROPTEST_CASES` set high.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/checks.rs"]
mod checks;

use std::path::Path;

use bytes::Bytes;
use h7_kernel::{
    AddrPattern, Address, ChainHead, Envelope, Grant, Hash, Kind, LogEntry, MsgId, PatternError,
    verify_chain,
};
use proptest::prelude::*;

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(n)
}

type Check = fn(&[u8]);

/// Every check; its cargo-fuzz target is `kernel_<name>`.
const TARGETS: [(&str, Check); 9] = [
    ("envelope_proto", checks::envelope_proto),
    ("log_entry_proto", checks::log_entry_proto),
    ("envelope_json", checks::envelope_json),
    ("log_entry_json", checks::log_entry_json),
    ("address_text", checks::address_text),
    ("pattern_text", checks::pattern_text),
    ("workspace_text", checks::workspace_text),
    ("id_text", checks::id_text),
    ("msgid_gen", checks::msgid_gen),
];

// ---- strategies --------------------------------------------------------

fn raw() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..512)
}

/// Segments that hit every rule: valid, reserved, wildcard, dot and
/// invalid ones, and the empty segment.
fn segment() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-c]{1,2}",
        2 => Just("node".to_owned()),
        2 => Just("*".to_owned()),
        2 => Just("**".to_owned()),
        1 => Just("thread".to_owned()),
        1 => Just(".".to_owned()),
        1 => Just("..".to_owned()),
        1 => Just(".a".to_owned()),
        1 => Just(String::new()),
        1 => Just("a b".to_owned()),
        1 => Just("é".to_owned()),
        1 => Just("a@b".to_owned()),
        1 => Just("***".to_owned()),
        1 => "[A-Za-z0-9._~-]{120,130}",
    ]
}

/// Address, pattern and workspace-shaped text.
fn path_text() -> impl Strategy<Value = String> {
    (
        prop_oneof![
            4 => Just("h7://"),
            1 => Just(""),
            1 => Just("node/"),
            1 => Just("ws://"),
            1 => Just("h7:/"),
            1 => Just("H7://"),
        ],
        prop::collection::vec(segment(), 0..9),
        prop::option::of(Just("@r")),
    )
        .prop_map(|(scheme, segs, rev)| format!("{scheme}{}{}", segs.join("/"), rev.unwrap_or("")))
}

/// Text close to the kernel's grammars, any string, and the hex forms of
/// ids and hashes (both cases, plus near misses in length).
fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => path_text(),
        1 => any::<String>(),
        1 => "(h7://|ws://|h7:/|)([a-zA-Z0-9.*@~_:-]{0,4}/){0,7}[a-zA-Z0-9.*@~_:-]{0,4}",
        1 => "[0-9a-fA-F+-]{30,34}|[0-9a-fA-F+-]{62,66}",
        1 => (any::<u128>(), any::<bool>()).prop_map(|(id, upper)| {
            let s = MsgId::from_u128(id).to_string();
            if upper { s.to_uppercase() } else { s }
        }),
        1 => (any::<[u8; 32]>(), any::<bool>()).prop_map(|(h, upper)| {
            let s = Hash(h).to_string();
            if upper { s.to_uppercase() } else { s }
        }),
    ]
}

fn address() -> impl Strategy<Value = Address> {
    (
        "[a-z0-9]{1,6}",
        "[a-z0-9]{1,6}",
        prop::collection::vec(("[a-z]{1,4}", "[a-z0-9]{1,6}"), 0..3),
    )
        .prop_map(|(o, n, pairs)| {
            pairs
                .iter()
                .filter(|(k, _)| k != "node")
                .fold(Address::new(&o, &n).unwrap(), |a, (k, i)| {
                    a.child(k, i).unwrap()
                })
        })
}

/// `pattern \n address \n base` input for `checks::pattern_text`: either
/// grammar-shaped text, or small alphabets so patterns and addresses
/// collide often.
fn pattern_case() -> impl Strategy<Value = String> {
    let grammar = (
        path_text(),
        prop_oneof![address().prop_map(|a| a.to_string()), path_text()],
        address(),
    )
        .prop_map(|(p, a, base)| format!("{p}\n{a}\n{base}"));
    let small = (
        prop_oneof![Just("x"), Just("*")],
        prop_oneof![Just("y"), Just("*")],
        prop::collection::vec(
            prop_oneof![Just("a"), Just("b"), Just("*"), Just("**")],
            0..7,
        ),
        prop_oneof![Just("x"), Just("y")],
        prop_oneof![Just("x"), Just("y")],
        prop::collection::vec(
            (
                prop_oneof![Just("a"), Just("b")],
                prop_oneof![Just("a"), Just("b")],
            ),
            0..4,
        ),
    )
        .prop_map(|(po, pn, path, o, n, pairs)| {
            let mut p = format!("h7://{po}/{pn}");
            for seg in path {
                p.push('/');
                p.push_str(seg);
            }
            let mut a = format!("h7://{o}/{n}");
            for (k, i) in pairs {
                a.push_str(&format!("/{k}/{i}"));
            }
            format!("{p}\n{a}\n")
        });
    prop_oneof![grammar, small]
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
        prop::collection::vec(any::<u8>(), 0..32),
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

fn log_entry() -> impl Strategy<Value = LogEntry> {
    (
        any::<u64>(),
        any::<[u8; 32]>(),
        any::<u64>(),
        prop::option::of(any::<u128>()),
        address(),
        ".{0,12}",
        any::<u32>(),
        prop::collection::vec(any::<u8>(), 0..32),
    )
        .prop_map(
            |(seq, prev, time_ms, cause, actor, kind, taint, payload)| LogEntry {
                seq,
                prev_hash: Hash(prev),
                time_ms,
                cause: cause.map(MsgId::from_u128),
                actor,
                kind,
                taint,
                payload: Bytes::from(payload),
            },
        )
}

/// One edit to a byte string: overwrite, insert, delete or truncate at a
/// position taken modulo the length.
#[derive(Clone, Debug)]
enum Edit {
    Set(usize, u8),
    Insert(usize, u8),
    Delete(usize),
    Truncate(usize),
}

fn edits() -> impl Strategy<Value = Vec<Edit>> {
    prop::collection::vec(
        prop_oneof![
            (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Set(i, b)),
            (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Edit::Insert(i, b)),
            any::<usize>().prop_map(Edit::Delete),
            any::<usize>().prop_map(Edit::Truncate),
        ],
        1..4,
    )
}

fn mutate(mut bytes: Vec<u8>, edits: &[Edit]) -> Vec<u8> {
    for edit in edits {
        let len = bytes.len();
        match *edit {
            Edit::Set(i, b) if len > 0 => bytes[i % len] = b,
            Edit::Insert(i, b) => bytes.insert(i % (len + 1), b),
            Edit::Delete(i) if len > 0 => {
                bytes.remove(i % len);
            }
            Edit::Truncate(i) => bytes.truncate(i % (len + 1)),
            _ => {}
        }
    }
    bytes
}

/// Character replacements for JSON text: ones meaningful in JSON or in
/// the kernel's text forms, or any char at all.
fn json_edits() -> impl Strategy<Value = Vec<(usize, String)>> {
    prop::collection::vec(
        (
            any::<usize>(),
            prop_oneof![
                3 => prop::sample::select(vec![
                    "", "0", "1", "-", "A", "f", "\"", ",", "null", "{}", "[]", " ", "\\u0030",
                    "1e2", "01", "\"node\"", "/", "*",
                ])
                .prop_map(str::to_owned),
                1 => any::<char>().prop_map(String::from),
            ],
        ),
        1..3,
    )
}

fn mutate_json(s: &str, edits: &[(usize, String)]) -> String {
    let mut chars: Vec<String> = s.chars().map(String::from).collect();
    for (i, with) in edits {
        if chars.is_empty() {
            chars.push(with.clone());
        } else {
            let at = i % chars.len();
            chars[at].clone_from(with);
        }
    }
    chars.concat()
}

// ---- properties --------------------------------------------------------

proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(cases(32)))]

    #[test]
    fn decoders_never_panic_on_random_bytes(data in raw()) {
        for (_, check) in TARGETS {
            check(&data);
        }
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
        let bytes = s.as_bytes();
        checks::address_text(bytes);
        checks::workspace_text(bytes);
        checks::id_text(bytes);
        checks::pattern_text(bytes);
        checks::envelope_json(bytes);
        checks::log_entry_json(bytes);
    }

    #[test]
    fn corrupted_envelope_protobuf_is_rejected_or_stable(e in envelope(), edits in edits()) {
        let bytes = e.encode_to_vec();
        checks::envelope_proto(&bytes);
        checks::envelope_proto(&mutate(bytes, &edits));
    }

    #[test]
    fn corrupted_log_entry_protobuf_is_rejected_or_stable(e in log_entry(), edits in edits()) {
        let bytes = e.encode_to_vec();
        checks::log_entry_proto(&bytes);
        checks::log_entry_proto(&mutate(bytes, &edits));
    }

    #[test]
    fn corrupted_envelope_json_is_rejected_or_stable(e in envelope(), edits in json_edits()) {
        let json = e.to_canonical_json();
        checks::envelope_json(json.as_bytes());
        checks::envelope_json(mutate_json(&json, &edits).as_bytes());
    }

    #[test]
    fn corrupted_log_entry_json_is_rejected_or_stable(e in log_entry(), edits in json_edits()) {
        let json = e.to_canonical_json();
        checks::log_entry_json(json.as_bytes());
        checks::log_entry_json(mutate_json(&json, &edits).as_bytes());
    }

    #[test]
    fn matches_agrees_with_the_reference_glob(case in pattern_case()) {
        checks::pattern_text(case.as_bytes());
    }
}

/// No address has the kind `node`, so a pattern that would put `node` at a
/// kind position wherever its `**` land matches nothing and is refused.
/// Between two `**` a run of segments can shift by one, so `node` at both
/// an even and an odd offset in one run always lands one on a kind.
#[test]
fn unmatchable_patterns_are_refused() {
    // (pattern, an address it matches; None when it must be refused)
    let table: [(&str, Option<&str>); 8] = [
        ("h7://a/a/**/node/node/**", None),
        ("h7://*/*/**/node/*/*/node/**", None),
        ("h7://*/*/x/**/node/node/**/y/z", None),
        ("h7://*/*/**/a/**/node/node/**/b/**", None),
        // Same parity in one run: both land on ids.
        (
            "h7://*/*/**/node/*/node/**",
            Some("h7://you/laptop/x/node/y/node"),
        ),
        // A `**` between them lets each pick its own parity.
        (
            "h7://*/*/**/node/**/node/**",
            Some("h7://you/laptop/x/node/y/node"),
        ),
        ("h7://*/*/**/node/**", Some("h7://you/laptop/host/node/x/1")),
        (
            "h7://*/*/thread/*/**/node",
            Some("h7://you/laptop/thread/1/host/node"),
        ),
    ];
    for (pattern, witness) in table {
        let parsed = pattern.parse::<AddrPattern>();
        match witness {
            None => assert_eq!(parsed, Err(PatternError::NodeKind), "{pattern}"),
            Some(addr) => {
                let addr: Address = addr.parse().unwrap();
                let p = parsed.unwrap_or_else(|e| panic!("{pattern} refused: {e}"));
                assert!(p.matches(&addr), "{pattern} must match {addr}");
            }
        }
    }
}

// ---- seed corpus -------------------------------------------------------

/// devtools/fuzz, the repo's cargo-fuzz workspace.
fn fuzz_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devtools/fuzz"))
}

/// Writes a seed corpus to `devtools/fuzz/seeds/kernel_<name>/` (ignored
/// by git) for the cargo-fuzz targets. Not a test: the nightly runs it
/// before fuzzing.
#[test]
#[ignore = "nightly"]
fn write_fuzz_seeds() {
    let a: Address = "h7://alice/laptop/thread/42/agent/7".parse().unwrap();
    let b: Address = "h7://bob/box".parse().unwrap();
    let envelopes = [
        Envelope::new(Kind::Call, a.clone(), b.clone(), Bytes::from_static(b"hi")),
        Envelope::new(Kind::StreamChunk, b.clone(), a.clone(), Bytes::new())
            .with_grant(Grant::Token(Bytes::from_static(b"token")))
            .caused_by(MsgId::generate()),
        Envelope::new(Kind::Cancel, a.clone(), a.clone(), Bytes::new()).with_grant(Grant::Ref(7)),
    ];
    let entries = [
        LogEntry {
            seq: 1,
            prev_hash: h7_kernel::genesis_hash(&a),
            time_ms: 1_766_620_800_000,
            cause: None,
            actor: a.clone(),
            kind: "turn".to_owned(),
            taint: 0,
            payload: Bytes::from_static(b"payload"),
        },
        LogEntry {
            seq: u64::MAX,
            prev_hash: Hash::ZERO,
            time_ms: u64::MAX,
            cause: Some(MsgId::generate()),
            actor: b.clone(),
            kind: "\"esc\\aped\u{1}\"".to_owned(),
            taint: 0b1111,
            payload: Bytes::new(),
        },
    ];
    let mut seeds: Vec<(&str, Vec<u8>)> = Vec::new();
    for e in &envelopes {
        seeds.push(("envelope_proto", e.encode_to_vec()));
        seeds.push(("envelope_json", e.to_canonical_json().into_bytes()));
    }
    for e in &entries {
        seeds.push(("log_entry_proto", e.encode_to_vec()));
        seeds.push(("log_entry_json", e.to_canonical_json().into_bytes()));
    }
    for s in [
        "h7://alice/laptop",
        "h7://alice/laptop/thread/42/agent/7",
        "h7://a/b/node/1",
        "h7://a/b/c",
    ] {
        seeds.push(("address_text", s.as_bytes().to_vec()));
    }
    for s in [
        "h7://*/*/**\nh7://a/b/thread/1\nh7://me/here",
        "thread/42/**\nh7://me/here/thread/42/agent/1\nh7://me/here",
        "node/laptop/*/1\nh7://me/laptop/thread/1\nh7://me/here",
        "h7://a/b/**/node/**\nh7://a/b/x/node\n",
        "h7://a/b/**/agent/*/**\nh7://a/b/thread/1/agent/2/tool/3\n",
    ] {
        seeds.push(("pattern_text", s.as_bytes().to_vec()));
    }
    for s in ["ws://alice/laptop/repo", "ws://alice/laptop/repo@abc123"] {
        seeds.push(("workspace_text", s.as_bytes().to_vec()));
    }
    for s in [
        MsgId::generate().to_string(),
        Hash::of(b"x").to_string(),
        "stream_open".to_owned(),
    ] {
        seeds.push(("id_text", s.into_bytes()));
    }
    seeds.push((
        "msgid_gen",
        vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
    ));
    for (n, (target, bytes)) in seeds.iter().enumerate() {
        let dir = fuzz_dir().join("seeds").join(format!("kernel_{target}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("seed-{n}")), bytes).unwrap();
    }
}
