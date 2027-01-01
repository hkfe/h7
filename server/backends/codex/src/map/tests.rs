use h7_backend_contract::rpc::RpcId as Id;
use h7_backend_contract::{EventBody as Event, Question, QuestionOption, TurnStatus, codes};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Mapper, Prompt, usage_of};

const TURN: &str = include_str!("../../tests/fixtures/codex-0.178.0/turn.jsonl");
const QUESTION: &str = include_str!("../../tests/fixtures/codex-0.178.0/question.jsonl");

fn replay(fixture: &str) -> Vec<Event> {
    #[derive(Deserialize)]
    struct Message {
        id: Option<Id>,
        method: String,
        params: Value,
    }

    let mut mapper = Mapper::default();
    let mut events = Vec::new();
    for line in fixture.lines() {
        let Message { id, method, params } = serde_json::from_str(line).unwrap();
        if let Some(id) = id {
            events.push(mapper.request(&id, &method, &params));
        } else {
            events.extend(mapper.notification(&method, &params));
        }
    }
    events
}

#[test]
fn both_kinds_of_reasoning_delta_start_one_block_and_text_streams() {
    let events = replay(TURN);
    assert_eq!(
        events[1..5],
        [
            Event::ThinkingStarted,
            Event::ThinkingDelta {
                text: "Check files.".into()
            },
            Event::ThinkingDelta {
                text: "Look for notes.".into()
            },
            Event::Thinking {
                text: "Check files.\nAdd notes.".into()
            },
        ]
    );
    assert_eq!(
        events[13..16],
        [
            Event::TextDelta {
                text: "Added ".into()
            },
            Event::TextDelta {
                text: "notes.".into()
            },
            Event::Text {
                text: "Added notes.".into()
            },
        ]
    );
}

#[test]
fn nonzero_exit_fails_even_a_completed_command() {
    let events = replay(TURN);
    assert_eq!(
        events[5..8],
        [
            Event::ToolCall {
                id: "c".into(),
                name: "Bash".into(),
                input: json!({"command":"cat notes","cwd":"/work"}),
            },
            Event::ToolOutput {
                id: "c".into(),
                text: "missing".into()
            },
            Event::ToolResult {
                id: "c".into(),
                output: "missing file\n".into(),
                is_error: true,
            },
        ]
    );
}

#[test]
fn a_declined_command_is_an_error_even_without_an_exit_code() {
    let mut mapper = Mapper::new();
    let command = json!({
        "type":"commandExecution", "id":"c", "command":"ls", "cwd":"/work",
        "commandActions":[], "status":"declined", "exitCode":null
    });
    assert_eq!(
        mapper.completed(&command),
        Some(Event::ToolResult {
            id: "c".into(),
            output: String::new(),
            is_error: true,
        })
    );
}

#[test]
fn a_patch_approval_shows_the_requested_item_even_when_another_started_later() {
    let events = replay(TURN);
    let input = json!({"changes":[{"path":"notes","kind":{"type":"add"},"diff":"hello\n"}]});
    assert_eq!(
        events[8],
        Event::ToolCall {
            id: "p1".into(),
            name: "Patch".into(),
            input: input.clone()
        }
    );
    assert!(matches!(&events[9], Event::ToolCall { id, .. } if id == "p2"));
    assert_eq!(
        events[10],
        Event::ApprovalNeeded {
            request_id: "codex-n7".into(),
            tool: "Patch".into(),
            tool_use_id: Some("p1".into()),
            input,
        }
    );
    assert!(matches!(&events[11], Event::ToolResult { id, is_error: false, .. } if id == "p1"));
    assert!(matches!(&events[12], Event::ToolResult { id, is_error: true, .. } if id == "p2"));
}

