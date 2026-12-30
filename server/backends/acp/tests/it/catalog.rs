//! The agent's models, options and commands as whole-list events: what
//! the agent says (fixtures, answers and updates) in, `ModelsOffered`,
//! `SelectionReported` and `CommandsOffered` out.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_backend_acp::AcpParser;
use h7_backend_contract::rpc::RpcId;
use h7_backend_contract::*;
use serde_json::{Value, json};

const CONFIG: &str = include_str!("../fixtures/acp-v1/session_new.json");
const LEGACY: &str = include_str!("../fixtures/acp-v1/session_new_legacy.json");
const BARE: &str = include_str!("../fixtures/acp-v1/session_new_bare.json");

/// A parser that sent `session/new` as request 1.
fn parser() -> Lines<AcpParser> {
    let mut parser = Lines::new(AcpParser::new(None));
    parser.handler_mut().session_requested(RpcId::Num(1));
    parser
}

fn feed(parser: &mut Lines<AcpParser>, line: &str) -> Vec<EventBody> {
    bodies(parser.feed(format!("{}\n", line.trim()).as_bytes()))
}

/// `result` as the answer to request `id`.
fn answer_to(id: u64, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

/// `result` as the answer to request 1.
fn answer(result: Value) -> String {
    answer_to(1, result)
}

fn update(update: Value) -> String {
    json!({"jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": "s1", "update": update}})
    .to_string()
}

fn choice(value: &str, label: &str, help: &str) -> OptionChoice {
    OptionChoice {
        value: value.into(),
        label: label.into(),
        help: help.into(),
        risk: None,
    }
}

/// A choice option; the catalog never carries a session's current value
/// as its default.
fn select(id: &str, label: &str, help: &str, choices: Vec<OptionChoice>) -> ModelOption {
    ModelOption {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        kind: OptionKind::Choice,
        choices,
        default: None,
    }
}

fn model(id: &str, label: &str, help: &str, options: &[ModelOption]) -> ProviderModel {
    ProviderModel {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        options: options.to_vec(),
        ..ProviderModel::default()
    }
}

fn mode() -> ModelOption {
    select(
        "mode",
        "Session Mode",
        "How the agent asks before it acts",
        vec![
            choice("ask", "Ask", "Asks before changing files"),
            choice("code", "Code", "Changes files without asking"),
        ],
    )
}

fn thinking() -> ModelOption {
    select(
        "thinking",
        "Thinking",
        "How long the model thinks",
        vec![choice("low", "Low", ""), choice("high", "High", "")],
    )
}

/// The models of `session_new.json`.
fn config_models() -> Vec<ProviderModel> {
    let options = [mode(), thinking()];
    vec![
        model("model-1", "Model 1", "The fastest model", &options),
        model("model-2", "Model 2", "The most capable model", &options),
    ]
}

fn offered(models: Vec<ProviderModel>) -> EventBody {
    EventBody::ModelsOffered { models }
}

