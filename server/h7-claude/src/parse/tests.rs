use serde_json::json;

use super::*;

fn parse_all(fixture: &str) -> Vec<Event> {
    let mut parser = Parser::new();
    fixture.lines().flat_map(|line| parser.line(line)).collect()
}

const TEXT: &str = include_str!("../../tests/fixtures/text.jsonl");
const PARTIAL: &str = include_str!("../../tests/fixtures/partial_thinking_tool.jsonl");
const ALLOW: &str = include_str!("../../tests/fixtures/approval_allow.jsonl");
const DENY: &str = include_str!("../../tests/fixtures/approval_deny.jsonl");
const ASK: &str = include_str!("../../tests/fixtures/ask_user_question.jsonl");
const CONTROL: &str = include_str!("../../tests/fixtures/control_responses.jsonl");
const COMPACT: &str = include_str!("../../tests/fixtures/compact.jsonl");
const SLASH: &str = include_str!("../../tests/fixtures/slash_command.jsonl");
const GOAL_MET: &str = include_str!("../../tests/fixtures/goal_met.jsonl");
const GOAL_UNMET: &str = include_str!("../../tests/fixtures/goal_unmet.jsonl");

#[test]
fn init_becomes_started_with_its_inventory() {
    let events = parse_all(TEXT);
    let Event::Started {
        session_id,
        model,
        cwd,
        permission_mode,
        tools,
        mcp_servers,
        slash_commands,
    } = &events[0]
    else {
        panic!("first event is not Started: {events:?}");
    };
    assert_eq!(session_id, "4dc73d39-8383-4de2-9a29-ae27cf1d62c5");
    assert_eq!(model, "claude-fable-5-2");
    assert_eq!(cwd, "REDACTED_PATH");
    assert_eq!(permission_mode, "default");
    assert_eq!(tools, &["Bash", "Read"]);
    assert_eq!(mcp_servers, &["example-server"]);
    assert_eq!(slash_commands, &["example-command", "review"]);
}

#[test]
fn a_plain_reply_is_text_then_turn_ended() {
    let events = parse_all(TEXT);
    assert_eq!(
        events[1],
        Event::Text {
            text: "pong".into()
        }
    );
    let Event::TurnEnded {
        context_tokens,
        cost_usd,
        is_error,
        ..
    } = events[3]
    else {
        panic!("no TurnEnded: {events:?}");
    };
    // The recorded `rate_limit_event`.
    assert_eq!(
        events[2],
        Event::UsageLimit(UsageLimit {
            state: LimitState::Ok,
            used_percent: Some(25.0),
            resets_at: Some(1796593800),
            window: Some("five_hour".into()),
        })
    );
    assert_eq!(context_tokens, 2 + 23561 + 18079);
    assert!(cost_usd > 0.38);
    assert!(!is_error);
    assert_eq!(events.len(), 4);
}

#[test]
fn repeated_init_lines_of_one_session_start_it_once() {
    let started = parse_all(COMPACT)
        .into_iter()
        .filter(|e| matches!(e, Event::Started { .. }))
        .count();
    assert_eq!(started, 1);
}

#[test]
fn a_later_init_of_the_session_reports_a_changed_mode_or_model() {
    let init = |mode: &str, model: &str| {
        json!({"type": "system", "subtype": "init", "session_id": "s1", "cwd": "/w",
               "model": model, "permissionMode": mode})
        .to_string()
    };
    let mut parser = Parser::new();
    assert!(matches!(
        parser.line(&init("plan", "m1")).as_slice(),
        [Event::Started { .. }]
    ));
    assert_eq!(parser.line(&init("plan", "m1")), vec![]);
    // Claude left plan mode on its own: the next turn's init says so.
    assert_eq!(
        parser.line(&init("default", "m1")),
        vec![Event::ModeChanged {
            mode: "default".into()
        }]
    );
    assert_eq!(
        parser.line(&init("default", "m2")),
        vec![Event::ModelChanged { model: "m2".into() }]
    );
    // A mode H7 set and the CLI confirmed is not reported again.
    parser.line(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"h7-1","response":{"mode":"acceptEdits"}}}"#,
    );
    assert_eq!(parser.line(&init("acceptEdits", "m2")), vec![]);
}

