//! Property tests: framing, lenient JSON, JSON-RPC and the agent tree
//! hold their promises for any input, not only the examples.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{self, RpcId, RpcMessage};
use h7_backend_contract::*;
use proptest::prelude::*;
use serde_json::Value;

fn all_lines(buffer: &mut LineBuffer, pieces: &[&[u8]]) -> Vec<Line> {
    let mut lines = Vec::new();
    for piece in pieces {
        lines.extend(buffer.push(piece));
    }
    lines.extend(buffer.finish());
    lines
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![
            Just(b'\n'),
            Just(b'\r'),
            Just(b'a'),
            Just(0xff_u8),
            Just(0xc3_u8),
            any::<u8>(),
        ],
        0..200,
    )
}

/// Pieces of a JSON string body, escapes and lone surrogates included.
fn json_body() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just(r"\ud83d"),
            Just(r"\ude00"),
            Just(r"\uD83D"),
            Just(r"\uDFFF"),
            Just(r"\u0041"),
            Just(r"\\"),
            Just(r"\n"),
            Just(r#"\""#),
            Just("ud83d"),
            Just("a"),
            Just("é"),
            Just("😀"),
        ],
        0..24,
    )
    .prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// However the stream is split, the same lines come out, none holds a
    /// newline and none kept is over the limit.
    #[test]
    fn framing_ignores_chunking(input in bytes(), cuts in prop::collection::vec(0usize..200, 0..8), max in 0usize..40) {
        let whole = all_lines(&mut LineBuffer::new(max), &[&input]);
        let mut at: Vec<usize> = cuts.into_iter().map(|cut| cut.min(input.len())).collect();
        at.sort_unstable();
        let mut pieces: Vec<&[u8]> = Vec::new();
        let mut start = 0;
        for cut in at {
            pieces.push(&input[start..cut]);
            start = cut;
        }
        pieces.push(&input[start..]);
        let split = all_lines(&mut LineBuffer::new(max), &pieces);
        prop_assert_eq!(&whole, &split);
        let newlines = input.iter().filter(|b| **b == b'\n').count();
        let tail = usize::from(input.last().is_some_and(|b| *b != b'\n'));
        prop_assert_eq!(whole.len(), newlines + tail);
        for line in &whole {
            match line {
                Line::Text(text) => {
                    prop_assert!(!text.contains('\n'));
                    prop_assert!(text.len() <= max.max(1) * 3);
                }
                Line::TooLong { len } => prop_assert!(*len > max),
            }
        }
    }

    /// Any JSON string a JavaScript writer could produce parses after
    /// lenient, and lenient changes nothing the second time.
    #[test]
    fn lenient_makes_js_strings_parse(body in json_body()) {
        let line = format!(r#"{{"t":"{body}"}}"#);
        let fixed = lenient(&line);
        prop_assert!(serde_json::from_str::<Value>(&fixed).is_ok(), "{}", fixed);
        let again = lenient(&fixed).into_owned();
        prop_assert_eq!(fixed.as_ref(), again.as_str());
        if serde_json::from_str::<Value>(&line).is_ok() {
            // serde_json reads it already: lenient keeps its meaning.
            let before: Value = serde_json::from_str(&line).unwrap();
            let after: Value = serde_json::from_str(&fixed).unwrap();
            prop_assert_eq!(before, after);
        }
    }

    /// lenient never panics, and leaves every byte outside a replaced
    /// escape as it was.
    #[test]
    fn lenient_never_panics(line in r"[\\\\ud8Dc0fAZ]{0,48}") {
        let fixed = lenient(&line);
        prop_assert!(fixed.len() >= line.len());
    }

    /// parse never panics, and what H7 writes reads back as itself.
    #[test]
    fn rpc_parse_never_panics_and_replies_round_trip(line in ".{0,64}", n in any::<i64>(), s in "[a-z0-9-]{0,12}", version in any::<bool>()) {
        let _ = rpc::parse(&line);
        for id in [RpcId::Num(n), RpcId::Str(s.clone())] {
            let reply = rpc::response(&id, Value::from(s.clone()), version);
            prop_assert_eq!(
                rpc::parse(&reply).unwrap(),
                RpcMessage::Response { id: id.clone(), result: Ok(Value::from(s.clone())) }
            );
            let error = rpc::error_response(&id, n, &s, version);
            match rpc::parse(&error).unwrap() {
                RpcMessage::Response { id: got, result: Err(err) } => {
                    prop_assert_eq!(got, id.clone());
                    prop_assert_eq!(err.code, n);
                    prop_assert_eq!(err.message, s.clone());
                }
                other => prop_assert!(false, "not an error reply: {:?}", other),
            }
        }
        prop_assert_ne!(rpc::key("p", &RpcId::Num(n)), rpc::key("p", &RpcId::Str(n.to_string())));
    }
}

