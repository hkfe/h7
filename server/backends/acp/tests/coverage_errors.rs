//! Coverage of the ACP parser's error and unknown-event branches, fed
//! from `fixtures/coverage_*.jsonl`: lines that are not JSON-RPC, updates,
//! notifications and requests H7 does not take, error replies, and the
//! mapper's handling of content it cannot show.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::AcpParser;
use h7_backend_acp::map::{self, Mapper, PermissionOption, content_text, pick_option};
use h7_backend_contract::rpc::{RpcError, RpcId};
use h7_backend_contract::*;
use serde_json::{Value, json};

const MALFORMED: &[u8] = include_bytes!("fixtures/coverage_malformed.jsonl");
const UNKNOWN: &[u8] = include_bytes!("fixtures/coverage_unknown.jsonl");

fn stream(session: Option<&str>) -> Lines<AcpParser> {
    Lines::new(AcpParser::new(session.map(str::to_owned)))
}

fn replies(parser: &mut Lines<AcpParser>) -> Vec<Value> {
    parser
        .take_replies()
        .iter()
        .map(|r| serde_json::from_str(r).unwrap())
        .collect()
}

fn code_of(event: &EventBody) -> Option<&str> {
    match event {
        EventBody::Notice { code, .. } => code.as_deref(),
        _ => None,
    }
}

#[test]
fn every_malformed_line_is_one_bad_line_warning_with_its_cause() {
    let lines: Vec<&str> = std::str::from_utf8(MALFORMED)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 10);
    for chunk in [1, 3, 64, 4096] {
        let mut parser = stream(Some("s1"));
        let events = bodies(replay(&mut parser, MALFORMED, chunk));
        assert_eq!(events.len(), lines.len(), "chunk {chunk}: {events:?}");
        for (event, line) in events.iter().zip(&lines) {
            let EventBody::Notice {
                level, code, cause, ..
            } = event
            else {
                panic!("{line}: {event:?}");
            };
            assert_eq!(*level, Level::Warn, "{line}");
            assert_eq!(code.as_deref(), Some(codes::BAD_LINE), "{line}");
            let not_json = serde_json::from_str::<Value>(line).is_err();
            let want = if not_json {
                "the line is not JSON"
            } else {
                "the line is not a JSON-RPC message"
            };
            assert_eq!(cause.as_deref(), Some(want), "{line}");
        }
        // Junk ends no turn: the output's end says nothing.
        assert!(parser.finish().is_empty());
        assert!(parser.take_replies().is_empty());
        assert!(parser.take_responses().is_empty());
    }
}

#[test]
fn unknown_updates_notifications_and_requests_yield_no_events() {
    for chunk in [1, 17, 4096] {
        let mut parser = stream(None);
        let events = bodies(replay(&mut parser, UNKNOWN, chunk));
        assert!(events.is_empty(), "chunk {chunk}: {events:?}");
        assert_eq!(parser.handler().session_id(), Some("s1"));
        // Requests H7 does not take, and another session's permission
        // request, are answered "method not found" with their own ids.
        let sent = replies(&mut parser);
        let ids: Vec<&Value> = sent.iter().map(|r| &r["id"]).collect();
        assert_eq!(ids, [&json!(10), &json!("t1"), &json!(11)]);
        for reply in &sent {
            assert_eq!(reply["jsonrpc"], "2.0");
            assert_eq!(reply["error"]["code"], -32601);
            assert_eq!(reply["error"]["message"], "not supported by H7");
        }
        // Replies to H7's own requests are all handed over, errors included.
        let responses = parser.take_responses();
        assert_eq!(responses.len(), 3);
        assert_eq!(responses[0].id, RpcId::Num(1));
        assert_eq!(
            responses[1].result,
            Err(RpcError {
                code: -32602,
                message: "Invalid params".into(),
                data: None
            })
        );
        assert_eq!(responses[2].result, Ok(Value::Null));
    }
}

#[test]
fn a_prompt_error_reply_fails_the_turn_with_its_message() {
    let mut parser = stream(Some("s1"));
    parser.handler_mut().prompt_sent(RpcId::Str("p".into()));
    let events = bodies(parser.feed(
        br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hi"}}}}
{"jsonrpc":"2.0","id":"p","error":{"code":-32000,"message":"model overloaded"}}
"#,
    ));
    assert_eq!(events[0], EventBody::TurnStarted);
    assert_eq!(events[1], EventBody::TextDelta { text: "Hi".into() });
    assert_eq!(events[2], EventBody::Text { text: "Hi".into() });
    assert!(matches!(
        &events[3],
        EventBody::Notice { level: Level::Error, code: Some(c), text, .. }
            if c == codes::TURN_FAILED && text == "The turn failed: model overloaded"
    ));
    assert!(matches!(
        events[4],
        EventBody::TurnEnded {
            status: TurnStatus::Failed,
            cost_usd: None,
            ..
        }
    ));
    assert_eq!(events.len(), 5);
    // The prompt is done: a second reply with its id is H7's to match.
    parser.feed(b"{\"jsonrpc\":\"2.0\",\"id\":\"p\",\"result\":{}}\n");
    assert_eq!(parser.take_responses().len(), 1);
}

