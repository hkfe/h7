//! Differential tests: the 0.6 ACP parser against the 0.5 ACP backend it
//! was ported from (`h7_acp`, a dev-dependency only).
//!
//! (a) the two mappers on every `session/update`, a turn's end at every
//! `session/prompt` reply and a flush at the end; (b) the pure helpers on
//! every JSON value of every input; (c) whole streams through
//! `Lines<AcpParser>`, in one piece and in random pieces, against a model
//! of 0.5's reader and pump around the real 0.5 mapper
//! (`diff_05/reference.rs`). Inputs: both `acp-v1` fixtures, their
//! mutations, and ACP-shaped streams from proptest. Every difference is
//! one of `diff_05/canon.rs`'s `KNOWN_DIVERGENCES` or a bug.
//!
//! Every test here is heavy and runs nightly only (`#[ignore = "nightly"]`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "diff_05/canon.rs"]
mod canon;
#[path = "diff_05/harness.rs"]
mod harness;
#[path = "diff_05/mutate.rs"]
mod mutate;
#[path = "diff_05/reference.rs"]
mod reference;
#[path = "diff_05/strategies.rs"]
mod strategies;

use std::collections::HashSet;

use h7_backend_contract::{LineBuffer, Lines, StreamParser, bodies};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use serde_json::{Value, json};

use canon::KNOWN_DIVERGENCES;
use harness::{
    FROM_05, Step, TURN, all_diffs, bytes_diff, chunked, fixtures, helpers_diff, join, json_of,
    lines, mapper_diff, out_types, stream_diff, update_line,
};
use mutate::{Order, Seg};

/// Layer-1 proptest case count: `PROPTEST_CASES` when set, else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

/// A fixed seed unless `PROPTEST_RNG_SEED` names one; `cases(32)` cases
/// (nightly sets `PROPTEST_CASES`).
fn config() -> ProptestConfig {
    let base = ProptestConfig::with_cases(cases(32));
    let rng_seed = match base.rng_seed {
        RngSeed::Random => RngSeed::Fixed(5),
        seed => seed,
    };
    ProptestConfig {
        rng_seed,
        failure_persistence: None,
        ..base
    }
}

/// `lines` with line `at` replaced by `with` (left out if `None`).
fn replaced(lines: &[String], at: usize, with: Option<String>) -> Vec<String> {
    let mut out = lines.to_vec();
    match with {
        Some(line) => out[at] = line,
        None => {
            out.remove(at);
        }
    }
    out
}

fn check(label: &str, lines: &[String]) {
    if let Err(e) = all_diffs(lines, None, &[5]) {
        panic!("{label}: {e}\nstream:\n{}", lines.join("\n"));
    }
}

const NATURAL: Order = Order {
    reverse_keys: false,
    reverse_arrays: false,
};

#[test]
#[ignore = "nightly"]
fn known_divergences_are_unique_and_cited() {
    let mut seen = HashSet::new();
    for d in KNOWN_DIVERGENCES {
        assert!(seen.insert(d.id), "{} twice", d.id);
        assert!(!d.cite.is_empty() && !d.what.is_empty(), "{}", d.id);
    }
}

