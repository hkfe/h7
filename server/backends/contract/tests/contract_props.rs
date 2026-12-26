//! Properties of every decoder in the contract: line framing against a
//! model whatever the chunks, the surrogate repair, JSON-RPC replies read
//! back, events through JSON, turn gating and the subagent tree.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{self, RpcError, RpcId, RpcMessage};
use h7_backend_contract::*;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::RngSeed;
use serde_json::{Value, json};

/// `PROPTEST_CASES` when set (the nightly job sets 20000), else `n`.
/// Inlined until the shared test-support helper lands.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(n)
}

/// A few cases with a fixed seed in the PR gate. A long run (`PROPTEST_CASES`
/// set) keeps a random seed so each night explores new cases, unless
/// `PROPTEST_RNG_SEED` pins one.
fn config() -> ProptestConfig {
    let long_run = std::env::var_os("PROPTEST_CASES").is_some();
    let rng_seed = match ProptestConfig::default().rng_seed {
        RngSeed::Random if !long_run => RngSeed::Fixed(7),
        seed => seed,
    };
    ProptestConfig {
        rng_seed,
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases(32))
    }
}

/// The lines of `data` as the contract defines them (see `LineBuffer`).
fn model_lines(data: &[u8], max: usize) -> Vec<Line> {
    let mut pieces: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    if pieces.last().is_some_and(|last| last.is_empty()) {
        pieces.pop();
    }
    pieces
        .into_iter()
        .map(|raw| {
            let text = raw.strip_suffix(b"\r").unwrap_or(raw);
            if text.len() > max {
                Line::TooLong { len: raw.len() }
            } else {
                Line::Text(String::from_utf8_lossy(text).into_owned())
            }
        })
        .collect()
}

fn stream_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![
            4 => select(b"ab\r\n".to_vec()),
            1 => any::<u8>(),
        ],
        0..120,
    )
}

/// Cut points for a stream.
fn chunks() -> impl Strategy<Value = Vec<usize>> {
    prop::collection::vec(1usize..20, 1..10)
}

fn split<'a>(mut data: &'a [u8], sizes: &[usize]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    while !data.is_empty() {
        let n = sizes[i % sizes.len()].min(data.len());
        out.push(&data[..n]);
        data = &data[n..];
        i += 1;
    }
    out
}

/// A JSON string of UTF-16 units: each written as itself where it can be,
/// as a `\u` escape in either case or as a short escape.
fn escaped(units: &[(u16, u8)]) -> String {
    let mut json = String::from(r#"{"t":""#);
    for &(unit, style) in units {
        let plain = char::from_u32(u32::from(unit)).filter(|_| style % 3 == 0);
        match plain {
            Some('"') => json.push_str("\\\""),
            Some('\\') => json.push_str("\\\\"),
            Some(c) if u32::from(c) >= 0x20 => json.push(c),
            _ if style % 3 == 1 => json.push_str(&format!("\\u{unit:04X}")),
            _ => json.push_str(&format!("\\u{unit:04x}")),
        }
    }
    json.push_str("\"}");
    json
}

fn unit() -> impl Strategy<Value = u16> {
    prop_oneof![
        3 => 0xD800u16..=0xDFFF,
        2 => select(vec![0x5C_u16, 0x22, 0x75, 0x64, 0x44, 0x0A, 0x41]),
        2 => any::<u16>(),
    ]
}

/// JSON with no floats (serde_json reads them back exactly, but the
/// replies under test are about ids and shapes).
fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        "\\PC{0,8}".prop_map(Value::String),
        select(vec!["\\ud83d", "\u{1f600}", "\\", "\""]).prop_map(|s| json!(s)),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{0,3}", inner, 0..4)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

fn rpc_id() -> impl Strategy<Value = RpcId> {
    prop_oneof![
        any::<i64>().prop_map(RpcId::Num),
        "\\PC{0,8}".prop_map(RpcId::Str),
        select(vec!["1", "-1", "", "null", "1.5"]).prop_map(|s| RpcId::Str(s.into())),
    ]
}

fn finite() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>().prop_filter("finite", |f| f.is_finite()),
        select(vec![0.0, -0.0, 0.1, 1e-300, f64::MAX, f64::MIN_POSITIVE]),
    ]
}

fn opt_text() -> impl Strategy<Value = Option<String>> {
    prop::option::of("\\PC{0,6}")
}

