#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The provider probes (client parity design, section 2): a backend starts
//! with no prompt, what it offers goes to the catalog, and it is stopped.
//! Fake engines only: no test starts a backend CLI.

use crate::support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use h7_backend_contract::{
    BackendEvent, CommandSource, EventBody, OptionChoice, ProviderCommand, ProviderModel,
    effort_option,
};
use h7_backend_runtime::SessionEvent;
use h7_server::offers::{Probed, offer, probe};
use h7_services_api::pb::catalog as c;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::TestEnv;
use h7_svc_catalog::{Builtins, Catalog, TomlSettings};
use prost::Message;
use support::engines::{Script, fake_engine_factory};

fn opus() -> ProviderModel {
    let level = |v: &str| OptionChoice {
        value: v.into(),
        label: v.into(),
        help: String::new(),
        risk: None,
    };
    ProviderModel {
        id: "opus".into(),
        label: "Opus".into(),
        is_default: true,
        options: vec![effort_option(vec![level("low"), level("high")], None).unwrap()],
        ..Default::default()
    }
}

fn review() -> ProviderCommand {
    ProviderCommand {
        name: "review".into(),
        description: "Review".into(),
        args_hint: None,
        source: CommandSource::Skill,
    }
}

fn says(body: EventBody) -> SessionEvent {
    SessionEvent::Backend(BackendEvent::main(body))
}

fn models() -> SessionEvent {
    says(EventBody::ModelsOffered {
        models: vec![opus()],
    })
}

fn commands() -> SessionEvent {
    says(EventBody::CommandsOffered {
        commands: vec![review()],
    })
}

#[tokio::test(start_paused = true)]
async fn a_probe_reads_the_models_and_commands_then_stops_the_backend() {
    let f = fake_engine_factory("claude", Script::Says(vec![models(), commands()], true));
    let got = probe(f.as_ref(), Path::new(".")).await;
    assert_eq!(
        got,
        Probed::Offered {
            models: vec![opus()],
            commands: vec![review()]
        }
    );
    assert!(
        f.stopped.load(Ordering::SeqCst),
        "the probe stops the backend"
    );
}