#[test]
fn stop_reasons_map_to_statuses_and_codes() {
    for (reason, status, code) in [
        ("end_turn", TurnStatus::Completed, None),
        ("cancelled", TurnStatus::Interrupted, None),
        ("refusal", TurnStatus::Completed, Some(codes::TURN_STOPPED)),
        (
            "max_tokens",
            TurnStatus::Completed,
            Some(codes::TURN_STOPPED),
        ),
        (
            "max_turn_requests",
            TurnStatus::Completed,
            Some(codes::TURN_STOPPED),
        ),
        ("some_new_reason", TurnStatus::Completed, None),
    ] {
        let mut parser = stream(Some("s1"));
        let line = format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "id": 4, "result": {"stopReason": reason}})
        );
        let events = bodies(parser.feed(line.as_bytes()));
        let notice = events.iter().find_map(code_of);
        assert_eq!(notice, code, "{reason}");
        assert!(
            matches!(events.last(), Some(EventBody::TurnEnded { status: s, .. }) if *s == status),
            "{reason}: {events:?}"
        );
    }
}

#[test]
fn text_streamed_with_no_prompt_still_fails_at_the_end_of_output() {
    let mut parser = stream(Some("s1"));
    parser.feed(br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hm"}}}}
"#);
    let events = bodies(parser.finish());
    assert_eq!(events[0], EventBody::Thinking { text: "hm".into() });
    assert!(matches!(
        &events[1],
        EventBody::Notice { code: Some(c), text, .. }
            if c == codes::TURN_FAILED && text == "The turn failed: the agent's output ended"
    ));
    assert!(matches!(
        events[2],
        EventBody::TurnEnded {
            status: TurnStatus::Failed,
            ..
        }
    ));
    // Ending again says nothing more.
    assert!(parser.finish().is_empty());
}

#[test]
fn an_answered_permission_can_be_taken_once() {
    let mut parser = stream(Some("s1"));
    parser.feed(br#"{"jsonrpc":"2.0","id":5,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"c","kind":"fetch","title":"GET x"},"options":[{"optionId":"o","kind":"allow_once"},{"kind":"reject_once"}]}}
"#);
    let (id, options) = parser.handler().pending("acp-n5").cloned().unwrap();
    assert_eq!(id, RpcId::Num(5));
    // An option with no id is dropped.
    assert_eq!(
        options,
        [PermissionOption {
            id: "o".into(),
            kind: "allow_once".into()
        }]
    );
    assert!(parser.handler_mut().answered("acp-n5").is_some());
    assert!(parser.handler_mut().answered("acp-n5").is_none());
    assert!(parser.handler().pending("acp-n5").is_none());
}

fn update(m: &mut Mapper, value: Value) -> Vec<EventBody> {
    m.update(&value)
}

#[test]
fn content_it_cannot_show_is_named_or_dropped() {
    assert_eq!(content_text(&json!({"type": "text", "text": "a"})), "a");
    assert_eq!(content_text(&json!({"type": "text"})), "");
    assert_eq!(
        content_text(&json!({"type": "resource_link", "uri": "file:///a.rs"})),
        "file:///a.rs"
    );
    assert_eq!(content_text(&json!({"type": "resource_link"})), "");
    assert_eq!(
        content_text(&json!({"type": "image", "data": "x"})),
        "[image]"
    );
    assert_eq!(content_text(&json!({"type": "audio"})), "[audio]");
    assert_eq!(content_text(&json!({"text": "untyped"})), "");
    assert_eq!(content_text(&json!("text")), "");
    assert_eq!(content_text(&Value::Null), "");
    // An image chunk streams as its name.
    let mut m = Mapper::new();
    assert_eq!(
        update(
            &mut m,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "image"}})
        ),
        [EventBody::TextDelta {
            text: "[image]".into()
        }]
    );
}

#[test]
fn tool_content_keeps_text_and_diffs_and_skips_the_rest() {
    let mut m = Mapper::new();
    update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "edit"}),
    );
    let done = update(
        &mut m,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": "completed", "content": [
            {"type": "content", "content": {"type": "text", "text": "one"}},
            {"type": "content", "content": {"type": "text", "text": ""}},
            {"type": "diff"},
            {"type": "terminal", "terminalId": "x"},
            {"type": "content", "content": {"type": "resource_link", "uri": "file:///b"}},
            "junk",
            {"type": "diff", "path": "/w/c.rs"}
        ]}),
    );
    assert_eq!(
        done,
        [EventBody::ToolResult {
            id: "t".into(),
            output: "one\nchanged a file\nfile:///b\nchanged /w/c.rs".into(),
            is_error: false
        }]
    );
    // A completion with an empty content list replaces what was kept.
    update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "u", "kind": "read"}),
    );
    update(
        &mut m,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "u", "content": [
            {"type": "content", "content": {"type": "text", "text": "partial"}}]}),
    );
    let done = update(
        &mut m,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "u", "status": "failed", "content": []}),
    );
    assert_eq!(
        done,
        [EventBody::ToolResult {
            id: "u".into(),
            output: String::new(),
            is_error: true
        }]
    );
}

