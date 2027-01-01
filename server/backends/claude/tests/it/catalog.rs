#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The answer to `initialize` fills the catalog: its models (with only
//! the effort levels each lists, and the window `backend.toml` gives each)
//! and its commands, each as one whole list.

use h7_backend_claude::{ClaudeBackend, Parser};
use h7_backend_contract::*;
use serde_json::{Value, json};

const CATALOG: &str = include_str!("../fixtures/initialize_catalog.jsonl");
const ONLY_DEFAULT: &str = include_str!("../fixtures/initialize_only_default.jsonl");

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

/// The effort option listing `levels`, or none when there are none.
fn effort(levels: &[&str]) -> Vec<ModelOption> {
    let choices = levels
        .iter()
        .map(|level| OptionChoice {
            value: (*level).into(),
            label: (*level).into(),
            help: String::new(),
            risk: None,
        })
        .collect();
    effort_option(choices, None).into_iter().collect()
}

/// The window `backend.toml` gives the model the CLI lists as `id`:
/// `default` is the manifest's default model.
fn manifest_window(id: &str) -> Option<u64> {
    let backend = ClaudeBackend::new().unwrap();
    let manifest = backend.manifest();
    let id = if id == "default" {
        manifest.default_model().unwrap().id.clone()
    } else {
        id.to_owned()
    };
    manifest.model(&id).map(|m| m.context)
}

fn model(id: &str, label: &str, help: &str, levels: &[&str]) -> ProviderModel {
    ProviderModel {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        hidden: false,
        images: true,
        is_default: id == "default",
        context_window: manifest_window(id),
        options: effort(levels),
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
            "only default listed: a list of that one model",
            ONLY_DEFAULT.trim().to_owned(),
            vec![
                models(vec![model(
                    "default",
                    "Default",
                    "The recommended model",
                    &["low"],
                )]),
                commands(Vec::new()),
            ],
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

/// The answer names no window: each model the manifest lists takes its
/// `context`, so a thread moved to Opus is seeded against 1M tokens
/// (routes spec 7.3). A model the manifest does not list has none.
#[test]
fn a_model_takes_its_window_from_the_manifest() {
    let events = after_initialize(&answer(json!({"models": [
        {"value": "opus"}, {"value": "default"}, {"value": "unlisted"},
    ]})));
    let [EventBody::ModelsOffered { models }] = events.as_slice() else {
        panic!("one model list: {events:?}")
    };
    let windows: Vec<(&str, Option<u64>)> = models
        .iter()
        .map(|m| (m.id.as_str(), m.context_window))
        .collect();
    assert_eq!(
        windows,
        [
            ("opus", Some(1_000_000)),
            ("default", Some(1_000_000)),
            ("unlisted", None),
        ]
    );
    // The seed leaves Claude Code its own reserve; it takes threads over.
    let backend = ClaudeBackend::new().unwrap();
    assert_eq!(
        backend.manifest().seed.as_ref().unwrap().reserve_tokens,
        24_000
    );
    assert!(backend.manifest().takes_over());
}
