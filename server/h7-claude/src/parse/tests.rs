use serde_json::json;

use super::*;

fn parse_all(fixture: &str) -> Vec<Event> {
    let mut parser = Parser::new();
    fixture.lines().flat_map(|line| parser.line(line)).collect()
}

const TEXT: &str = include_str!("../../tests/fixtures/text.jsonl");
const TOOL: &str = include_str!("../../tests/fixtures/tool.jsonl");
const PARTIAL: &str = include_str!("../../tests/fixtures/partial_thinking_tool.jsonl");
const ALLOW: &str = include_str!("../../tests/fixtures/approval_allow.jsonl");
const DENY: &str = include_str!("../../tests/fixtures/approval_deny.jsonl");
const ASK: &str = include_str!("../../tests/fixtures/ask_user_question.jsonl");
const CONTROL: &str = include_str!("../../tests/fixtures/control_responses.jsonl");
const COMPACT: &str = include_str!("../../tests/fixtures/compact.jsonl");
const SLASH: &str = include_str!("../../tests/fixtures/slash_command.jsonl");
const MODELS: &str = include_str!("../../tests/fixtures/initialize_models.jsonl");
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
    assert_eq!(context_tokens, 2 + 23561 + 18079);
    assert!(cost_usd > 0.38);
    assert!(!is_error);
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
            [Event::warn(
                "skipped a line from claude that is not JSON".into()
            )]
        );
    }
    let reply = r#"{"type":"control_response","response":{"request_id":"h7-initialize","subtype":"success"}}"#;
    assert!(parser.line(reply).is_empty());
    assert!(matches!(
        parser.line("oops").as_slice(),
        [Event::Notice { text, .. }] if text.contains("oops")
    ));
}

/// What `/model` lists for `program` once a parser of its output, which
/// sent `initialize`, read `line`. Each test has a program of its own: what
/// is learned is the process's.
fn listed_after(program: &str, line: &str) -> Vec<ModelInfo> {
    let mut parser = Parser::new().learning([Some(&PathBuf::from(program)), None]);
    parser.initialize(&[]);
    assert_eq!(parser.line(line), [], "{line}");
    listed(program)
}

fn listed(program: &str) -> Vec<ModelInfo> {
    use h7_backend::Backend;
    let catalog = crate::ClaudeBackend::new(program).catalog().unwrap();
    // Only the models are learned.
    assert_eq!(catalog.modes, crate::catalog().modes);
    assert_eq!(catalog.efforts, crate::catalog().efforts);
    catalog.models
}

fn initialize_answer(response: Value) -> String {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "h7-initialize", "response": response}})
    .to_string()
}

#[test]
fn the_initialize_answer_gives_the_models_and_hides_default() {
    let model = |id: &str, name: &str, description: &str, efforts: &[&str]| ModelInfo {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        default_effort: None,
        images: true,
        hidden: false,
    };
    assert_eq!(
        listed_after("parse-tests/fixture", MODELS.trim()),
        [
            ModelInfo {
                hidden: true,
                ..model(
                    "default",
                    "Default",
                    "The recommended model",
                    &["low", "max"]
                )
            },
            model("model-large", "Large", "For complex work", &["low", "high"]),
            // It says it takes an effort, not which.
            model(
                "model-medium",
                "Medium",
                "For everyday tasks",
                &crate::backend::EFFORTS
            ),
            model("model-small", "Small", "For quick answers", &[]),
        ]
    );
}

#[test]
fn a_model_needs_only_a_value() {
    let answer = initialize_answer(json!({"models": [
        {"value": "bare"},
        {"value": "odd", "displayName": 1, "description": null,
         "supportsEffort": "yes", "supportedEffortLevels": [7, "low"]},
        {"displayName": "No value"}, {"value": ""}, {"value": " "}, {"value": 3}, "text", null,
    ]}));
    let models = listed_after("parse-tests/bare", &answer);
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["bare", "odd"]);
    assert_eq!(models[0].name, "bare");
    assert_eq!(models[0].description, "");
    assert!(models[0].efforts.is_empty());
    assert_eq!(models[1].name, "odd");
    assert_eq!(models[1].efforts, ["low"]);
}

