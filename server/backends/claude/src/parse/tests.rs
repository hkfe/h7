use serde_json::json;

use h7_backend_contract::ProviderModel;

use super::*;

fn parse_all(fixture: &str) -> Vec<Event> {
    let mut parser = Parser::new();
    fixture
        .lines()
        .flat_map(|line| parser.bodies(line))
        .collect()
}

const TEXT: &str = include_str!("../../tests/fixtures/text.jsonl");
const PARTIAL: &str = include_str!("../../tests/fixtures/partial_thinking_tool.jsonl");
const ALLOW: &str = include_str!("../../tests/fixtures/approval_allow.jsonl");
const DENY: &str = include_str!("../../tests/fixtures/approval_deny.jsonl");
const ASK: &str = include_str!("../../tests/fixtures/ask_user_question.jsonl");
const CONTROL: &str = include_str!("../../tests/fixtures/control_responses.jsonl");
const COMPACT: &str = include_str!("../../tests/fixtures/compact.jsonl");
const SLASH: &str = include_str!("../../tests/fixtures/slash_command.jsonl");
const CATALOG: &str = include_str!("../../tests/fixtures/initialize_catalog.jsonl");
const GOAL_MET: &str = include_str!("../../tests/fixtures/goal_met.jsonl");
const GOAL_UNMET: &str = include_str!("../../tests/fixtures/goal_unmet.jsonl");

#[test]
fn init_becomes_started_with_its_inventory() {
    let events = parse_all(TEXT);
    let Event::Started {
        session_id,
        model,
        cwd,
        mode: permission_mode,
        tools,
        mcp_servers,
        slash_commands,
        resumed,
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
    assert_eq!(*resumed, None);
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
        status,
        ..
    } = &events[3]
    else {
        panic!("no TurnEnded: {events:?}");
    };
    assert_eq!(*context_tokens, 2 + 23561 + 18079);
    assert!(cost_usd.is_some_and(|cost| cost > 0.38));
    assert_eq!(*status, TurnStatus::Completed);
    // The rate limit event between them is the plan's limits.
    assert!(matches!(events[2], Event::Limits(_)));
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
fn a_later_init_of_the_session_begins_a_turn_and_reports_a_changed_mode_or_model() {
    let init = |mode: &str, model: &str| {
        json!({"type": "system", "subtype": "init", "session_id": "s1", "cwd": "/w",
               "model": model, "permissionMode": mode})
        .to_string()
    };
    let mut parser = Parser::new();
    assert!(matches!(
        parser.bodies(&init("plan", "m1")).as_slice(),
        [Event::Started { .. }]
    ));
    // Before the model's first word, which can take long.
    assert_eq!(parser.bodies(&init("plan", "m1")), vec![Event::TurnStarted]);
    // Claude left plan mode on its own: the next turn's init says so.
    assert_eq!(
        parser.bodies(&init("default", "m1")),
        vec![
            Event::TurnStarted,
            Event::ModeChanged {
                mode: "default".into()
            }
        ]
    );
    assert_eq!(
        parser.bodies(&init("default", "m2")),
        vec![
            Event::TurnStarted,
            Event::ModelChanged { model: "m2".into() }
        ]
    );
    // A mode H7 set and the CLI confirmed is not reported again.
    parser.bodies(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"h7-1","response":{"mode":"acceptEdits"}}}"#,
    );
    assert_eq!(
        parser.bodies(&init("acceptEdits", "m2")),
        vec![Event::TurnStarted]
    );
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
            parser.bodies(other).as_slice(),
            [Event::Notice { .. }]
        ));
        let answered = parser.bodies(reply);
        if reply == success {
            assert!(answered.is_empty(), "{answered:?}");
        } else {
            assert!(
                matches!(answered.as_slice(), [Event::Notice { code: Some(c), .. }] if c == codes::REFUSED),
                "{answered:?}"
            );
        }
        assert!(matches!(
            parser.bodies(refused).as_slice(),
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
            parser.bodies(line),
            [Event::warn(
                codes::BAD_LINE,
                "skipped a line from claude that is not JSON".into()
            )]
        );
    }
    let reply = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"success"}}"#;
    assert!(parser.bodies(reply).is_empty());
    assert!(matches!(
        parser.bodies("oops").as_slice(),
        [Event::Notice { text, .. }] if text.contains("oops")
    ));
}

fn offered(events: Vec<Event>) -> Vec<ProviderModel> {
    events
        .into_iter()
        .find_map(|event| match event {
            Event::ModelsOffered { models } => Some(models),
            _ => None,
        })
        .unwrap_or_default()
}

fn initialize_answer(response: Value) -> String {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "h7-initialize", "response": response}})
    .to_string()
}

