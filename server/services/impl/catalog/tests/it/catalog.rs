#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::{Option as CatOption, OptionKind};
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{FakeOutbound, TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use h7_svc_catalog::{Builtins, Catalog, KeyBindings, PluginOffer, TomlSettings};
use prost::Message;

struct Fixture {
    env: TestEnv,
    store: Arc<Store>,
    svc: Catalog,
    /// The thread a pick is applied to: it takes every call.
    out: Arc<FakeOutbound>,
}

fn fixture(builtins: Builtins) -> Fixture {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Catalog::new(
        &env.node,
        Arc::clone(&store),
        builtins,
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    let out = FakeOutbound::answering(|_, _, _| Ok(Vec::new()));
    Fixture {
        env,
        store,
        svc,
        out,
    }
}

impl Fixture {
    fn thread(&self) -> CallCtx {
        let tools = ["catalog:select", "catalog:set", "thread:control"];
        self.env.ctx_out(
            "thread/t1",
            self.env.limits(Level::I1, &tools, false),
            self.out.clone(),
        )
    }

    fn plugin(&self, name: &str) -> CallCtx {
        self.env.ctx(
            &format!("plugin/{name}"),
            self.env.limits(Level::I1, &["catalog:plugin"], false),
        )
    }

    async fn call(&self, ctx: &CallCtx, method: &str, req: impl Message) -> Result<(), String> {
        unary(self.svc.dispatch(ctx, method, &req.encode_to_vec()))
            .await
            .map(|_| ())
            .map_err(|e| e.code)
    }

    async fn log(&self) -> Vec<StoredEntry> {
        read_all(&self.store, self.svc.log(), 10_000).await.unwrap()
    }

    async fn count(&self, kind: &str) -> usize {
        self.log()
            .await
            .iter()
            .filter(|e| e.entry.kind == kind)
            .count()
    }

    async fn last<M: Message + Default>(&self, kind: &str) -> M {
        let log = self.log().await;
        let e = log
            .iter()
            .rev()
            .find(|e| e.entry.kind == kind)
            .unwrap_or_else(|| panic!("no {kind} in the log"));
        M::decode(e.entry.payload.as_ref()).unwrap()
    }
}

fn cmd(name: &str) -> c::Command {
    c::Command {
        name: name.into(),
        description: format!("does {name}"),
        ..Default::default()
    }
}

fn choice(value: &str) -> c::Choice {
    c::Choice {
        value: value.into(),
        label: value.into(),
        help: String::new(),
        risk: None,
    }
}

fn effort() -> CatOption {
    CatOption {
        id: "effort".into(),
        label: "Reasoning effort".into(),
        kind: OptionKind::Choice as i32,
        choices: vec![choice("low"), choice("high")],
        default: Some("low".into()),
        enabled: true,
        ..Default::default()
    }
}

fn model(id: &str, default: bool) -> c::ModelEntry {
    c::ModelEntry {
        id: id.into(),
        label: id.to_uppercase(),
        options: vec![effort()],
        default,
        ..Default::default()
    }
}

fn provider(
    id: &str,
    models: Vec<c::ModelEntry>,
    commands: Vec<c::Command>,
) -> c::ProviderSetEvent {
    c::ProviderSetEvent {
        id: id.into(),
        label: id.to_uppercase(),
        enabled: true,
        models,
        commands,
        ..Default::default()
    }
}

/// The listed commands but the client ones, which every list starts with.
fn names_and_sources(commands: &[c::Command]) -> Vec<(&str, &str)> {
    commands
        .iter()
        .filter(|c| c.source != "client")
        .map(|c| (c.name.as_str(), c.source.as_str()))
        .collect()
}

fn plugin_commands(names: &[&str]) -> c::SetPluginCommandsRequest {
    c::SetPluginCommandsRequest {
        commands: names.iter().map(|n| cmd(n)).collect(),
    }
}

/// The losers of a name keep their place, under `<plugin>:<name>` or
/// `<provider>:<name>`, with the winner's source in `shadowed_by`.
#[tokio::test(flavor = "multi_thread")]
async fn commands_merge_builtin_then_plugins_by_name_then_providers() {
    let f = fixture(Builtins {
        commands: vec![cmd("/help")],
        settings: Vec::new(),
    });
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", true)],
            vec![cmd("help"), cmd("/ship"), cmd("compact")],
        ))
        .await
        .unwrap();
    let zed = f.plugin("zed");
    f.call(
        &zed,
        "set_plugin_commands",
        plugin_commands(&["ship", "zz"]),
    )
    .await
    .unwrap();
    let alpha = f.plugin("alpha");
    f.call(&alpha, "set_plugin_commands", plugin_commands(&["ship"]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(
        names_and_sources(&merged.commands),
        [
            ("help", "builtin"),
            ("ship", "plugin:alpha"),
            ("zed:ship", "plugin:zed"),
            ("zz", "plugin:zed"),
            ("claude:help", "skill:claude"),
            ("claude:ship", "skill:claude"),
            ("compact", "skill:claude"),
        ]
    );
    let shadows: Vec<(&str, Option<&str>)> = merged
        .commands
        .iter()
        .filter(|c| c.source != "client")
        .map(|c| (c.name.as_str(), c.shadowed_by.as_deref()))
        .collect();
    assert_eq!(
        shadows,
        [
            ("help", None),
            ("ship", None),
            ("zed:ship", Some("plugin:alpha")),
            ("zz", None),
            ("claude:help", Some("builtin")),
            ("claude:ship", Some("plugin:alpha")),
            ("compact", None),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_commands_come_first_and_keep_their_names() {
    let f = fixture(Builtins {
        commands: vec![cmd("help"), cmd("quit")],
        settings: Vec::new(),
    });
    let clear = f.plugin("clear");
    f.call(
        &clear,
        "set_plugin_commands",
        plugin_commands(&["clear", "tidy"]),
    )
    .await
    .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    let all: Vec<(&str, &str)> = merged
        .commands
        .iter()
        .map(|c| (c.name.as_str(), c.source.as_str()))
        .collect();
    // The builtin /quit has no prefix to be listed under; it still runs.
    assert_eq!(
        all,
        [
            ("clear", "client"),
            ("quit", "client"),
            ("resume", "client"),
            ("help", "builtin"),
            ("clear:clear", "plugin:clear"),
            ("tidy", "plugin:clear"),
        ]
    );
    for c in &merged.commands[..3] {
        assert!(!c.description.is_empty(), "{}", c.name);
    }
    assert_eq!(
        f.svc.command_source("/clear").await.unwrap().as_deref(),
        Some("client")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_list_or_provider_is_not_written_again() {
    let f = fixture(Builtins {
        commands: vec![cmd("help")],
        settings: Vec::new(),
    });
    f.svc.publish().await.unwrap();
    f.svc.publish().await.unwrap();
    let p = provider("codex", vec![model("gpt", true)], Vec::new());
    f.svc.offer_provider(p.clone()).await.unwrap();
    f.svc.offer_provider(p).await.unwrap();
    assert_eq!(f.count("catalog.commands_set").await, 1);
    assert_eq!(f.count("catalog.provider_set").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_report_is_tidied_before_it_is_written() {
    let f = fixture(Builtins::default());
    let mut opus = model("opus", true);
    opus.options[0].value = Some("high".into());
    opus.options.push(CatOption {
        id: "broken".into(),
        kind: OptionKind::Choice as i32,
        enabled: true,
        ..Default::default()
    });
    f.svc
        .offer_provider(provider(
            "claude",
            vec![
                model("", false),
                opus,
                model("opus", false),
                model("haiku", true),
            ],
            vec![cmd("/review"), cmd("review"), cmd("")],
        ))
        .await
        .unwrap();
    let p: c::ProviderSetEvent = f.last("catalog.provider_set").await;
    let ids: Vec<&str> = p.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        ["opus", "haiku"],
        "an empty or repeated id is left out"
    );
    assert!(p.models[0].default && !p.models[1].default, "one default");
    let options = &p.models[0].options;
    assert_eq!(options.len(), 1, "the malformed option is left out");
    assert_eq!(options[0].value, None);
    assert_eq!(options[0].source, "provider:claude");
    assert_eq!(names_and_sources(&p.commands), [("review", "skill:claude")]);
}

/// A model id an address segment does not take (Claude's `opus[1m]`) is
/// kept: its node's segment is the id encoded. Only an id too long once
/// encoded is left out.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_id_with_brackets_is_kept_and_an_overlong_one_is_left_out() {
    let f = fixture(Builtins::default());
    let long = "[".repeat(50);
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus[1m]", true), model(&long, false)],
            Vec::new(),
        ))
        .await
        .unwrap();
    let p: c::ProviderSetEvent = f.last("catalog.provider_set").await;
    let ids: Vec<&str> = p.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["opus[1m]"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_calls_from_a_caller_that_is_not_a_plugin_are_denied() {
    let f = fixture(Builtins::default());
    let thread = f.thread();
    let commands = f
        .call(&thread, "set_plugin_commands", plugin_commands(&["x"]))
        .await;
    let options = f
        .call(
            &thread,
            "set_plugin_options",
            c::SetPluginOptionsRequest {
                options: vec![effort()],
            },
        )
        .await;
    assert_eq!(commands.unwrap_err(), "h7/denied");
    assert_eq!(options.unwrap_err(), "h7/denied");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_plugin_list_is_refused() {
    let f = fixture(Builtins::default());
    let notes = f.plugin("notes");
    assert_eq!(
        f.call(&notes, "set_plugin_commands", plugin_commands(&["a", "/a"]))
            .await
            .unwrap_err(),
        "h7/catalog_bad_value",
        "a repeated command name"
    );
    let disabled = CatOption {
        enabled: false,
        ..effort()
    };
    let no_choices = CatOption {
        choices: Vec::new(),
        ..effort()
    };
    let bad_default = CatOption {
        default: Some("max".into()),
        ..effort()
    };
    for (what, options) in [
        ("disabled without a reason", vec![disabled]),
        ("a choice with no choices", vec![no_choices]),
        ("a default that is not a choice", vec![bad_default]),
        ("a repeated id", vec![effort(), effort()]),
    ] {
        let got = f
            .call(
                &notes,
                "set_plugin_options",
                c::SetPluginOptionsRequest { options },
            )
            .await;
        assert_eq!(got.unwrap_err(), "h7/catalog_bad_value", "{what}");
    }
    assert_eq!(f.count("catalog.plugin_options_set").await, 0);
}

fn select(
    provider: Option<&str>,
    model: Option<&str>,
    options: &[(&str, &str)],
) -> c::SelectRequest {
    c::SelectRequest {
        thread: "h7://you/laptop/thread/t1".into(),
        provider: provider.map(Into::into),
        model: model.map(Into::into),
        options: options
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        account: None,
        caller: None,
        keep_login: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn select_picks_and_keeps_what_it_is_not_given() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", false), model("haiku", true)],
            Vec::new(),
        ))
        .await
        .unwrap();
    let t = f.thread();
    let picked = |model: &str, effort: Option<&str>| c::SelectedEvent {
        thread: "h7://you/laptop/thread/t1".into(),
        provider: "claude".into(),
        model: model.into(),
        options: effort
            .map(|e| BTreeMap::from([("effort".to_owned(), e.to_owned())]))
            .unwrap_or_default(),
        account: None,
    };

    f.call(&t, "select", select(Some("claude"), None, &[]))
        .await
        .unwrap();
    assert_eq!(
        f.last::<c::SelectedEvent>("catalog.selected").await,
        picked("haiku", None),
        "a new provider starts on its default model"
    );
    f.call(&t, "select", select(None, None, &[("effort", "high")]))
        .await
        .unwrap();
    assert_eq!(
        f.last::<c::SelectedEvent>("catalog.selected").await,
        picked("haiku", Some("high"))
    );
    f.call(&t, "select", select(None, Some("opus"), &[]))
        .await
        .unwrap();
    assert_eq!(
        f.last::<c::SelectedEvent>("catalog.selected").await,
        picked("opus", Some("high")),
        "a pick the new model still takes is kept"
    );
    f.call(&t, "select", select(None, None, &[("effort", "")]))
        .await
        .unwrap();
    assert_eq!(
        f.last::<c::SelectedEvent>("catalog.selected").await,
        picked("opus", None),
        "an empty value clears the pick"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn select_refuses_what_the_catalog_does_not_offer() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_provider(provider("claude", vec![model("opus", true)], Vec::new()))
        .await
        .unwrap();
    f.svc
        .offer_provider(c::ProviderSetEvent {
            enabled: false,
            reason: Some("codex is not installed".into()),
            ..provider("codex", vec![model("gpt", true)], Vec::new())
        })
        .await
        .unwrap();
    let t = f.thread();
    for (what, req, code) in [
        (
            "an unknown provider",
            select(Some("nope"), None, &[]),
            "h7/catalog_bad_value",
        ),
        (
            "a disabled provider",
            select(Some("codex"), None, &[]),
            "h7/catalog_disabled",
        ),
        (
            "an unknown model",
            select(Some("claude"), Some("sonnet"), &[]),
            "h7/catalog_bad_value",
        ),
        (
            "an unknown option",
            select(Some("claude"), None, &[("speed", "fast")]),
            "h7/catalog_unknown_option",
        ),
        (
            "a value the option does not take",
            select(Some("claude"), None, &[("effort", "max")]),
            "h7/catalog_bad_value",
        ),
    ] {
        assert_eq!(f.call(&t, "select", req).await.unwrap_err(), code, "{what}");
    }
    assert_eq!(f.count("catalog.selected").await, 0);
}

/// The thread calls a pick made, as `method(arg)`.
fn thread_calls(f: &Fixture) -> Vec<String> {
    use h7_services_api::pb::thread as t;
    f.out
        .calls()
        .into_iter()
        .map(|(to, method, args)| {
            assert_eq!(to.to_string(), "h7://you/laptop/thread/t1");
            let arg = match method.as_str() {
                "set_route" => {
                    let r = t::SetRouteRequest::decode(args.as_slice()).unwrap();
                    let route = r.route.unwrap();
                    format!(
                        "{},{},{},{}",
                        route.backend,
                        route.model.unwrap_or_default(),
                        r.mode.unwrap_or_default(),
                        r.effort.unwrap_or_default()
                    )
                }
                "set_effort" => t::SetEffortRequest::decode(args.as_slice()).unwrap().effort,
                "set_mode" => t::SetModeRequest::decode(args.as_slice()).unwrap().mode,
                other => panic!("an unexpected call {other}"),
            };
            format!("{method}({arg})")
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_is_applied_through_the_threads_own_calls() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", false), model("haiku", true)],
            Vec::new(),
        ))
        .await
        .unwrap();
    let t = f.thread();
    // The thread answers each `set_route` that it runs that route and none
    // waits (routes spec 6.2), so mode and effort go as before routes.
    let steps: [(c::SelectRequest, &[&str]); 4] = [
        (
            select(Some("claude"), None, &[]),
            &["set_route(claude,haiku,,)"],
        ),
        (
            select(None, None, &[("effort", "high")]),
            &["set_route(claude,haiku,,high)", "set_effort(high)"],
        ),
        (
            select(None, None, &[("effort", "")]),
            &["set_route(claude,haiku,,)", "set_effort(default)"],
        ),
        // The same pick again changes nothing.
        (select(None, None, &[]), &[]),
    ];
    let mut seen = 0;
    for (req, want) in steps {
        f.call(&t, "select", req).await.unwrap();
        let calls = thread_calls(&f);
        assert_eq!(&calls[seen..], want);
        seen = calls.len();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_the_thread_refuses_is_not_recorded() {
    let mut f = fixture(Builtins::default());
    f.out = FakeOutbound::answering(|_, method, _| match method {
        "set_effort" => Err(h7_services_host::rt::ServiceError::new(
            "h7/bad_argument",
            "no such effort",
            "pick another",
        )),
        _ => Ok(Vec::new()),
    });
    f.svc
        .offer_provider(provider("claude", vec![model("opus", true)], Vec::new()))
        .await
        .unwrap();
    let t = f.thread();
    f.call(&t, "select", select(Some("claude"), None, &[]))
        .await
        .unwrap();
    let got = f
        .call(&t, "select", select(None, None, &[("effort", "high")]))
        .await;
    assert_eq!(got.unwrap_err(), "h7/bad_argument");
    assert_eq!(
        f.last::<c::SelectedEvent>("catalog.selected")
            .await
            .options
            .get("effort"),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_needs_the_right_to_change_the_thread() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_provider(provider("claude", vec![model("opus", true)], Vec::new()))
        .await
        .unwrap();
    let t = f.env.ctx_out(
        "thread/t1",
        f.env.limits(Level::I1, &["catalog:select"], false),
        f.out.clone(),
    );
    let got = f
        .call(&t, "select", select(Some("claude"), None, &[]))
        .await;
    assert_eq!(got.unwrap_err(), "h7/tool_not_granted");
    assert!(f.out.calls().is_empty());
    assert_eq!(f.count("catalog.selected").await, 0);
}

fn toggle(id: &str) -> CatOption {
    CatOption {
        id: id.into(),
        label: id.into(),
        kind: OptionKind::Toggle as i32,
        default: Some("false".into()),
        enabled: true,
        ..Default::default()
    }
}

fn number(id: &str) -> CatOption {
    CatOption {
        id: id.into(),
        label: id.into(),
        kind: OptionKind::Number as i32,
        enabled: true,
        ..Default::default()
    }
}

fn text(id: &str) -> CatOption {
    CatOption {
        id: id.into(),
        label: id.into(),
        kind: OptionKind::Text as i32,
        enabled: true,
        ..Default::default()
    }
}

fn value_of<'a>(settings: &'a [CatOption], id: &str) -> Option<&'a str> {
    settings
        .iter()
        .find(|o| o.id == id)
        .and_then(|o| o.value.as_deref())
}

#[tokio::test(flavor = "multi_thread")]
async fn set_keeps_a_builtin_value_in_the_log_and_a_plugin_value_in_its_file() {
    let f = fixture(Builtins {
        commands: Vec::new(),
        settings: vec![toggle("compact")],
    });
    let notes = f.plugin("notes");
    f.call(
        &notes,
        "set_plugin_options",
        c::SetPluginOptionsRequest {
            options: vec![CatOption {
                value: Some("ignored".into()),
                ..text("token")
            }],
        },
    )
    .await
    .unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(
        value_of(&s.settings, "notes/token"),
        None,
        "a plugin's own value is ignored"
    );
    assert_eq!(s.settings[1].source, "plugin:notes");

    let t = f.thread();
    let set = |id: &str, value: &str| c::SetRequest {
        id: id.into(),
        value: value.into(),
        ..Default::default()
    };
    f.call(&t, "set", set("compact", "true")).await.unwrap();
    f.call(&t, "set", set("notes/token", "abc")).await.unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "compact"), Some("true"));
    assert_eq!(value_of(&s.settings, "notes/token"), Some("abc"));
    let file = f.env.home().join("plugins/notes/settings.toml");
    let stored: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
    assert_eq!(stored.get("token").and_then(|v| v.as_str()), Some("abc"));

    assert_eq!(
        f.call(&t, "set", set("compact", "yes")).await.unwrap_err(),
        "h7/catalog_bad_value"
    );
    assert_eq!(
        f.call(&t, "set", set("nope", "1")).await.unwrap_err(),
        "h7/catalog_unknown_option"
    );
    // The plugin's own key is not a catalog id.
    assert_eq!(
        f.call(&t, "set", set("token", "1")).await.unwrap_err(),
        "h7/catalog_unknown_option"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_setting_is_stored_as_an_array_and_read_back_one_item_per_line() {
    let f = fixture(Builtins::default());
    let notes = f.plugin("notes");
    let days = CatOption {
        list: Some(true),
        ..number("days")
    };
    f.call(
        &notes,
        "set_plugin_options",
        c::SetPluginOptionsRequest {
            options: vec![days],
        },
    )
    .await
    .unwrap();
    let t = f.thread();
    let set = c::SetRequest {
        id: "notes/days".into(),
        value: "7\n30".into(),
        ..Default::default()
    };
    f.call(&t, "set", set).await.unwrap();
    let file = f.env.home().join("plugins/notes/settings.toml");
    let stored: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
    assert_eq!(
        stored.get("days"),
        Some(&toml::Value::Array(vec![7.into(), 30.into()]))
    );
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "notes/days"), Some("7\n30"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_setting_takes_no_value_from_the_settings_file_and_refuses_set() {
    let f = fixture(Builtins::default());
    let dir = f.env.home().join("plugins/notes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.toml"), "token = \"abc\"\n").unwrap();
    let token = CatOption {
        secret: Some(true),
        ..text("token")
    };
    f.svc
        .offer_plugins(offers(vec![("notes", offer(&[], vec![token]))]))
        .await
        .unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "notes/token"), None);
    let t = f.thread();
    let set = c::SetRequest {
        id: "notes/token".into(),
        value: "xyz".into(),
        ..Default::default()
    };
    assert_eq!(
        f.call(&t, "set", set).await.unwrap_err(),
        "h7/catalog_disabled"
    );
}

fn offer(commands: &[&str], options: Vec<CatOption>) -> PluginOffer {
    PluginOffer {
        commands: commands.iter().map(|n| cmd(n)).collect(),
        options,
        actions: Vec::new(),
        provides: Vec::new(),
    }
}

fn provides(of: &str) -> PluginOffer {
    PluginOffer {
        provides: vec![of.to_string()],
        ..PluginOffer::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_providers_of_an_interface_get_a_setting_that_picks_the_winner() {
    let f = fixture(Builtins::default());
    let seen = Arc::new(Seen::default());
    f.svc.attach_notices(seen.clone());
    let mut winners = f.svc.interfaces();
    f.svc
        .offer_plugins(offers(vec![
            ("zed", provides("search")),
            ("alpha", provides("search")),
            ("solo", provides("theme")),
        ]))
        .await
        .unwrap();
    // Without the setting, the first by name wins and the other is listed.
    assert_eq!(
        winners.borrow_and_update().clone(),
        BTreeMap::from([
            ("search".to_string(), "alpha".to_string()),
            ("theme".to_string(), "solo".to_string()),
        ])
    );
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    let pick = s
        .settings
        .iter()
        .find(|o| o.id == "interfaces/search")
        .expect("a setting for search");
    assert_eq!(pick.source, "builtin");
    assert_eq!(pick.default.as_deref(), Some("alpha"));
    let choices: Vec<&str> = pick.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(choices, ["alpha", "zed"]);
    // One provider needs no setting.
    assert!(s.settings.iter().all(|o| o.id != "interfaces/theme"));
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert_eq!(
        listed.conflicts,
        [c::Conflict {
            name: "interfaces/search".into(),
            kind: c::ConflictKind::Setting as i32,
            winner: "plugin:alpha".into(),
            losers: vec!["plugin:zed".into()],
        }]
    );
    // The notice says both provide it and the setting picks; neither
    // plugin offers that setting.
    assert_eq!(seen.codes(), ["h7/catalog_name_collision"]);
    assert_eq!(
        seen.raised.lock().unwrap()[0].detail,
        "plugin:alpha and plugin:zed both provide search: the setting interfaces/search picks plugin:alpha"
    );

    // The setting picks the other.
    let t = f.thread();
    let set = c::SetRequest {
        id: "interfaces/search".into(),
        value: "zed".into(),
        ..Default::default()
    };
    f.call(&t, "set", set).await.unwrap();
    assert_eq!(
        winners
            .borrow_and_update()
            .get("search")
            .map(String::as_str),
        Some("zed")
    );
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert_eq!(listed.conflicts[0].winner, "plugin:zed");
    assert_eq!(listed.conflicts[0].losers, ["plugin:alpha"]);
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "interfaces/search"), Some("zed"));

    // A value naming a plugin that no longer provides it falls back.
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", provides("search")),
            ("other", provides("search")),
        ]))
        .await
        .unwrap();
    assert_eq!(
        winners
            .borrow_and_update()
            .get("search")
            .map(String::as_str),
        Some("alpha")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picker_provider_is_offered_in_ui_picker_and_the_window_draws_by_default() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_plugins(offers(vec![
            ("fuzzy", provides("picker")),
            ("solo", provides("status")),
        ]))
        .await
        .unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    let pick = s
        .settings
        .iter()
        .find(|o| o.id == "ui/picker")
        .expect("ui/picker once a plugin provides picker");
    assert_eq!(pick.source, "builtin");
    assert_eq!(pick.default.as_deref(), Some("client"));
    assert_eq!(pick.value, None);
    let choices: Vec<&str> = pick.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(choices, ["client", "fuzzy"]);
    // Only picker has one.
    assert!(
        s.settings
            .iter()
            .filter(|o| o.id.starts_with("ui/"))
            .count()
            == 1
    );

    // The person picks the plugin; a value that is no choice is refused.
    let t = f.thread();
    let set = |value: &str| c::SetRequest {
        id: "ui/picker".into(),
        value: value.into(),
        ..Default::default()
    };
    f.call(&t, "set", set("fuzzy")).await.unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "ui/picker"), Some("fuzzy"));
    assert!(f.call(&t, "set", set("nobody")).await.is_err());

    // A second provider is one more choice of ui/picker: no
    // interfaces/picker setting, and no conflict, so one switch decides.
    f.svc
        .offer_plugins(offers(vec![
            ("fuzzy", provides("picker")),
            ("alpha", provides("picker")),
        ]))
        .await
        .unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    let offered: Vec<&str> = (s.settings.iter())
        .filter(|o| o.id.contains("picker"))
        .map(|o| o.id.as_str())
        .collect();
    assert_eq!(offered, ["ui/picker"]);
    let pick = s.settings.iter().find(|o| o.id == "ui/picker").unwrap();
    let choices: Vec<&str> = pick.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(choices, ["client", "alpha", "fuzzy"]);
    // No conflict at all, so the empty list is never written.
    assert_eq!(f.count("catalog.conflicts_set").await, 0);
}

fn offers(list: Vec<(&str, PluginOffer)>) -> BTreeMap<String, PluginOffer> {
    list.into_iter().map(|(n, o)| (n.to_string(), o)).collect()
}

fn ids_and_sources(settings: &[CatOption]) -> Vec<(&str, &str)> {
    settings
        .iter()
        .map(|o| (o.id.as_str(), o.source.as_str()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_offer_lists_commands_and_settings_under_the_plugin_source() {
    let f = fixture(Builtins::default());
    let dir = f.env.home().join("plugins/usage");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.toml"), "days = \"7\"\n").unwrap();
    f.svc
        .offer_plugins(offers(vec![(
            "usage",
            offer(&["/usage"], vec![text("days")]),
        )]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(
        names_and_sources(&merged.commands),
        [("usage", "plugin:usage")]
    );
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(
        ids_and_sources(&s.settings),
        [("usage/days", "plugin:usage")]
    );
    assert_eq!(value_of(&s.settings, "usage/days"), Some("7"));
}

#[tokio::test(flavor = "multi_thread")]
async fn plugins_with_one_setting_key_each_list_it_under_their_own_name() {
    let f = fixture(Builtins {
        commands: Vec::new(),
        settings: vec![text("model")],
    });
    let home = f.env.home();
    std::fs::create_dir_all(home.join("plugins/dispatch")).unwrap();
    std::fs::write(
        home.join("plugins/dispatch/settings.toml"),
        "model = \"opus\"\n",
    )
    .unwrap();
    f.svc
        .offer_plugins(offers(vec![
            ("autotitle", offer(&[], vec![text("model")])),
            ("dispatch", offer(&[], vec![text("model")])),
            ("worktrees", offer(&[], vec![text("model")])),
        ]))
        .await
        .unwrap();
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(
        ids_and_sources(&s.settings),
        [
            ("model", "builtin"),
            ("autotitle/model", "plugin:autotitle"),
            ("dispatch/model", "plugin:dispatch"),
            ("worktrees/model", "plugin:worktrees"),
        ]
    );
    assert_eq!(value_of(&s.settings, "dispatch/model"), Some("opus"));
    assert_eq!(value_of(&s.settings, "model"), None);

    let t = f.thread();
    let set = c::SetRequest {
        id: "dispatch/model".into(),
        value: "sonnet".into(),
        ..Default::default()
    };
    f.call(&t, "set", set).await.unwrap();
    let read = |plugin: &str| -> toml::Table {
        let file = home.join("plugins").join(plugin).join("settings.toml");
        std::fs::read_to_string(file)
            .map(|t| t.parse().unwrap())
            .unwrap_or_default()
    };
    // The file keeps the plugin's own key.
    assert_eq!(
        read("dispatch").get("model").and_then(|v| v.as_str()),
        Some("sonnet")
    );
    assert!(read("autotitle").is_empty());
    assert!(read("worktrees").is_empty());
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(value_of(&s.settings, "dispatch/model"), Some("sonnet"));
    assert_eq!(value_of(&s.settings, "autotitle/model"), None);
    assert_eq!(value_of(&s.settings, "model"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_host_offer_takes_out_plugins_it_does_not_name() {
    let f = fixture(Builtins::default());
    let gone = f.plugin("gone");
    f.call(&gone, "set_plugin_commands", plugin_commands(&["old"]))
        .await
        .unwrap();
    f.svc
        .offer_plugins(offers(vec![("kept", offer(&["new"], Vec::new()))]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(
        names_and_sources(&merged.commands),
        [("new", "plugin:kept")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_host_offer_rewrites_only_the_plugins_whose_offer_changed() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_plugins(offers(vec![
            ("own", offer(&["a"], Vec::new())),
            ("other", offer(&["b"], Vec::new())),
        ]))
        .await
        .unwrap();
    // `own` replaces its manifest commands with a call of its own.
    let own = f.plugin("own");
    f.call(&own, "set_plugin_commands", plugin_commands(&["live"]))
        .await
        .unwrap();
    f.svc
        .offer_plugins(offers(vec![("own", offer(&["a"], Vec::new()))]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(
        names_and_sources(&merged.commands),
        [("live", "plugin:own")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_host_offer_writes_nothing() {
    let f = fixture(Builtins::default());
    let o = || offers(vec![("usage", offer(&["usage"], vec![toggle("on")]))]);
    f.svc.offer_plugins(o()).await.unwrap();
    let before = f.log().await.len();
    f.svc.offer_plugins(o()).await.unwrap();
    assert_eq!(f.log().await.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_offered_entry_is_left_out_and_the_rest_is_kept() {
    let f = fixture(Builtins::default());
    let no_choices = CatOption {
        id: "pick".into(),
        label: "Pick".into(),
        kind: OptionKind::Choice as i32,
        enabled: true,
        ..Default::default()
    };
    f.svc
        .offer_plugins(offers(vec![
            (
                "good",
                offer(&["go", "go", " "], vec![no_choices, toggle("on")]),
            ),
            ("Not A Name", offer(&["bad"], Vec::new())),
        ]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(names_and_sources(&merged.commands), [("go", "plugin:good")]);
    let s: c::SettingsSetEvent = f.last("catalog.settings_set").await;
    assert_eq!(ids_and_sources(&s.settings), [("good/on", "plugin:good")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn command_source_names_who_offers_a_command() {
    let f = fixture(Builtins {
        commands: vec![cmd("help")],
        settings: Vec::new(),
    });
    f.svc
        .offer_plugins(offers(vec![(
            "usage",
            offer(&["usage", "help"], Vec::new()),
        )]))
        .await
        .unwrap();
    for (typed, source) in [
        ("usage", Some("plugin:usage")),
        ("/usage", Some("plugin:usage")),
        ("help", Some("builtin")),
        ("nobody", None),
    ] {
        assert_eq!(
            f.svc.command_source(typed).await.unwrap().as_deref(),
            source,
            "{typed}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_counts_for_the_provider_the_thread_selected() {
    let f = fixture(Builtins::default());
    for (id, skills) in [
        ("claude", ["review", "Deploy"]),
        ("codex", ["diff", "Lint"]),
    ] {
        f.svc
            .offer_provider(provider(
                id,
                vec![model("m", true)],
                skills.into_iter().map(cmd).collect(),
            ))
            .await
            .unwrap();
    }
    let t1 = Some("h7://you/laptop/thread/t1");
    // No selection yet: any enabled provider's skill counts.
    assert!(f.svc.is_skill(t1, "diff").await.unwrap());
    assert!(f.svc.is_skill(None, "/review").await.unwrap());
    let t = f.thread();
    f.call(&t, "select", select(Some("claude"), None, &[]))
        .await
        .unwrap();
    assert!(f.svc.is_skill(t1, "/review").await.unwrap());
    assert!(!f.svc.is_skill(t1, "diff").await.unwrap(), "codex's skill");
    assert!(!f.svc.is_skill(t1, "nobody").await.unwrap());
    // The typed name comes lowercased; a mixed-case skill still matches.
    assert!(f.svc.is_skill(t1, "/deploy").await.unwrap());
    assert!(!f.svc.is_skill(t1, "lint").await.unwrap(), "codex's skill");
}

fn action(id: &str, keys: &[&str]) -> c::Action {
    c::Action {
        id: id.into(),
        label: format!("does {id}"),
        keys: keys.iter().map(|k| (*k).to_owned()).collect(),
        mode: c::ActionMode::Global as i32,
        ..Default::default()
    }
}

fn plugin_actions(ids: &[&str]) -> c::SetPluginActionsRequest {
    c::SetPluginActionsRequest {
        actions: ids.iter().map(|id| action(id, &[])).collect(),
    }
}

/// The plugin actions of the last merged list, with their sources.
async fn plugin_rows(f: &Fixture) -> Vec<(String, String)> {
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    merged
        .actions
        .iter()
        .filter(|a| a.source != "builtin")
        .map(|a| (a.id.clone(), a.source.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_threads_and_plan_actions_are_listed_with_their_default_keys() {
    let f = fixture(Builtins::default());
    f.svc.publish().await.unwrap();
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    let row = |id: &str| {
        merged
            .actions
            .iter()
            .find(|a| a.id == id)
            .unwrap_or_else(|| panic!("no {id} in {:?}", merged.actions))
            .clone()
    };
    for (id, key) in [("actions.threads", "ctrl+b"), ("actions.plan", "ctrl+t")] {
        let a = row(id);
        assert_eq!(a.keys, [key], "{id}");
        assert_eq!(a.source, "builtin", "{id}");
        assert_eq!(a.mode, c::ActionMode::Global as i32, "{id}");
        assert!(!a.label.is_empty(), "{id}");
    }
    // Every action of the schema's registry is listed, as a builtin.
    assert_eq!(
        merged.actions,
        h7_svc_catalog::builtin_actions(),
        "only the builtins with no plugin"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_writes_the_whole_actions_list_again() {
    let f = fixture(Builtins::default());
    f.svc.publish().await.unwrap();
    let notes = f.plugin("notes");
    let todo = f.plugin("todo");
    f.call(
        &notes,
        "set_plugin_actions",
        plugin_actions(&["notes.open"]),
    )
    .await
    .unwrap();
    f.call(&todo, "set_plugin_actions", plugin_actions(&["todo.add"]))
        .await
        .unwrap();
    f.call(
        &notes,
        "set_plugin_actions",
        plugin_actions(&["notes.find"]),
    )
    .await
    .unwrap();
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    let builtins = h7_svc_catalog::builtin_actions();
    assert_eq!(merged.actions[..builtins.len()], builtins[..]);
    assert_eq!(
        plugin_rows(&f).await,
        [
            ("notes.find".to_owned(), "plugin:notes".to_owned()),
            ("todo.add".to_owned(), "plugin:todo".to_owned()),
        ]
    );
    // An empty list takes the plugin's actions out.
    f.call(&notes, "set_plugin_actions", plugin_actions(&[]))
        .await
        .unwrap();
    assert_eq!(
        plugin_rows(&f).await,
        [("todo.add".to_owned(), "plugin:todo".to_owned())]
    );
    // Four changes after the first publish, each a whole list.
    assert_eq!(f.count("catalog.actions_set").await, 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_action_outside_its_own_name_is_refused() {
    let f = fixture(Builtins::default());
    let notes = f.plugin("notes");
    for (what, ids) in [
        ("another plugin's", vec!["todo.add"]),
        ("a builtin's", vec!["actions.threads"]),
        ("a longer name", vec!["notesx.open"]),
        ("no name after the dot", vec!["notes."]),
        ("no dot", vec!["notes"]),
        ("a repeated id", vec!["notes.open", "notes.open"]),
    ] {
        let got = f
            .call(&notes, "set_plugin_actions", plugin_actions(&ids))
            .await;
        assert_eq!(got.unwrap_err(), "h7/catalog_bad_value", "{what}");
    }
    let bad_mode = c::SetPluginActionsRequest {
        actions: vec![c::Action {
            mode: 99,
            ..action("notes.open", &[])
        }],
    };
    assert_eq!(
        f.call(&notes, "set_plugin_actions", bad_mode)
            .await
            .unwrap_err(),
        "h7/catalog_bad_value",
        "an unknown mode"
    );
    assert_eq!(f.count("catalog.plugin_actions_set").await, 0);
    let thread = f.thread();
    assert_eq!(
        f.call(&thread, "set_plugin_actions", plugin_actions(&["t.x"]))
            .await
            .unwrap_err(),
        "h7/denied",
        "a caller that is not a plugin"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_offer_lists_a_plugins_keys_before_it_starts() {
    // The host offers every plugin it can start, lazy ones too, from the
    // manifest: nothing here runs the plugin.
    let f = fixture(Builtins::default());
    let keys = PluginOffer {
        actions: vec![
            c::Action {
                mode: c::ActionMode::Unspecified as i32,
                label: String::new(),
                ..action("lazy.jump", &["ctrl+g"])
            },
            action("other.steal", &["ctrl+x"]),
        ],
        ..PluginOffer::default()
    };
    f.svc
        .offer_plugins(offers(vec![("lazy", keys)]))
        .await
        .unwrap();
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    let jump = merged
        .actions
        .iter()
        .find(|a| a.id == "lazy.jump")
        .expect("lazy.jump is listed");
    assert_eq!(jump.source, "plugin:lazy");
    assert_eq!(jump.keys, ["ctrl+g"]);
    assert_eq!(jump.mode, c::ActionMode::Global as i32, "unset is global");
    assert_eq!(jump.label, "jump", "an empty label is the name");
    assert_eq!(
        plugin_rows(&f).await,
        [("lazy.jump".to_owned(), "plugin:lazy".to_owned())],
        "an action outside the plugin's name is left out"
    );
}

/// Contract spec 6.5: one name offered by several sources goes to the first
/// of client, builtin, plugin and skill; each loser stays listed under its
/// prefix, never the raw source.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_goes_by_precedence_and_each_loser_keeps_a_prefixed_name() {
    let f = fixture(Builtins {
        commands: vec![cmd("help"), cmd("version")],
        settings: Vec::new(),
    });
    f.svc
        .offer_plugins(offers(vec![
            ("usage", offer(&["usage", "help", "clear"], Vec::new())),
            ("zed", offer(&["usage", "only"], Vec::new())),
        ]))
        .await
        .unwrap();
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", true)],
            vec![cmd("usage"), cmd("version"), cmd("review"), cmd("resume")],
        ))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    let rows: Vec<(&str, &str, Option<&str>)> = merged
        .commands
        .iter()
        .map(|c| (c.name.as_str(), c.source.as_str(), c.shadowed_by.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("clear", "client", None),
            ("quit", "client", None),
            ("resume", "client", None),
            ("help", "builtin", None),
            ("version", "builtin", None),
            ("usage", "plugin:usage", None),
            ("usage:help", "plugin:usage", Some("builtin")),
            ("usage:clear", "plugin:usage", Some("client")),
            ("zed:usage", "plugin:zed", Some("plugin:usage")),
            ("only", "plugin:zed", None),
            ("claude:usage", "skill:claude", Some("plugin:usage")),
            ("claude:version", "skill:claude", Some("builtin")),
            ("review", "skill:claude", None),
            ("claude:resume", "skill:claude", Some("client")),
        ]
    );
    // A plugin command a builtin shadows is hidden from the / menu (H7
    // built it in); one another source shadows, and a skill, stay shown.
    let hidden: Vec<&str> = merged
        .commands
        .iter()
        .filter(|c| c.hidden == Some(true))
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(hidden, ["usage:help"]);
}

/// The losers stay reachable: `/claude:review`, not `/skill:claude:review`,
/// and `/usage:usage`, each known to its owner by its own name.
#[tokio::test(flavor = "multi_thread")]
async fn a_shadowed_skill_and_plugin_command_are_reached_by_their_prefix() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["usage", "review"], Vec::new())),
            ("usage", offer(&["usage"], Vec::new())),
        ]))
        .await
        .unwrap();
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", true)],
            vec![cmd("Review")],
        ))
        .await
        .unwrap();
    assert_eq!(
        f.svc
            .command_source("/usage:usage")
            .await
            .unwrap()
            .as_deref(),
        Some("plugin:usage")
    );
    assert_eq!(f.svc.own_name("/usage:usage").await.unwrap(), "usage");
    assert_eq!(f.svc.own_name("usage").await.unwrap(), "usage");
    let t1 = Some("h7://you/laptop/thread/t1");
    assert!(f.svc.is_skill(t1, "/claude:review").await.unwrap());
    assert!(!f.svc.is_skill(t1, "/skill:claude:review").await.unwrap());
    assert_eq!(
        f.svc.command_source("review").await.unwrap().as_deref(),
        Some("plugin:alpha")
    );
    // The agent gets the name as it listed it.
    assert_eq!(f.svc.own_name("/claude:review").await.unwrap(), "Review");
    assert_eq!(f.svc.own_name("nobody").await.unwrap(), "nobody");
}

/// Skills are listed per provider: two providers' skills never shadow each
/// other, and only the thread's provider's count for it.
#[tokio::test(flavor = "multi_thread")]
async fn skills_are_listed_per_provider_and_filtered_by_the_threads_provider() {
    let f = fixture(Builtins::default());
    for (id, skills) in [
        ("claude", ["review", "deploy"]),
        ("codex", ["review", "lint"]),
    ] {
        f.svc
            .offer_provider(provider(
                id,
                vec![model("m", true)],
                skills.into_iter().map(cmd).collect(),
            ))
            .await
            .unwrap();
    }
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    assert_eq!(
        names_and_sources(&merged.commands),
        [
            ("review", "skill:claude"),
            ("deploy", "skill:claude"),
            ("review", "skill:codex"),
            ("lint", "skill:codex"),
        ]
    );
    assert!(merged.commands.iter().all(|c| c.shadowed_by.is_none()));
    let t1 = Some("h7://you/laptop/thread/t1");
    let t = f.thread();
    f.call(&t, "select", select(Some("codex"), None, &[]))
        .await
        .unwrap();
    assert!(f.svc.is_skill(t1, "review").await.unwrap());
    assert!(f.svc.is_skill(t1, "lint").await.unwrap());
    assert!(
        !f.svc.is_skill(t1, "deploy").await.unwrap(),
        "claude's skill"
    );
}

/// A skill needs a thread, and takes words when its provider gave an args
/// hint. A plugin's usage and needs_thread are kept; shadowed_by is the
/// merge's alone.
#[tokio::test(flavor = "multi_thread")]
async fn command_facts_are_filled_and_shadowed_by_is_the_merges() {
    let f = fixture(Builtins::default());
    let mut hinted = cmd("review");
    hinted.args_hint = "<file>".into();
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("m", true)],
            vec![hinted, cmd("compact")],
        ))
        .await
        .unwrap();
    let mut wt = cmd("wt");
    wt.usage = Some("/wt new <name>".into());
    wt.needs_thread = Some(true);
    wt.takes_args = Some(true);
    wt.shadowed_by = Some("forged".into());
    f.svc
        .offer_plugins(offers(vec![(
            "wt",
            PluginOffer {
                commands: vec![wt],
                ..PluginOffer::default()
            },
        )]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    let find = |name: &str| merged.commands.iter().find(|c| c.name == name).unwrap();
    let review = find("review");
    assert_eq!(
        (review.needs_thread, review.takes_args),
        (Some(true), Some(true))
    );
    let compact = find("compact");
    assert_eq!(
        (compact.needs_thread, compact.takes_args),
        (Some(true), Some(false))
    );
    let wt = find("wt");
    assert_eq!(wt.usage.as_deref(), Some("/wt new <name>"));
    assert_eq!((wt.needs_thread, wt.takes_args), (Some(true), Some(true)));
    assert_eq!(wt.shadowed_by, None, "only the merge sets it");
}

/// The provider facts clients used to hard-code are kept as the backend
/// gave them, and written on the provider's node (derive tests).
#[tokio::test(flavor = "multi_thread")]
async fn takes_over_and_default_are_kept_on_the_provider() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_provider(c::ProviderSetEvent {
            takes_over: Some(true),
            default: Some(true),
            ..provider("claude", vec![model("opus", true)], Vec::new())
        })
        .await
        .unwrap();
    let p: c::ProviderSetEvent = f.last("catalog.provider_set").await;
    assert_eq!((p.takes_over, p.default), (Some(true), Some(true)));
}

/// The notices the catalog raised and the addresses it took them back for.
#[derive(Default)]
struct Seen {
    raised: std::sync::Mutex<Vec<h7_kernel::notice::Notice>>,
    recovered: std::sync::Mutex<Vec<h7_kernel::Address>>,
}

impl h7_kernel::notice::NoticeSink for Seen {
    fn notice(&self, n: h7_kernel::notice::Notice) {
        self.raised.lock().unwrap().push(n);
    }

    fn recovered(&self, addr: &h7_kernel::Address) {
        self.recovered.lock().unwrap().push(addr.clone());
    }
}

impl Seen {
    fn codes(&self) -> Vec<&'static str> {
        self.raised.lock().unwrap().iter().map(|n| n.code).collect()
    }
}

fn conflict(kind: c::ConflictKind, name: &str, winner: &str, losers: &[&str]) -> c::Conflict {
    c::Conflict {
        name: name.into(),
        kind: kind as i32,
        winner: winner.into(),
        losers: losers.iter().map(|l| (*l).to_owned()).collect(),
    }
}

/// Two plugins with one command name: plugins have no order between them,
/// so it is a conflict, listed once and raised once (contract spec 8.8). A
/// plugin's command that a builtin or client command takes is settled by
/// precedence and is not one.
#[tokio::test(flavor = "multi_thread")]
async fn two_plugins_with_one_command_name_give_one_conflict_and_one_notice() {
    let f = fixture(Builtins {
        commands: vec![cmd("help")],
        settings: Vec::new(),
    });
    let seen = Arc::new(Seen::default());
    f.svc.attach_notices(seen.clone());
    let mut watched = f.svc.conflicts();
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy", "help", "clear"], Vec::new())),
            ("zed", offer(&["Deploy"], Vec::new())),
        ]))
        .await
        .unwrap();
    let row = conflict(
        c::ConflictKind::Command,
        "deploy",
        "plugin:alpha",
        &["plugin:zed"],
    );
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert_eq!(listed.conflicts, std::slice::from_ref(&row));
    assert_eq!(*watched.borrow_and_update(), std::slice::from_ref(&row));
    assert_eq!(seen.codes(), ["h7/catalog_name_collision"]);
    let detail = seen.raised.lock().unwrap()[0].detail.clone();
    assert!(
        detail.contains("/deploy") && detail.contains("plugin:zed"),
        "{detail}"
    );

    // Another change with the same conflict: no new row, no new notice.
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy", "help", "clear"], Vec::new())),
            ("zed", offer(&["Deploy", "more"], Vec::new())),
        ]))
        .await
        .unwrap();
    assert_eq!(f.count("catalog.conflicts_set").await, 1);
    assert_eq!(seen.codes().len(), 1, "raised once");

    // The conflict goes: the list is written empty and the notice taken back.
    f.svc
        .offer_plugins(offers(vec![(
            "alpha",
            offer(&["deploy", "help", "clear"], Vec::new()),
        )]))
        .await
        .unwrap();
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert!(listed.conflicts.is_empty());
    assert_eq!(seen.recovered.lock().unwrap().len(), 1);
    assert!(watched.borrow_and_update().is_empty());
}

/// Aliases (plugin API v3 10.1): a name always beats an alias, and the
/// first plugin by name keeps an alias two offer. A lost alias is dropped
/// from its command and listed in conflicts; one that is kept runs its
/// command, by the name its plugin knows.
#[tokio::test(flavor = "multi_thread")]
async fn an_alias_collision_is_listed_and_the_alias_dropped() {
    let f = fixture(Builtins {
        commands: vec![cmd("help")],
        settings: Vec::new(),
    });
    let aliased = |name: &str, aliases: &[&str]| c::Command {
        aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        ..cmd(name)
    };
    f.svc
        .offer_plugins(offers(vec![
            (
                "alpha",
                PluginOffer {
                    commands: vec![aliased("deploy", &["dp", "help", "rv"])],
                    ..PluginOffer::default()
                },
            ),
            (
                "zed",
                PluginOffer {
                    commands: vec![aliased("review", &["RV", "deploy", "zr"])],
                    ..PluginOffer::default()
                },
            ),
        ]))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    let find = |name: &str| merged.commands.iter().find(|c| c.name == name).unwrap();
    assert_eq!(find("deploy").aliases, ["dp", "rv"]);
    assert_eq!(find("review").aliases, ["zr"]);
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert_eq!(
        listed.conflicts,
        [
            conflict(
                c::ConflictKind::Command,
                "help",
                "builtin",
                &["plugin:alpha"]
            ),
            conflict(
                c::ConflictKind::Command,
                "rv",
                "plugin:alpha",
                &["plugin:zed"]
            ),
            conflict(
                c::ConflictKind::Command,
                "deploy",
                "plugin:alpha",
                &["plugin:zed"]
            ),
        ]
    );
    for (typed, source, own) in [
        ("/dp", Some("plugin:alpha"), "deploy"),
        ("zr", Some("plugin:zed"), "review"),
        ("help", Some("builtin"), "help"),
    ] {
        assert_eq!(
            f.svc.command_source(typed).await.unwrap().as_deref(),
            source,
            "{typed}"
        );
        assert_eq!(f.svc.own_name(typed).await.unwrap(), own, "{typed}");
    }
}

/// A skill never holds an alias (contract spec 6.5, plugin API v3 10.1): a
/// skill named like a plugin's alias loses its name to it, is listed as
/// `<provider>:<name>` and is not a conflict. The alias runs the plugin's
/// command in every thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_skill_named_like_a_plugin_alias_is_shadowed() {
    let f = fixture(Builtins::default());
    f.svc
        .offer_plugins(offers(vec![(
            "alpha",
            PluginOffer {
                commands: vec![c::Command {
                    aliases: vec!["rv".to_owned()],
                    ..cmd("review")
                }],
                ..PluginOffer::default()
            },
        )]))
        .await
        .unwrap();
    f.svc
        .offer_provider(provider(
            "claude",
            vec![model("opus", true)],
            vec![cmd("rv")],
        ))
        .await
        .unwrap();
    let merged: c::CommandsSetEvent = f.last("catalog.commands_set").await;
    let rows: Vec<(&str, &str, Option<&str>)> = merged
        .commands
        .iter()
        .filter(|c| c.source != "client")
        .map(|c| (c.name.as_str(), c.source.as_str(), c.shadowed_by.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("review", "plugin:alpha", None),
            ("claude:rv", "skill:claude", Some("plugin:alpha")),
        ]
    );
    let review = merged.commands.iter().find(|c| c.name == "review").unwrap();
    assert_eq!(review.aliases, ["rv"]);
    // A shadowed skill is no conflict: no list is ever written.
    assert_eq!(f.count("catalog.conflicts_set").await, 0);
    assert_eq!(
        f.svc.command_source("/rv").await.unwrap().as_deref(),
        Some("plugin:alpha")
    );
    assert_eq!(f.svc.own_name("/rv").await.unwrap(), "review");
    assert_eq!(f.svc.own_name("/claude:rv").await.unwrap(), "rv");
}

/// A name is raised once while any conflict is left: one that goes and
/// comes back, or gains a loser, is not raised again (contract spec 8.8).
#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_raised_once_while_conflicts_are_left() {
    let f = fixture(Builtins::default());
    let seen = Arc::new(Seen::default());
    f.svc.attach_notices(seen.clone());
    let both = || ("zed", offer(&["deploy", "ship"], Vec::new()));
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy", "ship"], Vec::new())),
            both(),
        ]))
        .await
        .unwrap();
    assert_eq!(seen.codes().len(), 2, "deploy and ship");

    // deploy is fixed while ship is left, then comes back.
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["ship"], Vec::new())),
            both(),
        ]))
        .await
        .unwrap();
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy", "ship"], Vec::new())),
            both(),
        ]))
        .await
        .unwrap();
    assert_eq!(seen.codes().len(), 2, "deploy came back: still open");

    // A third plugin joins deploy: the row changes, the name does not.
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy", "ship"], Vec::new())),
            ("beta", offer(&["deploy"], Vec::new())),
            both(),
        ]))
        .await
        .unwrap();
    assert_eq!(seen.codes().len(), 2, "a new loser: still open");
    assert!(seen.recovered.lock().unwrap().is_empty());
}

/// A default key two actions want where both act: the first in the list
/// keeps it. Keys in places that never overlap are no conflict.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_two_actions_want_where_both_act_is_a_conflict() {
    let f = fixture(Builtins::default());
    let mut composer = action("notes.save", &["ctrl+s"]);
    composer.mode = c::ActionMode::Composer as i32;
    let mut transcript = action("todo.save", &["ctrl+s"]);
    transcript.mode = c::ActionMode::Transcript as i32;
    f.svc
        .offer_plugins(offers(vec![
            (
                "notes",
                PluginOffer {
                    actions: vec![action("notes.open", &["ctrl+b"]), composer],
                    ..PluginOffer::default()
                },
            ),
            (
                "todo",
                PluginOffer {
                    actions: vec![action("todo.open", &["ctrl+b"]), transcript],
                    ..PluginOffer::default()
                },
            ),
        ]))
        .await
        .unwrap();
    let listed: c::ConflictsSetEvent = f.last("catalog.conflicts_set").await;
    assert_eq!(
        listed.conflicts,
        [conflict(
            c::ConflictKind::Key,
            "ctrl+b",
            "actions.threads",
            &["notes.open", "todo.open"],
        )]
    );
}

