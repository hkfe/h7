#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::CodexParser;
use h7_backend_contract::*;
use serde_json::json;

const COLLAB: &[u8] = include_bytes!("fixtures/codex-0.178.0/collab.jsonl");

fn tagged(events: Vec<BackendEvent>) -> Vec<(Option<String>, EventBody)> {
    events
        .into_iter()
        .map(|e| (e.agent.map(|a| a.0), e.body))
        .collect()
}

fn ended(duration_ms: u64) -> EventBody {
    EventBody::TurnEnded {
        status: TurnStatus::Completed,
        usage: Usage {
            raw: json!({}),
            ..Usage::default()
        },
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms,
    }
}

#[test]
fn a_collaboration_agent_is_a_mirrored_child_with_its_own_stream() {
    let events = tagged(replay(
        &mut Lines::new(CodexParser::new(None, 0)),
        COLLAB,
        64,
    ));
    let main = |body: EventBody| (None, body);
    let child = |body: EventBody| (Some("c1".to_string()), body);
    assert_eq!(
        events,
        [
            main(EventBody::TurnStarted),
            main(EventBody::ToolCall {
                id: "s1".into(),
                name: "Agent".into(),
                input: json!({"tool": "spawnAgent", "prompt": "Read the tests.", "receivers": []})
            }),
            main(EventBody::ToolResult {
                id: "s1".into(),
                output: "c1".into(),
                is_error: false
            }),
            main(EventBody::SubagentSpawned {
                id: AgentId::new("c1"),
                kind: SubagentKind::Peer,
                description: "Read the tests.".into(),
                subagent_type: None,
                background: false,
                implicit: false
            }),
            child(EventBody::TurnStarted),
            child(EventBody::TextDelta {
                text: "Tests cover the parser.".into()
            }),
            child(EventBody::Text {
                text: "Tests cover the parser.".into()
            }),
            child(ended(300)),
            main(EventBody::ToolCall {
                id: "w1".into(),
                name: "Agent".into(),
                input: json!({"tool": "closeAgent", "prompt": null, "receivers": ["c1"]})
            }),
            main(EventBody::ToolResult {
                id: "w1".into(),
                output: "c1".into(),
                is_error: false
            }),
            main(EventBody::SubagentFinished {
                id: AgentId::new("c1"),
                status: SubagentStatus::Completed,
                result: "Tests cover the parser.".into()
            }),
            main(EventBody::Text {
                text: "Done.".into()
            }),
            main(ended(900)),
        ]
    );
}

#[test]
fn a_child_still_open_ends_with_the_main_turn() {
    let cut: Vec<&[u8]> = COLLAB
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .collect();
    // Keep everything but the closeAgent lines (9 and 10).
    let mut input = Vec::new();
    for (i, line) in cut.iter().enumerate() {
        if i != 8 && i != 9 {
            input.extend_from_slice(line);
            input.push(b'\n');
        }
    }
    let events = tagged(replay(
        &mut Lines::new(CodexParser::new(None, 0)),
        &input,
        4096,
    ));
    let end = events
        .iter()
        .position(|(a, b)| a.is_none() && matches!(b, EventBody::TurnEnded { .. }))
        .unwrap();
    assert!(
        matches!(&events[end - 1], (None, EventBody::SubagentFinished { status: SubagentStatus::Completed, result, .. }) if result.is_empty())
    );
}

#[test]
fn an_unknown_threads_lines_are_still_dropped() {
    let mut parser = Lines::new(CodexParser::new(Some("t".into()), 0));
    assert!(parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"zz\",\"itemId\":\"m\",\"delta\":\"x\"}}\n").is_empty());
}

#[test]
fn a_childs_resolved_request_cancels_its_approval() {
    // The spawn (first four lines), then a child approval Codex resolves
    // itself: the request is kept by the main mapper, so its resolution
    // must reach that mapper too, tagged with the child.
    let spawn: Vec<u8> = COLLAB
        .split(|b| *b == b'\n')
        .take(4)
        .flat_map(|l| [l, b"\n"].concat())
        .collect();
    let mut parser = Lines::new(CodexParser::new(None, 0));
    let _ = parser.feed(&spawn);
    let request = br#"{"id":5,"method":"item/commandExecution/requestApproval","params":{"threadId":"c1","itemId":"x","command":"ls","cwd":"/work"}}
"#;
    let resolved = br#"{"method":"serverRequest/resolved","params":{"threadId":"c1","requestId":5}}
"#;
    let child = |body: EventBody| (Some("c1".to_string()), body);
    assert_eq!(
        tagged(parser.feed(request)),
        [child(EventBody::ApprovalNeeded {
            request_id: "codex-n5".into(),
            tool: "Bash".into(),
            input: json!({"command": "ls", "cwd": "/work", "reason": null}),
            tool_use_id: Some("x".into()),
        })]
    );
    assert_eq!(
        tagged(parser.feed(resolved)),
        [child(EventBody::ApprovalCancelled {
            request_id: "codex-n5".into()
        })]
    );
    assert!(parser.handler().mapper().pending("codex-n5").is_none());
}

#[test]
fn closing_an_agent_ends_and_forgets_the_agents_it_spawned() {
    let spawn: Vec<u8> = COLLAB
        .split(|b| *b == b'\n')
        .take(4)
        .flat_map(|l| [l, b"\n"].concat())
        .collect();
    let mut parser = Lines::new(CodexParser::new(None, 0));
    let _ = parser.feed(&spawn);
    let nested = br#"{"method":"item/completed","params":{"threadId":"c1","turnId":"b","item":{"id":"s2","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","senderThreadId":"c1","receiverThreadIds":["c2"],"prompt":"Check the fixtures.\nThen report."}}}
"#;
    let events = tagged(parser.feed(nested));
    assert_eq!(
        events.last(),
        Some(&(
            Some("c1".to_string()),
            EventBody::SubagentSpawned {
                id: AgentId::new("c2"),
                kind: SubagentKind::Peer,
                description: "Check the fixtures.".into(),
                subagent_type: None,
                background: false,
                implicit: false
            }
        ))
    );
    let close = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"w1","type":"collabAgentToolCall","tool":"closeAgent","status":"completed","senderThreadId":"t","receiverThreadIds":["c1"]}}}
"#;
    let finished: Vec<_> = tagged(parser.feed(close))
        .into_iter()
        .filter_map(|(a, b)| match b {
            EventBody::SubagentFinished { id, status, .. } => Some((a, id.0, status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        finished,
        [
            (
                Some("c1".to_string()),
                "c2".to_string(),
                SubagentStatus::Interrupted
            ),
            (None, "c1".to_string(), SubagentStatus::Completed)
        ]
    );
    let late = br#"{"method":"item/agentMessage/delta","params":{"threadId":"c2","itemId":"m","delta":"x"}}
"#;
    assert!(parser.feed(late).is_empty());
}
