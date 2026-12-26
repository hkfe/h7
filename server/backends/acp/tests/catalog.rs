//! The agent's models, options and commands as whole-list events: what
//! the agent says (fixtures and updates) in, `ModelsOffered` and
//! `CommandsOffered` out.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_acp::AcpParser;
use h7_backend_contract::rpc::RpcId;
use h7_backend_contract::*;
use serde_json::{Value, json};

const CONFIG: &str = include_str!("fixtures/acp-v1/session_new.json");
const LEGACY: &str = include_str!("fixtures/acp-v1/session_new_legacy.json");
const BARE: &str = include_str!("fixtures/acp-v1/session_new_bare.json");

/// A parser that sent `session/new` as request 1.
fn parser() -> Lines<AcpParser> {
    let mut parser = Lines::new(AcpParser::new(None));
    parser.handler_mut().session_requested(RpcId::Num(1));
    parser
}

fn feed(parser: &mut Lines<AcpParser>, line: &str) -> Vec<EventBody> {
    bodies(parser.feed(format!("{}\n", line.trim()).as_bytes()))
}

/// `result` as the answer to request 1.
fn answer(result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "result": result}).to_string()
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
    }
}

fn select(
    id: &str,
    label: &str,
    help: &str,
    choices: Vec<OptionChoice>,
    default: &str,
) -> ModelOption {
    ModelOption {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        kind: OptionKind::Choice,
        choices,
        default: Some(default.into()),
    }
}

fn model(
    id: &str,
    label: &str,
    help: &str,
    is_default: bool,
    options: &[ModelOption],
) -> ProviderModel {
    ProviderModel {
        id: id.into(),
        label: label.into(),
        help: help.into(),
        is_default,
        options: options.to_vec(),
        ..ProviderModel::default()
    }
}

fn mode(default: &str) -> ModelOption {
    select(
        "mode",
        "Session Mode",
        "How the agent asks before it acts",
        vec![
            choice("ask", "Ask", "Asks before changing files"),
            choice("code", "Code", "Changes files without asking"),
        ],
        default,
    )
}

fn thinking() -> ModelOption {
    select(
        "thinking",
        "Thinking",
        "How long the model thinks",
        vec![choice("low", "Low", ""), choice("high", "High", "")],
        "high",
    )
}

/// The models of `session_new.json`, its mode at `mode_default`.
fn config_models(mode_default: &str) -> Vec<ProviderModel> {
    let options = [mode(mode_default), thinking()];
    vec![
        model("model-1", "Model 1", "The fastest model", false, &options),
        model(
            "model-2",
            "Model 2",
            "The most capable model",
            true,
            &options,
        ),
    ]
}

fn offered(models: Vec<ProviderModel>) -> EventBody {
    EventBody::ModelsOffered { models }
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

#[test]
fn config_options_give_the_models_with_every_other_option_on_each() {
    let mut parser = parser();
    assert_eq!(feed(&mut parser, CONFIG), [offered(config_models("ask"))]);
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
        "ask",
    );
    let options = [modes];
    let mut parser = parser();
    assert_eq!(
        feed(&mut parser, LEGACY),
        [offered(vec![
            model("fast", "Fast", "Quick answers", true, &options),
            model("deep", "Deep", "", false, &options),
        ])]
    );
}

#[test]
fn an_agent_listing_no_models_offers_the_one_it_runs() {
    for (line, id) in [
        (BARE.to_owned(), "default"),
        (
            answer(json!({"sessionId": "s1", "models": {"currentModelId": "m9"}})),
            "m9",
        ),
        (
            answer(json!({"sessionId": "s1", "configOptions": [
                {"id": "model", "name": "Model", "category": "model", "type": "select",
                 "currentValue": "x", "options": []}
            ]})),
            "x",
        ),
    ] {
        let mut parser = parser();
        assert_eq!(
            feed(&mut parser, &line),
            [offered(vec![model(id, id, "", true, &[])])],
            "{line}"
        );
    }
}

#[test]
fn only_a_session_answer_h7_asked_for_reports_models() {
    // Not asked: the answer goes to Plan 6B untouched.
    let mut unasked = Lines::new(AcpParser::new(None));
    assert!(feed(&mut unasked, CONFIG).is_empty());
    assert_eq!(unasked.take_responses().len(), 1);
    // Asked: reported, and Plan 6B still gets the answer.
    let mut asked = parser();
    assert_eq!(feed(&mut asked, CONFIG).len(), 1);
    assert_eq!(asked.take_responses()[0].id, RpcId::Num(1));
    // A failed answer reports nothing.
    let mut refused = parser();
    let failed = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no"}}"#;
    assert!(feed(&mut refused, failed).is_empty());
    assert_eq!(refused.take_responses().len(), 1);
}

#[test]
fn an_update_reports_the_whole_list_again() {
    let only_model = json!({"sessionUpdate": "config_option_update", "configOptions": [
        {"id": "model", "name": "Model", "category": "model", "type": "select",
         "currentValue": "model-3", "options": [{"value": "model-3", "name": "Model 3"}]}
    ]});
    for (session, change, expected) in [
        // New config options replace every option and model.
        (
            CONFIG,
            only_model,
            vec![offered(vec![model("model-3", "Model 3", "", true, &[])])],
        ),
        // A mode change moves the mode option's default.
        (
            CONFIG,
            json!({"sessionUpdate": "current_mode_update", "currentModeId": "code"}),
            vec![
                EventBody::ModeChanged {
                    mode: "code".into(),
                },
                offered(config_models("code")),
            ],
        ),
        // With no mode option there is no list to report again.
        (
            BARE,
            json!({"sessionUpdate": "current_mode_update", "currentModeId": "code"}),
            vec![EventBody::ModeChanged {
                mode: "code".into(),
            }],
        ),
    ] {
        let mut parser = parser();
        feed(&mut parser, session);
        assert_eq!(
            feed(&mut parser, &update(change.clone())),
            expected,
            "{change}"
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
    assert_eq!(events[0], offered(vec![model("a", "A", "", true, &[])]));
    assert_eq!(
        codes_of(&events),
        [codes::UNSUPPORTED, codes::CATALOG_DUPLICATE]
    );
}

#[test]
fn a_commands_update_is_the_whole_command_list() {
    let command = |name: &str, description: &str, hint: Option<&str>| ProviderCommand {
        name: name.into(),
        description: description.into(),
        args_hint: hint.map(String::from),
        source: CommandSource::Provider,
    };
    for (commands, expected) in [
        (
            json!([
                {"name": "web", "description": "Searches the web", "input": {"hint": "query"}},
                {"name": "/plan", "description": "Makes a plan"},
                {"description": "no name"}
            ]),
            vec![
                command("web", "Searches the web", Some("query")),
                command("plan", "Makes a plan", None),
            ],
        ),
        // An empty update empties the list.
        (json!([]), vec![]),
    ] {
        let mut parser = Lines::new(AcpParser::new(Some("s1".into())));
        let line = update(json!({"sessionUpdate": "available_commands_update",
            "availableCommands": commands}));
        assert_eq!(
            feed(&mut parser, &line),
            [EventBody::CommandsOffered { commands: expected }],
            "{commands}"
        );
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
