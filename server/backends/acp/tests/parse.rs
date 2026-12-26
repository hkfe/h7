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
    // Answered by the user: the parser must not answer it a second time.
    assert!(parser.take_replies().is_empty());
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
        matches!(&events[..], [EventBody::Notice { code: Some(c), cause: Some(cause), .. }] if c == codes::BAD_LINE && cause.contains("not JSON"))
    );
}

const PERMISSION_5: &[u8] = br#"{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c1"},"options":[{"optionId":"a","kind":"allow_once"}]}}
"#;

fn ended(events: &[EventBody]) -> Option<TurnStatus> {
    events.iter().find_map(|e| match e {
        EventBody::TurnEnded { status, .. } => Some(*status),
        _ => None,
    })
}

fn has_code(events: &[EventBody], code: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, EventBody::Notice { code: Some(c), .. } if c == code))
}

#[test]
fn output_ending_mid_turn_fails_the_turn_and_withdraws_its_approvals() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    parser.feed(br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"c1","title":"cat notes","kind":"execute","status":"pending","rawInput":{"command":"cat notes"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}
"#);
    parser.feed(PERMISSION_5);
    let end = bodies(parser.finish());
    assert!(
        matches!(&end[0], EventBody::ApprovalCancelled { request_id } if request_id == "acp-n5")
    );
    assert!(
        end.iter()
            .any(|e| matches!(e, EventBody::ToolResult { id, is_error: true, .. } if id == "c1"))
    );
    assert!(end.iter().any(|e| matches!(e, EventBody::Notice { level: Level::Error, code: Some(c), text, .. } if c == codes::TURN_FAILED && text.contains("output ended"))));
    assert_eq!(ended(&end), Some(TurnStatus::Failed));
    // The pipe is gone: no cancelled answer is queued for it.
    assert!(parser.take_replies().is_empty());
    assert!(parser.handler().pending("acp-n5").is_none());
}

#[test]
fn output_ending_after_a_prompt_with_no_reply_fails_the_turn() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    parser.handler_mut().prompt_sent(RpcId::Num(2));
    let end = bodies(parser.finish());
    assert!(matches!(&end[0], EventBody::TurnStarted));
    assert!(has_code(&end, codes::TURN_FAILED));
    assert_eq!(ended(&end), Some(TurnStatus::Failed));
}

#[test]
fn output_ending_between_turns_says_nothing() {
    let mut idle = Lines::new(AcpParser::new(Some("s1".into())));
    assert!(idle.finish().is_empty());
    let mut done = Lines::new(AcpParser::new(Some("s1".into())));
    done.feed(br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
"#);
    assert!(done.finish().is_empty());
}

#[test]
fn an_open_permission_is_pending_and_a_duplicate_is_cancelled_unseen() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    parser.feed(PERMISSION_5);
    let (id, options) = parser.handler().pending("acp-n5").unwrap();
    assert_eq!((id, options[0].id.as_str()), (&RpcId::Num(5), "a"));
    assert!(parser.handler().pending("acp-n6").is_none());
    assert!(parser.take_replies().is_empty());
    // The same JSON-RPC id again while it is open: answered, not shown.
    assert!(parser.feed(PERMISSION_5).is_empty());
    assert_eq!(
        replies(&mut parser),
        [json!({"jsonrpc": "2.0", "id": 5, "result": {"outcome": {"outcome": "cancelled"}}})]
    );
    assert!(parser.handler().pending("acp-n5").is_some());
}

#[test]
fn a_permission_for_another_session_is_refused() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    assert!(parser.feed(br#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"other","toolCall":{"toolCallId":"c"}}}
"#).is_empty());
    let sent = replies(&mut parser);
    assert_eq!(
        (sent[0]["id"].clone(), sent[0]["error"]["code"].clone()),
        (json!(7), json!(-32601))
    );
    assert!(parser.handler().pending("acp-n7").is_none());
}

#[test]
fn a_prompt_reply_with_no_stop_reason_fails_the_turn() {
    let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
    parser.handler_mut().prompt_sent(RpcId::Num(2));
    let events = bodies(parser.feed(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n"));
    assert!(has_code(&events, codes::TURN_FAILED));
    assert_eq!(ended(&events), Some(TurnStatus::Failed));
}

#[test]
fn stop_reasons_that_cut_the_turn_short_are_coded_warnings() {
    for reason in ["refusal", "max_tokens", "max_turn_requests"] {
        let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"stopReason\":\"{reason}\"}}}}\n"
        );
        let events = bodies(parser.feed(line.as_bytes()));
        assert!(
            events.iter().any(|e| matches!(e, EventBody::Notice { level: Level::Warn, code: Some(c), text, .. } if c == codes::TURN_STOPPED && text.contains(reason))),
            "{reason}"
        );
        assert_eq!(ended(&events), Some(TurnStatus::Completed), "{reason}");
    }
}
