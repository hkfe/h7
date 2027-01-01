#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::CodexParser;
use h7_backend_contract::*;
use serde_json::json;

const COLLAB: &[u8] = include_bytes!("../fixtures/codex-0.178.0/collab.jsonl");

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

/// The suite over `collab.jsonl`, for the rules a collaboration stream
/// keeps. `turns_are_bracketed` is left out: a collaboration agent runs its
/// own turns, which the suite allows only for the main agent (an open
/// question for the owner, see `tests/contract.rs`).
fn collab_suite() -> testing::Suite {
    testing::Suite {
        make: |options: &ParserOptions| -> Box<dyn StreamParser> {
            Box::new(Lines::new(CodexParser::new(
                options.session_id.clone(),
                options.context_tokens,
            )))
        },
        oversize: None,
        fixtures: vec![("collab".into(), COLLAB.to_vec())],
        eof: testing::Eof::LeftToRuntime,
    }
}

#[test]
fn a_collaboration_stream_keeps_the_contract_rules_that_apply() {
    let suite = collab_suite();
    suite.chunking_never_changes_the_output();
    suite.every_warning_and_error_carries_a_known_code();
    suite.subagent_events_follow_their_spawn();
    suite.every_reply_is_one_line_of_json_rpc();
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
        matches!(&events[end - 1], (None, EventBody::SubagentFinished { status: SubagentStatus::Completed, result, .. }) if result == "Tests cover the parser.")
    );
}

#[test]
fn an_unknown_threads_lines_are_still_dropped() {
    let mut parser = Lines::new(CodexParser::new(Some("t".into()), 0));
    assert!(parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"zz\",\"itemId\":\"m\",\"delta\":\"x\"}}\n").is_empty());
    // Nor does an unknown thread's spawn make children, or its resolution
    // of a request nobody asked cancel anything.
    let spawn = br#"{"method":"item/completed","params":{"threadId":"zz","item":{"id":"s9","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","receiverThreadIds":["c9"],"prompt":"x"}}}
{"method":"serverRequest/resolved","params":{"threadId":"zz","requestId":42}}
{"method":"item/agentMessage/delta","params":{"threadId":"c9","itemId":"m","delta":"x"}}
"#;
    assert!(parser.feed(spawn).is_empty());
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

/// A parser that has read the fixture's spawn of `c1` (its first four lines).
fn spawned() -> Lines<CodexParser> {
    let spawn: Vec<u8> = COLLAB
        .split(|b| *b == b'\n')
        .take(4)
        .flat_map(|l| [l, b"\n"].concat())
        .collect();
    let mut parser = Lines::new(CodexParser::new(None, 0));
    let _ = parser.feed(&spawn);
    parser
}

fn finished(events: Vec<BackendEvent>) -> Vec<(Option<String>, String, SubagentStatus, String)> {
    tagged(events)
        .into_iter()
        .filter_map(|(a, b)| match b {
            EventBody::SubagentFinished { id, status, result } => Some((a, id.0, status, result)),
            _ => None,
        })
        .collect()
}

const CLOSE: &[u8] = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"w1","type":"collabAgentToolCall","tool":"closeAgent","status":"completed","senderThreadId":"t","receiverThreadIds":["c1"]}}}
"#;
const MAIN_END: &[u8] = br#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","items":[],"status":"completed","durationMs":9}}}
"#;

#[test]
fn a_childs_file_approval_shows_the_changes_its_agent_made() {
    let mut parser = spawned();
    let started = br#"{"method":"item/started","params":{"threadId":"c1","turnId":"b","item":{"id":"f1","type":"fileChange","status":"inProgress","changes":[{"path":"a.rs","kind":{"type":"add"},"diff":"+x"}]}}}
"#;
    let _ = parser.feed(started);
    let request = br#"{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"c1","turnId":"b","itemId":"f1","reason":"write a.rs"}}
"#;
    assert_eq!(
        tagged(parser.feed(request)),
        [(
            Some("c1".to_string()),
            EventBody::ApprovalNeeded {
                request_id: "codex-n7".into(),
                tool: "Patch".into(),
                input: json!({
                    "changes": [{"path": "a.rs", "kind": {"type": "add"}, "diff": "+x"}],
                    "reason": "write a.rs"
                }),
                tool_use_id: Some("f1".into()),
            }
        )]
    );
    assert!(parser.handler().mapper().pending("codex-n7").is_some());
    assert!(parser.handler_mut().take_replies().is_empty());
}

#[test]
fn a_childs_file_approval_with_unseen_changes_is_declined() {
    let mut parser = spawned();
    let request = br#"{"id":8,"method":"item/fileChange/requestApproval","params":{"threadId":"c1","turnId":"b","itemId":"f9"}}
"#;
    let events = tagged(parser.feed(request));
    assert!(
        matches!(&events[..], [(Some(a), EventBody::Notice { .. })] if a == "c1"),
        "{events:?}"
    );
    assert!(parser.handler().mapper().pending("codex-n8").is_none());
    let replies = parser.handler_mut().take_replies();
    assert_eq!(replies.len(), 1);
    assert!(replies[0].contains("decline"), "{replies:?}");
}