fn selection(model: Option<&str>, options: &[(&str, &str)]) -> EventBody {
    EventBody::SelectionReported {
        model: model.map(String::from),
        options: options
            .iter()
            .map(|(id, value)| (id.to_string(), value.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn codes_of(events: &[EventBody]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            EventBody::Notice { code, .. } => code.as_deref(),
            _ => None,
        })
        .collect()
}

/// A model option with `models` as its choices, `current` chosen.
fn model_option(current: &str, models: &[&str]) -> Value {
    let options: Vec<Value> = models.iter().map(|m| json!({"value": m})).collect();
    json!({"id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": current, "options": options})
}

#[test]
fn config_options_give_the_models_with_every_other_option_on_each() {
    let mut parser = parser();
    assert_eq!(
        feed(&mut parser, CONFIG),
        [
            offered(config_models()),
            selection(Some("model-2"), &[("mode", "ask"), ("thinking", "high")]),
        ]
    );
}

#[test]
fn without_a_model_option_the_older_models_and_modes_are_used() {
    let modes = select(
        "mode",
        "Mode",
        "",
        vec![
            choice("ask", "Ask", "Asks first"),
            choice("code", "Code", ""),
        ],
    );
    let options = [modes];
    let mut parser = parser();
    assert_eq!(
        feed(&mut parser, LEGACY),
        [
            offered(vec![
                model("fast", "Fast", "Quick answers", &options),
                model("deep", "Deep", "", &options),
            ]),
            selection(Some("fast"), &[("mode", "ask")]),
        ]
    );
}

#[test]
fn an_agent_naming_only_its_model_offers_that_one() {
    for (line, id) in [
        (
            answer(json!({"sessionId": "s1", "models": {"currentModelId": "m9"}})),
            "m9",
        ),
        (
            answer(json!({"sessionId": "s1", "configOptions": [model_option("x", &[])]})),
            "x",
        ),
    ] {
        let mut parser = parser();
        assert_eq!(
            feed(&mut parser, &line),
            [
                offered(vec![model(id, id, "", &[])]),
                selection(Some(id), &[])
            ],
            "{line}"
        );
    }
}

#[test]
fn an_agent_naming_no_model_offers_none() {
    let only_mode = answer(json!({"sessionId": "s1", "configOptions": [
        {"id": "mode", "name": "Mode", "category": "mode", "type": "select",
         "currentValue": "ask", "options": [{"value": "ask", "name": "Ask"}]}
    ]}));
    for (line, options) in [
        (BARE.to_owned(), vec![]),
        // The options reach the thread through the selection only.
        (only_mode, vec![("mode", "ask")]),
    ] {
        let mut parser = parser();
        assert_eq!(
            feed(&mut parser, &line),
            [offered(vec![]), selection(None, &options)],
            "{line}"
        );
    }
}

#[test]
fn a_session_answer_h7_did_not_ask_for_reports_nothing() {
    let mut unasked = Lines::new(AcpParser::new(None));
    assert!(feed(&mut unasked, CONFIG).is_empty());
    assert_eq!(unasked.take_responses().len(), 1);
}

#[test]
fn a_reported_session_answer_still_reaches_plan_6b() {
    let mut asked = parser();
    assert!(!feed(&mut asked, CONFIG).is_empty());
    assert_eq!(asked.take_responses()[0].id, RpcId::Num(1));
}

#[test]
fn a_failed_session_answer_reports_nothing() {
    let mut refused = parser();
    let failed = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no"}}"#;
    assert!(feed(&mut refused, failed).is_empty());
    assert_eq!(refused.take_responses().len(), 1);
}

#[test]
fn a_set_config_option_answer_reports_the_whole_list_again() {
    let mut parser = parser();
    feed(&mut parser, CONFIG);
    parser.handler_mut().config_option_requested(RpcId::Num(2));
    // Choosing model-1 left it only low thinking.
    let line = answer_to(
        2,
        json!({"configOptions": [
            model_option("model-1", &["model-1", "model-2"]),
            {"id": "thinking", "name": "Thinking", "category": "thought_level",
             "type": "select", "currentValue": "low", "options": [{"value": "low", "name": "Low"}]}
        ]}),
    );
    let low = select("thinking", "Thinking", "", vec![choice("low", "Low", "")]);
    assert_eq!(
        feed(&mut parser, &line),
        [
            offered(vec![
                model("model-1", "model-1", "", std::slice::from_ref(&low)),
                model("model-2", "model-2", "", &[low]),
            ]),
            selection(Some("model-1"), &[("thinking", "low")]),
        ]
    );
}

#[test]
fn a_config_update_reports_the_whole_list_again() {
    let mut parser = parser();
    feed(&mut parser, CONFIG);
    let change = json!({"sessionUpdate": "config_option_update",
        "configOptions": [model_option("model-3", &["model-3"])]});
    assert_eq!(
        feed(&mut parser, &update(change)),
        [
            offered(vec![model("model-3", "model-3", "", &[])]),
            selection(Some("model-3"), &[]),
        ]
    );
}

#[test]
fn a_mode_update_is_only_a_mode_change() {
    for session in [CONFIG, LEGACY, BARE] {
        let mut parser = parser();
        feed(&mut parser, session);
        let change = json!({"sessionUpdate": "current_mode_update", "currentModeId": "code"});
        assert_eq!(
            feed(&mut parser, &update(change)),
            [EventBody::ModeChanged {
                mode: "code".into()
            }],
            "{session}"
        );
    }
}

#[test]
fn a_list_with_flaws_is_tidied_and_each_fix_is_a_coded_warning() {
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1", "configOptions": [
            {"id": "model", "name": "Model", "category": "model", "type": "select",
             "currentValue": "a", "options": [
                {"value": "a", "name": "A"}, {"value": "a", "name": "A again"}]},
            {"id": "notes", "name": "Notes", "type": "text"}
        ]})),
    );
    assert_eq!(events[0], offered(vec![model("a", "A", "", &[])]));
    assert_eq!(
        codes_of(&events),
        [codes::UNSUPPORTED, codes::CATALOG_DUPLICATE]
    );
    assert!(
        events.iter().any(|e| matches!(e,
            EventBody::Notice { cause: Some(cause), .. } if cause == "type text")),
        "{events:?}"
    );
}

