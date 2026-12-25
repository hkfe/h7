//! Coverage of the Codex parser's error and unknown-event branches, fed
//! from `fixtures/coverage_*.jsonl`: lines that are not JSON-RPC, methods,
//! item types and requests H7 does not know, error replies, and the
//! requests H7 declines on its own.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::{CodexParser, Mapper, Prompt};
use h7_backend_contract::rpc::{RpcError, RpcId};
use h7_backend_contract::*;
use serde_json::{Value, json};

const MALFORMED: &[u8] = include_bytes!("fixtures/coverage_malformed.jsonl");
const UNKNOWN: &[u8] = include_bytes!("fixtures/coverage_unknown.jsonl");

fn stream(thread: Option<&str>) -> Lines<CodexParser> {
    Lines::new(CodexParser::new(thread.map(str::to_owned), 0))
}

fn code_of(event: &EventBody) -> Option<&str> {
    match event {
        EventBody::Notice { code, .. } => code.as_deref(),
        _ => None,
    }
}

fn nonblank_lines(bytes: &[u8]) -> usize {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

#[test]
fn every_malformed_line_is_one_bad_line_warning_however_split() {
    let want = nonblank_lines(MALFORMED);
    assert_eq!(want, 11);
    for chunk in [1, 2, 7, 64, 4096] {
        let mut parser = stream(Some("t"));
        let events = bodies(replay(&mut parser, MALFORMED, chunk));
        assert_eq!(events.len(), want, "chunk {chunk}: {events:?}");
        for event in &events {
            assert!(
                matches!(event, EventBody::Notice { level: Level::Warn, code: Some(c), .. } if c == codes::BAD_LINE),
                "chunk {chunk}: {event:?}"
            );
        }
        // Junk opens no turn, answers nothing and is no reply of H7's.
        assert!(parser.take_replies().is_empty());
        assert!(parser.take_responses().is_empty());
        assert_eq!(parser.handler().thread_id(), Some("t"));
    }
}

#[test]
fn unknown_methods_items_and_requests_are_quiet_except_the_request() {
    for chunk in [1, 13, 4096] {
        let mut parser = stream(None);
        let events = bodies(replay(&mut parser, UNKNOWN, chunk));
        // The only event: the unsupported request, as a coded warning that
        // opens no turn.
        assert_eq!(events.len(), 1, "chunk {chunk}: {events:?}");
        assert_eq!(code_of(&events[0]), Some(codes::UNSUPPORTED));
        let EventBody::Notice { text, level, .. } = &events[0] else {
            unreachable!()
        };
        assert_eq!(*level, Level::Warn);
        assert_eq!(text, "codex: unsupported request fs/readFile");
        // It is answered "method not found", echoing the string id.
        let replies: Vec<Value> = parser
            .take_replies()
            .iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect();
        assert_eq!(
            replies,
            [
                json!({"id": "q1", "error": {"code": -32601, "message": "codex: unsupported request fs/readFile"}})
            ]
        );
        // Error replies to H7's own requests are handed over, malformed or not.
        let responses = parser.take_responses();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].id, RpcId::Num(7));
        assert_eq!(
            responses[0].result,
            Err(RpcError {
                code: -32000,
                message: "boom".into(),
                data: None
            })
        );
        assert_eq!(responses[1].id, RpcId::Num(8));
        let e = responses[1].result.as_ref().unwrap_err();
        assert_eq!(e.code, -32603);
        assert_eq!(e.message, "\"not an object\"");
        // The thread came from the first notification that named one.
        assert_eq!(parser.handler().thread_id(), Some("t"));
    }
}

#[test]
fn an_error_reply_does_not_name_the_thread() {
    let mut parser = stream(None);
    parser.feed(
        br#"{"id":1,"error":{"code":-1,"message":"no","data":{"thread":{"id":"t9"}}}}
"#,
    );
    assert_eq!(parser.handler().thread_id(), None);
    // A success reply with no thread does not either.
    parser.feed(b"{\"id\":2,\"result\":{\"ok\":true}}\n");
    assert_eq!(parser.handler().thread_id(), None);
    assert_eq!(parser.take_responses().len(), 2);
}