fn event_body() -> impl Strategy<Value = EventBody> {
    prop_oneof![
        "\\PC{0,8}".prop_map(|text| EventBody::TextDelta { text }),
        Just(EventBody::TurnStarted),
        Just(EventBody::ThinkingStarted),
        ("\\PC{0,4}", "\\PC{0,4}", json_value())
            .prop_map(|(id, name, input)| EventBody::ToolCall { id, name, input }),
        (
            select(vec![Level::Info, Level::Warn, Level::Error]),
            opt_text(),
            "\\PC{0,6}",
            opt_text(),
            opt_text()
        )
            .prop_map(|(level, code, text, cause, next)| EventBody::Notice {
                level,
                code,
                text,
                cause,
                next
            }),
        (
            prop::option::of(finite()),
            prop::option::of(finite()),
            prop::option::of(any::<u64>()),
            any::<bool>()
        )
            .prop_map(|(session, weekly, resets_at_ms, limited)| {
                EventBody::Limits(Limits {
                    session,
                    weekly,
                    resets_at_ms,
                    limited,
                })
            }),
        (
            any::<[u64; 4]>(),
            json_value(),
            prop::option::of(finite()),
            any::<[u64; 3]>()
        )
            .prop_map(|(tokens, raw, cost_usd, [a, b, c])| EventBody::TurnEnded {
                status: TurnStatus::Failed,
                usage: Usage {
                    input_tokens: tokens[0],
                    output_tokens: tokens[1],
                    cache_read_tokens: tokens[2],
                    cache_write_tokens: tokens[3],
                    raw,
                },
                context_tokens: a,
                context_window: b,
                cost_usd,
                duration_ms: c,
            }),
        ("\\PC{0,4}", "\\PC{0,6}").prop_map(|(id, result)| EventBody::SubagentFinished {
            id: AgentId::new(id),
            status: SubagentStatus::Interrupted,
            result
        }),
        ("\\PC{0,4}", json_value(), opt_text()).prop_map(|(event, input, tool_use_id)| {
            EventBody::Hook {
                event,
                input,
                tool_use_id,
            }
        }),
    ]
}

/// One call on an [`AgentTree`].
#[derive(Debug, Clone)]
enum Op {
    Spawn(u8, Option<u8>, bool, bool),
    Touch(u8, bool),
    CallResult(u8, String, bool),
    TaskEnded(u8, SubagentStatus, String),
    Progress(u8, String),
    Alias(u8, u8),
    TurnEnded(bool),
}

const AGENTS: u8 = 6;

fn agent(n: u8) -> AgentId {
    if n % 4 == 3 {
        AgentId::new(format!("forked-command-{n}"))
    } else {
        AgentId::new(format!("a{n}"))
    }
}

fn summary() -> impl Strategy<Value = String> {
    prop::collection::vec(select(vec!["x", "é", "\u{1f600}", "\n", " "]), 0..260)
        .prop_map(|parts| parts.concat())
}

fn op() -> impl Strategy<Value = Op> {
    let id = 0..AGENTS;
    prop_oneof![
        3 => (id.clone(), prop::option::of(0..AGENTS), any::<bool>(), any::<bool>())
            .prop_map(|(i, p, b, e)| Op::Spawn(i, p, b, e)),
        1 => (id.clone(), any::<bool>()).prop_map(|(i, t)| Op::Touch(i, t)),
        2 => (id.clone(), summary(), any::<bool>()).prop_map(|(i, s, e)| Op::CallResult(i, s, e)),
        2 => (
            id.clone(),
            select(vec![
                SubagentStatus::Completed,
                SubagentStatus::Failed,
                SubagentStatus::Stopped,
                SubagentStatus::Interrupted
            ]),
            summary()
        )
            .prop_map(|(i, st, s)| Op::TaskEnded(i, st, s)),
        1 => (id.clone(), summary()).prop_map(|(i, s)| Op::Progress(i, s)),
        1 => (0..AGENTS + 2, id).prop_map(|(o, i)| Op::Alias(o, i)),
        1 => any::<bool>().prop_map(Op::TurnEnded),
    ]
}