#[test]
#[ignore = "nightly"]
fn the_fixtures_agree_in_one_piece_and_in_every_piece_size() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for session in [None, Some("s1")] {
            all_diffs(&lines, session, &[7]).unwrap_or_else(|e| panic!("{name} {session:?}: {e}"));
            let bytes = join(&lines, "\n");
            for size in 1..=64 {
                bytes_diff(&bytes, session, &[size])
                    .unwrap_or_else(|e| panic!("{name} {session:?} {size}: {e}"));
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn the_fixtures_exercise_what_they_should() {
    let model = all_diffs(&lines(TURN), None, &[3]).unwrap();
    let types = out_types(&model);
    for wanted in [
        "thinking",
        "tool_call",
        "approval_needed",
        "tool_result",
        "approval_cancelled",
        "text",
        "turn_ended",
    ] {
        assert!(
            types.iter().any(|t| t == wanted),
            "turn.jsonl has no {wanted}: {types:?}"
        );
    }
    let model = all_diffs(&lines(FROM_05), None, &[3]).unwrap();
    let types = out_types(&model);
    for wanted in [
        "text_delta",
        "thinking_delta",
        "tool_output",
        "approval_needed",
        "approval_cancelled",
        "mode_changed",
        "notice",
        "turn_ended",
    ] {
        assert!(
            types.iter().any(|t| t == wanted),
            "from-05.jsonl has no {wanted}: {types:?}"
        );
    }
    for applied in ["PROMPT_REPLY", "APPROVAL_ORDER", "EOF", "TURN_ENDED_SHAPE"] {
        assert!(
            model.applied.contains_key(applied),
            "from-05.jsonl never needs {applied}: {:?}",
            model.applied
        );
    }
    // The 0.5 driver answered the client file request and the permission
    // requests of the turns that ended with them open.
    assert!(model.replies.iter().any(|r| r["error"]["code"] == -32601));
    assert!(
        model
            .responses
            .iter()
            .any(|r| r["err"]["message"] == "Authentication required")
    );
}

#[test]
#[ignore = "nightly"]
fn every_field_dropped() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for (at, line) in lines.iter().enumerate() {
            let value = json_of(line).unwrap();
            for path in mutate::paths(&value) {
                let changed = mutate::write(&mutate::drop_at(&value, &path), NATURAL);
                check(
                    &format!("{name}:{at} without {path:?}"),
                    &replaced(&lines, at, Some(changed)),
                );
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn keys_and_arrays_reordered() {
    let orders = [
        NATURAL,
        Order {
            reverse_keys: true,
            reverse_arrays: false,
        },
        Order {
            reverse_keys: false,
            reverse_arrays: true,
        },
        Order {
            reverse_keys: true,
            reverse_arrays: true,
        },
    ];
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for order in orders {
            let all: Vec<String> = lines
                .iter()
                .map(|l| mutate::write(&json_of(l).unwrap(), order))
                .collect();
            check(&format!("{name} all {order:?}"), &all);
            for (at, line) in lines.iter().enumerate() {
                let one = mutate::write(&json_of(line).unwrap(), order);
                check(
                    &format!("{name}:{at} {order:?}"),
                    &replaced(&lines, at, Some(one)),
                );
            }
        }
        // Lines in another order: each pair swapped.
        for at in 1..lines.len() {
            let mut swapped = lines.clone();
            swapped.swap(at - 1, at);
            check(
                &format!("{name} lines {} and {at} swapped", at - 1),
                &swapped,
            );
        }
    }
}

#[test]
#[ignore = "nightly"]
fn every_line_cut_at_every_byte() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for (at, line) in lines.iter().enumerate() {
            for cut in 0..line.len() {
                let Some(prefix) = line.get(..cut) else {
                    continue;
                };
                check(
                    &format!("{name}:{at} cut at {cut}"),
                    &replaced(&lines, at, Some(prefix.to_owned())),
                );
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn the_stream_ends_at_every_byte() {
    for (name, fixture) in fixtures() {
        let bytes = join(&lines(fixture), "\n");
        for cut in 0..=bytes.len() {
            for session in [None, Some("s1")] {
                let steps = [Step::Bytes(bytes[..cut].to_vec())];
                stream_diff(&steps, session, LineBuffer::DEFAULT_MAX)
                    .unwrap_or_else(|e| panic!("{name} ending at {cut} ({session:?}): {e}"));
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn unknown_kinds_and_methods() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for (at, line) in lines.iter().enumerate() {
            for changed in mutate::unknowns(&json_of(line).unwrap()) {
                let changed = mutate::write(&changed, NATURAL);
                check(
                    &format!("{name}:{at} as {changed}"),
                    &replaced(&lines, at, Some(changed.clone())),
                );
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn values_of_the_wrong_type() {
    let types = mutate::wrong_types();
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for (at, line) in lines.iter().enumerate() {
            let value = json_of(line).unwrap();
            for (p, path) in mutate::paths(&value).into_iter().enumerate() {
                // Every type for the small fixture; three per value for the big one.
                let chosen: Vec<&Value> = if name == "turn.jsonl" {
                    types.iter().collect()
                } else {
                    (0..3).map(|k| &types[(p * 3 + k) % types.len()]).collect()
                };
                for new in chosen {
                    let changed =
                        mutate::write(&mutate::set_at(&value, &path, new.clone()), NATURAL);
                    check(
                        &format!("{name}:{at} {path:?} = {new}"),
                        &replaced(&lines, at, Some(changed)),
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn every_line_twice_and_every_line_left_out() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        for at in 0..lines.len() {
            let mut twice = lines.clone();
            twice.insert(at, lines[at].clone());
            check(&format!("{name}:{at} twice"), &twice);
            check(
                &format!("{name}:{at} left out"),
                &replaced(&lines, at, None),
            );
        }
        let mut doubled = Vec::new();
        for line in &lines {
            doubled.push(line.clone());
            doubled.push(line.clone());
        }
        check(&format!("{name} all twice"), &doubled);
    }
}

#[test]
#[ignore = "nightly"]
fn crlf_blank_lines_and_no_last_newline() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        let mut mixed = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            mixed.extend_from_slice(line.as_bytes());
            mixed.extend_from_slice(match i % 4 {
                0 => b"\r\n".as_slice(),
                1 => b"\n\n",
                2 => b"\r\r\n",
                _ => b"\n \t\n",
            });
        }
        let mut no_newline = join(&lines, "\n");
        no_newline.pop();
        for (label, bytes) in [
            ("crlf", join(&lines, "\r\n")),
            ("mixed", mixed),
            ("no last newline", no_newline),
        ] {
            for session in [None, Some("s1")] {
                for sizes in [vec![1], vec![2, 3], vec![64], vec![1, 200]] {
                    bytes_diff(&bytes, session, &sizes)
                        .unwrap_or_else(|e| panic!("{name} {label}: {e}"));
                }
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn lines_over_a_small_limit() {
    for (name, fixture) in fixtures() {
        let bytes = join(&lines(fixture), "\r\n");
        for max in [0, 1, 50, 60, 100, 150, 160, 200, 400] {
            for sizes in [vec![bytes.len()], vec![7], vec![1, 50]] {
                stream_diff(&chunked(&bytes, &sizes), None, max)
                    .unwrap_or_else(|e| panic!("{name} limit {max} {sizes:?}: {e}"));
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn a_line_over_the_default_limit_and_one_at_it() {
    let max = LineBuffer::DEFAULT_MAX;
    let lines = lines(TURN);
    // A text update padded to exactly the limit, and one byte more.
    let shell = update_line(
        "s1",
        json!({"sessionUpdate": "agent_message_chunk",
                                         "content": {"type": "text", "text": ""}}),
    );
    let pad = |len: usize| {
        shell.replace(
            "\"text\":\"\"",
            &format!("\"text\":\"{}\"", "x".repeat(len - shell.len())),
        )
    };
    let at_limit = pad(max);
    let over = pad(max + 1);
    assert_eq!((at_limit.len(), over.len()), (max, max + 1));
    for (label, long) in [
        ("at the limit", at_limit),
        ("over the limit", over),
        ("junk over", "y".repeat(max + 2)),
    ] {
        let mut with = lines.clone();
        with.insert(3, long);
        let bytes = join(&with, "\r\n");
        for sizes in [vec![bytes.len()], vec![1 << 16], vec![1 << 20, 7]] {
            stream_diff(&chunked(&bytes, &sizes), None, max).unwrap_or_else(|e| {
                let e: String = e.chars().take(2000).collect();
                panic!("{label} {sizes:?}: {e}")
            });
        }
    }
}

/// The fixture line by line, with H7 sending each `session/prompt` before
/// the turn it ends, so replies end turns by id as in 0.5.
#[test]
#[ignore = "nightly"]
fn prompts_sent_by_id_end_their_turns() {
    for (name, fixture) in fixtures() {
        let lines = lines(fixture);
        let mut steps = Vec::new();
        let mut sent = false;
        for (at, line) in lines.iter().enumerate() {
            if !sent && let Some(id) = lines[at..].iter().find_map(|l| prompt_id(l)) {
                steps.push(Step::Prompt(id));
                sent = true;
            }
            if prompt_id(line).is_some() {
                sent = false;
            }
            steps.push(Step::Bytes(format!("{line}\n").into_bytes()));
        }
        let model = stream_diff(&steps, None, LineBuffer::DEFAULT_MAX)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            !model.applied.contains_key("PROMPT_REPLY"),
            "{name}: {:?}",
            model.applied
        );
    }
    // A failed prompt, a prompt reply with no stop reason, a reply to
    // another request with a stop reason.
    let error = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"boom"}}"#;
    let empty = r#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
    let other = r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#;
    let text = update_line(
        "s1",
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}),
    );
    for reply in [error, empty, other] {
        for before in [vec![], vec![text.clone()]] {
            let mut steps = vec![Step::Prompt(2)];
            for line in before.iter().map(String::as_str).chain([reply]) {
                steps.push(Step::Bytes(format!("{line}\n").into_bytes()));
            }
            for session in [None, Some("s1")] {
                stream_diff(&steps, session, LineBuffer::DEFAULT_MAX)
                    .unwrap_or_else(|e| panic!("{reply}: {e}"));
            }
        }
    }
}

/// The id of a line that is a `session/prompt` reply.
fn prompt_id(line: &str) -> Option<i64> {
    let value = json_of(line)?;
    value["result"]["stopReason"].as_str()?;
    value["id"].as_i64()
}

/// Regression (found by this test): a mode change is not part of a turn.
/// 0.5's pump ended a turn at EOF only while a prompt was out; 0.6 took
/// any update with events for a streaming turn, so an agent that confirmed
/// a mode (`current_mode_update` after `session/set_mode`, before any
/// prompt) and then exited got a failed turn that never existed.
#[test]
#[ignore = "nightly"]
fn regression_a_mode_change_then_eof_is_no_failed_turn() {
    let mode = update_line(
        "s1",
        json!({"sessionUpdate": "current_mode_update", "currentModeId": "yolo"}),
    );
    let bytes =
        format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"sessionId\":\"s1\"}}}}\n{mode}\n")
            .into_bytes();
    let mut parser = Lines::new(h7_backend_acp::AcpParser::new(None));
    let mut events = bodies(parser.feed(&bytes));
    events.extend(bodies(parser.finish()));
    assert_eq!(
        events,
        [h7_backend_contract::EventBody::ModeChanged {
            mode: "yolo".into()
        }]
    );
    bytes_diff(&bytes, None, &[1]).unwrap();
    // A mode change after a turn ended leaves nothing open either.
    let ended = r#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}"#;
    let lines: Vec<String> = [lines(TURN), vec![ended.to_owned(), mode.clone()]].concat();
    all_diffs(&lines, None, &[1]).unwrap();
}

/// Each case: a random mutation of a random fixture line, in random pieces.
fn mutation(lines: &[String], at: usize, op: u8, pick: usize) -> Vec<String> {
    let at = at % lines.len();
    let value = json_of(&lines[at]).unwrap();
    let paths = mutate::paths(&value);
    let path: Vec<Seg> = paths
        .get(pick % paths.len().max(1))
        .cloned()
        .unwrap_or_default();
    let line = match op % 7 {
        0 => Some(mutate::write(&mutate::drop_at(&value, &path), NATURAL)),
        1 => Some(mutate::write(
            &value,
            Order {
                reverse_keys: pick.is_multiple_of(2),
                reverse_arrays: pick.is_multiple_of(3),
            },
        )),
        2 => lines[at]
            .get(..pick % lines[at].len().max(1))
            .map(String::from),
        3 => {
            let unknowns = mutate::unknowns(&value);
            unknowns
                .get(pick % unknowns.len().max(1))
                .map(|v| mutate::write(v, NATURAL))
        }
        4 => {
            let types = mutate::wrong_types();
            Some(mutate::write(
                &mutate::set_at(&value, &path, types[pick % types.len()].clone()),
                NATURAL,
            ))
        }
        5 => {
            let mut out = lines.to_vec();
            out.insert(at, lines[at].clone());
            return out;
        }
        _ => None,
    };
    replaced(lines, at, line)
}

proptest! {
    #![proptest_config(config())]

    #[test]
    #[ignore = "nightly"]
    fn streams_agree_whatever_the_pieces(
        lines in strategies::lines(),
        crlf in any::<bool>(),
        session in strategies::start_session(),
        sizes in strategies::sizes(),
    ) {
        mapper_diff(&lines).map_err(TestCaseError::fail)?;
        let bytes = join(&lines, if crlf { "\r\n" } else { "\n" });
        bytes_diff(&bytes, session, &sizes).map_err(TestCaseError::fail)?;
    }

    #[test]
    #[ignore = "nightly"]
    fn scripted_prompts_agree(steps in strategies::script(), session in strategies::start_session()) {
        stream_diff(&steps, session, LineBuffer::DEFAULT_MAX).map_err(TestCaseError::fail)?;
    }

    #[test]
    #[ignore = "nightly"]
    fn small_limits_agree(lines in strategies::lines(), max in 0usize..300, sizes in strategies::sizes()) {
        let bytes = join(&lines, "\n");
        stream_diff(&chunked(&bytes, &sizes), None, max).map_err(TestCaseError::fail)?;
    }

    #[test]
    #[ignore = "nightly"]
    fn helpers_agree_on_any_json(value in strategies::any_json()) {
        helpers_diff(&value).map_err(TestCaseError::fail)?;
    }

    #[test]
    #[ignore = "nightly"]
    fn helpers_and_mappers_agree_on_acp_updates(updates in prop::collection::vec(strategies::update(), 0..30)) {
        let lines: Vec<String> = updates.into_iter().map(|u| {
            helpers_diff(&u).map(|()| update_line("s1", u))
        }).collect::<Result<_, _>>().map_err(TestCaseError::fail)?;
        mapper_diff(&lines).map_err(TestCaseError::fail)?;
    }

    #[test]
    #[ignore = "nightly"]
    fn fixture_mutations_agree(
        big in any::<bool>(),
        at in any::<usize>(),
        op in any::<u8>(),
        pick in any::<usize>(),
        sizes in strategies::sizes(),
        session in strategies::start_session(),
    ) {
        let lines = lines(if big { FROM_05 } else { TURN });
        let changed = mutation(&lines, at, op, pick);
        mapper_diff(&changed).map_err(TestCaseError::fail)?;
        for line in &changed {
            if let Some(value) = json_of(line) {
                helpers_diff(&value).map_err(TestCaseError::fail)?;
            }
        }
        bytes_diff(&join(&changed, "\n"), session, &sizes).map_err(TestCaseError::fail)?;
    }
}
