#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::*;
use serde_json::json;

#[test]
fn a_subagent_event_names_its_agent_and_a_main_one_does_not() {
    let sub = BackendEvent::sub(
        AgentId::new("toolu_1"),
        EventBody::Text { text: "hi".into() },
    );
    assert_eq!(
        serde_json::to_value(&sub).unwrap(),
        json!({"agent": "toolu_1", "type": "text", "text": "hi"})
    );
    let main = BackendEvent::main(EventBody::TurnStarted);
    assert_eq!(
        serde_json::to_value(&main).unwrap(),
        json!({"type": "turn_started"})
    );
}

#[test]
fn events_of_each_shape_round_trip_through_json() {
    let events = vec![
        BackendEvent::main(EventBody::Started {
            session_id: "s".into(),
            model: "m".into(),
            cwd: "/w".into(),
            mode: "default".into(),
            tools: vec!["Bash".into()],
            mcp_servers: vec![],
            slash_commands: vec!["review".into()],
            resumed: None,
        }),
        BackendEvent::main(EventBody::TurnEnded {
            status: TurnStatus::Failed,
            usage: Usage::from_anthropic(&json!({"input_tokens": 3, "output_tokens": 5})),
            context_tokens: 10,
            context_window: 1_000_000,
            cost_usd: Some(0.5),
            duration_ms: 900,
        }),
        BackendEvent::main(EventBody::Limits(Limits {
            session: Some(0.25),
            weekly: None,
            resets_at_ms: Some(1_796_593_800_000),
            limited: true,
            paid_extra: false,
        })),
        BackendEvent::sub(
            AgentId::new("toolu_outer"),
            EventBody::SubagentSpawned {
                id: AgentId::new("toolu_inner"),
                kind: SubagentKind::Task,
                description: "read the tests".into(),
                subagent_type: Some("general-purpose".into()),
                background: false,
                implicit: false,
            },
        ),
        BackendEvent::main(EventBody::SubagentFinished {
            id: AgentId::new("toolu_outer"),
            status: SubagentStatus::Interrupted,
            result: String::new(),
        }),
        BackendEvent::main(EventBody::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
            tool_use_id: Some("toolu_n2".into()),
        }),
        BackendEvent::main(EventBody::warn(codes::BAD_LINE, "skipped".into())),
        BackendEvent::main(EventBody::ThinkingStarted),
        BackendEvent::main(EventBody::ModelsOffered {
            models: vec![ProviderModel {
                id: "m1".into(),
                label: "Model one".into(),
                help: "fast".into(),
                hidden: false,
                images: true,
                is_default: true,
                context_window: Some(200_000),
                options: vec![
                    ModelOption {
                        id: "effort".into(),
                        label: "Effort".into(),
                        help: String::new(),
                        kind: OptionKind::Choice,
                        choices: vec![OptionChoice {
                            value: "high".into(),
                            label: "High".into(),
                            help: "thinks longer".into(),
                            risk: None,
                        }],
                        default: Some("high".into()),
                    },
                    ModelOption {
                        id: "fast".into(),
                        label: "Fast mode".into(),
                        help: String::new(),
                        kind: OptionKind::Toggle,
                        choices: vec![],
                        default: None,
                    },
                ],
            }],
        }),
        BackendEvent::main(EventBody::CommandsOffered {
            commands: vec![
                ProviderCommand {
                    name: "review".into(),
                    description: "Review the diff".into(),
                    args_hint: Some("[branch]".into()),
                    source: CommandSource::Skill,
                },
                ProviderCommand {
                    name: "clear".into(),
                    description: "Clear the chat".into(),
                    args_hint: None,
                    source: CommandSource::Agent,
                },
            ],
        }),
        BackendEvent::main(EventBody::SelectionReported {
            model: Some("m1".into()),
            options: [("mode".to_owned(), "ask".to_owned())].into(),
        }),
    ];
    for event in events {
        let text = serde_json::to_string(&event).unwrap();
        let back: BackendEvent = serde_json::from_str(&text).unwrap();
        assert_eq!(back, event, "{text}");
    }
}

#[test]
fn notices_carry_a_code_unless_they_are_news() {
    assert_eq!(
        EventBody::notice("x".into()),
        EventBody::Notice {
            level: Level::Info,
            code: None,
            text: "x".into(),
            cause: None,
            next: None
        }
    );
    assert_eq!(
        EventBody::warn(codes::BAD_LINE, "y".into()),
        EventBody::Notice {
            level: Level::Warn,
            code: Some("h7/backend_bad_line".into()),
            text: "y".into(),
            cause: None,
            next: None,
        }
    );
    assert!(matches!(
        EventBody::error(codes::TURN_FAILED, "z".into()),
        EventBody::Notice {
            level: Level::Error,
            code: Some(_),
            ..
        }
    ));
}

