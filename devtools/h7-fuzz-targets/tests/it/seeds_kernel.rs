//! Seed corpora for the h7-kernel fuzz targets (`kernel_<check>`), built
//! from valid kernel values.
//!
//! Nightly only: the rules these inputs exercise are the kernel's own
//! layer-1 tests (`server/kernel/tests/hostile_input_props.rs` runs the
//! same checks under proptest). The nightly fuzz job runs this file with
//! `--ignored` to write `devtools/fuzz/seeds/kernel_<check>` before
//! fuzzing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../../../server/kernel/fuzz/checks.rs"]
mod checks;

use std::fs;
use std::io;
use std::path::Path;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Grant, Hash, Kind, LogEntry, MsgId};

fn seed_and_replay(
    name: &str,
    target: fn(&[u8]),
    inputs: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/seeds")
        .join(format!("kernel_{name}"));
    fs::create_dir_all(&dir)?;
    // Only count and replay what this run wrote. A local fuzz run can add
    // thousands of other files to the same directory.
    let mut seeds = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        let path = dir.join(format!("seed-{i}"));
        fs::write(&path, input)?;
        seeds.push(path);
    }
    assert!(!seeds.is_empty(), "no seeds in {}", dir.display());
    for path in seeds {
        target(&fs::read(path)?);
    }
    Ok(())
}

fn envelopes() -> Vec<Envelope> {
    let a: Address = "h7://alice/laptop/thread/42/agent/7".parse().unwrap();
    let b: Address = "h7://bob/box".parse().unwrap();
    vec![
        Envelope::new(Kind::Call, a.clone(), b.clone(), Bytes::from_static(b"hi")),
        Envelope::new(Kind::StreamChunk, b.clone(), a.clone(), Bytes::new())
            .with_grant(Grant::Token(Bytes::from_static(b"token")))
            .caused_by(MsgId::generate()),
        Envelope::new(Kind::Cancel, a.clone(), a, Bytes::new()).with_grant(Grant::Ref(7)),
    ]
}

fn log_entries() -> Vec<LogEntry> {
    let a: Address = "h7://alice/laptop/thread/42/agent/7".parse().unwrap();
    let b: Address = "h7://bob/box".parse().unwrap();
    vec![
        LogEntry {
            seq: 1,
            prev_hash: h7_kernel::genesis_hash(&a),
            time_ms: 1_766_620_800_000,
            cause: None,
            actor: a,
            kind: "turn".to_owned(),
            taint: 0,
            payload: Bytes::from_static(b"payload"),
        },
        LogEntry {
            seq: u64::MAX,
            prev_hash: Hash::ZERO,
            time_ms: u64::MAX,
            cause: Some(MsgId::generate()),
            actor: b,
            kind: "\"esc\\aped\u{1}\"".to_owned(),
            taint: 0b1111,
            payload: Bytes::new(),
        },
    ]
}

#[test]
#[ignore = "nightly"]
fn kernel_encodings() -> io::Result<()> {
    let envelopes = envelopes();
    let entries = log_entries();
    seed_and_replay(
        "envelope_proto",
        checks::envelope_proto,
        envelopes.iter().map(|e| e.encode_to_vec()),
    )?;
    seed_and_replay(
        "envelope_json",
        checks::envelope_json,
        envelopes.iter().map(|e| e.to_canonical_json()),
    )?;
    seed_and_replay(
        "log_entry_proto",
        checks::log_entry_proto,
        entries.iter().map(|e| e.encode_to_vec()),
    )?;
    seed_and_replay(
        "log_entry_json",
        checks::log_entry_json,
        entries.iter().map(|e| e.to_canonical_json()),
    )
}

#[test]
#[ignore = "nightly"]
fn kernel_text() -> io::Result<()> {
    seed_and_replay(
        "address_text",
        checks::address_text,
        [
            "h7://alice/laptop",
            "h7://alice/laptop/thread/42/agent/7",
            "h7://a/b/node/1",
            "h7://a/b/c",
        ],
    )?;
    // `pattern \n address \n base`, as `checks::pattern_text` reads it.
    seed_and_replay(
        "pattern_text",
        checks::pattern_text,
        [
            "h7://*/*/**\nh7://a/b/thread/1\nh7://me/here",
            "thread/42/**\nh7://me/here/thread/42/agent/1\nh7://me/here",
            "node/laptop/*/1\nh7://me/laptop/thread/1\nh7://me/here",
            "h7://a/b/**/node/**\nh7://a/b/x/node\n",
            "h7://a/b/**/agent/*/**\nh7://a/b/thread/1/agent/2/tool/3\n",
            "h7://a/b/**/node/node/**\nh7://a/b/x/node/y/node\n",
        ],
    )?;
    seed_and_replay(
        "workspace_text",
        checks::workspace_text,
        ["ws://alice/laptop/repo", "ws://alice/laptop/repo@abc123"],
    )?;
    seed_and_replay(
        "id_text",
        checks::id_text,
        [
            MsgId::generate().to_string(),
            Hash::of(b"x").to_string(),
            "stream_open".to_owned(),
        ],
    )?;
    seed_and_replay(
        "msgid_gen",
        checks::msgid_gen,
        [(0u8..18).collect::<Vec<u8>>()],
    )
}