#[test]
fn a_patch_approval_shows_the_latest_changes_and_the_reason() {
    let mut mapper = Mapper::new();
    let patch = json!({
        "type":"fileChange", "id":"p", "status":"inProgress",
        "changes":[{"path":"notes", "kind":{"type":"add"}, "diff":"first\n"}]
    });
    assert!(mapper.started(&patch).is_some());
    let changes = json!([{"path":"notes", "kind":{"type":"add"}, "diff":"revised\n"}]);
    let update = json!({"threadId":"t", "turnId":"a", "itemId":"p", "changes":changes});
    assert!(
        mapper
            .notification("item/fileChange/patchUpdated", &update)
            .is_empty()
    );
    let params = json!({
        "threadId":"t", "turnId":"a", "itemId":"p", "startedAtMs":1, "reason":"Add notes"
    });
    assert_eq!(
        mapper.request(&Id::Num(2), "item/fileChange/requestApproval", &params),
        Event::ApprovalNeeded {
            request_id: "codex-n2".into(),
            tool: "Patch".into(),
            tool_use_id: Some("p".into()),
            input: json!({"changes":changes, "reason":"Add notes"}),
        }
    );
}

#[test]
fn the_turn_has_its_duration_and_latest_usage_but_context_is_not_cumulative() {
    let events = replay(TURN);
    assert_eq!(events.len(), 17);
    assert_eq!(events[0], Event::TurnStarted);
    assert_eq!(
        events[16],
        Event::TurnEnded {
            usage: usage_of(&json!({
                "last":{"inputTokens":80,"cachedInputTokens":30,"outputTokens":12,
                        "reasoningOutputTokens":0,"totalTokens":92},
                "total":{"inputTokens":130,"cachedInputTokens":30,"outputTokens":22,
                         "reasoningOutputTokens":3,"totalTokens":152},
                "modelContextWindow":8192
            })),
            context_tokens: 92,
            context_window: 8192,
            cost_usd: None,
            duration_ms: 900,
            status: TurnStatus::Completed,
        }
    );
}

#[test]
fn only_an_open_question_is_cancelled_and_only_once() {
    let events = replay(QUESTION);
    let [
        Event::Question {
            request_id,
            questions,
            tool_use_id,
            ..
        },
        cancelled,
    ] = events.as_slice()
    else {
        panic!("expected a question then a cancellation, got {events:?}");
    };
    assert_eq!(request_id, "codex-sq");
    assert_eq!(tool_use_id.as_deref(), Some("ask"));
    assert_eq!(
        questions,
        &[
            Question {
                question: "Which format?".into(),
                header: "Format".into(),
                multi_select: false,
                options: vec![
                    QuestionOption {
                        label: "JSON".into(),
                        description: "Structured data".into()
                    },
                    QuestionOption {
                        label: "CSV".into(),
                        description: "Table".into()
                    },
                ],
            },
            Question {
                question: "Where?".into(),
                header: "Destination".into(),
                multi_select: false,
                options: vec![],
            },
        ]
    );
    assert_eq!(
        cancelled,
        &Event::ApprovalCancelled {
            request_id: "codex-sq".into()
        }
    );
}

#[test]
fn ignored_and_unknown_notifications_are_silent_but_unsupported_requests_are_visible() {
    let mut mapper = Mapper::default();
    for method in [
        "skills/changed",
        "unknown",
        "unknown",
        "thread/started",
        "thread/status/changed",
        "mcpServer/startupStatus/updated",
        "turn/diff/updated",
        "turn/plan/updated",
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
            mapper
                .notification(method, &json!({"threadId": "t"}))
                .is_empty(),
            "{method}"
        );
    }
    // Null params never panic.
    for method in ["item/started", "item/completed", "turn/completed", "error"] {
        let _ = mapper.notification(method, &Value::Null);
    }
    assert!(matches!(
        mapper.request(&Id::Num(1), "attestation/generate", &json!({})),
        Event::Notice { .. }
    ));
}

