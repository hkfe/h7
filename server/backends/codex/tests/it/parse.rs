//! What the Codex parser does that the backend contract suite
//! (`tests/contract.rs`) does not cover: Codex's thread, its replies and
//! the requests it answers on its own.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::CodexParser;
use h7_backend_contract::rpc::{RpcError, RpcId};
use h7_backend_contract::*;
use serde_json::{Value, json};

const TURN: &[u8] = include_bytes!("../fixtures/codex-0.178.0/turn.jsonl");

fn stream(thread: Option<&str>) -> Lines<CodexParser> {
    Lines::new(CodexParser::new(thread.map(str::to_owned), 0))
}

fn replies(parser: &mut Lines<CodexParser>) -> Vec<Value> {
    parser
        .take_replies()
        .iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect()
}

fn delta(thread: &str) -> Vec<u8> {
    format!(
        "{}\n",
        json!({"method": "item/agentMessage/delta", "params": {"threadId": thread, "itemId": "m", "delta": "x"}})
    )
    .into_bytes()
}

#[test]
fn a_recorded_turn_has_its_approval_and_its_duration() {
    let mut parser = stream(None);
    let mut events = bodies(parser.feed(TURN));
    events.extend(bodies(parser.finish()));
    assert_eq!(events.len(), 17, "{events:?}");
    assert!(events.iter().any(
        |e| matches!(e, EventBody::ApprovalNeeded { request_id, .. } if request_id == "codex-n7")
    ));
    assert!(matches!(
        events.last().unwrap(),
        EventBody::TurnEnded {
            duration_ms: 900,
            status: TurnStatus::Completed,
            cost_usd: None,
            ..
        }
    ));
}

#[test]
fn another_threads_notifications_are_dropped() {
    let mut parser = stream(Some("t"));
    assert!(parser.feed(&delta("other")).is_empty());
    assert_eq!(
        bodies(parser.feed(&delta("t"))),
        [
            EventBody::TurnStarted,
            EventBody::TextDelta { text: "x".into() }
        ]
    );
}

#[test]
fn the_thread_is_the_first_one_a_line_names() {
    let cases: [(&str, &[u8], Option<&str>); 5] = [
        (
            "the start reply",
            b"{\"id\":1,\"result\":{\"thread\":{\"id\":\"t2\"}}}\n",
            Some("t2"),
        ),
        (
            "thread/started",
            b"{\"method\":\"thread/started\",\"params\":{\"thread\":{\"id\":\"t3\"}}}\n",
            Some("t3"),
        ),
        (
            "a notification",
            b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"t4\",\"itemId\":\"m\",\"delta\":\"a\"}}\n",
            Some("t4"),
        ),
        (
            "an error reply",
            b"{\"id\":1,\"error\":{\"code\":-1,\"message\":\"no\",\"data\":{\"thread\":{\"id\":\"t9\"}}}}\n",
            None,
        ),
        (
            "a reply with no thread",
            b"{\"id\":2,\"result\":{\"ok\":true}}\n",
            None,
        ),
    ];
    for (name, line, thread) in cases {
        let mut parser = stream(None);
        let shown = bodies(parser.feed(line));
        assert_eq!(parser.handler().thread_id(), thread, "{name}");
        if name == "a notification" {
            // The line that names the thread is shown, not only adopted.
            assert_eq!(
                shown,
                [
                    EventBody::TurnStarted,
                    EventBody::TextDelta { text: "a".into() }
                ],
                "{name}"
            );
        }
        if thread.is_some() {
            // Adopted: another thread's lines are dropped from now on.
            assert!(parser.feed(&delta("zz")).is_empty(), "{name}");
        }
    }
}

#[test]
fn replies_to_h7s_requests_are_handed_over_errors_included() {
    let mut parser = stream(None);
    assert!(
        parser
            .feed(
                b"{\"id\":1,\"result\":{\"thread\":{\"id\":\"t\"}}}\n{\"id\":7,\"error\":{\"code\":-32000,\"message\":\"boom\"}}\n"
            )
            .is_empty()
    );
    let responses = parser.take_responses();
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].id, RpcId::Num(1));
    assert!(responses[0].result.is_ok());
    assert_eq!(responses[1].id, RpcId::Num(7));
    assert_eq!(
        responses[1].result,
        Err(RpcError {
            code: -32000,
            message: "boom".into(),
            data: None
        })
    );
}

