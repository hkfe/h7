#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `[backends.<id>] enabled`, as in 0.5: Claude Code always on, every
//! other backend off until its table says `enabled = true`; an off backend
//! is offered disabled and never started. Fake engines only.

use crate::support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use h7_backend_contract::{EventBody, ProviderModel};
use h7_backend_runtime::SessionEvent;
use h7_server_06::backend_switch::Switches;
use h7_server_06::offers::offer_switched;
use h7_server_06::systems::services::backend_manifests;
use h7_services_api::pb::catalog as c;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::TestEnv;
use h7_svc_catalog::{Builtins, Catalog, TomlSettings};
use h7_threads::host::EngineFactory;
use prost::Message;
use support::engines::{Script, fake_engine_factory};

const SHIPPED: [&str; 5] = ["claude", "codex", "acp", "gemini", "opencode"];

#[test]
fn only_claude_is_on_without_config() {
    let none = Switches::parse("");
    for id in SHIPPED {
        assert_eq!(none.enabled(id), id == "claude", "{id}");
    }
    assert_eq!(
        Switches::parse("not [ toml"),
        none,
        "a bad file turns nothing on"
    );
}

#[test]
fn a_backend_is_on_only_with_enabled_true() {
    let s = Switches::parse(
        "[backends.codex]\nenabled = true\n\
         [backends.gemini]\nenabled = false\n\
         [backends.opencode]\nenabled = \"yes\"\n\
         [backends.acp]\nprogram = \"agent\"\n\
         [backends.claude]\nenabled = false\n",
    );
    assert!(s.enabled("codex"));
    assert!(!s.enabled("gemini") && !s.enabled("opencode") && !s.enabled("acp"));
    assert!(s.enabled("claude"), "Claude Code cannot be turned off");
    assert_eq!(
        Switches::off_reason("codex"),
        "experimental: set enabled = true under [backends.codex] in config.toml"
    );
}

#[test]
fn the_backend_list_says_which_are_on_and_how_to_turn_on_the_rest() {
    let mut list = h7_backend_services::catalog(&backend_manifests().unwrap())
        .0
        .0;
    let s = Switches::parse("[backends.codex]\nenabled = true\n");
    for info in &mut list {
        s.mark(info);
    }
    let row = |id: &str| list.iter().find(|b| b.id == id).unwrap();
    let claude = row("claude");
    assert_eq!(
        (claude.enabled, claude.experimental),
        (Some(true), Some(false))
    );
    assert_eq!(claude.why, None);
    let codex = row("codex");
    assert_eq!(
        (codex.enabled, codex.experimental),
        (Some(true), Some(true))
    );
    assert_eq!(codex.why, None);
    let gemini = row("gemini");
    assert_eq!(
        (gemini.enabled, gemini.experimental),
        (Some(false), Some(true))
    );
    assert_eq!(
        gemini.why.as_deref(),
        Some("experimental: set enabled = true under [backends.gemini] in config.toml")
    );
}

fn models() -> SessionEvent {
    SessionEvent::Backend(h7_backend_contract::BackendEvent::main(
        EventBody::ModelsOffered {
            models: vec![ProviderModel {
                id: "m".into(),
                label: "M".into(),
                is_default: true,
                ..Default::default()
            }],
        },
    ))
}

fn commands() -> SessionEvent {
    SessionEvent::Backend(h7_backend_contract::BackendEvent::main(
        EventBody::CommandsOffered {
            commands: Vec::new(),
        },
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_off_backend_is_offered_disabled_and_never_started() {
    let env = TestEnv::new();
    let store = env.store();
    let catalog = Arc::new(
        Catalog::new(
            &env.node,
            store.clone(),
            Builtins::default(),
            Arc::new(TomlSettings::new(env.home())),
            None,
        )
        .unwrap(),
    );
    let up = || Script::Says(vec![models(), commands()], true);
    let claude = fake_engine_factory("claude", up());
    let codex = fake_engine_factory("codex", up());
    let gemini = fake_engine_factory("gemini", up());
    let switches = Switches::parse("[backends.gemini]\nenabled = true\n");
    let tasks = offer_switched(
        catalog.clone(),
        vec![
            claude.clone() as Arc<dyn EngineFactory>,
            codex.clone(),
            gemini.clone(),
        ],
        env.home(),
        Some(switches),
    );
    for t in tasks {
        t.await.unwrap();
    }
    let mut sets: Vec<c::ProviderSetEvent> = read_all(&store, catalog.log(), 1000)
        .await
        .unwrap()
        .iter()
        .filter(|e| e.entry.kind == "catalog.provider_set")
        .map(|e| c::ProviderSetEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect();
    sets.sort_by_key(|p| p.order);
    let seen: Vec<(&str, u32, bool)> = sets
        .iter()
        .map(|p| (p.id.as_str(), p.order, p.enabled))
        .collect();
    assert_eq!(
        seen,
        [
            ("claude", 0, true),
            ("codex", 1, false),
            ("gemini", 2, true)
        ]
    );
    assert!(
        sets[1].models.is_empty(),
        "nothing to pick on an off backend"
    );
    assert_eq!(
        sets[1].reason.as_deref(),
        Some(Switches::off_reason("codex").as_str())
    );
    assert!(
        claude.stopped.load(Ordering::SeqCst) && gemini.stopped.load(Ordering::SeqCst),
        "the probed ones started and were stopped"
    );
    assert!(!codex.stopped.load(Ordering::SeqCst), "codex never started");
}