/// With no conflict, nothing is written and nothing is raised.
#[tokio::test(flavor = "multi_thread")]
async fn no_conflict_writes_nothing_and_raises_nothing() {
    let f = fixture(Builtins::default());
    let seen = Arc::new(Seen::default());
    f.svc.attach_notices(seen.clone());
    f.svc
        .offer_plugins(offers(vec![
            ("alpha", offer(&["deploy"], Vec::new())),
            ("zed", offer(&["ship"], Vec::new())),
        ]))
        .await
        .unwrap();
    assert_eq!(f.count("catalog.conflicts_set").await, 0);
    assert!(seen.codes().is_empty());
    assert!(seen.recovered.lock().unwrap().is_empty());
}

/// A conflict the last run listed was raised then: a restart does not
/// raise it again, but a new one is raised.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_raise_the_last_runs_conflicts_again() {
    let f = fixture(Builtins::default());
    let two = |extra: &[&str]| {
        let mut zed = vec!["deploy"];
        zed.extend_from_slice(extra);
        offers(vec![
            ("alpha", offer(&["deploy", "ship"], Vec::new())),
            ("zed", offer(&zed, Vec::new())),
        ])
    };
    f.svc.offer_plugins(two(&[])).await.unwrap();
    let again = Catalog::new(
        &f.env.node,
        Arc::clone(&f.store),
        Builtins::default(),
        Arc::new(TomlSettings::new(f.env.home())),
        None,
    )
    .unwrap();
    again.publish().await.unwrap();
    let seen = Arc::new(Seen::default());
    again.attach_notices(seen.clone());
    again.offer_plugins(two(&[])).await.unwrap();
    assert!(seen.codes().is_empty(), "raised by the last run");
    again.offer_plugins(two(&["ship"])).await.unwrap();
    assert_eq!(seen.codes(), ["h7/catalog_name_collision"], "the new one");
}

