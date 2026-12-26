//! Proptest fuzzing of the handshake messages with the checks the
//! cargo-fuzz target `wire_handshake_msg` runs (`fuzz/handshake.rs`):
//! raw bytes and mutated encodings, plus the replay of the corpus and
//! regressions.
//!
//! Every test here is nightly (`#[ignore = "nightly"]`) until the
//! handshake state machines land (Plan 3 Task 9): today they only check
//! that prost's generated decoder round-trips. The nightly job runs them
//! with `PROPTEST_CASES=20000`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../fuzz/handshake.rs"]
mod checks;

use std::path::{Path, PathBuf};

use bytes::Bytes;
use h7_wire::pb::{self, handshake_msg::Msg};
use proptest::prelude::*;
use prost::Message;

fn raw() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..512)
}

fn names(max: usize) -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(
        prop_oneof![
            6 => prop::sample::select(vec![
                "lane.v1", "busy.v1", "dedupe.v1", "grant_ref.v1", "x.req", "", "é",
            ])
            .prop_map(str::to_owned),
            1 => "\\PC{0,12}",
        ],
        0..=max,
    )
}

fn version() -> impl Strategy<Value = u32> {
    prop_oneof![Just(0u32), Just(1), Just(u32::MAX), 0u32..8, any::<u32>()]
}

/// A valid hello, welcome, proof or refusal, as bytes.
fn handshake_msg() -> impl Strategy<Value = Vec<u8>> {
    (
        0u8..4,
        version(),
        version(),
        prop::collection::vec(any::<u8>(), 0..40),
        names(5),
        names(3),
        "\\PC{0,24}",
        any::<i32>(),
    )
        .prop_map(|(which, a, b, key, features, required, text, kind)| {
            let msg = match which {
                0 => Msg::Hello(pb::Hello {
                    min_ver: a,
                    max_ver: b,
                    node_key: Bytes::from(key.clone()),
                    features,
                    required,
                    nonce: Bytes::from(key),
                    node: text.clone(),
                    kind,
                    addr: text,
                }),
                1 => Msg::Welcome(pb::Welcome {
                    ver: a,
                    node_key: Bytes::from(key.clone()),
                    features,
                    required,
                    nonce: Bytes::from(key),
                    node: text.clone(),
                    kind,
                    addr: text,
                }),
                2 => Msg::Proof(pb::Proof {
                    proof: Bytes::from(key),
                }),
                _ => Msg::Refusal(pb::Refusal {
                    code: text,
                    detail: features.join(","),
                    refuser_lacks: a.is_multiple_of(2),
                    message: features.join(" "),
                }),
            };
            pb::HandshakeMsg { msg: Some(msg) }.encode_to_vec()
        })
}

fn mutated(base: impl Strategy<Value = Vec<u8>>) -> impl Strategy<Value = Vec<u8>> {
    (
        base,
        prop::collection::vec((any::<usize>(), any::<u8>()), 0..4),
    )
        .prop_map(|(mut b, muts)| {
            for (at, v) in muts {
                if b.is_empty() {
                    b.push(v);
                } else {
                    let i = at % b.len();
                    b[i] = v;
                }
            }
            b
        })
}

/// `PROPTEST_CASES` when set (the nightly sets 20000), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(256)))]

    #[test]
    #[ignore = "nightly"]
    fn msg_raw(data in raw()) {
        checks::msg(&data);
    }

    #[test]
    #[ignore = "nightly"]
    fn msg_decode_mutated(data in mutated(handshake_msg())) {
        checks::decode(&data);
    }
}

#[test]
#[ignore = "nightly"]
fn mutations_of_a_valid_hello_decode_or_fail_cleanly() {
    let ok = pb::HandshakeMsg {
        msg: Some(Msg::Hello(pb::Hello {
            min_ver: 1,
            max_ver: 1,
            features: vec!["lane.v1".into()],
            ..Default::default()
        })),
    }
    .encode_to_vec();
    for i in 0..ok.len() {
        for v in [0u8, 0x7f, 0x80, 0xff] {
            let mut b = ok.clone();
            b[i] = v;
            checks::decode(&b);
        }
    }
}

// ---- seeds, corpus and regressions ------------------------------------------

type Check = fn(&[u8]);

const TARGETS: [(&str, Check); 1] = [("msg", checks::msg)];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn replay(dir: &Path, check: Check) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().is_some_and(|f| f != ".gitkeep") {
            check(&std::fs::read(&path).unwrap());
        }
    }
}

/// Replays every committed crash reproducer in
/// `devtools/fuzz/regressions/wire_handshake_<name>/`.
#[test]
#[ignore = "nightly"]
fn regressions_replay() {
    for (name, check) in TARGETS {
        let dir = repo()
            .join("devtools/fuzz/regressions")
            .join(format!("wire_handshake_{name}"));
        assert!(dir.is_dir(), "no regressions folder {}", dir.display());
        replay(&dir, check);
    }
}

/// Replays the corpus in `devtools/fuzz/corpus/` (the nightly fuzz job
/// keeps it in its cache; nothing is committed).
#[test]
#[ignore = "nightly"]
fn corpus_replay() {
    for (name, check) in TARGETS {
        replay(
            &repo()
                .join("devtools/fuzz/corpus")
                .join(format!("wire_handshake_{name}")),
            check,
        );
    }
}

/// Writes a seed corpus to `devtools/fuzz/seeds/wire_handshake_<name>/`
/// (ignored by git) for a cargo-fuzz run:
/// `cargo test -p h7-wire --test fuzz_handshake_props -- --ignored write_fuzz_seeds`.
#[test]
#[ignore = "nightly"]
fn write_fuzz_seeds() {
    let msgs = [
        Msg::Hello(pb::Hello {
            min_ver: 1,
            max_ver: 1,
            node_key: Bytes::from(vec![3; 32]),
            features: vec!["lane.v1".into(), "busy.v1".into()],
            required: vec!["lane.v1".into()],
            nonce: Bytes::from(vec![1; 32]),
            node: "h7://o/laptop".into(),
            kind: 1,
            addr: String::new(),
        }),
        Msg::Welcome(pb::Welcome {
            ver: 1,
            node_key: Bytes::from(vec![3; 32]),
            features: vec!["busy.v1".into()],
            nonce: Bytes::from(vec![1; 32]),
            node: "h7://o/desk".into(),
            kind: 1,
            ..Default::default()
        }),
        Msg::Proof(pb::Proof {
            proof: Bytes::from(vec![9; 64]),
        }),
        Msg::Refusal(pb::Refusal {
            code: "h7/wire_feature_missing".into(),
            detail: "x.req".into(),
            refuser_lacks: true,
            message: String::new(),
        }),
    ];
    let dir = repo().join("devtools/fuzz/seeds/wire_handshake_msg");
    std::fs::create_dir_all(&dir).unwrap();
    for (n, m) in msgs.into_iter().enumerate() {
        let bytes = pb::HandshakeMsg { msg: Some(m) }.encode_to_vec();
        std::fs::write(dir.join(format!("seed-{n}")), bytes).unwrap();
    }
}