/// Some providers never list commands: the probe waits a short while for
/// them after the models, then offers the models alone.
#[tokio::test(start_paused = true)]
async fn a_probe_offers_the_models_when_no_commands_come() {
    let f = fake_engine_factory("codex", Script::Says(vec![models()], true));
    let got = probe(f.as_ref(), Path::new(".")).await;
    assert_eq!(
        got,
        Probed::Offered {
            models: vec![opus()],
            commands: Vec::new()
        }
    );
    assert!(f.stopped.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn a_backend_that_cannot_start_or_ends_first_is_down_with_why() {
    let missing = fake_engine_factory("acp", Script::Fails("acp is not installed".into()));
    assert_eq!(
        probe(missing.as_ref(), Path::new(".")).await,
        Probed::Down("acp is not installed".into())
    );
    let exits = SessionEvent::Exited {
        code: Some(1),
        expected: false,
        stderr_tail: "not logged in".into(),
    };
    let ended = fake_engine_factory("claude", Script::Says(vec![exits], false));
    let Probed::Down(why) = probe(ended.as_ref(), Path::new(".")).await else {
        panic!("an early exit is down")
    };
    assert!(
        why.contains("code 1") && why.contains("not logged in"),
        "{why}"
    );
}

/// What the probe learned is the catalog's provider entry: enabled with its
/// models and commands, or disabled with the reason and nothing to pick.
#[tokio::test(flavor = "multi_thread")]
async fn offers_become_the_catalogs_provider_entries() {
    let env = TestEnv::new();
    let store = env.store();
    let catalog = Catalog::new(
        &env.node,
        store.clone(),
        Builtins::default(),
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    let up = fake_engine_factory("claude", Script::Says(vec![models(), commands()], true));
    let down = fake_engine_factory("acp", Script::Fails("no agent is set up".into()));
    offer(&catalog, up.as_ref(), 0, Path::new(".")).await;
    offer(&catalog, down.as_ref(), 2, Path::new(".")).await;

    let sets: Vec<c::ProviderSetEvent> = read_all(&store, catalog.log(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry.kind == "catalog.provider_set")
        .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    let [claude, acp] = sets.as_slice() else {
        panic!("two providers: {sets:?}")
    };
    assert_eq!((claude.id.as_str(), claude.order), ("claude", 0));
    assert!(claude.enabled);
    assert_eq!(claude.models[0].id, "opus");
    let effort = &claude.models[0].options[0];
    assert_eq!(effort.id, "effort");
    assert_eq!(effort.source, "provider:claude");
    // Claude reports no modes: the manifest's go in, without bypass.
    let mode = &claude.models[0].options[1];
    let modes: Vec<&str> = mode.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(mode.id, "mode");
    assert!(
        modes.contains(&"plan") && !modes.contains(&"bypassPermissions"),
        "{modes:?}"
    );
    assert_eq!(mode.default.as_deref(), Some("default"));
    assert_eq!(claude.commands[0].source, "skill:claude");
    assert_eq!((acp.id.as_str(), acp.order), ("acp", 2));
    assert!(!acp.enabled && acp.models.is_empty());
    assert_eq!(acp.reason.as_deref(), Some("no agent is set up"));
    // A provider that is down still says what it is.
    assert_eq!((acp.takes_over, acp.default), (Some(true), Some(false)));
}

/// The facts clients used to hard-code come from each real backend's
/// manifest (contract spec 6.2): every backend with a `[seed]` table takes
/// a thread over in place (routes spec 12, T3), Claude is the default, and
/// each mode carries its risk.
#[tokio::test(flavor = "multi_thread")]
async fn each_backend_gives_takes_over_default_and_mode_risks() {
    let env = TestEnv::new();
    let store = env.store();
    let catalog = Catalog::new(
        &env.node,
        store.clone(),
        Builtins::default(),
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    let ids = ["claude", "codex", "acp", "gemini", "opencode"];
    for (order, id) in (0u32..).zip(ids) {
        let f = fake_engine_factory(id, Script::Says(vec![models(), commands()], true));
        offer(&catalog, f.as_ref(), order, Path::new(".")).await;
    }
    let sets: Vec<c::ProviderSetEvent> = read_all(&store, catalog.log(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry.kind == "catalog.provider_set")
        .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    let facts: Vec<(&str, Option<bool>, Option<bool>)> = sets
        .iter()
        .map(|p| (p.id.as_str(), p.takes_over, p.default))
        .collect();
    assert_eq!(
        facts,
        [
            ("claude", Some(true), Some(true)),
            ("codex", Some(true), Some(false)),
            ("acp", Some(true), Some(false)),
            ("gemini", Some(true), Some(false)),
            ("opencode", Some(true), Some(false)),
        ]
    );
    let risks = |id: &str| -> Vec<(String, Option<c::Risk>)> {
        let p = sets.iter().find(|p| p.id == id).unwrap();
        let mode = p.models[0].options.iter().find(|o| o.id == "mode").unwrap();
        mode.choices
            .iter()
            .map(|ch| {
                (
                    ch.value.clone(),
                    ch.risk.map(|r| c::Risk::try_from(r).unwrap()),
                )
            })
            .collect()
    };
    let row = |v: &str, r: Option<c::Risk>| (v.to_owned(), r);
    assert_eq!(
        risks("claude"),
        [
            row("default", None),
            row("acceptEdits", Some(c::Risk::Elevated)),
            row("plan", None),
            row("auto", Some(c::Risk::Elevated)),
        ]
    );
    assert_eq!(
        risks("codex"),
        [
            row("default", None),
            row("acceptEdits", Some(c::Risk::Elevated)),
            row("plan", None),
        ]
    );
}

/// Each provider says how much each hook point sees on it, from its
/// backend's `backend.toml [hooks]` (plugin API v3 8.6): Claude lets
/// `tool.check` see every tool call, Codex and the ACP agents only those
/// they ask about, and H7's own points see all everywhere.
#[tokio::test(flavor = "multi_thread")]
async fn each_provider_lists_its_hook_coverage() {
    let env = TestEnv::new();
    let store = env.store();
    let catalog = Catalog::new(
        &env.node,
        store.clone(),
        Builtins::default(),
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    let ids = ["claude", "codex", "acp", "gemini", "opencode"];
    for (order, id) in (0u32..).zip(ids) {
        let f = fake_engine_factory(id, Script::Says(vec![models(), commands()], true));
        offer(&catalog, f.as_ref(), order, Path::new(".")).await;
    }
    let sets: Vec<c::ProviderSetEvent> = read_all(&store, catalog.log(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry.kind == "catalog.provider_set")
        .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    let reach = |id: &str, point: &str| -> c::HookReach {
        let p = sets.iter().find(|p| p.id == id).unwrap();
        let h = (p.hook_coverage.iter())
            .find(|h| h.point == point)
            .unwrap_or_else(|| panic!("{id} lists no {point}"));
        c::HookReach::try_from(h.reach).unwrap()
    };
    let want = [
        ("claude", c::HookReach::All),
        ("codex", c::HookReach::Asked),
        ("acp", c::HookReach::Asked),
        ("gemini", c::HookReach::Asked),
        ("opencode", c::HookReach::Asked),
    ];
    for (id, tool_check) in want {
        assert_eq!(reach(id, "tool.check"), tool_check, "{id}");
        assert_eq!(reach(id, "prompt.before_send"), c::HookReach::All, "{id}");
        assert_eq!(reach(id, "turn.on_stop"), c::HookReach::All, "{id}");
    }
}

/// Each provider says how its agent gets plugin tools, from its backend's
/// `backend.toml [tools]` (plugin API v3 14.1): the CLIs get none until
/// their MCP adapters land, so a client shows them as not available.
#[tokio::test(flavor = "multi_thread")]
async fn each_provider_says_how_its_agent_gets_plugin_tools() {
    let env = TestEnv::new();
    let store = env.store();
    let catalog = Catalog::new(
        &env.node,
        store.clone(),
        Builtins::default(),
        Arc::new(TomlSettings::new(env.home())),
        None,
    )
    .unwrap();
    let ids = ["claude", "codex", "acp", "gemini", "opencode"];
    for (order, id) in (0u32..).zip(ids) {
        let f = fake_engine_factory(id, Script::Says(vec![models(), commands()], true));
        offer(&catalog, f.as_ref(), order, Path::new(".")).await;
    }
    let sets: Vec<c::ProviderSetEvent> = read_all(&store, catalog.log(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry.kind == "catalog.provider_set")
        .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    for id in ids {
        let p = sets.iter().find(|p| p.id == id).unwrap();
        assert_eq!(p.plugin_tools, Some(c::PluginTools::None as i32), "{id}");
    }
}
