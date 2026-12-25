//! The TS SDK's recorded sessions (`sdk/ts/test/sessions/*.jsonl`) are valid
//! `h7 wire dump` output: `undump` then `dump` gives back every file byte for
//! byte, so a fixture the SDK tests replay is one the Rust side would write.
//! Expectations for those replays live in sibling `.expect.json` files,
//! because `undump` refuses any line that is not an envelope.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use h7_kernel::Envelope;
use h7_wire::json::{dump, undump};

fn sessions_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/ts/test/sessions")
}

fn session_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(sessions_dir())
        .expect("sdk/ts/test/sessions exists")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();
    files
}

#[test]
fn every_recorded_session_round_trips_byte_for_byte() {
    let files = session_files();
    assert!(!files.is_empty(), "no sessions in {:?}", sessions_dir());
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!text.contains('\r'), "{name}: CR line endings");
        let lines = u64::try_from(text.lines().count()).unwrap();
        let mut frames = Vec::new();
        let n = undump(text.as_bytes(), &mut frames)
            .unwrap_or_else(|e| panic!("{name}: undump refused it: {e}"));
        assert_eq!(n, lines, "{name}: a blank or skipped line");
        let mut out = Vec::new();
        assert_eq!(dump(&frames[..], &mut out, 1 << 24).unwrap(), n, "{name}");
        let back = String::from_utf8(out).unwrap();
        assert_eq!(back, text, "{name}: dump differs from the recorded file");
    }
}

#[test]
fn every_line_is_the_kernels_canonical_form() {
    for path in session_files() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        for (i, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
            let env = Envelope::from_canonical_json(line)
                .unwrap_or_else(|e| panic!("{name}:{}: {e}", i + 1));
            assert_eq!(env.to_canonical_json(), line, "{name}:{}", i + 1);
        }
    }
}

#[test]
fn expectations_sit_next_to_a_session() {
    for entry in std::fs::read_dir(sessions_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".expect.json") {
            let session = path.with_file_name(format!("{stem}.jsonl"));
            assert!(session.exists(), "{name} has no {stem}.jsonl");
        } else {
            assert!(
                name.ends_with(".jsonl"),
                "{name}: sessions/ holds only .jsonl and .expect.json files"
            );
        }
    }
}