#[test]
fn partial_messages_stream_thinking_and_text_deltas() {
    let events = parse_all(PARTIAL);
    assert!(events.contains(&Event::ThinkingDelta {
        text: String::new()
    }));
    assert!(events.contains(&Event::TextDelta {
        text: "Done.".into()
    }));
    assert!(events.contains(&Event::Text {
        text: "Done.".into()
    }));
}

#[test]
fn tool_use_and_its_result_are_paired_by_id() {
    let events = parse_all(PARTIAL);
    assert!(events.contains(&Event::ToolCall {
        id: "toolu_01PHZQjrS74Ab6XvQzvmLYFc".into(),
        name: "Bash".into(),
        input: json!({"command": "echo hello", "description": "Print hello"}),
    }));
    assert!(events.contains(&Event::ToolResult {
        id: "toolu_01PHZQjrS74Ab6XvQzvmLYFc".into(),
        output: "hello".into(),
        is_error: false,
    }));
}

#[test]
fn can_use_tool_becomes_approval_needed() {
    let events = parse_all(ALLOW);
    assert!(events.contains(&Event::ApprovalNeeded {
        request_id: "c77288bc-646e-43e9-ab69-6646ede63098".into(),
        tool: "Write".into(),
        input: json!({"file_path": "REDACTED_PATH\\probe.txt", "content": "hi"}),
        tool_use_id: Some("toolu_011mNBy9tWuWGH5PZGajhN3h".into()),
    }));
}

#[test]
fn a_denied_tool_result_is_an_error() {
    let events = parse_all(DENY);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolResult { output, is_error: true, .. } if output == "denied by user"
    )));
}

#[test]
fn ask_user_question_becomes_a_question() {
    let events = parse_all(ASK);
    let Some(Event::Question {
        request_id,
        questions,
        input,
        ..
    }) = events.iter().find(|e| matches!(e, Event::Question { .. }))
    else {
        panic!("no Question: {events:?}");
    };
    assert_eq!(request_id, "0b7c4e8e-ask");
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0].question, "What should the project be?");
    assert_eq!(questions[0].options[1].label, "A game");
    assert!(!questions[0].multi_select);
    assert!(questions[1].multi_select);
    assert!(input["questions"].is_array());
}

#[test]
fn only_the_pending_initialize_response_is_consumed() {
    let refused = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"error","error":"unsupported"}}"#;
    let success = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"success","response":{"model":"m"}}}"#;
    let other = r#"{"type":"control_response","response":{"request_id":"h7-1","subtype":"error","error":"refused"}}"#;
    for reply in [refused, success] {
        let mut parser = Parser::new();
        parser.initialize(&[]);
        assert!(matches!(
            parser.line(other).as_slice(),
            [Event::Notice { .. }]
        ));
        assert!(parser.line(reply).is_empty());
        assert!(matches!(
            parser.line(refused).as_slice(),
            [Event::Notice { .. }]
        ));
    }
}

#[test]
fn malformed_lines_omit_excerpts_while_initialize_is_pending() {
    let mut parser = Parser::new();
    parser.initialize(&[]);
    let truncated = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"error","error":"PRIVATE_SENTINEL"#;
    for line in [truncated, "other malformed line"] {
        assert_eq!(
            parser.line(line),
            [Event::Notice {
                text: "skipped a line from claude that is not JSON".into(),
            }]
        );
    }
    let reply = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"success"}}"#;
    assert!(parser.line(reply).is_empty());
    assert!(matches!(
        parser.line("oops").as_slice(),
        [Event::Notice { text }] if text.contains("oops")
    ));
}

#[test]
fn control_responses_report_model_mode_and_refusals() {
    let events = parse_all(CONTROL);
    assert_eq!(
        events[0],
        Event::ModeChanged {
            mode: "plan".into()
        }
    );
    assert!(matches!(&events[1], Event::Notice { text } if text.contains("bypassPermissions")));
    assert_eq!(
        events[4],
        Event::ModelChanged {
            model: "claude-haiku-5-5".into()
        }
    );
}