// What the answer's models and commands become: tests/catalog.rs.

#[test]
fn a_refused_initialize_says_so_without_its_payload() {
    let refused = json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": "h7-initialize", "error": "PRIVATE_SENTINEL",
        "response": {"account": {"email": "PRIVATE_SENTINEL"}}}});
    let mut parser = Parser::new();
    parser.initialize(&[]);
    let events = parser.bodies(&refused.to_string());
    assert_eq!(
        events,
        [Event::warn(
            codes::REFUSED,
            "claude refused initialize; hooks and the model list are unavailable".into()
        )]
    );
    assert!(!format!("{events:?}").contains("PRIVATE_SENTINEL"));
    // The answer is consumed: the parser stops waiting for it.
    assert!(!parser.may_hold_account("not JSON"));
}

#[test]
fn only_the_awaited_answer_offers_models() {
    // Never asked.
    let mut parser = Parser::new();
    assert_eq!(offered(parser.bodies(CATALOG.trim())), []);
    // Another request's answer.
    let mut parser = Parser::new();
    parser.initialize(&[]);
    assert_eq!(
        offered(parser.bodies(&CATALOG.trim().replace("h7-initialize", "h7-1"))),
        []
    );
}

#[test]
fn account_details_in_the_initialize_answer_go_nowhere() {
    let answer = initialize_answer(json!({
        "account": {"email": "PRIVATE_SENTINEL"},
        "model": "PRIVATE_SENTINEL", "mode": "PRIVATE_SENTINEL",
        "models": [{"value": "kept", "PRIVATE_SENTINEL": "PRIVATE_SENTINEL"}],
        "commands": [{"name": "kept", "PRIVATE_SENTINEL": "PRIVATE_SENTINEL"}],
    }));
    let mut parser = Parser::new();
    parser.initialize(&[]);
    let events = parser.bodies(&answer);
    assert!(
        matches!(
            events.as_slice(),
            [Event::ModelsOffered { models }, Event::CommandsOffered { commands }]
                if models.len() == 1 && commands.len() == 1
        ),
        "{events:?}"
    );
    assert!(!format!("{events:?}").contains("PRIVATE_SENTINEL"));

    // The debug tap is told which lines to leave out, broken ones too.
    let mut parser = Parser::new();
    assert!(!parser.may_hold_account(&answer));
    parser.initialize(&[]);
    assert!(parser.may_hold_account(&answer));
    assert!(parser.may_hold_account(&answer[..answer.len() / 2]));
    let tail = answer.find("PRIVATE_SENTINEL").unwrap();
    assert!(parser.may_hold_account(&answer[tail..]));
    assert!(!parser.may_hold_account(r#"{"type":"system","subtype":"init"}"#));
    parser.bodies(&answer);
    assert!(!parser.may_hold_account("not JSON"));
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
    assert!(matches!(
        &events[1],
        Event::Notice { code: Some(c), text, .. }
            if c == codes::REFUSED && text.contains("bypassPermissions")
    ));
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
    let events = parser.bodies(r#"{"type":"control_cancel_request","request_id":"r1"}"#);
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
        .flat_map(|l| parser.bodies(&l.to_string()))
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
    assert!(events.contains(&Event::notice("Compacted".into())));
    let mut parser = Parser::new();
    let line = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
        "content": [{"type": "text", "text": "<local-command-stderr>no such thing</local-command-stderr>"}]}});
    assert_eq!(
        parser.bodies(&line.to_string()),
        [Event::notice("no such thing".into())]
    );
}

// The CLI's echo of a model change is left out: H7's route row says it.
#[test]
fn the_clis_echo_of_a_model_change_is_no_notice() {
    let mut parser = Parser::new();
    for text in [
        "<local-command-stdout>Set model to haiku (claude-haiku-5-5)</local-command-stdout>",
        "<local-command-stdout>Set model to \u{1b}[1mopus\u{1b}[22m</local-command-stdout>",
    ] {
        let line = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
            "content": [{"type": "text", "text": text}]}});
        assert!(parser.bodies(&line.to_string()).is_empty(), "{text}");
    }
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
        &parser.bodies(&result.to_string())[..],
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
    // The CLI's synthetic user text (the command body) is not a user
    // message. 0.6 parsers make no `UserMessage` (H7 makes it), so the line
    // gives no event at all.
    let synthetic = SLASH
        .lines()
        .find(|line| line.contains("is already loaded above"))
        .unwrap();
    assert_eq!(Parser::new().bodies(synthetic), []);
}