#[test]
fn declined_requests_are_coded_and_answered_decline() {
    let cases = [
        (
            "item/commandExecution/requestApproval",
            json!({"threadId": "t", "itemId": "c", "kind": "writeStdin", "command": "y"}),
            "terminal input (writeStdin)",
        ),
        (
            "item/commandExecution/requestApproval",
            json!({"threadId": "t", "itemId": "c", "command": "curl x", "networkApprovalContext": {"host": "x"}}),
            "network access",
        ),
        (
            "item/commandExecution/requestApproval",
            json!({"threadId": "t", "itemId": "c", "command": ["ls", "-la"]}),
            "a command approval",
        ),
        (
            "item/commandExecution/requestApproval",
            json!({"threadId": "t", "itemId": "c"}),
            "a command approval",
        ),
        (
            "item/fileChange/requestApproval",
            json!({"threadId": "t", "itemId": "p", "grantRoot": "/"}),
            "directory write access",
        ),
    ];
    for (method, params, what) in cases {
        let mut parser = stream(Some("t"));
        let line = format!("{}\n", json!({"id": 9, "method": method, "params": params}));
        let events = bodies(parser.feed(line.as_bytes()));
        assert!(
            matches!(&events[..], [EventBody::Notice { level: Level::Warn, code: Some(c), text, .. }]
                if c == codes::DECLINED && text.starts_with(&format!("codex: declined {what} because")) && text.ends_with('.')),
            "{what}: {events:?}"
        );
        assert_eq!(
            replies(&mut parser),
            [json!({"id": 9, "result": {"decision": "decline"}})],
            "{what}"
        );
        // Nothing is left for the user to answer.
        assert!(parser.handler().mapper().pending("codex-n9").is_none());
        assert!(parser.take_replies().is_empty());
    }
}

#[test]
fn unsupported_requests_are_answered_method_not_found() {
    for (id, method) in [
        (json!(10), "attestation/generate"),
        (json!("q1"), "fs/readFile"),
    ] {
        let mut parser = stream(Some("t"));
        let line = format!(
            "{}\n",
            json!({"id": id, "method": method, "params": {"path": "/etc/passwd"}})
        );
        let events = bodies(parser.feed(line.as_bytes()));
        let text = format!("codex: unsupported request {method}");
        assert!(
            matches!(&events[..], [EventBody::Notice { level: Level::Warn, code: Some(c), text: t, .. }] if c == codes::UNSUPPORTED && *t == text),
            "{method}: {events:?}"
        );
        assert_eq!(
            replies(&mut parser),
            [json!({"id": id, "error": {"code": -32601, "message": text}})],
            "{method}"
        );
    }
}

#[test]
fn requests_are_not_thread_filtered() {
    let mut parser = stream(Some("t"));
    let request = br#"{"id":11,"method":"item/commandExecution/requestApproval","params":{"threadId":"other","itemId":"c11","command":"ls"}}
"#;
    let events = bodies(parser.feed(request));
    assert!(
        events.iter().any(|e| matches!(e, EventBody::ApprovalNeeded { request_id, .. } if request_id == "codex-n11")),
        "{events:?}"
    );
}

/// Request ids are unique per connection, so a resolution cancels the
/// pending request whatever thread it names: this thread, a thread the
/// parser never saw, or none. A stale approval prompt would stay open.
#[test]
fn a_request_is_cancelled_when_its_resolution_names_any_thread() {
    let request = br#"{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","itemId":"c7","command":"ls"}}
"#;
    for params in [
        json!({"requestId": 7, "threadId": "t"}),
        json!({"requestId": 7, "threadId": "other"}),
        json!({"requestId": 7}),
    ] {
        let mut parser = stream(Some("t"));
        parser.feed(request);
        let resolved = format!(
            "{}\n",
            json!({"method": "serverRequest/resolved", "params": params})
        );
        assert_eq!(
            bodies(parser.feed(resolved.as_bytes())),
            [EventBody::ApprovalCancelled {
                request_id: "codex-n7".into()
            }],
            "{params}"
        );
    }
}