#[test]
fn cancel_request_withdraws_an_approval() {
    let mut parser = Parser::new();
    let events = parser.line(r#"{"type":"control_cancel_request","request_id":"r1"}"#);
    assert_eq!(
        events,
        vec![Event::ApprovalCancelled {
            request_id: "r1".into()
        }]
    );
}

#[test]
fn compact_boundary_becomes_compacted_and_the_next_turn_answers() {
    let events = parse_all(COMPACT);
    assert!(events.contains(&Event::Compacted {
        pre_tokens: 38784,
        post_tokens: 10990
    }));
    assert!(events.contains(&Event::Text {
        text: "alpha".into()
    }));
    let turns = events
        .iter()
        .filter(|e| matches!(e, Event::TurnEnded { .. }))
        .count();
    assert_eq!(turns, 2);
}

#[test]
fn turn_ended_reads_the_context_window() {
    let events = parse_all(COMPACT);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::TurnEnded {
            context_window: 1_000_000,
            ..
        }
    )));
}

// modelUsage also lists subagent and helper models; the first by name
// (a haiku sorts before opus) gave the meter its window.
#[test]
fn the_context_window_is_the_main_models() {
    let lines = [
        json!({"type":"system","subtype":"init","session_id":"s","model":"claude-opus-9","permissionMode":"default"}),
        json!({"type":"assistant","parent_tool_use_id":null,"message":{"model":"claude-sonnet-9","role":"assistant","content":[]}}),
        json!({"type":"result","modelUsage":{
            "claude-haiku-9":{"contextWindow":200_000},
            "claude-opus-9":{"contextWindow":1_000_000},
            "claude-sonnet-9":{"contextWindow":400_000}}}),
    ];
    let mut parser = Parser::new();
    let events: Vec<Event> = lines
        .iter()
        .flat_map(|l| parser.line(&l.to_string()))
        .collect();
    let windows: Vec<u64> = (events.iter())
        .filter_map(|e| match e {
            Event::TurnEnded { context_window, .. } => Some(*context_window),
            _ => None,
        })
        .collect();
    assert_eq!(windows, [400_000]);
}

// What a local command printed came back as a user line, and was dropped.
#[test]
fn a_local_commands_output_is_a_notice() {
    let events = parse_all(COMPACT);
    assert!(events.contains(&Event::Notice {
        text: "Compacted".into()
    }));
    let mut parser = Parser::new();
    let line = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
        "content": [{"type": "text", "text": "<local-command-stderr>no such thing</local-command-stderr>"}]}});
    assert_eq!(
        parser.line(&line.to_string()),
        [Event::Notice {
            text: "no such thing".into()
        }]
    );
}

// `/compact`'s turn has no assistant message: its context is what the
// compaction left, not the count from before it.
#[test]
fn a_compaction_sets_the_context_and_a_resumed_chat_starts_from_its_own() {
    let events = parse_all(COMPACT);
    let first = events.iter().find_map(|e| match e {
        Event::TurnEnded { context_tokens, .. } => Some(*context_tokens),
        _ => None,
    });
    assert_eq!(first, Some(10990));
    let mut parser = Parser::with_context(4321);
    let result = json!({"type": "result", "total_cost_usd": 0.0});
    assert!(matches!(
        &parser.line(&result.to_string())[..],
        [Event::TurnEnded {
            context_tokens: 4321,
            ..
        }]
    ));
}

#[test]
fn an_expanded_slash_command_replies_like_any_turn() {
    let events = parse_all(SLASH);
    assert!(events.contains(&Event::Text {
        text: "PROBE-OK alpha".into()
    }));
    // The CLI's synthetic user text (the command body) is not a user message.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::UserMessage { .. }))
    );
}

#[test]
fn a_line_that_is_not_json_is_a_notice() {
    let mut parser = Parser::new();
    assert!(matches!(&parser.line("oops")[..], [Event::Notice { .. }]));
    assert!(parser.line("").is_empty());
    assert!(parser.line(r#"{"type":"rate_limit_event"}"#).is_empty());
}

#[test]
fn a_lone_surrogate_escape_does_not_drop_the_line() {
    let mut parser = Parser::new();
    let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"cut \ud83d","is_error":false}]}}"#;
    assert_eq!(
        parser.line(line),
        [Event::ToolResult {
            id: "t1".into(),
            output: "cut \u{fffd}".into(),
            is_error: false,
        }]
    );
}