// A line that is not JSON and a blank line: the contract suite's
// `a_junk_line_is_one_bad_line_and_the_next_line_still_parses` and
// `blank_lines_are_skipped` (tests/contract.rs).
#[test]
fn a_lone_surrogate_escape_does_not_drop_the_line() {
    let mut parser = Parser::new();
    let line = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"cut \ud83d","is_error":false}]}}"#;
    assert_eq!(
        parser.bodies(line),
        [Event::ToolResult {
            id: "t1".into(),
            output: "cut \u{fffd}".into(),
            is_error: false,
        }]
    );
}

const SUBAGENTS: &str = include_str!("../../tests/fixtures/subagents.jsonl");

fn parse_events(fixture: &str) -> Vec<BackendEvent> {
    let mut parser = Parser::new();
    fixture.lines().flat_map(|line| parser.line(line)).collect()
}

#[test]
fn subagent_lines_carry_their_task_as_agent() {
    let events = parse_events(SUBAGENTS);
    let task = Some(AgentId::new("toolu_task1"));
    let nested: Vec<&Event> = events
        .iter()
        .filter(|e| e.agent == task)
        .map(|e| &e.body)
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
    // The main chat's own events stay the main agent's.
    assert!(events.contains(&BackendEvent::main(Event::Text {
        text: "Done.".into()
    })));
    let approval = events
        .iter()
        .find_map(|e| match &e.body {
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
    // An implicit start of `p`, its text and its tokens.
    assert_eq!(parser.line(line).len(), 3);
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
    let usage: Vec<BackendEvent> = lines
        .iter()
        .flat_map(|l| parser.line(l))
        .filter(|e| matches!(e.body, Event::Usage { .. }))
        .collect();
    assert_eq!(
        usage,
        [BackendEvent::sub(
            AgentId::new("p"),
            Event::Usage { output_tokens: 337 }
        )]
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
        parser.bodies(line),
        vec![Event::ToolOutput {
            id: "t1".into(),
            text: "running 3 tests\n".into()
        }]
    );
    // Each is a line of its own: the next is not joined to it.
    let next = r#"{"type":"tool_progress","tool_use_id":"t1","parent_tool_use_id":null,"output":"running 4 tests\n"}"#;
    assert_eq!(
        parser.bodies(next),
        vec![Event::ToolOutput {
            id: "t1".into(),
            text: "running 4 tests\n".into()
        }]
    );
    let timer = r#"{"type":"tool_progress","tool_use_id":"t1","parent_tool_use_id":null,"elapsed_time_seconds":3}"#;
    assert!(parser.bodies(timer).is_empty());
}

// A synthetic message (an API error) carries a zeroed usage: it must not
// set the context meter to 0.
#[test]
fn a_synthetic_message_leaves_the_context_size_alone() {
    let mut parser = Parser::new();
    parser.bodies(
        r#"{"type":"assistant","message":{"model":"claude-x","content":[],"usage":{"input_tokens":5,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000}}}"#,
    );
    parser.bodies(
        r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: overloaded"}],"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0}}}"#,
    );
    let events = parser.bodies(r#"{"type":"result","subtype":"success","is_error":false}"#);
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
        match &Parser::new().bodies(line)[..] {
            [
                Event::Notice {
                    code: Some(code),
                    text,
                    ..
                },
                Event::TurnEnded {
                    status: TurnStatus::Failed,
                    ..
                },
            ] if code == codes::TURN_FAILED => text.clone(),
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
        &parser.bodies(r#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#)[..],
        [Event::TurnEnded {
            status: TurnStatus::Completed,
            ..
        }]
    ));
}

#[test]
fn a_control_request_h7_does_not_handle_gets_an_error_answer() {
    let mut parser = Parser::new();
    let events = parser.bodies(
        r#"{"type":"control_request","request_id":"req-9","request":{"subtype":"elicitation","mcp_server_name":"x"}}"#,
    );
    assert!(
        matches!(
            &events[..],
            [Event::Notice { code: Some(c), text, .. }]
                if c == codes::UNSUPPORTED && text.contains("elicitation")
        ),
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
    parser.bodies(
        r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}}"#,
    );
    assert!(parser.take_replies().is_empty());
}

#[test]
fn an_answer_names_the_request_with_the_id_the_cli_sent() {
    for id in [json!("req-9"), json!(5), json!("")] {
        let mut parser = Parser::new();
        let line = json!({"type": "control_request", "request_id": id,
                          "request": {"subtype": "elicitation"}});
        parser.bodies(&line.to_string());
        let replies = parser.take_replies();
        assert_eq!(replies.len(), 1, "{id}");
        let reply: Value = serde_json::from_str(&replies[0]).unwrap();
        assert_eq!(reply["response"]["request_id"], id);
    }
}