#[test]
fn resolution_distinguishes_numeric_ids_from_strings() {
    let mut mapper = Mapper::new();
    let params = json!({
        "threadId":"t", "turnId":"a", "itemId":"c", "startedAtMs":1,
        "command":"ls", "cwd":"/work", "reason":"List files"
    });
    let method = "item/commandExecution/requestApproval";
    assert_eq!(
        mapper.request(&Id::Num(7), method, &params),
        Event::ApprovalNeeded {
            request_id: "codex-n7".into(),
            tool: "Bash".into(),
            input: json!({"command":"ls", "cwd":"/work", "reason":"List files"}),
            tool_use_id: Some("c".into()),
        }
    );
    let resolved = json!({"threadId":"t", "requestId":"7"});
    assert!(
        mapper
            .notification("serverRequest/resolved", &resolved)
            .is_empty()
    );
    let Event::ApprovalNeeded { request_id, .. } =
        mapper.request(&Id::Str("7".into()), method, &params)
    else {
        panic!("missing approval");
    };
    assert_eq!(request_id, "codex-s7");
    assert_eq!(
        mapper.notification("serverRequest/resolved", &resolved),
        [Event::ApprovalCancelled { request_id }]
    );
    assert!(mapper.pending("codex-n7").is_some());
    mapper.answered("codex-n7");
    assert!(matches!(
        mapper.request(&Id::Str("7".into()), method, &params),
        Event::ApprovalNeeded { request_id, .. } if request_id == "codex-s7"
    ));
}

#[test]
fn mcp_and_web_search_keep_their_tool_inputs() {
    let mut mapper = Mapper::new();
    let mut mcp = json!({
        "type":"mcpToolCall", "id":"a", "server":"docs", "tool":"lookup",
        "arguments":{"page":2}, "status":"inProgress"
    });
    assert_eq!(
        mapper.started(&mcp),
        Some(Event::ToolCall {
            id: "a".into(),
            name: "mcp__docs__lookup".into(),
            input: json!({"page":2})
        })
    );
    mcp["status"] = json!("completed");
    mcp["result"] = json!({"content":[{"type":"text","text":"found"}]});
    assert_eq!(
        mapper.completed(&mcp),
        Some(Event::ToolResult {
            id: "a".into(),
            output: mcp["result"].to_string(),
            is_error: false
        })
    );
    let search = json!({"type":"webSearch","id":"b","query":"trees"});
    assert_eq!(
        mapper.started(&search),
        Some(Event::ToolCall {
            id: "b".into(),
            name: "WebSearch".into(),
            input: json!({"query":"trees"})
        })
    );
}

#[test]
fn compaction_and_a_failed_turn_without_usage() {
    let mut mapper = Mapper::new();
    let compacted = Event::Compacted {
        pre_tokens: 0,
        post_tokens: 0,
    };
    assert_eq!(
        mapper.notification("thread/compacted", &json!({"threadId":"t","turnId":"a"})),
        std::slice::from_ref(&compacted)
    );
    assert_eq!(
        mapper.completed(&json!({"type":"contextCompaction","id":"cc"})),
        Some(compacted)
    );
    let error = json!({"threadId":"t","turnId":"b","error":{"message":"busy"},"willRetry":false});
    assert_eq!(
        mapper.notification("error", &error),
        [Event::error(codes::BACKEND_ERROR, "busy".into())]
    );
    let failed = json!({"threadId":"t","turn":{"id":"b","items":[],"status":"failed"}});
    assert_eq!(
        mapper.notification("turn/completed", &failed),
        [Event::TurnEnded {
            status: TurnStatus::Failed,
            usage: usage_of(&json!({})),
            cost_usd: None,
            duration_ms: 0,
            context_tokens: 0,
            context_window: 0,
        }]
    );
}

