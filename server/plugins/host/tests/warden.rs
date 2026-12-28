//! The real Warden against plugin grants (G4): what a plugin may do to a
//! thread is a tool of its grant, so a plugin that did not declare the
//! service is refused at the gate, whatever its code asks for.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, Keyring, TrustedIssuers};
use h7_kernel::{Address, Body, Envelope, Grant, Kind, MsgId};
use h7_plugins_host::catalog;
use h7_plugins_host::grant::{self, GRANT_LIFETIME};
use h7_plugins_host::manifest::parse;
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_host::admit_call;
use h7_warden::{
    Action, MemoryBudgets, NullAudit, Origin, Paths, Refusal, Request, StaticWorkspaces, Warden,
    WardenConfig,
};
use prost::Message;

const NOW_SECS: u64 = 1_000;
const PLUGIN: &str = "h7://you/laptop/plugin/p";
const THREAD: &str = "h7://you/laptop/thread/t1";

struct Fx {
    warden: Warden,
    key: Keypair,
    _home: tempfile::TempDir,
}

fn fx() -> Fx {
    let home = tempfile::tempdir().unwrap();
    let key = Keypair::from_seed(KeyKind::Node, &[7; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    let warden = Warden::new(
        issuers,
        Keyring::open(home.path()).unwrap(),
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        Arc::new(NullAudit),
        WardenConfig::default(),
    );
    Fx {
        warden,
        key,
        _home: home,
    }
}

/// The grant the plugin host mints for a plugin with these `[services]`.
fn grant_for(f: &Fx, services: &str) -> Grant {
    let toml = format!(
        "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
    );
    let uses = catalog::uses(&parse(&toml, "plugin.toml").unwrap()).unwrap();
    let token = grant::mint_for(&f.key, "you", &uses, 3, NOW_SECS, GRANT_LIFETIME).unwrap();
    Grant::Token(Bytes::from(token.into_bytes()))
}

fn call(f: &Fx, grant: &Grant, to: &str, tool: &str) -> Result<(), Refusal> {
    let (from, to): (Address, Address) = (PLUGIN.parse().unwrap(), to.parse().unwrap());
    let action = Action::Tool {
        name: tool.to_string(),
        paths: Paths::None,
        web: false,
    };
    let req = Request {
        kind: Kind::Call,
        msg_id: MsgId::generate(),
        from: &from,
        to: &to,
        origin: Origin::Local,
        grant,
        action: &action,
    };
    f.warden.check(&req, NOW_SECS * 1000 + 1).map(|_| ())
}

#[test]
fn a_plugin_that_declared_thread_passes_the_gate_for_each_thread_action() {
    let f = fx();
    let g = grant_for(&f, "thread = { version = \"^1\" }\n");
    for tool in [
        "thread:send",
        "thread:control",
        "thread:edit",
        "thread:fork",
    ] {
        assert!(call(&f, &g, THREAD, tool).is_ok(), "{tool}");
    }
}

#[test]
fn a_plugin_without_the_thread_service_is_refused_every_thread_action() {
    let f = fx();
    let g = grant_for(&f, "threads = { version = \"^1\" }\n");
    for tool in [
        "thread:send",
        "thread:control",
        "thread:edit",
        "thread:fork",
    ] {
        let refused = call(&f, &g, THREAD, tool).unwrap_err();
        assert_eq!(refused.code(), "h7/tool_not_granted", "{tool}: {refused}");
    }
}

#[test]
fn no_plugin_may_answer_a_threads_approval() {
    let f = fx();
    let g = grant_for(&f, "thread = { version = \"^1\" }\n");
    for tool in [
        "thread:approve",
        "thread:init",
        "thread:spawn",
        "thread:close",
    ] {
        let refused = call(&f, &g, THREAD, tool).unwrap_err();
        assert_eq!(refused.code(), "h7/tool_not_granted", "{tool}");
    }
}

#[test]
fn the_thread_actor_refuses_a_plugin_every_call_outside_g4() {
    // The gate sees `spawn_agent` as Action::Spawn, with no tool; the
    // thread actor's admit_call checks the schema's tool, so a plugin is
    // refused there (and approve, answer_question, init, close too).
    let f = fx();
    let g = grant_for(&f, "thread = { version = \"^1\" }\n");
    for method in ["spawn_agent", "approve", "answer_question", "init", "close"] {
        let call = Call {
            target: Some(Target::Method(method.into())),
            args: Vec::new(),
        };
        let letter = Envelope::new(
            Kind::Call,
            PLUGIN.parse().unwrap(),
            THREAD.parse().unwrap(),
            Body::wire(call.encode_to_vec()),
        )
        .with_grant(g.clone());
        let refused = admit_call(
            &f.warden,
            &letter,
            "thread",
            method,
            false,
            NOW_SECS * 1000 + 1,
        )
        .unwrap_err();
        assert!(
            matches!(refused.code.as_str(), "h7/tool_not_granted" | "h7/denied"),
            "{method}: {}",
            refused.code
        );
    }
}

#[test]
fn a_plugin_grant_acts_only_on_its_owners_threads() {
    let f = fx();
    let g = grant_for(&f, "thread = { version = \"^1\" }\n");
    let refused = call(&f, &g, "h7://them/laptop/thread/t1", "thread:edit").unwrap_err();
    assert_eq!(refused.code(), "h7/grant_owner_mismatch");
}