#[test]
fn a_warning_is_given_once_per_session() {
    let options = json!([model_option("a", &["a"]), {"id": "notes", "type": "text"}]);
    let mut parser = parser();
    let first = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1", "configOptions": options.clone()})),
    );
    assert_eq!(codes_of(&first), [codes::UNSUPPORTED]);
    let again = feed(
        &mut parser,
        &update(json!({"sessionUpdate": "config_option_update", "configOptions": options})),
    );
    assert!(codes_of(&again).is_empty(), "{again:?}");
}

#[test]
fn a_boolean_option_is_a_toggle() {
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1", "configOptions": [
            model_option("a", &["a"]),
            {"id": "fast", "name": "Fast", "type": "boolean", "currentValue": true}
        ]})),
    );
    let toggle = ModelOption {
        id: "fast".into(),
        label: "Fast".into(),
        help: String::new(),
        kind: OptionKind::Toggle,
        choices: vec![],
        default: None,
    };
    assert_eq!(
        events,
        [
            offered(vec![model("a", "a", "", &[toggle])]),
            selection(Some("a"), &[("fast", "true")]),
        ]
    );
}

#[test]
fn an_option_or_choice_with_no_name_shows_its_id() {
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1", "configOptions": [
            model_option("a", &["a"]),
            {"id": "tone", "type": "select", "options": [{"value": "dry"}]}
        ]})),
    );
    let tone = select("tone", "tone", "", vec![choice("dry", "dry", "")]);
    assert_eq!(events[0], offered(vec![model("a", "a", "", &[tone])]));
}

#[test]
fn an_options_change_without_the_options_is_a_coded_warning() {
    let mut parser = parser();
    feed(&mut parser, CONFIG);
    let events = feed(
        &mut parser,
        &update(json!({"sessionUpdate": "config_option_update"})),
    );
    assert_eq!(codes_of(&events), [codes::BAD_LINE]);
    assert_eq!(events.len(), 1);
}

#[test]
fn a_commands_update_is_the_whole_command_list() {
    let command = |name: &str, description: &str, hint: Option<&str>| ProviderCommand {
        name: name.into(),
        description: description.into(),
        args_hint: hint.map(String::from),
        source: CommandSource::Provider,
    };
    for (commands, expected, warnings) in [
        (
            json!([
                {"name": "web", "description": "Searches the web", "input": {"hint": "query"}},
                {"name": "/plan", "description": "Makes a plan"},
                {"name": "web", "description": "Again"},
                {"description": "no name"}
            ]),
            vec![
                command("web", "Searches the web", Some("query")),
                command("plan", "Makes a plan", None),
            ],
            vec![codes::CATALOG_DUPLICATE, codes::CATALOG_EMPTY_ID],
        ),
        // An empty update empties the list.
        (json!([]), vec![], vec![]),
    ] {
        let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
        let line = update(json!({"sessionUpdate": "available_commands_update",
            "availableCommands": commands}));
        let events = feed(&mut parser, &line);
        assert_eq!(
            events[0],
            EventBody::CommandsOffered { commands: expected },
            "{commands}"
        );
        assert_eq!(codes_of(&events), warnings, "{commands}");
    }
}

#[test]
fn catalog_reports_open_no_turn() {
    for change in [
        json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
        json!({"sessionUpdate": "config_option_update", "configOptions": []}),
        json!({"sessionUpdate": "current_mode_update", "currentModeId": "code"}),
    ] {
        let mut parser = parser();
        feed(&mut parser, CONFIG);
        let events = feed(&mut parser, &update(change.clone()));
        assert!(!events.iter().any(opens_turn), "{change}");
        // The output's end fails no turn.
        assert!(parser.finish().is_empty(), "{change}");
    }
}

