#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The answer to `initialize` fills the catalog: its models (with only
//! the effort levels each lists) and its commands, each as one whole list.

use h7_backend_claude::Parser;
use h7_backend_contract::*;
use serde_json::{Value, json};

const CATALOG: &str = include_str!("fixtures/initialize_catalog.jsonl");
const ALL_HIDDEN: &str = include_str!("fixtures/initialize_all_hidden.jsonl");

/// The events a parser that sent `initialize` gives for `line`.
fn after_initialize(line: &str) -> Vec<EventBody> {
    let mut parser = Parser::new();
    parser.initialize(&[]);
    bodies(parser.line(line))
}

/// A successful answer to `initialize` holding `response`.
fn answer(response: Value) -> String {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "h7-initialize", "response": response}})
    .to_string()
}

fn effort(levels: &[&str]) -> ModelOption {
    ModelOption {
        id: "effort".into(),
        label: "Effort".into(),
        help: "How hard the model works on each answer.".into(),
        kind: OptionKind::Choice,
        choices: levels
            .iter()
            .map(|level| OptionChoice {
                value: (*level).into(),
                label: (*level).into(),
                help: String::new(),
            })
            .collect(),
        default: None,
    }
}

fn model(id: &str, label: &str, help: &str, levels: &[&str]) -> ProviderModel {
    ProviderModel {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        hidden: id == "default",
        images: true,
        is_default: false,
        context_window: None,
        options: if levels.is_empty() {
            Vec::new()
        } else {
            vec![effort(levels)]
        },
    }
}

fn command(name: &str, description: &str, args_hint: Option<&str>) -> ProviderCommand {
    ProviderCommand {
        name: name.into(),
        description: description.into(),
        args_hint: args_hint.map(Into::into),
        source: CommandSource::Provider,
    }
}

fn models(list: Vec<ProviderModel>) -> EventBody {
    EventBody::ModelsOffered { models: list }
}

fn commands(list: Vec<ProviderCommand>) -> EventBody {
    EventBody::CommandsOffered { commands: list }
}

#[test]
fn the_initialize_answer_becomes_whole_model_and_command_lists() {
    let cases: Vec<(&str, String, Vec<EventBody>)> = vec![
        (
            "levels listed, levels not listed, no effort; commands with and without a hint",
            CATALOG.trim().to_owned(),
            vec![
                models(vec![
                    model(
                        "default",
                        "Default",
                        "The recommended model",
                        &["low", "max"],
                    ),
                    model("model-large", "Large", "For complex work", &["low", "high"]),
                    // It says it takes an effort, not which: no option.
                    model("model-medium", "Medium", "For everyday tasks", &[]),
                    model("model-small", "Small", "For quick answers", &[]),
                ]),
                commands(vec![
                    command("review", "Review a pull request", Some("[pr]")),
                    command("compact", "Clear the history but keep a summary", None),
                    command("example-skill", "An example skill", None),
                ]),
            ],
        ),
        (
            "only default listed: an empty model list",
            ALL_HIDDEN.trim().to_owned(),
            vec![models(Vec::new()), commands(Vec::new())],
        ),
        (
            "a model needs only a value; odd entries are skipped",
            answer(json!({"models": [
                {"value": "bare"},
                {"value": "odd", "displayName": 1, "description": null,
                 "supportsEffort": "yes", "supportedEffortLevels": [7, "low", " "]},
                {"displayName": "No value"}, {"value": ""}, {"value": " "}, {"value": 3},
                "text", null,
            ]})),
            vec![models(vec![
                model("bare", "bare", "", &[]),
                model("odd", "odd", "", &["low"]),
            ])],
        ),
        (
            "an empty level list gives no effort option",
            answer(json!({"models": [
                {"value": "one", "supportsEffort": true, "supportedEffortLevels": []},
            ]})),
            vec![models(vec![model("one", "one", "", &[])])],
        ),
        (
            "a command needs only a name, kept without its slash",
            answer(json!({"commands": [
                {"name": "/init", "description": "Set up the project", "argumentHint": " "},
                {"name": "bare"},
                {"description": "No name"}, {"name": 3}, "text",
            ]})),
            vec![commands(vec![
                command("init", "Set up the project", None),
                command("bare", "", None),
            ])],
        ),
        (
            "lists the answer does not hold as arrays are not reported",
            answer(json!({"models": {"value": "a"}, "commands": "all"})),
            vec![],
        ),
        ("an answer with neither list", answer(json!({})), vec![]),
        (
            "an answer that is not an object",
            answer(Value::Null),
            vec![],
        ),
    ];
    for (name, line, expected) in cases {
        assert_eq!(after_initialize(&line), expected, "{name}");
    }
}

/// The warning codes among `events`, in order.
fn warning_codes(events: &[EventBody]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            EventBody::Notice { code, .. } => code.as_deref(),
            _ => None,
        })
        .collect()
}

#[test]
fn repeated_or_nameless_entries_are_dropped_with_a_coded_warning() {
    let cases = [
        (
            "a repeated model: the first is kept",
            json!({"models": [
                {"value": "one", "displayName": "First"},
                {"value": "one", "displayName": "Second"},
            ]}),
            vec![models(vec![model("one", "First", "", &[])])],
            vec![codes::CATALOG_DUPLICATE],
        ),
        (
            "a repeated command and a blank name",
            json!({"commands": [
                {"name": "review", "description": "First"},
                {"name": "/review", "description": "Second"},
                {"name": "/"},
            ]}),
            vec![commands(vec![command("review", "First", None)])],
            vec![codes::CATALOG_DUPLICATE, codes::CATALOG_EMPTY_ID],
        ),
    ];
    for (name, response, lists, warnings) in cases {
        let events = after_initialize(&answer(response));
        let offered: Vec<EventBody> = events
            .iter()
            .filter(|event| !matches!(event, EventBody::Notice { .. }))
            .cloned()
            .collect();
        assert_eq!(offered, lists, "{name}");
        assert_eq!(warning_codes(&events), warnings, "{name}");
    }
}

#[test]
fn a_refused_initialize_offers_no_lists() {
    let refused = json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": "h7-initialize", "error": "unsupported",
        "response": {"models": [{"value": "ghost"}], "commands": [{"name": "ghost"}]}}});
    let events = after_initialize(&refused.to_string());
    assert!(
        events.iter().all(|event| !matches!(
            event,
            EventBody::ModelsOffered { .. } | EventBody::CommandsOffered { .. }
        )),
        "{events:?}"
    );
}

#[test]
fn only_models_and_commands_are_read_from_the_answer() {
    let line = answer(json!({
        "account": {"email": "PRIVATE_SENTINEL"},
        "model": "PRIVATE_SENTINEL", "mode": "PRIVATE_SENTINEL",
        "models": [{"value": "kept", "PRIVATE_SENTINEL": "PRIVATE_SENTINEL"}],
        "commands": [{"name": "kept", "PRIVATE_SENTINEL": "PRIVATE_SENTINEL"}],
    }));
    let events = after_initialize(&line);
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(!format!("{events:?}").contains("PRIVATE_SENTINEL"));
}