#[test]
fn blank_and_crlf_lines_are_read_as_lines() {
    let mut parser = stream(Some("t"));
    let events = bodies(parser.feed(
        b"\r\n  \r\n{\"method\":\"item/agentMessage/delta\",\"params\":{\"threadId\":\"t\",\"itemId\":\"m\",\"delta\":\"x\"}}\r\n",
    ));
    assert_eq!(
        events,
        [
            EventBody::TurnStarted,
            EventBody::TextDelta { text: "x".into() }
        ]
    );
}

#[test]
fn a_line_over_the_limit_is_a_bad_line_and_the_next_one_reads() {
    let mut parser = Lines::with_max(CodexParser::new(Some("t".into()), 0), 64);
    let mut bytes = format!(
        "{{\"method\":\"item/agentMessage/delta\",\"params\":{{\"threadId\":\"t\",\"itemId\":\"m\",\"delta\":\"{}\"}}}}\n",
        "x".repeat(100)
    )
    .into_bytes();
    bytes.extend_from_slice(b"{\"method\":\"turn/started\",\"params\":{\"threadId\":\"t\"}}\n");
    let events = bodies(replay(&mut parser, &bytes, 9));
    assert_eq!(code_of(&events[0]), Some(codes::BAD_LINE));
    assert_eq!(events[1..], [EventBody::TurnStarted]);
}

fn id(n: i64) -> RpcId {
    RpcId::Num(n)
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
    for (n, (method, params, what)) in cases.into_iter().enumerate() {
        let n = i64::try_from(n).unwrap() + 100;
        let mut parser = stream(Some("t"));
        let line = format!("{}\n", json!({"id": n, "method": method, "params": params}));
        let events = bodies(parser.feed(line.as_bytes()));
        assert_eq!(events.len(), 1, "{what}: {events:?}");
        assert_eq!(code_of(&events[0]), Some(codes::DECLINED), "{what}");
        let EventBody::Notice { text, .. } = &events[0] else {
            unreachable!()
        };
        assert!(
            text.starts_with(&format!("codex: declined {what} because")),
            "{text}"
        );
        assert!(text.ends_with('.'), "{text}");
        let replies = parser.take_replies();
        assert_eq!(
            serde_json::from_str::<Value>(&replies[0]).unwrap(),
            json!({"id": n, "result": {"decision": "decline"}})
        );
        // Nothing is left pending for a declined request.
        assert!(
            parser
                .handler()
                .mapper()
                .pending(&format!("codex-n{n}"))
                .is_none()
        );
    }
}

#[test]
fn approvals_h7_shows_are_pending_and_need_no_reply_from_the_parser() {
    let mut parser = stream(Some("t"));
    let lines = br#"{"id":1,"method":"item/permissions/requestApproval","params":{"threadId":"t","itemId":"x","permissions":{"network":true}}}
{"id":"s","method":"item/tool/requestUserInput","params":{"threadId":"t","itemId":"q","questions":[{"id":"a","header":"H","question":"Which?","options":[{"label":"one","description":"1"},{"label":"two"}]},{"id":"b","question":"Free?"}]}}
{"id":2,"method":"item/fileChange/requestApproval","params":{"threadId":"t","itemId":"unknown-item"}}
"#;
    let events = bodies(parser.feed(lines));
    assert!(parser.take_replies().is_empty());
    assert_eq!(events[0], EventBody::TurnStarted);
    match &events[1] {
        EventBody::ApprovalNeeded {
            request_id,
            tool,
            input,
            tool_use_id,
        } => {
            assert_eq!(request_id, "codex-n1");
            assert_eq!(tool, "Permissions");
            assert_eq!(input["permissions"]["network"], true);
            assert_eq!(tool_use_id.as_deref(), Some("x"));
        }
        other => panic!("{other:?}"),
    }
    match &events[2] {
        EventBody::Question {
            request_id,
            questions,
            tool_use_id,
            ..
        } => {
            assert_eq!(request_id, "codex-ss");
            assert_eq!(questions.len(), 2);
            assert_eq!(questions[0].header, "H");
            assert_eq!(questions[0].options[1].label, "two");
            assert_eq!(questions[0].options[1].description, "");
            assert!(!questions[0].multi_select);
            assert_eq!(questions[1].header, "");
            assert!(questions[1].options.is_empty());
            assert_eq!(tool_use_id.as_deref(), Some("q"));
        }
        other => panic!("{other:?}"),
    }
    // A patch approval for an item never seen shows no changes.
    match &events[3] {
        EventBody::ApprovalNeeded { tool, input, .. } => {
            assert_eq!(tool, "Patch");
            assert_eq!(input, &json!({"changes": []}));
        }
        other => panic!("{other:?}"),
    }
    let mapper = parser.handler().mapper();
    assert!(matches!(
        mapper.pending("codex-n1"),
        Some((RpcId::Num(1), Prompt::Permissions(p))) if p["network"] == true
    ));
    assert!(matches!(
        mapper.pending("codex-ss"),
        Some((RpcId::Str(s), Prompt::Questions(q))) if s == "s" && q.len() == 2 && q[1] == ("b".to_string(), "Free?".to_string())
    ));
    assert!(matches!(
        mapper.pending("codex-n2"),
        Some((_, Prompt::Decision))
    ));
    // Answering one takes it out; a resolution of it then says nothing.
    parser.handler_mut().mapper_mut().answered("codex-n1");
    assert!(parser.handler().mapper().pending("codex-n1").is_none());
    let resolved = parser.feed(
        b"{\"method\":\"serverRequest/resolved\",\"params\":{\"threadId\":\"t\",\"requestId\":1}}\n",
    );
    assert!(resolved.is_empty());
    // An unanswered one is cancelled by its resolution, once.
    let resolved = bodies(parser.feed(
        b"{\"method\":\"serverRequest/resolved\",\"params\":{\"threadId\":\"t\",\"requestId\":2}}\n",
    ));
    assert_eq!(
        resolved,
        [EventBody::ApprovalCancelled {
            request_id: "codex-n2".into()
        }]
    );
}