/// A mode named like one of H7's, or a known agent mode, carries its risk;
/// any other mode, and any option that is not the mode, carries none.
#[test]
fn a_mode_named_like_an_h7_mode_carries_its_risk() {
    let modes = json!({"id": "perm", "name": "Mode", "category": "mode", "type": "select",
        "currentValue": "default", "options": [
            {"value": "default"}, {"value": "acceptEdits"}, {"value": "auto"},
            {"value": "bypassPermissions"}, {"value": "autoEdit"}, {"value": "yolo"},
            {"value": "plan"}]});
    let other = json!({"id": "speed", "name": "Speed", "type": "select",
        "currentValue": "auto", "options": [{"value": "auto"}]});
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1",
            "configOptions": [model_option("m", &["m"]), modes, other]})),
    );
    let EventBody::ModelsOffered { models } = &events[0] else {
        panic!("the models first: {events:?}")
    };
    let risks = |id: &str| -> Vec<(String, Option<Risk>)> {
        let o = models[0].options.iter().find(|o| o.id == id).unwrap();
        o.choices
            .iter()
            .map(|c| (c.value.clone(), c.risk))
            .collect()
    };
    assert_eq!(
        risks("mode"),
        [
            ("default".to_owned(), None),
            ("acceptEdits".to_owned(), Some(Risk::Elevated)),
            ("auto".to_owned(), Some(Risk::Elevated)),
            ("bypassPermissions".to_owned(), Some(Risk::Bypass)),
            ("autoEdit".to_owned(), Some(Risk::Elevated)),
            ("yolo".to_owned(), Some(Risk::Bypass)),
            ("plan".to_owned(), None),
        ]
    );
    assert_eq!(risks("speed"), [("auto".to_owned(), None)]);
}

#[test]
fn an_older_mode_list_carries_the_risk_too() {
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1",
            "models": {"currentModelId": "m", "availableModels": [{"modelId": "m", "name": "M"}]},
            "modes": {"currentModeId": "default", "availableModes": [
                {"id": "default", "name": "Default"},
                {"id": "acceptEdits", "name": "Accept edits"}]}})),
    );
    let EventBody::ModelsOffered { models } = &events[0] else {
        panic!("the models first: {events:?}")
    };
    let risks: Vec<Option<Risk>> = models[0].options[0]
        .choices
        .iter()
        .map(|c| c.risk)
        .collect();
    assert_eq!(risks, [None, Some(Risk::Elevated)]);
}

/// ACP names no window: a model takes the one its preset's `[seed.windows]`
/// gives (routes spec 7.3), and a model the preset does not name has none.
#[test]
fn a_model_takes_its_window_from_the_preset() {
    let gemini = h7_backend_acp::AcpBackend::gemini().unwrap();
    let windows = gemini.manifest().seed.clone().unwrap().windows;
    let mut seeded = Lines::new(AcpParser::new(None).with_windows(windows));
    seeded.handler_mut().session_requested(RpcId::Num(1));
    let events = feed(
        &mut seeded,
        &answer(json!({"sessionId": "s1",
            "configOptions": [model_option("gemini-2.5-pro", &["gemini-2.5-pro", "other"])]})),
    );
    let EventBody::ModelsOffered { models } = &events[0] else {
        panic!("the models first: {events:?}")
    };
    let windows: Vec<(&str, Option<u64>)> = models
        .iter()
        .map(|m| (m.id.as_str(), m.context_window))
        .collect();
    assert_eq!(
        windows,
        [("gemini-2.5-pro", Some(1_048_576)), ("other", None)]
    );
    // Without a preset's windows, no model has one.
    let mut parser = parser();
    let events = feed(
        &mut parser,
        &answer(json!({"sessionId": "s1",
            "configOptions": [model_option("gemini-2.5-pro", &["gemini-2.5-pro"])]})),
    );
    let EventBody::ModelsOffered { models } = &events[0] else {
        panic!("the models first: {events:?}")
    };
    assert_eq!(models[0].context_window, None);
}