#[test]
fn turn_statuses_map_to_end_statuses() {
    for (status, want) in [
        (json!("failed"), TurnStatus::Failed),
        (json!("interrupted"), TurnStatus::Interrupted),
        (json!("completed"), TurnStatus::Completed),
        (json!("inProgress"), TurnStatus::Completed),
        (json!(null), TurnStatus::Completed),
        (json!(3), TurnStatus::Completed),
    ] {
        let mut mapper = Mapper::with_context(42);
        let events = mapper.notification("turn/completed", &json!({"turn": {"status": status}}));
        // No usage yet: the resumed context stands.
        assert_eq!(
            events,
            [Event::TurnEnded {
                status: want,
                usage: usage_of(&json!({})),
                cost_usd: None,
                duration_ms: 0,
                context_tokens: 42,
                context_window: 0,
            }],
            "{status}"
        );
    }
}

#[test]
fn requests_h7_shows_are_pending_until_answered() {
    let cases = [
        (
            "item/permissions/requestApproval",
            json!({"threadId": "t", "itemId": "x", "permissions": {"network": true}}),
            "Permissions",
            json!({"threadId": "t", "itemId": "x", "permissions": {"network": true}}),
        ),
        // A patch approval for an item never seen shows no changes.
        (
            "item/fileChange/requestApproval",
            json!({"threadId": "t", "itemId": "x"}),
            "Patch",
            json!({"changes": []}),
        ),
        (
            "item/commandExecution/requestApproval",
            json!({"itemId": "x", "command": "rm -rf build", "cwd": "/w", "networkApprovalContext": null}),
            "Bash",
            json!({"command": "rm -rf build", "cwd": "/w", "reason": null}),
        ),
    ];
    for (method, params, tool, input) in cases {
        let mut mapper = Mapper::new();
        assert_eq!(
            mapper.request(&Id::Num(1), method, &params),
            Event::ApprovalNeeded {
                request_id: "codex-n1".into(),
                tool: tool.into(),
                input,
                tool_use_id: Some("x".into()),
            },
            "{method}"
        );
        let prompt = mapper.pending("codex-n1").map(|(_, p)| p);
        match tool {
            "Permissions" => {
                assert!(matches!(prompt, Some(Prompt::Permissions(p)) if p["network"] == true));
            }
            _ => assert!(matches!(prompt, Some(Prompt::Decision)), "{method}"),
        }
        mapper.answered("codex-n1");
        assert!(mapper.pending("codex-n1").is_none(), "{method}");
    }
    // An unsupported request leaves nothing pending.
    let mut mapper = Mapper::new();
    let event = mapper.request(&Id::Num(6), "item/unknown/requestApproval", &json!({}));
    assert!(matches!(event, Event::Notice { code: Some(c), .. } if c == codes::UNSUPPORTED));
    assert!(mapper.pending("codex-n6").is_none());
}

#[test]
fn a_question_with_parts_missing_gets_empty_ones() {
    let mut mapper = Mapper::new();
    let params = json!({"itemId": "q", "questions": [
        {"id": "a", "header": "H", "question": "Which?", "options": [{"label": "one", "description": "1"}, {"label": "two"}]},
        {"id": "b", "question": "Free?"}
    ]});
    let Event::Question { questions, .. } =
        mapper.request(&Id::Str("s".into()), "item/tool/requestUserInput", &params)
    else {
        panic!("no question");
    };
    assert_eq!(questions[0].options[1].description, "");
    assert!(!questions[0].multi_select);
    assert_eq!(questions[1].header, "");
    assert!(questions[1].options.is_empty());
    assert!(matches!(
        mapper.pending("codex-ss"),
        Some((Id::Str(s), Prompt::Questions(q))) if s == "s" && q[1] == ("b".to_string(), "Free?".to_string())
    ));
}

#[test]
fn a_refused_login_has_its_own_code_once_codex_gives_up() {
    for (retries, code) in [(true, codes::BACKEND_ERROR), (false, codes::LOGIN_REFUSED)] {
        let error = json!({"message": "401", "codexErrorInfo": "unauthorized"});
        let params = json!({"threadId": "t", "error": error, "willRetry": retries});
        let events = Mapper::new().notification("error", &params);
        assert_eq!(events, [Event::error(code, "401".into())]);
    }
}