/// A fixture whose catalog lays `keys` over the actions' defaults.
fn keyed(keys: KeyBindings) -> Fixture {
    let Fixture {
        env,
        store,
        svc,
        out,
    } = fixture(Builtins::default());
    Fixture {
        env,
        store,
        svc: svc.with_keys(keys),
        out,
    }
}

fn user(binds: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    binds
        .iter()
        .map(|(id, chords)| {
            let chords = chords.iter().map(|c| (*c).to_owned()).collect();
            ((*id).to_owned(), chords)
        })
        .collect()
}

/// Plugin API v3 spec 10.2: config.toml [keys] rebinds or unbinds an
/// action, and a folder's .h7/config.toml may only unbind. Which-key reads
/// who set the keys from keys_from.
#[tokio::test(flavor = "multi_thread")]
async fn the_persons_keys_replace_the_defaults_and_say_who_set_them() {
    let f = keyed(KeyBindings {
        user: user(&[
            ("actions.threads", &["<leader>t"]),
            ("notes.open", &["ctrl+g", "<leader>n"]),
            ("actions.plan", &[]),
            ("todo.open", &["f2"]),
        ]),
        folder: vec!["todo.open".to_owned()],
    });
    f.svc
        .offer_plugins(offers(vec![
            (
                "notes",
                PluginOffer {
                    actions: vec![action("notes.open", &["ctrl+b"])],
                    ..PluginOffer::default()
                },
            ),
            (
                "todo",
                PluginOffer {
                    actions: vec![action("todo.open", &["ctrl+e"])],
                    ..PluginOffer::default()
                },
            ),
        ]))
        .await
        .unwrap();
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    let row = |id: &str| {
        let a = merged
            .actions
            .iter()
            .find(|a| a.id == id)
            .unwrap_or_else(|| panic!("{id} is listed"));
        (a.keys.clone(), a.keys_from.clone(), a.source.clone())
    };
    let user = Some("user".to_owned());
    assert_eq!(
        row("actions.threads"),
        (
            vec!["<leader>t".to_owned()],
            user.clone(),
            "builtin".to_owned()
        )
    );
    assert_eq!(
        row("notes.open"),
        (
            vec!["ctrl+g".to_owned(), "<leader>n".to_owned()],
            user.clone(),
            "plugin:notes".to_owned()
        )
    );
    assert_eq!(
        row("actions.plan"),
        (Vec::new(), user, "builtin".to_owned()),
        "[] unbinds"
    );
    assert_eq!(
        row("todo.open"),
        (
            Vec::new(),
            Some("folder".to_owned()),
            "plugin:todo".to_owned()
        ),
        "a folder's unbind wins"
    );
    let defaults = merged
        .actions
        .iter()
        .find(|a| a.id == "actions.recent_chats")
        .unwrap();
    assert_eq!(defaults.keys_from, None, "an action nobody rebound");
    // ctrl+b went back to nobody: no key conflict is left.
    assert_eq!(f.count("catalog.conflicts_set").await, 0);
}

