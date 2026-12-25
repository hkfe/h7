#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::CodexParser;
use h7_backend_contract::*;
use serde_json::{Value, json};

const TURN: &[u8] = include_bytes!("fixtures/codex-0.178.0/turn.jsonl");

fn stream(thread: Option<&str>) -> Lines<CodexParser> {
    Lines::new(CodexParser::new(thread.map(str::to_owned), 0))
}

#[test]
fn a_recorded_turn_starts_once_and_ends_with_its_duration() {
    for chunk in [1, 5, 4096] {
        let events = bodies(replay(&mut stream(None), TURN, chunk));
        assert_eq!(events.len(), 17, "chunk {chunk}: {events:?}");
        assert_eq!(events[0], EventBody::TurnStarted);
        assert!(events.iter().any(|e| matches!(e, EventBody::ApprovalNeeded { request_id, .. } if request_id == "codex-n7")));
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
}

#[test]
fn another_threads_notifications_are_dropped() {
    let mut parser = stream(Some("t"));
    let other = br#"{"method":"item/agentMessage/delta","params":{"threadId":"other","itemId":"m","delta":"x"}}
"#;
    assert!(parser.feed(other).is_empty());
    let ours =
        br#"{"method":"item/agentMessage/delta","params":{"threadId":"t","itemId":"m","delta":"x"}}
"#;
    assert_eq!(
        bodies(parser.feed(ours)),
        [
            EventBody::TurnStarted,
            EventBody::TextDelta { text: "x".into() }
        ]
    );
}

#[test]
fn the_thread_comes_from_the_start_reply_when_not_given() {
    let mut parser = stream(None);
    parser.feed(b"{\"id\":1,\"result\":{\"thread\":{\"id\":\"t2\"}}}\n");
    assert_eq!(parser.handler().thread_id(), Some("t2"));
    // The reply itself is handed over for Plan 6B.
    assert_eq!(parser.take_responses().len(), 1);
    assert!(parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"t\",\"itemId\":\"m\",\"delta\":\"x\"}}\n").is_empty());
}

#[test]
fn declined_and_unsupported_requests_are_answered_by_the_parser() {
    let mut parser = stream(Some("t"));
    let stdin = br#"{"id":9,"method":"item/commandExecution/requestApproval","params":{"threadId":"t","itemId":"c9","kind":"writeStdin"}}
{"id":10,"method":"attestation/generate","params":{}}
"#;
    let events = bodies(parser.feed(stdin));
    assert!(
        matches!(&events[0], EventBody::Notice { level: Level::Warn, code: Some(c), .. } if c == codes::DECLINED)
    );
    assert!(
        matches!(&events[1], EventBody::Notice { code: Some(c), .. } if c == codes::UNSUPPORTED)
    );
    let replies: Vec<Value> = parser
        .take_replies()
        .iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect();
    assert_eq!(
        replies[0],
        json!({"id": 9, "result": {"decision": "decline"}})
    );
    assert_eq!(replies[1]["id"], 10);
    assert_eq!(replies[1]["error"]["code"], -32601);
    assert!(parser.take_replies().is_empty());
}

#[test]
fn junk_is_a_coded_warning() {
    let events = bodies(stream(None).feed(b"not json\n"));
    assert!(
        matches!(&events[..], [EventBody::Notice { code: Some(c), .. }] if c == codes::BAD_LINE)
    );
}

#[test]
fn the_thread_comes_from_thread_started_when_not_given() {
    let mut parser = stream(None);
    parser.feed(b"{\"method\":\"thread/started\",\"params\":{\"thread\":{\"id\":\"t3\"}}}\n");
    assert_eq!(parser.handler().thread_id(), Some("t3"));
    assert!(parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"x\",\"itemId\":\"m\",\"delta\":\"x\"}}\n").is_empty());
}

#[test]
fn the_first_named_thread_is_adopted_when_not_given() {
    let mut parser = stream(None);
    let first = parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"t4\",\"itemId\":\"m\",\"delta\":\"a\"}}\n");
    assert_eq!(
        bodies(first),
        [
            EventBody::TurnStarted,
            EventBody::TextDelta { text: "a".into() }
        ]
    );
    assert_eq!(parser.handler().thread_id(), Some("t4"));
    assert!(parser.feed(b"{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"t5\",\"itemId\":\"m\",\"delta\":\"b\"}}\n").is_empty());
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
