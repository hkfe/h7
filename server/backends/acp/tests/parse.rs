#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::AcpParser;
use h7_backend_contract::rpc::RpcId;
use h7_backend_contract::*;
use serde_json::{Value, json};

const TURN: &[u8] = include_bytes!("fixtures/acp-v1/turn.jsonl");

fn replies(parser: &mut Lines<AcpParser>) -> Vec<Value> {
    parser
        .take_replies()
        .iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect()
}

#[test]
fn a_turn_streams_thinking_a_gated_tool_and_text_then_ends() {
    let mut parser = Lines::new(AcpParser::new(None));
    parser.handler_mut().prompt_sent(RpcId::Num(2));
    let events = bodies(replay(&mut parser, TURN, 7));
    let call_input = json!({"command": "cat notes", "title": "cat notes"});
    assert_eq!(
        events,
        [
            EventBody::TurnStarted,
            EventBody::ThinkingStarted,
            EventBody::ThinkingDelta {
                text: "Look.".into()
            },
            EventBody::Thinking {
                text: "Look.".into()
            },
            EventBody::ToolCall {
                id: "c1".into(),
                name: "Bash".into(),
                input: call_input.clone()
            },
            EventBody::ApprovalNeeded {
                request_id: "acp-n5".into(),
                tool: "Bash".into(),
                input: call_input,
                tool_use_id: Some("c1".into())
            },
            EventBody::ToolResult {
                id: "c1".into(),
                output: "hello".into(),
                is_error: false
            },
            EventBody::TextDelta {
                text: "Done.".into()
            },
            EventBody::ApprovalCancelled {
                request_id: "acp-n5".into()
            },
            EventBody::Text {
                text: "Done.".into()
            },
            EventBody::TurnEnded {
                status: TurnStatus::Completed,
                usage: Usage::default(),
                context_tokens: 0,
                context_window: 0,
                cost_usd: None,
                duration_ms: 0
            },
        ]
    );
    assert_eq!(parser.handler().session_id(), Some("s1"));
    assert_eq!(
        replies(&mut parser),
        [json!({"jsonrpc": "2.0", "id": 5, "result": {"outcome": {"outcome": "cancelled"}}})]
    );
}

#[test]
fn an_answered_permission_is_not_cancelled_at_the_end() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    parser.feed(br#"{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1","kind":"edit","title":"edit a","locations":[{"path":"a.rs"}]},"options":[{"optionId":"a","kind":"allow_once"}]}}
"#);
    let (id, options) = parser.handler_mut().answered("acp-n5").unwrap();
    assert_eq!((id, options[0].id.as_str()), (RpcId::Num(5), "a"));
    let end = bodies(
        parser.feed(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"cancelled\"}}\n"),
    );
    assert!(
        !end.iter()
            .any(|e| matches!(e, EventBody::ApprovalCancelled { .. }))
    );
    assert!(matches!(
        end.last().unwrap(),
        EventBody::TurnEnded {
            status: TurnStatus::Interrupted,
            ..
        }
    ));
}

#[test]
fn requests_it_cannot_take_are_answered_by_the_parser() {
    let mut parser = Lines::new(AcpParser::new(None));
    // No session yet: cancelled, not shown.
    assert!(parser.feed(br#"{"jsonrpc":"2.0","id":3,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c"}}}
"#).is_empty());
    assert!(
        parser
            .feed(
                br#"{"jsonrpc":"2.0","id":4,"method":"fs/read_text_file","params":{}}
"#
            )
            .is_empty()
    );
    let sent = replies(&mut parser);
    assert_eq!(
        sent[0]["result"],
        json!({"outcome": {"outcome": "cancelled"}})
    );
    assert_eq!(sent[1]["error"]["code"], -32601);
    // A failed reply to another of H7's requests is handed over, not dropped.
    assert!(parser.feed(b"{\"jsonrpc\":\"2.0\",\"id\":6,\"error\":{\"code\":-32602,\"message\":\"bad mode\"}}\n").is_empty());
    let responses = parser.take_responses();
    assert!(matches!(
        &responses[..],
        [h7_backend_contract::rpc::RpcResponse { id: RpcId::Num(6), result: Err(error) }] if error.message == "bad mode"
    ));
}

#[test]
fn a_failed_or_stopped_prompt_says_why() {
    let mut failed = Lines::new(AcpParser::new(Some("s1".into())));
    failed.handler_mut().prompt_sent(RpcId::Num(2));
    let events = bodies(failed.feed(
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32000,\"message\":\"boom\"}}\n",
    ));
    assert!(
        matches!(&events[..], [EventBody::TurnStarted, EventBody::Notice { level: Level::Error, code: Some(c), text, .. }, EventBody::TurnEnded { status: TurnStatus::Failed, .. }] if c == codes::TURN_FAILED && text.contains("boom"))
    );
    let mut refused = Lines::new(AcpParser::new(Some("s1".into())));
    let events = bodies(
        refused.feed(b"{\"jsonrpc\":\"2.0\",\"id\":8,\"result\":{\"stopReason\":\"refusal\"}}\n"),
    );
    assert!(
        events.iter().any(
            |e| matches!(e, EventBody::Notice { code: Some(c), .. } if c == codes::TURN_STOPPED)
        )
    );
}

#[test]
fn junk_is_a_coded_warning() {
    let events = bodies(Lines::new(AcpParser::new(None)).feed(b"{oops\n"));
    assert!(
        matches!(&events[..], [EventBody::Notice { code: Some(c), .. }] if c == codes::BAD_LINE)
    );
}