#[test]
fn a_list_that_never_mentions_efforts_leaves_them_all() {
    let answer = initialize_answer(json!({"models": [
        {"value": "default"}, {"value": "one"}, {"value": "two", "displayName": "Two"},
    ]}));
    for model in listed_after("parse-tests/no-efforts", &answer) {
        assert_eq!(model.efforts, crate::backend::EFFORTS, "{}", model.id);
    }
}

#[test]
fn an_answer_without_usable_models_keeps_the_built_in_ones() {
    let built_in = crate::catalog().models;
    for models in [
        json!({}),
        json!({"models": null}),
        json!({"models": "all"}),
        json!({"models": {"value": "a"}}),
        json!({"models": []}),
        json!({"models": [{"value": "default"}, {"displayName": "No value"}]}),
        json!([]),
        Value::Null,
    ] {
        let answer = initialize_answer(models);
        assert_eq!(listed_after("parse-tests/odd", &answer), built_in);
    }
    // Refused, as by an older CLI, whatever else it says.
    let refused = json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": "h7-initialize", "error": "unsupported",
        "response": {"models": [{"value": "ghost"}]}}});
    assert_eq!(
        listed_after("parse-tests/refused", &refused.to_string()),
        built_in
    );
}

#[test]
fn only_the_awaited_answer_of_a_parser_told_where_teaches() {
    let built_in = crate::catalog().models;
    // Never asked.
    let mut parser = Parser::new().learning([Some(&PathBuf::from("parse-tests/unasked")), None]);
    parser.line(MODELS.trim());
    assert_eq!(listed("parse-tests/unasked"), built_in);
    // Another request's answer.
    let mut parser = Parser::new().learning([Some(&PathBuf::from("parse-tests/other")), None]);
    parser.initialize(&[]);
    parser.line(&MODELS.trim().replace("h7-initialize", "h7-1"));
    assert_eq!(listed("parse-tests/other"), built_in);
    // A replay has no program to learn for.
    let mut parser = Parser::new();
    parser.initialize(&[]);
    assert_eq!(parser.line(MODELS.trim()), []);
}