#[test]
fn error_notifications_are_backend_errors() {
    // (params, the notice's text, whether limits are reported reached)
    let cases = [
        (
            json!({"threadId": "t", "error": {"message": "overloaded"}, "willRetry": true}),
            "overloaded",
            false,
        ),
        // A usage-limit refusal Codex retries itself says nothing of limits.
        (
            json!({"error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"}, "willRetry": true}),
            "limit",
            false,
        ),
        (
            json!({"error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"}, "willRetry": false}),
            "limit",
            true,
        ),
    ];
    for (params, text, limited) in cases {
        let events = Mapper::new().notification("error", &params);
        assert_eq!(
            events[0],
            Event::error(codes::BACKEND_ERROR, text.into()),
            "{params}"
        );
        assert_eq!(
            events
                .iter()
                .any(|e| matches!(e, Event::Limits(l) if l.limited)),
            limited,
            "{params}"
        );
    }
    // An error with no message object is still a coded notice.
    let events = Mapper::new().notification("error", &json!({}));
    assert!(matches!(&events[0], Event::Notice { code: Some(c), .. } if c == codes::BACKEND_ERROR));
}

#[test]
fn items_of_unknown_or_missing_type_are_dropped() {
    let mut mapper = Mapper::new();
    for item in [
        json!({"id": "a", "type": "userMessage"}),
        json!({"id": "a", "type": "imageView"}),
        json!({"id": "a", "type": "hologram"}),
        json!({"id": "a"}),
        json!({"id": "a", "type": null}),
        json!({"id": "a", "type": 7}),
        json!({"id": "a", "type": ["commandExecution"]}),
        json!("commandExecution"),
    ] {
        let params = json!({ "item": item });
        assert!(
            mapper.notification("item/started", &params).is_empty(),
            "{params}"
        );
        assert!(
            mapper.notification("item/completed", &params).is_empty(),
            "{params}"
        );
    }
    // Reasoning and messages start nothing; their deltas and completion do.
    for kind in ["reasoning", "agentMessage"] {
        let params = json!({"item": {"id": "r", "type": kind}});
        assert!(
            mapper.notification("item/started", &params).is_empty(),
            "{kind}"
        );
    }
}

#[test]
fn completed_items_become_results() {
    let ok = |id: &str, output: &str| Event::ToolResult {
        id: id.into(),
        output: output.into(),
        is_error: false,
    };
    let failed = |id: &str, output: &str| Event::ToolResult {
        id: id.into(),
        output: output.into(),
        is_error: true,
    };
    let cases = [
        (
            json!({"id": "c", "type": "commandExecution", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"}),
            ok("c", "ok"),
        ),
        (
            json!({"id": "c", "type": "commandExecution", "status": "completed"}),
            ok("c", ""),
        ),
        (
            json!({"id": "f", "type": "fileChange", "status": "failed"}),
            failed("f", "failed"),
        ),
        (
            json!({"id": "m", "type": "mcpToolCall", "status": "failed", "error": {"message": "denied"}}),
            failed("m", "denied"),
        ),
        (
            json!({"id": "m", "type": "mcpToolCall", "status": "failed", "error": {"code": 1}}),
            failed("m", "null"),
        ),
        (
            json!({"id": "w", "type": "webSearch", "results": null}),
            ok("w", ""),
        ),
        (
            json!({"id": "w", "type": "webSearch", "results": ["a"]}),
            ok("w", "[\"a\"]"),
        ),
        (
            json!({"id": "r", "type": "reasoning", "summary": ["a", 5, "b"]}),
            Event::Thinking {
                text: "a\nb".into(),
            },
        ),
    ];
    for (item, want) in cases {
        let mut mapper = Mapper::new();
        assert_eq!(
            mapper.notification("item/completed", &json!({ "item": item })),
            [want],
            "{item}"
        );
    }
}
