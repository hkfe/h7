#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The threads system (Plan 11b Task 14): Plan 9's thread actors, keeper
//! and placement wired into the binary. Plan 9's own tests run them end
//! to end; these check the wiring. No test starts a backend CLI.

use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::{Address, Body, Envelope, Kind};
use h7_server::boot::boot;
use h7_server::offers::{Probed, probe};
use h7_server::systems::threads::{ThreadClassify, ThreadsSystem, engines};
use h7_server::systems::{System, all, is_unknown};
use h7_statetree::derive::Derivers;
use h7_warden::{Action, Classify};

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

#[test]
fn the_build_ships_its_cli_backends_as_engines() {
    let ids: Vec<String> = engines(Arc::new(h7_warden::Vault::new()), None)
        .unwrap()
        .iter()
        .map(|e| e.manifest().backend.id.clone())
        .collect();
    assert_eq!(ids, ["claude", "codex", "acp", "gemini", "opencode"]);
}

#[test]
fn the_threads_system_is_wired_with_derivers_and_a_classifier() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    let shared = h7_server::systems::services::Shared::new(booted.config.limits());
    let sys = ThreadsSystem::new(&booted, None, shared);
    let mut d = Derivers::new();
    sys.derivers(&mut d);
    assert!(d.handles("thread.created"), "thread derivers missing");
    assert!(d.handles("limits.changed"), "limits deriver missing");
    let names: Vec<&str> = all(&booted).iter().map(|s| s.name()).collect();
    let (services, threads) = (
        names.iter().position(|n| *n == "services"),
        names.iter().position(|n| *n == "threads"),
    );
    assert!(
        services.is_some() && threads > services,
        "threads must come after services: {names:?}"
    );
    assert!(
        !home.path().join("node.toml").exists(),
        "ThreadsSystem::new must not write into the home"
    );
}

#[test]
fn letters_threads_do_not_know_stay_unknown() {
    let env = Envelope::new(
        Kind::Call,
        addr("h7://o/n/client/t"),
        addr("h7://o/n/svc/files"),
        Body::wire(Bytes::new()),
    );
    assert!(is_unknown(&ThreadClassify.action(&env)));
}

/// A thread letter and a placement call (the keeper's adverts, the
/// system's placement asks) are judged here, not left to `h7:unknown`,
/// which only an all-tools grant at I0 passes.
#[test]
fn placement_and_thread_letters_are_classified() {
    let thread = Envelope::new(
        Kind::Call,
        addr("h7://o/n/system/threads"),
        addr("h7://o/n/thread/t1"),
        Body::local(h7_threads::msg::ThreadMsg::Status),
    );
    assert_eq!(ThreadClassify.action(&thread), Action::Call);
    let place = Envelope::new(
        Kind::Call,
        addr("h7://o/n/limits/main"),
        addr("h7://o/n/placement/main"),
        Body::local(h7_placement::PlacementMsg::List),
    );
    assert_eq!(ThreadClassify.action(&place), Action::Call);
}

/// The prompt desk's answer to a thread's ask, with the desk's grant.
/// Anyone else's stays unknown: an agent must not answer its own ask.
#[test]
fn only_the_gateway_of_the_node_replies_to_an_ask() {
    use h7_services_api::pb::common::{Call, call::Target};
    use prost::Message;
    let reply = |from: &str, to: &str| {
        let call = Call {
            target: Some(Target::Method("reply".into())),
            args: Vec::new(),
        };
        let body = Body::wire(Bytes::from(call.encode_to_vec()));
        ThreadClassify.action(&Envelope::new(Kind::Call, addr(from), addr(to), body))
    };
    for to in ["h7://o/n/thread/t1", "h7://o/n/thread/t1/agent/a"] {
        let Action::Tool { name, .. } = reply("h7://o/n/gateway/main", to) else {
            panic!("{to}: not a tool")
        };
        assert_eq!(name, "prompt:reply", "{to}");
    }
    for from in [
        "h7://o/n/client/tui-1",
        "h7://o/n/thread/t1",
        "h7://o/n/thread/t1/agent/a",
        "h7://o/n/plugin/git",
        "h7://o/n/thread/t1/gateway/main",
        "h7://o/other/gateway/main",
    ] {
        assert!(is_unknown(&reply(from, "h7://o/n/thread/t1")), "{from}");
    }
}

/// A thread's backend runs the program `config.toml` names for it
/// (`[backends.<id>] program`, else for claude the top-level `claude`),
/// read at each start. The programs here do not exist, so the start fails
/// naming the one it ran; no CLI starts.
#[tokio::test]
async fn a_start_runs_the_program_config_names() {
    let home = tempfile::tempdir().unwrap();
    let missing = |name: &str| home.path().join(name).display().to_string();
    let rows = [
        (
            format!(
                "[backends.claude]\nprogram = '{}'\n",
                missing("table-claude")
            ),
            "table-claude",
        ),
        (
            format!("claude = '{}'\n", missing("top-claude")),
            "top-claude",
        ),
    ];
    let claude = engines(Arc::new(h7_warden::Vault::new()), Some(home.path()))
        .unwrap()
        .into_iter()
        .find(|e| e.manifest().backend.id == "claude")
        .unwrap();
    for (config, ran) in rows {
        std::fs::write(home.path().join("config.toml"), &config).unwrap();
        match probe(claude.as_ref(), home.path()).await {
            Probed::Down(why) => assert!(why.contains(ran), "{config}: {why}"),
            other => panic!("{config}: {other:?}"),
        }
    }
}

fn limits(text: &str) -> h7_config::Limits {
    let layer = h7_config::Layer::inline("test", text).unwrap();
    let host = h7_config::Host {
        total_ram_mb: 16_384,
    };
    h7_config::Config::from_layers(&[layer], host)
        .unwrap()
        .limits()
        .clone()
}

#[test]
fn the_process_pool_is_off_unless_limits_ask_for_it() {
    use h7_server::systems::threads::pool_config;
    assert!(
        pool_config(&limits("")).is_none(),
        "0.5 pre-started nothing"
    );
    assert!(pool_config(&limits("[limits]\nprocess_pool = 0")).is_none());
    let on = pool_config(&limits("[limits]\nprocess_pool = 2")).unwrap();
    assert_eq!((on.max_total, on.per_key), (2, 1));
}