#[test]
fn account_details_in_the_initialize_answer_go_nowhere() {
    let answer = initialize_answer(json!({
        "account": {"email": "PRIVATE_SENTINEL"},
        "model": "PRIVATE_SENTINEL", "mode": "PRIVATE_SENTINEL",
        "models": [{"value": "kept", "PRIVATE_SENTINEL": "PRIVATE_SENTINEL"}],
    }));
    let models = listed_after("parse-tests/private", &answer);
    assert_eq!(models.len(), 1);
    assert!(!format!("{models:?}").contains("PRIVATE_SENTINEL"));

    // The debug tap is told which lines to leave out, broken ones too.
    let mut parser = Parser::new();
    assert!(!parser.may_hold_account(&answer));
    parser.initialize(&[]);
    assert!(parser.may_hold_account(&answer));
    assert!(parser.may_hold_account(&answer[..answer.len() / 2]));
    let tail = answer.find("PRIVATE_SENTINEL").unwrap();
    assert!(parser.may_hold_account(&answer[tail..]));
    assert!(!parser.may_hold_account(r#"{"type":"system","subtype":"init"}"#));
    parser.line(&answer);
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
    assert!(matches!(&events[1], Event::Notice { text, .. } if text.contains("bypassPermissions")));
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
    assert!(events.contains(&Event::notice("Compacted".into())));
    let mut parser = Parser::new();
    let line = json!({"type": "user", "parent_tool_use_id": null, "message": {"role": "user",
        "content": [{"type": "text", "text": "<local-command-stderr>no such thing</local-command-stderr>"}]}});
    assert_eq!(
        parser.line(&line.to_string()),
        [Event::notice("no such thing".into())]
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
}

fn limits(events: Vec<Event>) -> Vec<Limits> {
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::Limits(limits) => Some(limits),
            _ => None,
        })
        .collect()
}

#[test]
fn a_rate_limit_event_becomes_the_limits() {
    assert_eq!(
        limits(parse_all(TEXT)),
        [Limits {
            session: Some(0.25),
            weekly: Some(0.21),
            resets_at_ms: None,
            limited: false,
        }]
    );
}

#[test]
fn limits_are_reported_again_only_when_they_change() {
    // The two recorded events differ in the 5-hour window: 25%, then 26%.
    let seen = limits(parse_all(TOOL));
    let sessions: Vec<_> = seen.iter().map(|l| l.session).collect();
    assert_eq!(sessions, [Some(0.25), Some(0.26)]);
    let line = TEXT.lines().nth(2).unwrap();
    let mut parser = Parser::new();
    assert_eq!(limits(parser.line(line)).len(), 1);
    assert!(parser.line(line).is_empty());
}

/// A rate limit event in the recorded format, hand-built: `status` is
/// the top-level status, `five_hour` the 5-hour window's use.
fn rate_limit(status: &str, five_hour: Option<f64>) -> String {
    let mut windows = json!({});
    if let Some(utilization) = five_hour {
        windows["five_hour"] =
            json!({"utilization": utilization, "resetsAt": 1796593800, "status": status});
    }
    json!({"type": "rate_limit_event", "rate_limit_info": {
        "status": status, "resetsAt": 1796593800, "rateLimitType": "five_hour",
        "isUsingOverage": false, "unifiedWindows": windows}})
    .to_string()
}

#[test]
fn a_rejected_rate_limit_is_limited_until_its_reset() {
    let mut parser = Parser::new();
    parser.line(TEXT.lines().nth(2).unwrap());
    // The weekly window is not in this event: the last one known is kept.
    assert_eq!(
        limits(parser.line(&rate_limit("rejected", Some(1.0)))),
        [Limits {
            session: Some(1.0),
            weekly: Some(0.21),
            resets_at_ms: Some(1_796_593_800_000),
            limited: true,
        }]
    );
    assert_eq!(
        limits(parser.line(&rate_limit("allowed", Some(0.0)))),
        [Limits {
            session: Some(0.0),
            weekly: Some(0.21),
            resets_at_ms: None,
            limited: false,
        }]
    );
}

#[test]
fn a_rate_limit_event_without_its_info_says_nothing() {
    let mut parser = Parser::new();
    assert!(parser.line(r#"{"type":"rate_limit_event"}"#).is_empty());
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":"wrong"}"#)
            .is_empty()
    );
}

/// `rate_limit`'s event with the given `rate_limit_info` fields replaced.
fn rate_limit_with(status: &str, fields: Value) -> String {
    let mut event: Value = serde_json::from_str(&rate_limit(status, Some(1.0))).unwrap();
    for (key, value) in fields.as_object().unwrap() {
        event["rate_limit_info"][key] = value.clone();
    }
    event.to_string()
}

#[test]
fn a_rejected_plan_window_on_extra_usage_is_not_limited() {
    let mut parser = Parser::new();
    let overage = json!({"isUsingOverage": true, "overageStatus": "allowed"});
    let seen = limits(parser.line(&rate_limit_with("rejected", overage)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    let warning = json!({"isUsingOverage": false, "overageStatus": "allowed_warning"});
    assert!(
        parser
            .line(&rate_limit_with("rejected", warning))
            .is_empty()
    );
    // Extra usage runs out too: now turns are refused.
    let refused = json!({"isUsingOverage": false, "overageStatus": "rejected"});
    let seen = limits(parser.line(&rate_limit_with("rejected", refused)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(1_796_593_800_000));
}

#[test]
fn using_extra_usage_alone_keeps_a_rejected_plan_window_open() {
    let mut parser = Parser::new();
    let using = json!({"isUsingOverage": true, "overageStatus": "rejected"});
    let seen = limits(parser.line(&rate_limit_with("rejected", using)));
    assert!(!seen[0].limited);
}

#[test]
fn a_weekly_rejection_resets_with_the_weekly_window() {
    let mut parser = Parser::new();
    let weekly = json!({
        "rateLimitType": "seven_day", "resetsAt": 1797000000, "overageStatus": "rejected",
        "unifiedWindows": {
            "five_hour": {"utilization": 0.3, "resetsAt": 1796593800, "status": "allowed"},
            "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
        },
    });
    let seen = limits(parser.line(&rate_limit_with("rejected", weekly)));
    assert_eq!(
        seen,
        [Limits {
            session: Some(0.3),
            weekly: Some(1.0),
            resets_at_ms: Some(1_797_000_000_000),
            limited: true,
        }]
    );
}

/// A reset in Unix seconds that has not passed yet (2100-01-01).
const LATER: u64 = 4_102_444_800;

/// No reset anywhere in the event and no window use.
fn bare(fields: Value) -> String {
    let mut info = json!({"resetsAt": null, "unifiedWindows": null});
    for (key, value) in fields.as_object().unwrap() {
        info[key] = value.clone();
    }
    rate_limit_with("rejected", info)
}

#[test]
fn a_rejection_without_its_reset_falls_back() {
    let mut parser = Parser::new();
    // No top-level `resetsAt`: the limiting window's is used.
    let partial = json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", partial)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // Neither: the last reset known is kept.
    let seen = limits(parser.line(&bare(
        json!({"overageStatus": "rejected", "utilization": 0.99}),
    )));
    assert_eq!(seen[0].session, Some(0.99));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_seen_before_the_rejection_is_kept() {
    let mut parser = Parser::new();
    let warning = json!({"status": "allowed_warning", "resetsAt": LATER, "utilization": 0.9});
    let seen = limits(parser.line(&rate_limit_with("allowed_warning", warning)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_seen_on_extra_usage_is_kept_when_it_runs_out() {
    let mut parser = Parser::new();
    let using = json!({"isUsingOverage": true, "overageStatus": "allowed", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", using)));
    assert!(!seen[0].limited);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_that_has_passed_is_not_kept() {
    let mut parser = Parser::new();
    // The window's reset, 1796593800, is in the past.
    let warning = json!({"status": "allowed_warning"});
    parser.line(&rate_limit_with("allowed_warning", warning));
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn extra_usage_running_out_resets_at_its_own_reset() {
    let mut parser = Parser::new();
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected",
        "overageResetsAt": LATER});
    let seen = limits(parser.line(&bare(overage)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A later one that names no reset keeps it.
    let mut parser = Parser::new();
    let allowed = json!({"status": "allowed", "overageStatus": "allowed",
        "overageResetsAt": LATER});
    parser.line(&rate_limit_with("allowed", allowed));
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    let seen = limits(parser.line(&bare(overage)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_passed_nested_overage_reset_does_not_hide_overage_resets_at() {
    let mut parser = Parser::new();
    let allowed = json!({"status": "allowed", "overageStatus": "allowed",
        "overageResetsAt": LATER, "unifiedWindows": {"overage": {"resetsAt": 1}}});
    parser.line(&rate_limit_with("allowed", allowed));
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    let seen = limits(parser.line(&bare(overage)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_in_an_event_without_a_status_is_kept() {
    let mut parser = Parser::new();
    // No known status, only the five-hour window's use and reset.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"five_hour": {"utilization": 0.8, "resetsAt": LATER}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert_eq!(seen[0].session, Some(0.8));
    assert!(!seen[0].limited);
    // The five-hour rejection that follows names no reset.
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_only_event_is_kept() {
    let mut parser = Parser::new();
    // No status and no use: nothing to report, but the reset is kept.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "five_hour", "resetsAt": LATER}});
    assert!(parser.line(&update.to_string()).is_empty());
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_learned_after_the_rejection_waits_for_the_next_status() {
    let mut parser = Parser::new();
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // The window's reset, in an event with no status: only the use changes.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"five_hour": {"utilization": 1.0, "resetsAt": LATER}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // The next rejection, which names no reset, uses it.
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // Another window's reset does not count.
    let mut parser = Parser::new();
    parser.line(&bare(json!({"overageStatus": "rejected"})));
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "seven_day", "resetsAt": LATER}});
    assert!(parser.line(&update.to_string()).is_empty());
    assert!(
        parser
            .line(&bare(json!({"overageStatus": "rejected"})))
            .is_empty()
    );
}

#[test]
fn a_passed_reset_does_not_replace_one_still_ahead() {
    let mut parser = Parser::new();
    let rejected = json!({"overageStatus": "rejected", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", rejected)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A stale update with no status.
    let stale = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "five_hour", "resetsAt": 1}});
    parser.line(&stale.to_string());
    let seen = parser.line(&bare(
        json!({"overageStatus": "rejected", "utilization": 0.99}),
    ));
    let seen = limits(seen);
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_inferred_window_keeps_its_own_reset() {
    let mut parser = Parser::new();
    // The top-level reset is the five-hour window's, an hour sooner.
    let info = json!({"resetsAt": LATER - 3600, "rateLimitType": null, "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day_opus": {"status": "rejected", "resetsAt": LATER}}});
    parser.line(&rate_limit_with("allowed", info));
    let opus = json!({"overageStatus": "rejected", "rateLimitType": "seven_day_opus"});
    let seen = limits(parser.line(&bare(opus)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_rejection_with_a_passed_reset_keeps_the_one_still_ahead() {
    let mut parser = Parser::new();
    let ahead = json!({"overageStatus": "rejected", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", ahead)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A second rejection names only resets that have passed.
    let passed = json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 0.99, "resetsAt": 1, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", passed)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A passed top-level reset does not hide the window's own.
    let mut parser = Parser::new();
    let info = json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_inferred_window_does_not_take_the_top_level_reset_or_use() {
    let mut parser = Parser::new();
    // The top-level reset and use are the five-hour window's.
    let info = json!({"resetsAt": LATER - 3600, "utilization": 0.4, "rateLimitType": null,
    "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day": {"status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", info)));
    assert_eq!(seen[0].weekly, None);
    let weekly = json!({"overageStatus": "rejected", "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&bare(weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_rejection_that_names_no_window_uses_its_top_level_reset() {
    let mut parser = Parser::new();
    let rejected = json!({"overageStatus": "rejected", "rateLimitType": null,
        "resetsAt": LATER - 3600});
    let seen = limits(parser.line(&bare(rejected)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some((LATER - 3600) * 1000));
}

#[test]
fn a_reset_is_not_kept_for_another_window() {
    let mut parser = Parser::new();
    // A five-hour reset that has not passed yet.
    let session = json!({"overageStatus": "rejected", "resetsAt": LATER, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", session)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // The weekly window now binds, with no reset of its own anywhere.
    let weekly = json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": null,
        "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&rate_limit_with("rejected", weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_rejection_without_its_window_uses_the_one_rejected_window() {
    let mut parser = Parser::new();
    let info = json!({"resetsAt": null, "rateLimitType": null, "overageStatus": "rejected",
    "unifiedWindows": {
        "five_hour": {"utilization": 0.3, "resetsAt": 1796593800, "status": "allowed"},
        "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
    }});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(1_797_000_000_000));
    // Two rejected windows: both must reset, so the later reset counts,
    // never the top-level one.
    let mut parser = Parser::new();
    let both = json!({"resetsAt": LATER - 7200, "rateLimitType": null,
    "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"},
        "seven_day": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"},
    }});
    let seen = limits(parser.line(&rate_limit_with("rejected", both)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_rejected_window_counts_whatever_window_is_named() {
    let mut parser = Parser::new();
    // The named five-hour window is allowed, the weekly one rejected.
    let info = json!({"rateLimitType": "five_hour", "resetsAt": LATER - 3600,
    "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day": {"status": "rejected", "resetsAt": LATER}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_use_from_before_the_window_rolled_over_is_cleared() {
    let mut parser = Parser::new();
    // The five-hour window is full; its reset has passed.
    let full = json!({"resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": 1, "status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", full)));
    assert_eq!(seen[0].session, Some(1.0));
    // A new reset, no use: the old use is stale.
    let next = json!({"resetsAt": LATER, "unifiedWindows": null});
    let seen = limits(parser.line(&rate_limit_with("allowed", next)));
    assert_eq!(seen[0].session, None);
    // A reset still ahead keeps the use.
    let mut parser = Parser::new();
    let full = json!({"resetsAt": LATER, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "allowed"}}});
    parser.line(&rate_limit_with("allowed", full));
    let next = json!({"resetsAt": LATER, "unifiedWindows": {"seven_day": {"utilization": 0.5}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", next)));
    assert_eq!((seen[0].session, seen[0].weekly), (Some(1.0), Some(0.5)));
}

#[test]
fn a_use_after_the_window_rolled_over_is_kept_in_either_order() {
    // The old reset has passed: a use with no reset, and a new reset with
    // no use, arrive in either order.
    let full = json!({"resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": 1, "status": "allowed"}}});
    let fresh = rate_limit_with(
        "allowed",
        json!({"resetsAt": null, "unifiedWindows": {"five_hour": {"utilization": 0.05}}}),
    );
    let next = rate_limit_with(
        "allowed",
        json!({"resetsAt": LATER, "unifiedWindows": null}),
    );
    for order in [[&fresh, &next], [&next, &fresh]] {
        let mut parser = Parser::new();
        parser.line(&rate_limit_with("allowed", full.clone()));
        let seen: Vec<_> = order
            .iter()
            .flat_map(|line| limits(parser.line(line)))
            .collect();
        assert_eq!(seen.last().unwrap().session, Some(0.05));
    }
}

/// A rejection that names no window, with both plan windows rejected.
fn both_rejected(five_hour: Value, seven_day: Value) -> String {
    bare(
        json!({"overageStatus": "rejected", "rateLimitType": null, "unifiedWindows": {
        "five_hour": five_hour, "seven_day": seven_day}}),
    )
}

#[test]
fn one_of_several_rejected_windows_does_not_bring_its_earlier_reset() {
    // Whether or not the rejection names one of the windows.
    for named in [json!(null), json!("five_hour")] {
        let mut parser = Parser::new();
        let rejection = bare(
            json!({"overageStatus": "rejected", "rateLimitType": named.clone(),
        "unifiedWindows": {
            "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
            "seven_day": {"status": "rejected", "resetsAt": LATER}}}),
        );
        let seen = limits(parser.line(&rejection));
        assert!(seen[0].limited, "{named}");
        assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000), "{named}");
        // No status; only the five-hour window is shown, still rejected.
        let update = json!({"type": "rate_limit_event", "rate_limit_info": {
            "unifiedWindows": {"five_hour": {"status": "rejected", "resetsAt": LATER - 3600}}}});
        assert!(parser.line(&update.to_string()).is_empty());
        // No status; the five-hour window allowed again: the weekly one
        // still limits.
        let update = json!({"type": "rate_limit_event", "rate_limit_info": {
            "unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.1}}}});
        let seen = limits(parser.line(&update.to_string()));
        assert!(seen[0].limited, "{named}");
        assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000), "{named}");
    }
}

#[test]
fn a_reset_learned_late_for_one_of_several_rejected_windows_counts() {
    let mut parser = Parser::new();
    // The weekly window names no reset: when the rejection ends is unknown.
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected", "resetsAt": LATER - 3600}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // No status; the weekly reset is kept for the next rejection.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"seven_day": {"resetsAt": LATER}}}});
    assert!(parser.line(&update.to_string()).is_empty());
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected"}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn only_a_status_ends_a_rejection() {
    let mut parser = Parser::new();
    let ahead = json!({"overageStatus": "rejected", "resetsAt": LATER - 3600,
    "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", ahead)));
    assert!(seen[0].limited);
    // No status: the window shown allowed in a new period, extra usage in
    // use or allowed, or a new reset. Only the use changes.
    let updates = [
        json!({"unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.02,
            "resetsAt": LATER}}}),
        json!({"rateLimitType": "five_hour", "isUsingOverage": true, "utilization": 0.03}),
        json!({"rateLimitType": "five_hour", "overageStatus": "allowed", "utilization": 0.04,
            "unifiedWindows": {"overage": {"status": "allowed"}}}),
        json!({"rateLimitType": "five_hour", "resetsAt": LATER, "utilization": 0.05}),
    ];
    for update in updates {
        let line = json!({"type": "rate_limit_event", "rate_limit_info": update.clone()});
        let seen = limits(parser.line(&line.to_string()));
        assert!(seen[0].limited, "{update}");
        assert_eq!(
            seen[0].resets_at_ms,
            Some((LATER - 3600) * 1000),
            "{update}"
        );
    }
    let allowed = json!({"unifiedWindows": {"five_hour": {"status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", allowed)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

/// A time for tests that set the parser's clock, in Unix seconds (2033).
const NOW: u64 = 2_000_000_000;

#[test]
fn a_passed_reset_does_not_cancel_a_new_rejection() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let warning = json!({"resetsAt": NOW + 100, "unifiedWindows": {
        "five_hour": {"utilization": 0.9, "resetsAt": NOW + 100, "status": "allowed_warning"}}});
    parser.line(&rate_limit_with("allowed_warning", warning));
    // The warning's reset passes; then a rejection that names no reset.
    parser.set_clock((NOW + 200) * 1000);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // No status: a new five-hour reset does not end the rejection.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": NOW + 18_000}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_passed_window_does_not_block_the_next_deadline() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected", "resetsAt": NOW + 100}),
        json!({"status": "rejected", "resetsAt": NOW + 200}),
    )));
    assert_eq!(seen[0].resets_at_ms, Some((NOW + 200) * 1000));
    // The five-hour reset passes, and the weekly one moves later.
    parser.set_clock((NOW + 150) * 1000);
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"seven_day": {"resetsAt": NOW + 300}}}});
    assert!(parser.line(&update.to_string()).is_empty());
    // The next status names only the weekly window: its new reset counts.
    let weekly = json!({"overageStatus": "rejected", "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&bare(weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some((NOW + 300) * 1000));
    // Both still shown rejected: the five-hour window's new reset is
    // unknown, so the deadline is too.
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected"}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_use_seen_before_its_reset_is_cleared_after_the_rollover() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let event = |info: Value| json!({"type": "rate_limit_event", "rate_limit_info": info});
    let use_only = event(json!({"unifiedWindows": {"five_hour": {"utilization": 0.96}}}));
    let seen = limits(parser.line(&use_only.to_string()));
    assert_eq!(seen[0].session, Some(0.96));
    // The reset, on its own: nothing to report yet.
    let reset = event(json!({"rateLimitType": "five_hour", "resetsAt": NOW + 100}));
    assert!(parser.line(&reset.to_string()).is_empty());
    // It passes, and the next one is known: the use was the old period's.
    parser.set_clock((NOW + 200) * 1000);
    let next = event(json!({"rateLimitType": "five_hour", "resetsAt": NOW + 18_000}));
    let seen = limits(parser.line(&next.to_string()));
    assert_eq!(seen[0].session, None);
}

#[test]
fn a_nested_overage_status_counts_both_ways() {
    let mut parser = Parser::new();
    // Extra usage shown allowed only by its own window entry.
    let allowed = json!({"overageStatus": null, "unifiedWindows": {
        "five_hour": {"status": "rejected", "resetsAt": LATER},
        "overage": {"status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", allowed)));
    assert!(!seen[0].limited);
    // And shown rejected the same way: it limits too.
    let rejected = json!({"overageStatus": null, "resetsAt": LATER - 3600, "unifiedWindows": {
        "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
        "overage": {"status": "rejected", "resetsAt": LATER}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", rejected)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_empty_rate_limit_info_says_nothing() {
    let mut parser = Parser::new();
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":{}}"#)
            .is_empty()
    );
}

#[test]
fn the_top_level_utilization_counts_for_its_window() {
    let mut parser = Parser::new();
    let session = json!({"unifiedWindows": null, "utilization": 0.4});
    let seen = limits(parser.line(&rate_limit_with("allowed", session)));
    assert_eq!(seen[0].session, Some(0.4));
    assert_eq!(seen[0].weekly, None);
    let weekly = json!({"unifiedWindows": null, "utilization": 0.7, "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&rate_limit_with("allowed", weekly)));
    assert_eq!((seen[0].session, seen[0].weekly), (Some(0.4), Some(0.7)));
    // A window H7 does not show is ignored.
    let other =
        json!({"unifiedWindows": null, "utilization": 0.9, "rateLimitType": "seven_day_opus"});
    assert!(parser.line(&rate_limit_with("allowed", other)).is_empty());
}

#[test]
fn a_malformed_rate_limit_keeps_a_rejection() {
    let mut parser = Parser::new();
    let rejected = limits(parser.line(&rate_limit("rejected", Some(1.0))));
    assert!(rejected[0].limited);
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":{}}"#)
            .is_empty()
    );
    assert!(
        parser
            .line(&rate_limit_with("rejected", json!({"status": "unknown"})))
            .is_empty()
    );
    let seen = limits(parser.line(&rate_limit("allowed", Some(0.0))));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_utilization_out_of_range_is_clamped() {
    let mut parser = Parser::new();
    let seen = limits(parser.line(&rate_limit("allowed_warning", Some(7.0))));
    assert_eq!(seen[0].session, Some(1.0));
    assert!(!seen[0].limited);
    let seen = limits(parser.line(&rate_limit("allowed", Some(-1.0))));
    assert_eq!(seen[0].session, Some(0.0));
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
            text: "running 3 tests\n".into()
        }]
    );
    // Each is a line of its own: the next is not joined to it.
    let next = r#"{"type":"tool_progress","tool_use_id":"t1","parent_tool_use_id":null,"output":"running 4 tests\n"}"#;
    assert_eq!(
        parser.line(next),
        vec![Event::ToolOutput {
            id: "t1".into(),
            text: "running 4 tests\n".into()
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
                Event::Notice { text, .. },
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
        matches!(&events[..], [Event::Notice { text, .. }] if text.contains("elicitation")),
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