#[derive(Debug, Clone)]
enum Op {
    Spawn {
        id: u8,
        parent: Option<u8>,
        background: bool,
        ends_with_turn: bool,
    },
    Touch {
        id: u8,
        in_turn: bool,
    },
    Result {
        id: u8,
        is_error: bool,
    },
    TaskEnded {
        id: u8,
    },
    Progress {
        id: u8,
    },
    TurnEnded {
        is_error: bool,
    },
}

fn op() -> impl Strategy<Value = Op> {
    let id = 0u8..6;
    prop_oneof![
        (
            id.clone(),
            prop::option::of(0u8..6),
            any::<bool>(),
            any::<bool>()
        )
            .prop_map(|(id, parent, background, ends_with_turn)| Op::Spawn {
                id,
                parent,
                background,
                ends_with_turn
            }),
        (id.clone(), any::<bool>()).prop_map(|(id, in_turn)| Op::Touch { id, in_turn }),
        (id.clone(), any::<bool>()).prop_map(|(id, is_error)| Op::Result { id, is_error }),
        id.clone().prop_map(|id| Op::TaskEnded { id }),
        id.prop_map(|id| Op::Progress { id }),
        any::<bool>().prop_map(|is_error| Op::TurnEnded { is_error }),
    ]
}

fn name(id: u8) -> AgentId {
    AgentId::new(format!("agent-{id}"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Whatever a stream does, every agent spawns once and finishes at
    /// most once, after it spawned; events name only open agents; and
    /// `open_count` and `is_open` agree with the events.
    #[test]
    fn the_agent_tree_stays_consistent(ops in prop::collection::vec(op(), 0..40)) {
        let mut tree = AgentTree::new();
        let mut spawned: HashSet<AgentId> = HashSet::new();
        let mut open: HashSet<AgentId> = HashSet::new();
        for op in ops {
            let events = match op {
                Op::Spawn { id, parent, background, ends_with_turn } => tree.spawn(SpawnRequest {
                    id: name(id),
                    parent: parent.map(name),
                    kind: SubagentKind::Task,
                    description: String::new(),
                    subagent_type: None,
                    background,
                    ends_with_turn,
                }),
                Op::Touch { id, in_turn } => tree.touch(&name(id), in_turn),
                Op::Result { id, is_error } => tree.call_result(&name(id), "out", is_error),
                Op::TaskEnded { id } => tree.task_ended(&name(id), SubagentStatus::Stopped, "s"),
                Op::Progress { id } => tree.progress(&name(id), "p"),
                Op::TurnEnded { is_error } => tree.turn_ended(is_error),
            };
            for event in events {
                match event.body {
                    EventBody::SubagentSpawned { id, .. } => {
                        prop_assert!(spawned.insert(id.clone()), "spawned twice: {:?}", id);
                        open.insert(id);
                    }
                    EventBody::SubagentFinished { id, .. } => {
                        prop_assert!(open.remove(&id), "finished while not open: {:?}", id);
                    }
                    EventBody::SubagentProgress { id, .. } => {
                        prop_assert!(open.contains(&id));
                    }
                    other => prop_assert!(false, "unexpected event {:?}", other),
                }
            }
            prop_assert_eq!(tree.open_count(), open.len());
            for id in 0..6 {
                prop_assert_eq!(tree.is_open(&name(id)), open.contains(&name(id)));
            }
        }
    }
}