/// Every agent spawns once, never as its own child, and finishes at most
/// once, before its parent when both end in one call; the tree's open set
/// is the spawned agents not yet finished.
fn check_tree(ops: &[Op]) -> Result<(), TestCaseError> {
    let mut tree = AgentTree::new();
    let mut spawned: HashSet<AgentId> = HashSet::new();
    let mut finished: HashSet<AgentId> = HashSet::new();
    for (step, op) in ops.iter().enumerate() {
        let events = match op.clone() {
            Op::Spawn(id, parent, background, ends_with_turn) => tree.spawn(SpawnRequest {
                id: agent(id),
                parent: parent.map(agent),
                kind: SubagentKind::Task,
                description: String::new(),
                subagent_type: None,
                background,
                ends_with_turn,
            }),
            Op::Touch(id, in_turn) => tree.touch(&agent(id), in_turn),
            Op::CallResult(id, output, is_error) => tree.call_result(&agent(id), &output, is_error),
            Op::TaskEnded(id, status, summary) => {
                let was_open = tree.is_open(&agent(id));
                let events = tree.task_ended(&agent(id), status, &summary);
                prop_assert!(!tree.is_open(&agent(id)), "step {}", step);
                prop_assert_eq!(was_open, !events.is_empty(), "step {}", step);
                events
            }
            Op::Progress(id, summary) => {
                let events = tree.progress(&agent(id), &summary);
                for event in &events {
                    if let EventBody::SubagentProgress { summary: cut, .. } = &event.body {
                        prop_assert!(cut.len() <= agents::MAX_RESULT);
                        prop_assert!(summary.starts_with(cut.as_str()));
                    }
                }
                events
            }
            Op::Alias(other, id) => {
                let name = agent(other).0;
                tree.alias(&name, &agent(id));
                if other != id {
                    prop_assert_eq!(tree.resolve(&name), Some(agent(id)));
                }
                Vec::new()
            }
            Op::TurnEnded(is_error) => tree.turn_ended(is_error),
        };
        let mut ended_now: HashSet<AgentId> = HashSet::new();
        for event in events {
            match event.body {
                EventBody::SubagentSpawned { id, .. } => {
                    prop_assert_ne!(event.agent.as_ref(), Some(&id), "step {}: own parent", step);
                    prop_assert!(spawned.insert(id.clone()), "step {}: spawned twice", step);
                }
                EventBody::SubagentFinished { id, result, .. } => {
                    prop_assert!(result.len() <= agents::MAX_RESULT);
                    prop_assert!(spawned.contains(&id), "step {}: never spawned", step);
                    prop_assert!(finished.insert(id.clone()), "step {}: ended twice", step);
                    prop_assert_ne!(event.agent.as_ref(), Some(&id), "step {}: own parent", step);
                    if let Some(parent) = &event.agent {
                        prop_assert!(
                            !ended_now.contains(parent),
                            "step {}: {:?} ended after its parent {:?}",
                            step,
                            id,
                            parent
                        );
                    }
                    ended_now.insert(id);
                }
                EventBody::SubagentProgress { id, .. } => {
                    prop_assert!(spawned.contains(&id) && !finished.contains(&id));
                }
                other => prop_assert!(false, "step {}: unexpected {:?}", step, other),
            }
        }
        let open: HashSet<&AgentId> = spawned.difference(&finished).collect();
        for n in 0..AGENTS {
            prop_assert_eq!(
                tree.is_open(&agent(n)),
                open.contains(&agent(n)),
                "step {}",
                step
            );
        }
        prop_assert_eq!(tree.open_count(), open.len(), "step {}", step);
    }
    Ok(())
}

/// `e` ends the turn, `S` starts one, `f` fails it, `m` changes the
/// model, `s...` is a subagent's text, anything else main text.
struct Toy;

impl LineHandler for Toy {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let body = match line.as_bytes().first() {
            Some(b'e') => EventBody::TurnEnded {
                status: TurnStatus::Completed,
                usage: Usage::default(),
                context_tokens: 0,
                context_window: 0,
                cost_usd: None,
                duration_ms: 0,
            },
            Some(b'S') => EventBody::TurnStarted,
            Some(b'f') => EventBody::warn(codes::TURN_FAILED, line.to_owned()),
            Some(b'm') => EventBody::ModelChanged {
                model: line.to_owned(),
            },
            Some(b's') => {
                return vec![BackendEvent::sub(
                    AgentId::new("sub"),
                    EventBody::Text { text: line.into() },
                )];
            }
            _ => EventBody::Text { text: line.into() },
        };
        vec![BackendEvent::main(body)]
    }
}