#[test]
fn error_notifications_are_backend_errors_with_or_without_a_message() {
    let mut m = Mapper::new();
    let events = m.notification(
        "error",
        &json!({"threadId": "t", "error": {"message": "overloaded"}, "willRetry": true}),
    );
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        EventBody::Notice { level: Level::Error, code: Some(c), text, .. }
            if c == codes::BACKEND_ERROR && text == "overloaded"
    ));
    // A usage-limit refusal Codex retries itself says nothing of limits.
    let events = m.notification(
        "error",
        &json!({"error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"}, "willRetry": true}),
    );
    assert_eq!(events.len(), 1);
    // Without retry it also reports the limit as reached.
    let events = m.notification(
        "error",
        &json!({"error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"}, "willRetry": false}),
    );
    assert_eq!(code_of(&events[0]), Some(codes::BACKEND_ERROR));
    assert!(
        matches!(&events[1], EventBody::Limits(l) if l.limited),
        "{events:?}"
    );
    // An error with no message object still gives a coded notice.
    let events = m.notification("error", &json!({}));
    assert_eq!(code_of(&events[0]), Some(codes::BACKEND_ERROR));
}

#[test]
fn unknown_and_ignored_notifications_yield_nothing_directly() {
    let mut m = Mapper::new();
    for method in [
        "thread/started",
        "thread/status/changed",
        "mcpServer/startupStatus/updated",
        "turn/diff/updated",
        "turn/plan/updated",
        "skills/changed",
        "item/reasoning/summaryPartAdded",
        "account/updated",
        "account/",
        "thread/tokenUsage/updated",
        "item/fileChange/patchUpdated",
        "",
        "item/agentMessage",
        "ITEM/AGENTMESSAGE/DELTA",
        "serverRequest/resolved",
    ] {
        assert!(
            m.notification(method, &json!({"threadId": "t"})).is_empty(),
            "{method}"
        );
    }
    // Null params never panic.
    for method in ["item/started", "item/completed", "turn/completed", "error"] {
        let _ = m.notification(method, &Value::Null);
    }
}

#[test]
fn items_with_unknown_or_missing_types_are_dropped_both_ways() {
    let mut m = Mapper::new();
    for item in [
        json!({"id": "a", "type": "userMessage"}),
        json!({"id": "a", "type": "imageView"}),
        json!({"id": "a"}),
        json!({"id": "a", "type": null}),
        json!({"id": "a", "type": ["commandExecution"]}),
        json!("commandExecution"),
    ] {
        let params = json!({ "item": item });
        assert!(
            m.notification("item/started", &params).is_empty(),
            "{params}"
        );
        assert!(
            m.notification("item/completed", &params).is_empty(),
            "{params}"
        );
    }
    // Known started-only kinds have no completion event when they are
    // not tools, and vice versa.
    assert!(
        m.notification(
            "item/started",
            &json!({"item": {"id": "r", "type": "reasoning"}})
        )
        .is_empty()
    );
    assert!(
        m.notification(
            "item/started",
            &json!({"item": {"id": "r", "type": "agentMessage"}})
        )
        .is_empty()
    );
}