#[test]
fn replacing_lone_surrogates_keeps_pairs_and_escaped_backslashes() {
    assert_eq!(
        replace_lone_surrogates(r#""\ud83d\ude00 \\ud83d \udc00\ud83d""#),
        r#""\ud83d\ude00 \\ud83d \ufffd\ufffd""#
    );
}

const SUBAGENTS: &str = include_str!("../../tests/fixtures/subagents.jsonl");

#[test]
fn subagent_lines_are_nested_under_their_task() {
    let events = parse_all(SUBAGENTS);
    let nested: Vec<&Event> = events
        .iter()
        .filter_map(|e| match e {
            Event::Nested { parent, event } if parent == "toolu_task1" => Some(event.as_ref()),
            _ => None,
        })
        .collect();
    assert!(matches!(nested[0], Event::ToolCall { name, .. } if name == "TodoWrite"));
    assert!(nested.contains(&&Event::Text {
        text: "The auth module is fine.".into()
    }));
    // Counted from each message's `message_delta`, not the early snapshot
    // its assistant lines carry.
    let usage: Vec<u64> = nested
        .iter()
        .filter_map(|e| match e {
            Event::Usage { output_tokens } => Some(*output_tokens),
            _ => None,
        })
        .collect();
    assert_eq!(usage, [12, 40, 8]);
    assert!(
        nested
            .iter()
            .any(|e| matches!(e, Event::ToolResult { id, .. } if id == "toolu_n2"))
    );
    // The main chat's own events stay as they are.
    assert!(events.contains(&Event::Text {
        text: "Done.".into()
    }));
    let approval = events
        .iter()
        .find_map(|e| match e {
            Event::ApprovalNeeded { tool_use_id, .. } => tool_use_id.clone(),
            _ => None,
        })
        .unwrap();
    assert_eq!(approval, "toolu_n2");
}

#[test]
fn a_subagent_message_counts_its_tokens_once() {
    let mut parser = Parser::new();
    let line = r#"{"type":"assistant","parent_tool_use_id":"p","message":{"id":"m1","usage":{"output_tokens":9},"content":[{"type":"text","text":"a"}]}}"#;
    assert_eq!(parser.line(line).len(), 2);
    assert_eq!(parser.line(line).len(), 1);
    let streamed = r#"{"type":"stream_event","parent_tool_use_id":"p","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"a"}}}"#;
    assert!(parser.line(streamed).is_empty());
}

#[test]
fn a_streamed_subagent_message_counts_its_final_tokens_not_the_snapshot() {
    let mut parser = Parser::new();
    let lines = [
        r#"{"type":"stream_event","parent_tool_use_id":"p","event":{"type":"message_start","message":{"id":"m1","usage":{"output_tokens":7}}}}"#,
        r#"{"type":"assistant","parent_tool_use_id":"p","message":{"id":"m1","usage":{"output_tokens":7},"content":[{"type":"thinking","thinking":"x"}]}}"#,
        r#"{"type":"assistant","parent_tool_use_id":"p","message":{"id":"m1","usage":{"output_tokens":7},"content":[{"type":"text","text":"a"}]}}"#,
        r#"{"type":"stream_event","parent_tool_use_id":"p","event":{"type":"message_delta","usage":{"output_tokens":337}}}"#,
    ];
    let usage: Vec<Event> = lines
        .iter()
        .flat_map(|l| parser.line(l))
        .filter(
            |e| matches!(e, Event::Nested { event, .. } if matches!(**event, Event::Usage { .. })),
        )
        .collect();
    assert_eq!(
        usage,
        [Event::Nested {
            parent: "p".into(),
            event: Box::new(Event::Usage { output_tokens: 337 }),
        }]
    );
}

#[test]
fn thinking_blocks_start_and_finish_and_messages_count_their_tokens() {
    let events = parse_all(PARTIAL);
    let start = events.iter().position(|e| *e == Event::ThinkingStarted);
    let end = events.iter().position(|e| {
        *e == Event::Thinking {
            text: String::new(),
        }
    });
    assert!(start.unwrap() < end.unwrap(), "{events:?}");
    assert!(events.contains(&Event::Usage { output_tokens: 157 }));
}

#[test]
fn tool_progress_with_output_becomes_tool_output() {
    let mut parser = Parser::new();
    let line = r#"{"type":"tool_progress","tool_use_id":"t1","parent_tool_use_id":null,"output":"running 3 tests"}"#;
    assert_eq!(
        parser.line(line),
        vec![Event::ToolOutput {
            id: "t1".into(),
            text: "running 3 tests".into()
        }]
    );
    let timer = r#"{"type":"tool_progress","tool_use_id":"t1","parent_tool_use_id":null,"elapsed_time_seconds":3}"#;
    assert!(parser.line(timer).is_empty());
}

// A synthetic message (an API error) carries a zeroed usage: it must not
// set the context meter to 0.
#[test]
fn a_synthetic_message_leaves_the_context_size_alone() {
    let mut parser = Parser::new();
    parser.line(
        r#"{"type":"assistant","message":{"model":"claude-x","content":[],"usage":{"input_tokens":5,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000}}}"#,
    );
    parser.line(
        r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: overloaded"}],"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0}}}"#,
    );
    let events = parser.line(r#"{"type":"result","subtype":"success","is_error":false}"#);
    assert!(
        matches!(
            &events[..],
            [Event::TurnEnded {
                context_tokens: 1105,
                ..
            }]
        ),
        "{events:?}"
    );
}