#[test]
fn a_hook_callback_is_answered_at_once_and_told() {
    let mut parser = Parser::new();
    parser.initialize(crate::wire::HookEvent::ALL);
    let line = r#"{"type":"control_request","request_id":"cli-7","request":{"subtype":"hook_callback","callback_id":"h7-PostToolUse","input":{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"ls"}},"tool_use_id":"toolu_1"}}"#;
    let events = parser.bodies(line);
    assert_eq!(
        events,
        [Event::Hook {
            event: "PostToolUse".into(),
            input: serde_json::json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}),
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
fn pre_tool_use_asks_h7s_hooks_and_waits_for_their_answer() {
    let mut parser = Parser::new();
    parser.initialize(&[crate::wire::HookEvent::PreToolUse]);
    let line = r#"{"type":"control_request","request_id":"cli-9","request":{"subtype":"hook_callback","callback_id":"h7-PreToolUse","input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"rm -rf build"}},"tool_use_id":"toolu_2"}}"#;
    assert_eq!(
        parser.bodies(line),
        [Event::ToolPrecheck {
            request_id: "cli-9".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "rm -rf build"}),
            tool_use_id: Some("toolu_2".into()),
        }]
    );
    assert!(parser.take_replies().is_empty(), "the driver answers it");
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
        assert!(parser.bodies(line).is_empty());
        let replies = parser.take_replies();
        assert_eq!(replies.len(), 1);
        let reply: Value = serde_json::from_str(&replies[0]).unwrap();
        assert_eq!(reply["response"]["subtype"], "error");
        assert_eq!(reply["response"]["request_id"], "cli-8");
    }
    // A callback id H7 never makes, while hooks are registered.
    parser.initialize(crate::wire::HookEvent::ALL);
    let other = line.replace("h7-PreToolUse", "h7-SessionEnd");
    assert!(parser.bodies(&other).is_empty());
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
            .any(|e| matches!(e, Event::Notice { text, .. } if text.contains("Stop hook")))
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
        events.extend(parser.bodies(&line));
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
    assert!(goals(&parser.bodies(&usage)).is_empty());
    let plain = json!({"type": "assistant", "message": {"model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": "Goal set: nothing"}]}});
    assert!(goals(&parser.bodies(&plain.to_string())).is_empty());
}

#[test]
fn the_goal_of_a_resumed_chat_is_read_from_its_feedback_and_then_met() {
    let mut parser = Parser::new();
    let feedback = json!({"type": "user", "goal_not_met": true, "parent_tool_use_id": null,
        "message": {"role": "user", "content": [{"type": "text",
            "text": "Stop hook feedback:\n[tests pass]: two fail"}]}});
    assert_eq!(
        goals(&parser.bodies(&feedback.to_string())),
        [("unmet".into(), "tests pass".into(), Some("two fail".into()))]
    );
    let ok = json!({"type": "result", "subtype": "success", "is_error": false});
    assert_eq!(
        goals(&parser.bodies(&ok.to_string())),
        [("met".into(), "tests pass".into(), None)]
    );
    // Feedback in another shape is no goal.
    let odd = json!({"type": "user", "goal_not_met": true,
        "message": {"role": "user", "content": "Stop hook feedback:\nno goal here"}});
    assert!(parser.bodies(&odd.to_string()).is_empty());
}

#[test]
fn a_failed_turn_leaves_the_goal_on() {
    let mut parser = Parser::new();
    let set = json!({"type": "assistant", "local_command_run": {"command": "goal"},
        "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "Goal set: g"}]}});
    parser.bodies(&set.to_string());
    let failed = json!({"type": "result", "subtype": "error_during_execution", "is_error": true});
    assert!(goals(&parser.bodies(&failed.to_string())).is_empty());
    let ok = json!({"type": "result", "subtype": "success", "is_error": false});
    assert_eq!(
        goals(&parser.bodies(&ok.to_string())),
        [("met".into(), "g".into(), None)]
    );
}

#[test]
fn the_calls_of_an_agent_that_ended_are_forgotten() {
    let mut parser = Parser::new();
    let lines = [
        r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_t","name":"Task","input":{"description":"d"}}]}}"#,
        r#"{"type":"assistant","parent_tool_use_id":"toolu_t","message":{"id":"n1","content":[{"type":"tool_use","id":"toolu_n","name":"Bash","input":{"command":"ls"}}]}}"#,
    ];
    for line in lines {
        parser.line(line);
    }
    assert!(parser.calls.contains_key("toolu_n"));
    // The turn ends with the task still open: it is interrupted, and its
    // unanswered call goes with it.
    parser.line(r#"{"type":"result","subtype":"success","is_error":false,"usage":{}}"#);
    assert!(!parser.agents.is_open(&AgentId::new("toolu_t")));
    assert!(parser.calls.is_empty());
}