#[test]
fn tool_results_for_failed_or_empty_items() {
    let mut m = Mapper::new();
    let done =
        |m: &mut Mapper, item: Value| m.notification("item/completed", &json!({ "item": item }));
    assert_eq!(
        done(
            &mut m,
            json!({"id": "c", "type": "commandExecution", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"})
        ),
        [EventBody::ToolResult {
            id: "c".into(),
            output: "ok".into(),
            is_error: false
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "c", "type": "commandExecution", "status": "completed"})
        ),
        [EventBody::ToolResult {
            id: "c".into(),
            output: String::new(),
            is_error: false
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "f", "type": "fileChange", "status": "failed"})
        ),
        [EventBody::ToolResult {
            id: "f".into(),
            output: "failed".into(),
            is_error: true
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "m", "type": "mcpToolCall", "status": "failed", "error": {"message": "denied"}})
        ),
        [EventBody::ToolResult {
            id: "m".into(),
            output: "denied".into(),
            is_error: true
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "m", "type": "mcpToolCall", "status": "failed", "error": {"code": 1}})
        ),
        [EventBody::ToolResult {
            id: "m".into(),
            output: "null".into(),
            is_error: true
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "w", "type": "webSearch", "results": null})
        ),
        [EventBody::ToolResult {
            id: "w".into(),
            output: String::new(),
            is_error: false
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "w", "type": "webSearch", "results": ["a"]})
        ),
        [EventBody::ToolResult {
            id: "w".into(),
            output: "[\"a\"]".into(),
            is_error: false
        }]
    );
    assert_eq!(
        done(
            &mut m,
            json!({"id": "r", "type": "reasoning", "summary": ["a", 5, "b"]})
        ),
        [EventBody::Thinking {
            text: "a\nb".into()
        }]
    );
    assert_eq!(
        done(&mut m, json!({"id": "k", "type": "contextCompaction"})),
        [EventBody::Compacted {
            pre_tokens: 0,
            post_tokens: 0
        }]
    );
}

#[test]
fn turn_statuses_codex_does_not_name_end_completed() {
    for (status, want) in [
        (json!("failed"), TurnStatus::Failed),
        (json!("interrupted"), TurnStatus::Interrupted),
        (json!("completed"), TurnStatus::Completed),
        (json!("inProgress"), TurnStatus::Completed),
        (json!(null), TurnStatus::Completed),
        (json!(3), TurnStatus::Completed),
    ] {
        let mut m = Mapper::with_context(42);
        let events = m.notification("turn/completed", &json!({"turn": {"status": status}}));
        match events.last() {
            Some(EventBody::TurnEnded {
                status: got,
                context_tokens,
                duration_ms,
                ..
            }) => {
                assert_eq!(*got, want, "{status}");
                // No usage yet: the resumed context stands.
                assert_eq!(*context_tokens, 42);
                assert_eq!(*duration_ms, 0);
            }
            other => panic!("{status}: {other:?}"),
        }
    }
}

#[test]
fn a_command_approval_with_a_string_command_is_shown() {
    let mut m = Mapper::new();
    let event = m.request(
        &id(5),
        "item/commandExecution/requestApproval",
        &json!({"itemId": "c", "command": "rm -rf build", "cwd": "/w", "networkApprovalContext": null}),
    );
    match event {
        EventBody::ApprovalNeeded { tool, input, .. } => {
            assert_eq!(tool, "Bash");
            assert_eq!(input["command"], "rm -rf build");
            assert_eq!(input["cwd"], "/w");
            assert!(input["reason"].is_null());
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(m.pending("codex-n5"), Some((_, Prompt::Decision))));
    // An unsupported request leaves nothing pending.
    let event = m.request(&id(6), "item/unknown/requestApproval", &json!({}));
    assert_eq!(code_of(&event), Some(codes::UNSUPPORTED));
    assert!(m.pending("codex-n6").is_none());
}
