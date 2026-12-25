//! Proptest fuzzing of every kernel decoder, parser and validator, with
//! the checks the cargo-fuzz targets run (`fuzz/checks.rs`). Raw random
//! bytes, mutations of valid encodings and grammar-shaped text, so the
//! checks reach the accepting paths as well as the error ones. The nightly
//! runs `*_props` binaries with many more cases. The cargo-fuzz targets
//! are `kernel_<check>` in devtools/fuzz (see its README).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/checks.rs"]
mod checks;

use std::path::Path;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Hash, Kind, LogEntry, MsgId};
use proptest::prelude::*;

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
        0..4,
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

/// Edits that keep JSON text plausible: replace a character with one that
/// is meaningful in JSON or in the kernel's text forms.
fn json_edits() -> impl Strategy<Value = Vec<(usize, &'static str)>> {
    prop::collection::vec(
        (
            any::<usize>(),
            prop::sample::select(vec![
                "", "0", "1", "-", "A", "f", "\"", ",", "null", "{}", "[]", " ", "\\u0030", "1e2",
                "01", "\"node\"", "/", "*",
            ]),
        ),
        0..3,
    )
}

fn mutate_json(s: &str, edits: &[(usize, &str)]) -> String {
    let mut chars: Vec<String> = s.chars().map(String::from).collect();
    for (i, with) in edits {
        if chars.is_empty() {
            chars.push((*with).to_owned());
        } else {
            let at = i % chars.len();
            chars[at] = (*with).to_owned();
        }
    }
    chars.concat()
}

// ---- properties --------------------------------------------------------

proptest! {
    #[test]
    fn every_target_survives_random_bytes(data in raw()) {
        for (_, check) in TARGETS {
            check(&data);
        }
    }

    #[test]
    fn envelope_protobuf_mutations(e in envelope(), edits in edits()) {
        checks::envelope_proto(&mutate(e.encode_to_vec(), &edits));
    }

    #[test]
    fn log_entry_protobuf_mutations(e in log_entry(), edits in edits()) {
        let bytes = e.encode_to_vec();
        checks::log_entry_proto(&bytes);
        checks::log_entry_proto(&mutate(bytes, &edits));
    }

    #[test]
    fn envelope_json_mutations(e in envelope(), edits in json_edits()) {
        let json = e.to_canonical_json();
        checks::envelope_json(json.as_bytes());
        checks::envelope_json(mutate_json(&json, &edits).as_bytes());
    }

    #[test]
    fn log_entry_json_mutations(e in log_entry(), edits in json_edits()) {
        let json = e.to_canonical_json();
        checks::log_entry_json(json.as_bytes());
        checks::log_entry_json(mutate_json(&json, &edits).as_bytes());
    }

    #[test]
    fn grammar_text(s in path_text()) {
        checks::address_text(s.as_bytes());
        checks::workspace_text(s.as_bytes());
        checks::id_text(s.as_bytes());
    }

    #[test]
    fn pattern_grammar(p in path_text(), a in address(), base in address()) {
        checks::pattern_text(format!("{p}\n{a}\n{base}").as_bytes());
    }

    #[test]
    fn pattern_against_grammar_addresses(p in path_text(), a in path_text()) {
        checks::pattern_text(format!("{p}\n{a}\n").as_bytes());
    }

    #[test]
    fn msgid_clock(data in prop::collection::vec(any::<u8>(), 0..2048)) {
        checks::msgid_gen(&data);
    }

    #[test]
    fn id_text_forms(id in any::<u128>(), hash in any::<[u8; 32]>(), upper in any::<bool>()) {
        let id = MsgId::from_u128(id).to_string();
        let hash = Hash(hash).to_string();
        let (id, hash) = if upper {
            (id.to_uppercase(), hash.to_uppercase())
        } else {
            (id, hash)
        };
        checks::id_text(id.as_bytes());
        checks::id_text(hash.as_bytes());
    }
}

// ---- seeds and regressions ---------------------------------------------

/// devtools/fuzz, the repo's cargo-fuzz workspace.
fn fuzz_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devtools/fuzz"))
}

/// Replays every committed crash reproducer in
/// `devtools/fuzz/regressions/kernel_<name>/`.
#[test]
fn regressions_replay() {
    for (name, check) in TARGETS {
        let dir = fuzz_dir()
            .join("regressions")
            .join(format!("kernel_{name}"));
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            check(&std::fs::read(&path).unwrap());
        }
    }
}

/// Writes a seed corpus to `devtools/fuzz/seeds/kernel_<name>/` (ignored
/// by git) for a cargo-fuzz run:
/// `cargo test -p h7-kernel --test fuzz_props -- --ignored write_fuzz_seeds`.
#[test]
#[ignore = "writes the cargo-fuzz seed corpus"]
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