#[test]
fn a_status_h7_does_not_know_is_progress_not_an_end() {
    let mut m = Mapper::new();
    update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "execute"}),
    );
    for status in ["pending", "in_progress", "cancelled", "weird"] {
        let events = update(
            &mut m,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": status}),
        );
        assert!(events.is_empty(), "{status}: {events:?}");
    }
    // Still open: the turn's end closes it as an error.
    assert_eq!(
        m.end_turn("end_turn"),
        [EventBody::ToolResult {
            id: "t".into(),
            output: "not finished (end_turn)".into(),
            is_error: true
        }]
    );
}

#[test]
fn a_tool_call_keeps_odd_inputs_and_its_title() {
    let mut m = Mapper::new();
    let events = update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "t", "kind": "think", "rawInput": [1, 2]}),
    );
    assert_eq!(
        events,
        [EventBody::ToolCall {
            id: "t".into(),
            name: "Tool".into(),
            input: json!({"input": [1, 2]})
        }]
    );
    // A title already in the input is kept; an edit's input path is kept.
    let events = update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "e", "kind": "edit", "title": "outer",
               "rawInput": {"title": "inner", "file_path": "/a"}, "locations": [{"path": "/b"}]}),
    );
    let EventBody::ToolCall { input, name, .. } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(name, "Edit");
    assert_eq!(input, &json!({"title": "inner", "file_path": "/a"}));
    // An edit with no location gets no path.
    let events = update(
        &mut m,
        json!({"sessionUpdate": "tool_call", "toolCallId": "f", "kind": "edit", "locations": []}),
    );
    let EventBody::ToolCall { input, .. } = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(input, &json!({}));
    // Its permission names the call: what the call said is used.
    let (tool, input) = m.permission_tool(&json!({"toolCallId": "t"}));
    assert_eq!(tool, "Tool");
    assert_eq!(input, json!({"input": [1, 2]}));
    // An unknown id with no description is a bare tool.
    let (tool, input) = m.permission_tool(&json!({"toolCallId": "nope"}));
    assert_eq!(tool, "Tool");
    assert_eq!(input, json!({}));
    // After the turn the calls are forgotten.
    m.end_turn("end_turn");
    let (tool, _) = m.permission_tool(&json!({"toolCallId": "e"}));
    assert_eq!(tool, "Tool");
}

#[test]
fn plans_with_odd_entries_are_pending_todos_with_fresh_ids() {
    let mut m = Mapper::new();
    let first = update(
        &mut m,
        json!({"sessionUpdate": "plan", "entries": [
            {"content": "a", "status": "blocked"},
            {"status": "completed"},
            {"content": 5},
            "junk"
        ]}),
    );
    let EventBody::ToolCall { id, input, .. } = &first[0] else {
        panic!("{first:?}");
    };
    assert_eq!(id, "h7:plan-1");
    assert_eq!(
        input["todos"],
        json!([
            {"content": "a", "status": "pending", "activeForm": "a"},
            {"content": "", "status": "completed", "activeForm": ""},
            {"content": "", "status": "pending", "activeForm": ""},
            {"content": "", "status": "pending", "activeForm": ""}
        ])
    );
    let second = update(&mut m, json!({"sessionUpdate": "plan", "entries": "none"}));
    let EventBody::ToolCall { id, input, .. } = &second[0] else {
        panic!("{second:?}");
    };
    assert_eq!(id, "h7:plan-2");
    assert_eq!(input["todos"], json!([]));
    assert!(
        matches!(&second[1], EventBody::ToolResult { id, is_error: false, .. } if id == "h7:plan-2")
    );
}

#[test]
fn a_plan_or_tool_call_ends_streamed_text_and_thinking_first() {
    let mut m = Mapper::new();
    update(
        &mut m,
        json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": ""}}),
    );
    let events = update(&mut m, json!({"sessionUpdate": "plan", "entries": []}));
    // A thinking block that started empty still ends, empty.
    assert_eq!(
        events[0],
        EventBody::Thinking {
            text: String::new()
        }
    );
    assert!(matches!(&events[1], EventBody::ToolCall { name, .. } if name == "TodoWrite"));
    assert!(m.flush().is_empty());
}

#[test]
fn options_with_no_one_time_choice_pick_nothing() {
    let none = map::permission_options(&json!({}));
    assert!(none.is_empty());
    assert_eq!(pick_option(&none, true), None);
    let odd = map::permission_options(&json!({"options": [
        {"optionId": "x"},
        {"optionId": 3, "kind": "allow_once"},
        {"optionId": "r", "kind": "reject_once"}
    ]}));
    assert_eq!(
        odd,
        [
            PermissionOption {
                id: "x".into(),
                kind: String::new()
            },
            PermissionOption {
                id: "r".into(),
                kind: "reject_once".into()
            }
        ]
    );
    assert_eq!(pick_option(&odd, true), None);
    assert_eq!(pick_option(&odd, false).as_deref(), Some("r"));
    assert!(map::permission_options(&json!({"options": "all"})).is_empty());
}