#[test]
fn a_closed_agents_request_is_still_cancelled_when_codex_resolves_it() {
    let request = br#"{"id":5,"method":"item/commandExecution/requestApproval","params":{"threadId":"c1","itemId":"x","command":"ls","cwd":"/work"}}
"#;
    let resolved = br#"{"method":"serverRequest/resolved","params":{"threadId":"c1","requestId":5}}
"#;
    let cancelled = [(
        Some("c1".to_string()),
        EventBody::ApprovalCancelled {
            request_id: "codex-n5".into(),
        },
    )];
    // The agent closed, or the main turn ended, before Codex resolved it.
    for end in [CLOSE, MAIN_END] {
        let mut parser = spawned();
        let _ = parser.feed(request);
        assert_eq!(finished(parser.feed(end)).len(), 1);
        assert_eq!(tagged(parser.feed(resolved)), cancelled);
        assert!(parser.handler().mapper().pending("codex-n5").is_none());
    }
}

/// `c1`'s turn ends with `status` after saying `text`.
fn child_turn(status: &str, text: &str) -> Vec<u8> {
    format!(
        "{}\n{}\n{}\n",
        json!({"method": "turn/started", "params": {"threadId": "c1", "turn": {"id": "b", "items": [], "status": "inProgress"}}}),
        json!({"method": "item/completed", "params": {"threadId": "c1", "turnId": "b", "item": {"id": "m1", "type": "agentMessage", "text": text}}}),
        json!({"method": "turn/completed", "params": {"threadId": "c1", "turn": {"id": "b", "items": [], "status": status, "durationMs": 1}}}),
    )
    .into_bytes()
}

#[test]
fn a_child_ends_the_way_its_last_turn_ended() {
    for (turn, status) in [
        ("completed", SubagentStatus::Completed),
        ("failed", SubagentStatus::Failed),
        ("interrupted", SubagentStatus::Stopped),
    ] {
        // Closed by its sender, or still open when the main turn ends.
        for end in [CLOSE, MAIN_END] {
            let mut parser = spawned();
            let _ = parser.feed(&child_turn(turn, "said"));
            assert_eq!(
                finished(parser.feed(end)),
                [(None, "c1".to_string(), status, "said".to_string())],
                "{turn}"
            );
        }
    }
}

#[test]
fn a_spawn_that_names_the_main_thread_is_ignored() {
    let mut parser = spawned();
    let spawn = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"s2","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","senderThreadId":"t","receiverThreadIds":["t"],"prompt":"Me."}}}
"#;
    let events = tagged(parser.feed(spawn));
    assert!(
        !events
            .iter()
            .any(|(_, b)| matches!(b, EventBody::SubagentSpawned { .. })),
        "{events:?}"
    );
    let events = tagged(parser.feed(MAIN_END));
    assert!(
        matches!(events.last(), Some((None, EventBody::TurnEnded { .. }))),
        "{events:?}"
    );
}

#[test]
fn a_closed_agent_spawned_again_is_not_reopened() {
    let mut parser = spawned();
    let _ = parser.feed(CLOSE);
    let again = br#"{"method":"item/completed","params":{"threadId":"t","turnId":"a","item":{"id":"s3","type":"collabAgentToolCall","tool":"spawnAgent","status":"completed","senderThreadId":"t","receiverThreadIds":["c1"],"prompt":"Again."}}}
"#;
    let events = tagged(parser.feed(again));
    assert!(
        !events
            .iter()
            .any(|(_, b)| matches!(b, EventBody::SubagentSpawned { .. })),
        "{events:?}"
    );
    let late = br#"{"method":"item/agentMessage/delta","params":{"threadId":"c1","itemId":"m","delta":"x"}}
"#;
    assert!(parser.feed(late).is_empty());
}

#[test]
fn a_childs_own_spawn_call_is_its_tool_call_and_cuts_the_description() {
    let mut parser = spawned();
    let long = "é".repeat(100);
    let started = json!({"method": "item/started", "params": {"threadId": "c1", "turnId": "b", "item": {"id": "s2", "type": "collabAgentToolCall", "tool": "spawnAgent", "status": "inProgress", "receiverThreadIds": [], "prompt": long}}});
    let done = json!({"method": "item/completed", "params": {"threadId": "c1", "turnId": "b", "item": {"id": "s2", "type": "collabAgentToolCall", "tool": "spawnAgent", "status": "completed", "receiverThreadIds": ["c2"], "prompt": long}}});
    let events = tagged(parser.feed(format!("{started}\n{done}\n").as_bytes()));
    let child = |body: EventBody| (Some("c1".to_string()), body);
    assert_eq!(
        events,
        [
            child(EventBody::ToolCall {
                id: "s2".into(),
                name: "Agent".into(),
                input: json!({"tool": "spawnAgent", "prompt": long, "receivers": []})
            }),
            child(EventBody::ToolResult {
                id: "s2".into(),
                output: "c2".into(),
                is_error: false
            }),
            child(EventBody::SubagentSpawned {
                id: AgentId::new("c2"),
                kind: SubagentKind::Peer,
                description: "é".repeat(80),
                subagent_type: None,
                background: false,
                implicit: false
            }),
        ]
    );
}