#[test]
fn a_notice_can_say_why_and_what_to_do() {
    let full = EventBody::error(codes::TURN_FAILED, "The turn failed".into())
        .with_cause("the API was overloaded")
        .with_next("send the message again");
    assert!(matches!(
        &full,
        EventBody::Notice { cause: Some(c), next: Some(n), .. }
            if c == "the API was overloaded" && n == "send the message again"
    ));
    assert_eq!(
        EventBody::TurnStarted.with_next("x"),
        EventBody::TurnStarted
    );
    // Absent, they are left out of the JSON.
    assert_eq!(
        serde_json::to_value(EventBody::notice("x".into())).unwrap(),
        json!({"type": "notice", "level": "info", "code": null, "text": "x"})
    );
}

#[test]
fn anthropic_usage_is_normalized_and_kept_whole() {
    let raw = json!({"input_tokens": 9, "output_tokens": 70,
        "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 100, "server_tool_use": {}});
    let usage = Usage::from_anthropic(&raw);
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens
        ),
        (9, 70, 1000, 100)
    );
    assert_eq!(usage.raw, raw);
    assert_eq!(Usage::from_anthropic(&json!(null)).output_tokens, 0);
}

#[test]
fn cli_task_statuses_become_subagent_statuses() {
    assert_eq!(
        SubagentStatus::from_cli("completed"),
        SubagentStatus::Completed
    );
    assert_eq!(SubagentStatus::from_cli("failed"), SubagentStatus::Failed);
    assert_eq!(SubagentStatus::from_cli("stopped"), SubagentStatus::Stopped);
    assert_eq!(SubagentStatus::from_cli("killed"), SubagentStatus::Stopped);
    assert_eq!(
        SubagentStatus::from_cli("something new"),
        SubagentStatus::Completed
    );
}

#[test]
fn an_image_debug_shows_its_length_not_its_data() {
    let image = Image {
        media_type: "image/png".into(),
        data: "QUJDRA==".repeat(4),
    };
    let shown = format!("{image:?}");
    assert!(
        shown.contains("image/png") && shown.contains("32"),
        "{shown}"
    );
    assert!(!shown.contains("QUJD"), "{shown}");
}

#[test]
fn subagent_usage_round_trips() {
    let event = BackendEvent::main(EventBody::SubagentUsage {
        id: AgentId::new("toolu_k1"),
        total_tokens: 1234,
        duration_ms: 5600,
    });
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(
        value,
        json!({"type": "subagent_usage", "id": "toolu_k1", "total_tokens": 1234, "duration_ms": 5600})
    );
    assert_eq!(
        serde_json::from_value::<BackendEvent>(value).unwrap(),
        event
    );
}

/// The JSON the catalog service reads: the `type` tags, `is_default`, and
/// optional fields left out when unset.
#[test]
fn catalog_events_keep_the_json_shape_the_catalog_reads() {
    let models = EventBody::ModelsOffered {
        models: vec![ProviderModel {
            id: "m1".into(),
            label: "M1".into(),
            is_default: true,
            options: vec![ModelOption {
                id: "effort".into(),
                label: "Effort".into(),
                help: String::new(),
                kind: OptionKind::Choice,
                choices: vec![OptionChoice {
                    value: "high".into(),
                    label: "High".into(),
                    help: String::new(),
                    risk: None,
                }],
                default: None,
            }],
            ..ProviderModel::default()
        }],
    };
    let commands = EventBody::CommandsOffered {
        commands: vec![ProviderCommand {
            name: "compact".into(),
            description: "Compact the chat".into(),
            args_hint: None,
            source: CommandSource::Agent,
        }],
    };
    assert_eq!(
        serde_json::to_value(&models).unwrap(),
        json!({"type": "models_offered", "models": [{
            "id": "m1", "label": "M1", "help": "", "hidden": false, "images": false,
            "is_default": true,
            "options": [{"id": "effort", "label": "Effort", "help": "", "kind": "choice",
                "choices": [{"value": "high", "label": "High", "help": ""}]}]
        }]})
    );
    assert_eq!(
        serde_json::to_value(&commands).unwrap(),
        json!({"type": "commands_offered", "commands": [{
            "name": "compact", "description": "Compact the chat", "source": "agent"
        }]})
    );
}
