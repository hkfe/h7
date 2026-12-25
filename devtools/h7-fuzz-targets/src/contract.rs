//! Targets for h7-backend-contract: every decoder in it checked against
//! a model, not only for panics.

use std::collections::HashSet;

use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{self, RpcError, RpcMessage};
use h7_backend_contract::{
    AgentId, AgentTree, BackendEvent, EventBody, Line, LineBuffer, LineHandler, Lines,
    SpawnRequest, StreamParser, SubagentKind, SubagentStatus, TurnStatus, Usage, codes, opens_turn,
    replay,
};
use serde_json::{Value, json};

/// Reads an input a byte at a time; zeros once it runs out.
struct Cursor<'a> {
    data: &'a [u8],
}

impl Cursor<'_> {
    fn byte(&mut self) -> u8 {
        match self.data.split_first() {
            Some((first, rest)) => {
                self.data = rest;
                *first
            }
            None => 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// The lines of `data` as the contract defines them: cut at `\n`, one
/// trailing `\r` dropped, too long past `max` bytes (the reported length
/// counts that `\r`).
pub fn model_lines(data: &[u8], max: usize) -> Vec<Line> {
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

/// The first byte is the line limit, the second the chunk size, the rest
/// the stream: the lines must match the model however it is split.
pub fn contract_lines(data: &[u8]) {
    let [max, chunk, stream @ ..] = data else {
        return;
    };
    let max = usize::from(*max % 32);
    let chunk = usize::from(*chunk).max(1);
    let mut buffer = LineBuffer::new(max);
    let mut got = Vec::new();
    for piece in stream.chunks(chunk) {
        got.extend(buffer.push(piece));
    }
    got.extend(buffer.finish());
    assert_eq!(got, model_lines(stream, max), "max {max}, chunk {chunk}");
    assert_eq!(buffer.finish(), None, "a second finish gave a line");
}

/// Valid JSON is left as it is, and lenient output of a JSON string made
/// of UTF-16 escapes always parses, to the lossy decoding of the units.
pub fn contract_lenient(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let fixed = lenient(&text);
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        let after = serde_json::from_str::<Value>(&fixed);
        assert_eq!(after.ok(), Some(value), "lenient changed valid JSON");
    }
    let (json, units) = escaped_string(data);
    let value: Value = match serde_json::from_str(&lenient(&json)) {
        Ok(value) => value,
        Err(e) => panic!("lenient output of {json:?} does not parse: {e}"),
    };
    assert_eq!(
        value["t"].as_str(),
        Some(String::from_utf16_lossy(&units).as_str()),
        "{json:?}"
    );
}

/// `{"t":"..."}` of the UTF-16 units `data` encodes, each written as a
/// `\u` escape in either case, as a short escape or as itself.
pub fn escaped_string(data: &[u8]) -> (String, Vec<u16>) {
    let mut json = String::from(r#"{"t":""#);
    let mut units = Vec::new();
    for pair in data.chunks(2) {
        let style = pair[0] >> 6;
        let unit = match pair {
            [a, b] => {
                // Bias toward surrogates and the characters JSON escapes.
                match a & 0x30 {
                    0x00 => 0xD800 | (u16::from(a & 0x07) << 8) | u16::from(*b),
                    0x10 => 0xDC00 | (u16::from(a & 0x03) << 8) | u16::from(*b),
                    0x20 => u16::from(*b & 0x7F),
                    _ => u16::from_be_bytes([*a, *b]),
                }
            }
            [a] => u16::from(*a & 0x7F),
            _ => continue,
        };
        units.push(unit);
        push_unit(&mut json, unit, style);
    }
    json.push_str("\"}");
    (json, units)
}

fn push_unit(json: &mut String, unit: u16, style: u8) {
    let plain = char::from_u32(u32::from(unit)).filter(|_| style == 0);
    match plain {
        Some('"') => json.push_str("\\\""),
        Some('\\') => json.push_str("\\\\"),
        Some(c) if u32::from(c) >= 0x20 => json.push(c),
        _ if style == 1 => json.push_str(&format!("\\u{unit:04X}")),
        _ => json.push_str(&format!("\\u{unit:04x}")),
    }
}

/// Any line parses or is refused; a request's id comes back unchanged in
/// both kinds of reply H7 writes.
pub fn contract_rpc(data: &[u8]) {
    let line = String::from_utf8_lossy(data);
    let Ok(message) = rpc::parse(&line) else {
        return;
    };
    let id = match message {
        RpcMessage::Request { id, .. } => id,
        RpcMessage::Response { id, .. } => id,
        RpcMessage::Notification { .. } => return,
    };
    check_replies(&id, &line);
}

/// H7's own replies to `id` read back as replies to `id`.
pub fn check_replies(id: &rpc::RpcId, context: &str) {
    for version in [false, true] {
        let ok = rpc::response(id, json!({"r": [1, "two", null]}), version);
        assert_eq!(
            rpc::parse(&ok),
            Ok(RpcMessage::Response {
                id: id.clone(),
                result: Ok(json!({"r": [1, "two", null]})),
            }),
            "{context}"
        );
        let err = rpc::error_response(id, -32601, context, version);
        assert_eq!(
            rpc::parse(&err),
            Ok(RpcMessage::Response {
                id: id.clone(),
                result: Err(RpcError {
                    code: -32601,
                    message: context.to_owned(),
                    data: None,
                }),
            }),
            "{context}"
        );
    }
}

/// A [`BackendEvent`] read from JSON writes JSON that reads back as it.
pub fn contract_event_json(data: &[u8]) {
    let Ok(event) = serde_json::from_slice::<BackendEvent>(data) else {
        return;
    };
    let text = match serde_json::to_string(&event) {
        Ok(text) => text,
        Err(e) => panic!("{event:?} does not serialize: {e}"),
    };
    let again: BackendEvent = match serde_json::from_str(&text) {
        Ok(again) => again,
        Err(e) => panic!("{text} does not read back: {e}"),
    };
    assert_eq!(again, event, "{text}");
}

/// One call on an [`AgentTree`].
#[derive(Debug, Clone)]
pub enum AgentOp {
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
    CallResult {
        id: u8,
        output: String,
        is_error: bool,
    },
    TaskEnded {
        id: u8,
        status: SubagentStatus,
        summary: String,
    },
    Progress {
        id: u8,
        summary: String,
    },
    Alias {
        other: u8,
        id: u8,
    },
    TurnEnded {
        is_error: bool,
    },
}

/// The few agent names the ops use, so they meet often.
pub const AGENTS: u8 = 6;

pub fn agent(n: u8) -> AgentId {
    if n % 4 == 3 {
        AgentId::new(format!("forked-command-{n}"))
    } else {
        AgentId::new(format!("a{n}"))
    }
}

/// Text with multibyte characters around the 200-byte cut.
fn summary(c: &mut Cursor<'_>) -> String {
    let len = usize::from(c.byte()) * 2;
    let mut text = String::new();
    for i in 0..len {
        text.push(match (c.byte() % 4, i % 7) {
            (0, _) => 'é',
            (1, _) => '\u{1f600}',
            (_, 0) => '\n',
            _ => 'x',
        });
    }
    text
}

pub fn agent_ops(data: &[u8]) -> Vec<AgentOp> {
    let mut c = Cursor { data };
    let mut ops = Vec::new();
    while !c.is_empty() && ops.len() < 256 {
        let op = c.byte();
        let id = c.byte() % AGENTS;
        let flags = c.byte();
        ops.push(match op % 7 {
            0 => AgentOp::Spawn {
                id,
                parent: (flags & 1 == 1).then_some((flags >> 4) % AGENTS),
                background: flags & 2 == 2,
                ends_with_turn: flags & 4 == 4,
            },
            1 => AgentOp::Touch {
                id,
                in_turn: flags & 1 == 1,
            },
            2 => AgentOp::CallResult {
                id,
                output: summary(&mut c),
                is_error: flags & 1 == 1,
            },
            3 => AgentOp::TaskEnded {
                id,
                status: match flags % 4 {
                    0 => SubagentStatus::Completed,
                    1 => SubagentStatus::Failed,
                    2 => SubagentStatus::Stopped,
                    _ => SubagentStatus::Interrupted,
                },
                summary: summary(&mut c),
            },
            4 => AgentOp::Progress {
                id,
                summary: summary(&mut c),
            },
            5 => AgentOp::Alias {
                other: flags % (AGENTS + 2),
                id,
            },
            _ => AgentOp::TurnEnded {
                is_error: flags & 1 == 1,
            },
        });
    }
    ops
}

/// Runs `ops` on a tree and checks what its events say against what it
/// reports: every agent spawns once, never as its own child, and finishes
/// at most once, before its parent when both end in one call; the tree's
/// open set is the spawned agents not yet finished.
pub fn check_agent_ops(ops: &[AgentOp]) {
    let mut tree = AgentTree::new();
    let mut spawned: HashSet<AgentId> = HashSet::new();
    let mut finished: HashSet<AgentId> = HashSet::new();
    for (step, op) in ops.iter().enumerate() {
        let events = match op.clone() {
            AgentOp::Spawn {
                id,
                parent,
                background,
                ends_with_turn,
            } => tree.spawn(SpawnRequest {
                id: agent(id),
                parent: parent.map(agent),
                kind: SubagentKind::Task,
                description: String::new(),
                subagent_type: None,
                background,
                ends_with_turn,
            }),
            AgentOp::Touch { id, in_turn } => tree.touch(&agent(id), in_turn),
            AgentOp::CallResult {
                id,
                output,
                is_error,
            } => tree.call_result(&agent(id), &output, is_error),
            AgentOp::TaskEnded {
                id,
                status,
                summary,
            } => {
                let was_open = tree.is_open(&agent(id));
                let events = tree.task_ended(&agent(id), status, &summary);
                assert!(!tree.is_open(&agent(id)), "step {step}: still open");
                assert_eq!(was_open, !events.is_empty(), "step {step}");
                events
            }
            AgentOp::Progress { id, summary } => {
                let events = tree.progress(&agent(id), &summary);
                for event in &events {
                    if let EventBody::SubagentProgress { summary: cut, .. } = &event.body {
                        assert!(cut.len() <= 200 && summary.starts_with(cut.as_str()));
                    }
                }
                events
            }
            AgentOp::Alias { other, id } => {
                let other_name = agent(other).0;
                tree.alias(&other_name, &agent(id));
                if other != id {
                    assert_eq!(tree.resolve(&other_name), Some(agent(id)), "step {step}");
                }
                Vec::new()
            }
            AgentOp::TurnEnded { is_error } => tree.turn_ended(is_error),
        };
        let mut ended_now: HashSet<AgentId> = HashSet::new();
        for event in events {
            match event.body {
                EventBody::SubagentSpawned { id, .. } => {
                    assert_ne!(event.agent.as_ref(), Some(&id), "step {step}: own parent");
                    assert!(
                        spawned.insert(id.clone()),
                        "step {step}: {id:?} spawned twice"
                    );
                }
                EventBody::SubagentFinished { id, result, .. } => {
                    assert!(result.len() <= 200, "step {step}: result too long");
                    assert!(spawned.contains(&id), "step {step}: {id:?} never spawned");
                    assert!(
                        finished.insert(id.clone()),
                        "step {step}: {id:?} ended twice"
                    );
                    assert_ne!(event.agent.as_ref(), Some(&id), "step {step}: own parent");
                    // Children end before their parent, within one call.
                    if let Some(parent) = &event.agent {
                        assert!(
                            !ended_now.contains(parent),
                            "step {step}: {id:?} ended after its parent {parent:?}"
                        );
                    }
                    ended_now.insert(id);
                }
                EventBody::SubagentProgress { id, .. } => {
                    assert!(
                        spawned.contains(&id) && !finished.contains(&id),
                        "step {step}"
                    );
                }
                _ => panic!("step {step}: unexpected event {:?}", event.body),
            }
        }
        let open: HashSet<&AgentId> = spawned.difference(&finished).collect();
        for n in 0..AGENTS {
            assert_eq!(
                tree.is_open(&agent(n)),
                open.contains(&agent(n)),
                "step {step}: open set of {:?}",
                agent(n)
            );
        }
        assert_eq!(tree.open_count(), open.len(), "step {step}");
    }
}

pub fn contract_agents(data: &[u8]) {
    check_agent_ops(&agent_ops(data));
}

/// A toy line format: `e` ends the turn, `S` starts one, `f` fails it,
/// `m` changes the model, `s...` is a subagent's text, anything else main
/// text.
#[derive(Debug, Default)]
pub struct Toy;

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

/// The first byte is the line limit, the second the chunk size: events
/// do not depend on the split, and main-agent turns open before their
/// first event and alternate with their ends.
pub fn contract_parser(data: &[u8]) {
    let [max, chunk, stream @ ..] = data else {
        return;
    };
    let max = usize::from(*max).max(1);
    let whole = replay(&mut Lines::with_max(Toy, max), stream, stream.len());
    let split = replay(&mut Lines::with_max(Toy, max), stream, usize::from(*chunk));
    assert_eq!(whole, split, "chunk {chunk}");
    let mut parser = Lines::with_max(Toy, max);
    let mut fed = parser.feed(stream);
    fed.extend(parser.finish());
    assert_eq!(fed, whole);
    check_turns(&whole);
}

pub fn check_turns(events: &[BackendEvent]) {
    let mut open = false;
    for (i, event) in events.iter().enumerate() {
        if event.agent.is_some() {
            continue;
        }
        match &event.body {
            EventBody::TurnStarted => {
                assert!(!open, "event {i}: a second turn start");
                open = true;
            }
            EventBody::TurnEnded { .. } => {
                assert!(open, "event {i}: a turn ended that never started");
                open = false;
            }
            body if opens_turn(body) => assert!(open, "event {i}: {body:?} outside a turn"),
            _ => {}
        }
    }
}