fn toy_stream() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        select(vec![
            "e\n",
            "S\n",
            "f\n",
            "m\n",
            "sx\n",
            "hi\n",
            "\r\n",
            "long line\n",
            "e",
        ]),
        0..30,
    )
    .prop_map(|parts| parts.concat().into_bytes())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn lines_match_the_model_whatever_the_chunks(
        data in stream_bytes(),
        max in 0usize..12,
        sizes in chunks(),
    ) {
        let mut buffer = LineBuffer::new(max);
        let mut got = Vec::new();
        for piece in split(&data, &sizes) {
            got.extend(buffer.push(piece));
        }
        got.extend(buffer.finish());
        prop_assert_eq!(got, model_lines(&data, max));
        prop_assert_eq!(buffer.finish(), None);
    }

    #[test]
    fn lenient_output_of_utf16_escapes_parses_to_their_lossy_decoding(
        units in prop::collection::vec((unit(), any::<u8>()), 0..24),
    ) {
        let json = escaped(&units);
        let value: Value = serde_json::from_str(&lenient(&json))
            .map_err(|e| TestCaseError::fail(format!("{json:?}: {e}")))?;
        let plain: Vec<u16> = units.iter().map(|(unit, _)| *unit).collect();
        let lossy = String::from_utf16_lossy(&plain);
        prop_assert_eq!(value["t"].as_str(), Some(lossy.as_str()));
    }

    #[test]
    fn lenient_keeps_valid_json_as_it_is(value in json_value()) {
        let text = value.to_string();
        let fixed = lenient(&text);
        prop_assert_eq!(fixed.as_ref(), text.as_str());
    }

    #[test]
    fn lenient_never_breaks_a_line_serde_json_reads(text in "\\PC{0,40}") {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            let fixed: Value = serde_json::from_str(&lenient(&text)).unwrap();
            prop_assert_eq!(fixed, value);
        }
    }

    #[test]
    fn rpc_parse_never_panics(text in "\\PC{0,60}") {
        let _ = rpc::parse(&text);
    }

    #[test]
    fn replies_read_back_as_replies_to_their_id(
        id in rpc_id(),
        result in json_value(),
        code in any::<i64>(),
        message in "\\PC{0,12}",
        version in any::<bool>(),
    ) {
        prop_assert_eq!(
            rpc::parse(&rpc::response(&id, result.clone(), version)),
            Ok(RpcMessage::Response { id: id.clone(), result: Ok(result) })
        );
        prop_assert_eq!(
            rpc::parse(&rpc::error_response(&id, code, &message, version)),
            Ok(RpcMessage::Response {
                id,
                result: Err(RpcError { code, message, data: None }),
            })
        );
    }

    #[test]
    fn requests_and_notifications_read_back(
        id in prop::option::of(rpc_id()),
        method in "\\PC{0,10}",
        params in json_value(),
    ) {
        let line = match &id {
            Some(id) => json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            None => json!({"method": method, "params": params}),
        };
        let expected = match id {
            Some(id) => RpcMessage::Request { id, method, params },
            None => RpcMessage::Notification { method, params },
        };
        prop_assert_eq!(rpc::parse(&line.to_string()), Ok(expected));
    }

    #[test]
    fn rpc_keys_never_collide(a in rpc_id(), b in rpc_id()) {
        prop_assert_eq!(rpc::key("p", &a) == rpc::key("p", &b), a == b);
    }

    #[test]
    fn events_read_back_through_json(
        agent in prop::option::of("\\PC{0,4}"),
        body in event_body(),
    ) {
        let event = BackendEvent::of(agent.map(AgentId::new), body);
        let text = serde_json::to_string(&event).unwrap();
        let again: BackendEvent = serde_json::from_str(&text)
            .map_err(|e| TestCaseError::fail(format!("{text}: {e}")))?;
        prop_assert_eq!(again, event);
    }

    #[test]
    fn the_subagent_tree_keeps_its_invariants(ops in prop::collection::vec(op(), 0..60)) {
        check_tree(&ops)?;
    }

    #[test]
    fn turns_gate_the_same_whatever_the_chunks(
        data in toy_stream(),
        max in 1usize..12,
        chunk in 1usize..8,
    ) {
        let whole = replay(&mut Lines::with_max(Toy, max), &data, data.len());
        let split = replay(&mut Lines::with_max(Toy, max), &data, chunk);
        prop_assert_eq!(&whole, &split);
        let mut open = false;
        for event in whole.iter().filter(|event| event.agent.is_none()) {
            match &event.body {
                EventBody::TurnStarted => {
                    prop_assert!(!open, "a second turn start");
                    open = true;
                }
                EventBody::TurnEnded { .. } => {
                    prop_assert!(open, "an end with no start");
                    open = false;
                }
                body if opens_turn(body) => prop_assert!(open, "{:?} outside a turn", body),
                _ => {}
            }
        }
    }
}
