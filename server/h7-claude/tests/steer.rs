//! Steering stays off until a recorded fixture proves `claude` takes a
//! user line mid-turn (see `src/steer.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend::Backend;
use h7_claude::ClaudeBackend;
use h7_claude::steer::{STEER_SINCE, proven, stops};

#[test]
fn steering_is_on_only_for_a_version_a_recorded_fixture_proves() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let read = |name: &str| {
        std::fs::read_to_string(fixtures.join(name))
            .unwrap_or_else(|e| panic!("STEER_SINCE is set but {name}: {e}"))
    };
    match STEER_SINCE {
        None => {
            assert!(!ClaudeBackend::new("no-such-claude-anywhere").caps().steer);
        }
        Some(since) => {
            for name in ["steer.jsonl", "steer_stop.jsonl"] {
                assert_eq!(
                    recorded_version(&read(name)).as_deref(),
                    Some(since),
                    "{name} was not recorded with claude {since}"
                );
            }
            assert!(
                proven(&read("steer.jsonl")),
                "steer.jsonl does not prove steering: one turn's end, the marker in the reply"
            );
            assert!(
                stops(&read("steer_stop.jsonl")),
                "steer_stop.jsonl does not prove a steered turn denied and stopped ends once and keeps the line"
            );
        }
    }
}

/// While steering is off, the fixtures say why. Recorded with claude
/// 2.1.353: it takes a line written while the turn waits on its Bash
/// request into that turn (`steer.jsonl` is proven), but after the request
/// is denied and the turn stopped it answers the line again as a turn of
/// its own, before the follow-up: three turns' ends, not two.
#[test]
fn while_steering_is_off_the_stop_fixture_shows_why() {
    if STEER_SINCE.is_some() {
        return;
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let read = |name: &str| std::fs::read_to_string(fixtures.join(name)).unwrap();
    let (steer, stop) = (read("steer.jsonl"), read("steer_stop.jsonl"));
    assert!(
        proven(&steer),
        "steer.jsonl no longer proves the steer itself"
    );
    assert!(
        !stops(&stop),
        "steer_stop.jsonl proves the stop: steering can be turned on"
    );
    let ends = stop
        .lines()
        .filter(|l| l.contains(r#""type":"result""#))
        .count();
    assert_eq!(
        ends, 3,
        "the stopped turn, the steered line's own turn, the follow-up"
    );
}

/// The `claude_code_version` a fixture's init line records.
fn recorded_version(fixture: &str) -> Option<String> {
    fixture.lines().find_map(|line| {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        Some(value.get("claude_code_version")?.as_str()?.to_owned())
    })
}