#[test]
fn a_failed_turn_says_why_before_it_ends() {
    let mut parser = Parser::new();
    let notice = |line: &str| -> String {
        match &Parser::new().line(line)[..] {
            [
                Event::Notice { text },
                Event::TurnEnded { is_error: true, .. },
            ] => text.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        notice(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["stream closed","retry later"]}"#
        ),
        "the turn failed: stream closed; retry later"
    );
    assert_eq!(
        notice(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"boom"}"#
        ),
        "the turn failed: boom"
    );
    assert_eq!(
        notice(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#),
        "the turn failed: error_max_turns"
    );
    // A turn that did not fail has no notice.
    assert!(matches!(
        &parser.line(r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#)[..],
        [Event::TurnEnded {
            is_error: false,
            ..
        }]
    ));
}

#[test]
fn a_control_request_h7_does_not_handle_gets_an_error_answer() {
    let mut parser = Parser::new();
    let events = parser.line(
        r#"{"type":"control_request","request_id":"req-9","request":{"subtype":"elicitation","mcp_server_name":"x"}}"#,
    );
    assert!(
        matches!(&events[..], [Event::Notice { text }] if text.contains("elicitation")),
        "{events:?}"
    );
    let replies = parser.take_replies();
    assert_eq!(replies.len(), 1);
    let reply: serde_json::Value = serde_json::from_str(&replies[0]).unwrap();
    assert_eq!(
        reply,
        json!({"type":"control_response","response":{"subtype":"error","request_id":"req-9",
               "error":"H7 does not support the elicitation request"}})
    );
    assert!(parser.take_replies().is_empty());
    // An approval request is not answered by the parser.
    parser.line(
        r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}"#,
    );
    assert!(parser.take_replies().is_empty());
}

#[test]
fn a_hook_callback_is_answered_at_once_and_told() {
    let mut parser = Parser::new();
    parser.initialize(crate::wire::HookEvent::ALL);
    let line = r#"{"type":"control_request","request_id":"cli-7","request":{"subtype":"hook_callback","callback_id":"h7-PreToolUse","input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}},"tool_use_id":"toolu_1"}}"#;
    let events = parser.line(line);
    assert_eq!(
        events,
        [Event::Hook {
            event: "PreToolUse".into(),
            input: serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}),
            tool_use_id: Some("toolu_1".into()),
        }]
    );
    let replies = parser.take_replies();
    assert_eq!(replies.len(), 1);
    let reply: Value = serde_json::from_str(&replies[0]).unwrap();
    assert_eq!(reply["response"]["request_id"], "cli-7");
    assert_eq!(reply["response"]["subtype"], "success");
    assert_eq!(reply["response"]["response"], serde_json::json!({}));
}

#[test]
fn a_hook_h7_did_not_register_gets_an_error_and_is_not_told() {
    let mut parser = Parser::new();
    let line = r#"{"type":"control_request","request_id":"cli-8","request":{"subtype":"hook_callback","callback_id":"h7-PreToolUse","input":{}}}"#;
    // No initialize at all, then one that registered no hooks.
    for registered in [None, Some(&[][..])] {
        if let Some(hooks) = registered {
            parser.initialize(hooks);
        }
        assert!(parser.line(line).is_empty());
        let replies = parser.take_replies();
        assert_eq!(replies.len(), 1);
        let reply: Value = serde_json::from_str(&replies[0]).unwrap();
        assert_eq!(reply["response"]["subtype"], "error");
        assert_eq!(reply["response"]["request_id"], "cli-8");
    }
    // A callback id H7 never makes, while hooks are registered.
    parser.initialize(crate::wire::HookEvent::ALL);
    let other = line.replace("h7-PreToolUse", "h7-SessionEnd");
    assert!(parser.line(&other).is_empty());
    assert_eq!(parser.take_replies().len(), 1);
}

