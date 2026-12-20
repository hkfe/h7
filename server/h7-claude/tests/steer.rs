//! Steering stays off until a recorded fixture proves `claude` takes a
//! user line mid-turn (see `src/steer.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend::Backend;
use h7_claude::ClaudeBackend;
use h7_claude::steer::{STEER_SINCE, proven};

#[test]
fn steering_is_on_only_for_a_version_a_recorded_fixture_proves() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/steer.jsonl");
    match STEER_SINCE {
        None => {
            assert!(!ClaudeBackend::new("no-such-claude-anywhere").caps().steer);
        }
        Some(version) => {
            let recording = std::fs::read_to_string(&fixture)
                .unwrap_or_else(|e| panic!("STEER_SINCE is {version} but steer.jsonl: {e}"));
            assert!(
                proven(&recording),
                "steer.jsonl does not prove steering: one turn's end, the marker in the reply"
            );
        }
    }
}