/// A chord that starts with a key H7 keeps is left out (h7/config_key_reserved);
/// the action keeps its other chords. In its own surface a plugin's action
/// may take the input keys.
#[tokio::test(flavor = "multi_thread")]
async fn a_persons_chord_on_a_reserved_key_is_refused() {
    let f = keyed(KeyBindings {
        user: user(&[
            ("notes.open", &["ctrl+c", "ctrl+g", "enter x", "j"]),
            ("notes.pane", &["enter", "ctrl+w"]),
        ]),
        folder: Vec::new(),
    });
    let seen = Arc::new(Seen::default());
    f.svc.attach_notices(seen.clone());
    let mut pane = action("notes.pane", &[]);
    pane.mode = c::ActionMode::Surface as i32;
    let notes = PluginOffer {
        actions: vec![action("notes.open", &[]), pane],
        ..PluginOffer::default()
    };
    f.svc
        .offer_plugins(offers(vec![("notes", notes.clone())]))
        .await
        .unwrap();
    let merged: c::ActionsSetEvent = f.last("catalog.actions_set").await;
    let keys = |id: &str| {
        merged
            .actions
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.keys.clone())
            .unwrap_or_default()
    };
    assert_eq!(keys("notes.open"), ["ctrl+g"]);
    assert_eq!(keys("notes.pane"), ["enter"]);
    // Each refused chord is shown to the person once.
    assert_eq!(seen.codes(), ["h7/config_key_reserved"; 4]);
    let details: Vec<String> = seen
        .raised
        .lock()
        .unwrap()
        .iter()
        .map(|n| n.detail.clone())
        .collect();
    assert!(
        details
            .iter()
            .any(|d| d.contains("notes.pane") && d.contains("ctrl+w")),
        "{details:?}"
    );

    // Another merge with the same keys: no new notice.
    let mut more = notes;
    more.commands = vec![cmd("jot")];
    f.svc
        .offer_plugins(offers(vec![("notes", more)]))
        .await
        .unwrap();
    assert_eq!(seen.codes().len(), 4, "raised once");
}