fn goals(events: &[Event]) -> Vec<(String, String, Option<String>)> {
    (events.iter())
        .filter_map(|e| match e {
            Event::Goal {
                condition,
                state,
                reason,
            } => Some((state.clone(), condition.clone(), reason.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_goal_is_set_then_met_when_its_turn_ends() {
    let events = parse_all(GOAL_MET);
    let cond = "you have replied with the word hi".to_string();
    assert_eq!(
        goals(&events),
        [
            ("set".into(), cond.clone(), None),
            ("met".into(), cond, None)
        ]
    );
    // What /goal printed still shows; the goal is met before the turn ends.
    assert!(events.contains(&Event::Text {
        text: "Goal set: you have replied with the word hi".into()
    }));
    let met = events
        .iter()
        .position(|e| matches!(e, Event::Goal { state, .. } if state == "met"));
    let ended = events
        .iter()
        .position(|e| matches!(e, Event::TurnEnded { .. }));
    assert!(met.unwrap() < ended.unwrap(), "{events:?}");
}

#[test]
fn a_goal_not_met_says_why_and_a_capped_turn_does_not_meet_it() {
    let events = parse_all(GOAL_UNMET);
    let goals = goals(&events);
    let states: Vec<&str> = goals.iter().map(|(s, ..)| s.as_str()).collect();
    // The CLI overrode the goal's hook to end the turn: still not met.
    assert_eq!(states, ["set", "unmet", "unmet"]);
    let (_, condition, reason) = &goals[1];
    assert!(condition.starts_with("you have run the Bash command `echo one`"));
    let reason = reason.as_deref().unwrap();
    assert!(
        reason.starts_with("Only `echo one` has been run"),
        "{reason}"
    );
    // The hook's text is no chat message.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Notice { text } if text.contains("Stop hook")))
    );
}

#[test]
fn a_cleared_goal_is_not_met_by_the_next_turn() {
    let goal = |text: &str| {
        json!({"type": "assistant", "parent_tool_use_id": null,
               "local_command_run": {"command": "goal", "args": "x"},
               "message": {"model": "<synthetic>", "role": "assistant",
                           "content": [{"type": "text", "text": text}]}})
        .to_string()
    };
    let result = json!({"type": "result", "subtype": "success", "is_error": false}).to_string();
    let mut parser = Parser::new();
    let mut events = Vec::new();
    for line in [
        goal("Goal set: tests pass"),
        goal("Goal cleared: tests pass"),
        result,
    ] {
        events.extend(parser.line(&line));
    }
    let cond = "tests pass".to_string();
    assert_eq!(
        goals(&events),
        [
            ("set".into(), cond.clone(), None),
            ("cleared".into(), cond, None)
        ]
    );
    // Its usage, or the same text from anything but /goal, is no goal.
    let usage = goal("No goal set. Usage: `/goal <condition>`");
    assert!(goals(&parser.line(&usage)).is_empty());
    let plain = json!({"type": "assistant", "message": {"model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": "Goal set: nothing"}]}});
    assert!(goals(&parser.line(&plain.to_string())).is_empty());
}

#[test]
fn the_goal_of_a_resumed_chat_is_read_from_its_feedback_and_then_met() {
    let mut parser = Parser::new();
    let feedback = json!({"type": "user", "goal_not_met": true, "parent_tool_use_id": null,
        "message": {"role": "user", "content": [{"type": "text",
            "text": "Stop hook feedback:\n[tests pass]: two fail"}]}});
    assert_eq!(
        goals(&parser.line(&feedback.to_string())),
        [("unmet".into(), "tests pass".into(), Some("two fail".into()))]
    );
    let ok = json!({"type": "result", "subtype": "success", "is_error": false});
    assert_eq!(
        goals(&parser.line(&ok.to_string())),
        [("met".into(), "tests pass".into(), None)]
    );
    // Feedback in another shape is no goal.
    let odd = json!({"type": "user", "goal_not_met": true,
        "message": {"role": "user", "content": "Stop hook feedback:\nno goal here"}});
    assert!(parser.line(&odd.to_string()).is_empty());
}

#[test]
fn a_failed_turn_leaves_the_goal_on() {
    let mut parser = Parser::new();
    let set = json!({"type": "assistant", "local_command_run": {"command": "goal"},
        "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "Goal set: g"}]}});
    parser.line(&set.to_string());
    let failed = json!({"type": "result", "subtype": "error_during_execution", "is_error": true});
    assert!(goals(&parser.line(&failed.to_string())).is_empty());
    let ok = json!({"type": "result", "subtype": "success", "is_error": false});
    assert_eq!(
        goals(&parser.line(&ok.to_string())),
        [("met".into(), "g".into(), None)]
    );
}

const TOOL: &str = include_str!("../../tests/fixtures/tool.jsonl");
const HIT: &str = "You've hit your limit \u{b7} resets Jan 29 at 1pm (Europe/Berlin)";

fn limits(events: Vec<Event>) -> Vec<UsageLimit> {
    (events.into_iter())
        .filter_map(|event| match event {
            Event::UsageLimit(limit) => Some(limit),
            _ => None,
        })
        .collect()
}

/// The limit a fresh parser reads from one `rate_limit_info`.
fn limit_of(info: serde_json::Value) -> Option<UsageLimit> {
    let line = json!({"type":"rate_limit_event", "rate_limit_info":info});
    let events = Parser::new().line(&line.to_string());
    assert!(events.len() <= 1);
    limits(events).pop()
}

fn state_of(info: serde_json::Value) -> Option<LimitState> {
    limit_of(info).map(|limit| limit.state)
}

#[test]
fn recorded_limits_are_told_once_while_all_is_well() {
    // Two events, at 25 % and 26 %.
    assert_eq!(TOOL.matches("\"rate_limit_event\"").count(), 2);
    assert_eq!(
        limits(parse_all(TOOL)),
        [UsageLimit {
            state: LimitState::Ok,
            used_percent: Some(25.0),
            resets_at: Some(1796593800),
            window: Some("five_hour".into()),
        }]
    );
}

#[test]
fn a_limit_nears_is_reached_and_clears() {
    let mut parser = Parser::new();
    let mut tell = |status: &str, used: f64| {
        let line = json!({"type":"rate_limit_event", "rate_limit_info":{
            "status":status, "rateLimitType":"seven_day", "utilization":used,
            "resetsAt":1796936400
        }});
        limits(parser.line(&line.to_string()))
    };
    let limit = |state, used| UsageLimit {
        state,
        used_percent: Some(used),
        resets_at: Some(1796936400),
        window: Some("seven_day".into()),
    };
    assert_eq!(
        tell("allowed_warning", 0.91),
        [limit(LimitState::Warning, 91.0)]
    );
    assert_eq!(tell("allowed_warning", 0.91), []);
    assert_eq!(tell("rejected", 1.0), [limit(LimitState::Reached, 100.0)]);
    assert_eq!(tell("rejected", 1.0), []);
    assert_eq!(tell("allowed", 0.01), [limit(LimitState::Ok, 1.0)]);
}

#[test]
fn missing_or_odd_limit_fields_are_unknown() {
    assert_eq!(
        limit_of(json!({"status":"rejected"})),
        Some(UsageLimit::new(LimitState::Reached))
    );
    assert_eq!(
        limit_of(json!({"status":"rejected", "errorCode":"credits_required",
            "resetsAt":"soon", "utilization":"all", "rateLimitType":7, "unifiedWindows":[1]})),
        Some(UsageLimit::new(LimitState::Reached))
    );
    // Milliseconds, and a window H7 has no name for.
    assert_eq!(
        limit_of(
            json!({"status":"allowed_warning", "resetsAt":1796593800000_u64,
            "rateLimitType":"lunar", "unifiedWindows":{"lunar":{"utilization":0.9}}})
        ),
        Some(UsageLimit {
            state: LimitState::Warning,
            used_percent: Some(90.0),
            resets_at: Some(1796593800),
            window: Some("lunar".into()),
        })
    );
    for info in [
        json!(null),
        json!([]),
        json!("rejected"),
        json!({}),
        json!({"status":null}),
        json!({"status":3}),
        json!({"status":"paused", "resetsAt":1796593800, "isUsingOverage":true}),
    ] {
        assert_eq!(limit_of(info.clone()), None, "{info}");
    }
}

#[test]
fn paid_overage_is_a_warning_until_it_is_refused_too() {
    let overage = |status: &str, overage: &str| {
        state_of(json!({"status":status, "isUsingOverage":true, "overageStatus":overage}))
    };
    assert_eq!(overage("allowed", "allowed"), Some(LimitState::Warning));
    assert_eq!(overage("rejected", "allowed"), Some(LimitState::Warning));
    assert_eq!(overage("rejected", "rejected"), Some(LimitState::Reached));
    assert_eq!(
        state_of(json!({"status":"rejected", "overageInUse":true})),
        Some(LimitState::Warning)
    );
    // Overage that could be used but is not.
    assert_eq!(
        state_of(json!({"status":"rejected", "isUsingOverage":false, "overageStatus":"allowed"})),
        Some(LimitState::Reached)
    );
}

fn said(model: &str, text: &str) -> String {
    json!({"type":"assistant", "message":{"model":model, "id":"m",
        "content":[{"type":"text", "text":text}]}})
    .to_string()
}

fn ended(is_error: bool, text: &str) -> String {
    json!({"type":"result", "subtype":"success", "is_error":is_error, "result":text}).to_string()
}

#[test]
fn a_turn_failed_with_the_limit_message_reached_it() {
    let mut parser = Parser::new();
    let mut tell = |lines: &[String]| -> Vec<UsageLimit> {
        limits(lines.iter().flat_map(|line| parser.line(line)).collect())
    };
    let failed = [
        said("claude-x", "Working"),
        said("<synthetic>", HIT),
        ended(true, HIT),
    ];
    assert_eq!(tell(&failed), [UsageLimit::new(LimitState::Reached)]);
    assert_eq!(tell(&failed), []);
    // A local command says nothing about the limit; a reply does.
    assert_eq!(tell(&[ended(false, "done")]), []);
    assert_eq!(
        tell(&[said("claude-x", "Hi"), ended(false, "Hi")]),
        [UsageLimit::new(LimitState::Ok)]
    );
}

#[test]
fn a_reply_that_quotes_the_limit_message_is_not_a_limit() {
    for is_error in [false, true] {
        let mut parser = Parser::new();
        let mut events = parser.line(&said("claude-x", HIT));
        events.extend(parser.line(&ended(is_error, HIT)));
        assert_eq!(limits(events), [], "is_error {is_error}");
    }
}

#[test]
fn only_the_whole_limit_message_counts() {
    for text in [
        HIT,
        "You\u{2019}ve hit your limit",
        "You've hit your weekly limit \u{b7} resets 3pm",
    ] {
        assert!(is_limit_message(text), "{text}");
    }
    for text in [
        "",
        "API Error: You've hit your limit",
        "You've hit your limit \u{b7} resets 3pm\nand more",
        "You've hit your stride",
        "You've hit your limit \u{b7} says the log",
        "You've hit your limit, says the log",
        "You've hit your head on the very low limit",
        "API Error: 429 rate limited",
    ] {
        assert!(!is_limit_message(text), "{text}");
    }
}

#[test]
fn a_structured_limit_is_not_replaced_by_the_message_or_a_reply() {
    let mut parser = Parser::new();
    let rejected = json!({"type":"rate_limit_event", "rate_limit_info":{
        "status":"rejected", "resetsAt":1796593800}});
    assert_eq!(limits(parser.line(&rejected.to_string())).len(), 1);
    for line in [
        said("<synthetic>", HIT),
        ended(true, HIT),
        said("claude-x", "Hi"),
        ended(false, "Hi"),
    ] {
        assert_eq!(limits(parser.line(&line)), [], "{line}");
    }
}

#[test]
fn a_retry_that_waits_for_the_reset_reached_the_limit() {
    let mut parser = Parser::new();
    let retry = |limit: serde_json::Value| {
        json!({"type":"system", "subtype":"api_retry", "attempt":1, "usage_limit":limit})
            .to_string()
    };
    assert!(parser.line(&retry(json!(null))).is_empty());
    let waits = retry(json!({"rate_limit_type":"five_hour", "resets_at":1796593800}));
    assert_eq!(
        limits(parser.line(&waits)),
        [UsageLimit {
            resets_at: Some(1796593800),
            window: Some("five_hour".into()),
            ..UsageLimit::new(LimitState::Reached)
        }]
    );
    assert!(parser.line(&waits).is_empty());
    parser.line(&said("claude-x", "Hi"));
    assert_eq!(
        limits(parser.line(&ended(false, "Hi"))),
        [UsageLimit::new(LimitState::Ok)]
    );
}
