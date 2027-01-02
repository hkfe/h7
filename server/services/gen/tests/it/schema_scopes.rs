//! The real schema's scopes (contract plan c, C2): each scope sits in one
//! column of the plan's table, every tool a call or remote requires is
//! held by a declared scope, and no tool today's host never grants
//! becomes grantable.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::Path;

use h7_services_gen::ir::{self, Ir, LEGACY_TOOLS, Param, Scope};
use h7_services_gen::load;
use h7_services_gen::model::{CallStatus, Consent, ParamKind};

fn real() -> Ir {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    ir::lower(&load::load_dir(&dir).unwrap()).unwrap()
}

/// The columns of the plan's scope table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    /// Granted on declaring the service.
    Basic,
    /// Granted when listed in `scopes = [...]`, with no consent.
    Listed,
    /// Granted when listed, after the person agrees.
    Sensitive,
    /// No plugin ever holds it.
    NotGrantable,
}

use Column::{Basic, Listed, NotGrantable, Sensitive};

fn column(sc: &Scope) -> Column {
    if !sc.grantable {
        NotGrantable
    } else if sc.basic {
        Basic
    } else if sc.sensitive {
        Sensitive
    } else {
        Listed
    }
}

/// Every scope of the schema, by service key and scope name. A change here
/// is a change to what plugins may hold: review it as one.
const TABLE: &[(&str, &str, Column)] = &[
    ("accounts", "read", Basic),
    ("accounts", "use", NotGrantable),
    ("activity", "read", Basic),
    ("activity", "set", Listed),
    ("approvals", "read", Basic),
    ("approvals", "write", Sensitive),
    ("backends", "complete", Listed),
    ("backends", "preset", Sensitive),
    ("backends", "read", Basic),
    ("catalog", "follow", NotGrantable),
    ("catalog", "plugin", NotGrantable),
    ("catalog", "select", Sensitive),
    ("catalog", "set", Sensitive),
    ("commands", "list", Basic),
    ("commands", "run", Listed),
    ("config", "read", Basic),
    ("config", "write", Sensitive),
    ("context", "provide", Sensitive),
    ("context", "read", Sensitive),
    ("debug", "tap", NotGrantable),
    ("diagnostics", "report", NotGrantable),
    ("exec", "run", Sensitive),
    ("files", "read", Basic),
    ("files", "write", Sensitive),
    ("gateway", "attach", NotGrantable),
    ("gateway", "deliver", NotGrantable),
    ("gateway", "presence", NotGrantable),
    ("gateway", "read", NotGrantable),
    ("git", "read", Basic),
    ("git", "remote", Sensitive),
    ("git", "write", Sensitive),
    // `read` and `scan` are I0, so `read` cannot be basic.
    ("history", "open", Sensitive),
    ("history", "read", Listed),
    ("history", "usage", Basic),
    // Hook points (plugin API v3 8.1): a guard reads every tool call.
    ("hooks", "check", Sensitive),
    ("hooks", "continue", Sensitive),
    ("hooks", "rewrite", Sensitive),
    ("input", "bind", Basic),
    ("intents", "closed", NotGrantable),
    ("intents", "decline", NotGrantable),
    ("log", "write", Basic),
    ("net", "request", Sensitive),
    ("notices", "clear", Listed),
    ("notices", "raise", Listed),
    ("notices", "read", Basic),
    ("notify", "send", Listed),
    ("plugin", "command", Listed),
    ("plugin", "exports", Listed),
    ("plugin", "health", Listed),
    ("plugin", "invoke", Listed),
    ("plugin", "key", Listed),
    ("plugin", "ui", Listed),
    // Only the owner's command line loads a folder (h7 plugin dev).
    ("plugins", "dev", NotGrantable),
    // Only the thread actor runs a hook chain.
    ("plugins", "hooks", NotGrantable),
    ("plugins", "manage", NotGrantable),
    ("plugins", "read", Basic),
    // The daily plugin report: internal to telemetry, asked on first use.
    ("plugins", "reports", Sensitive),
    ("problems", "read", Basic),
    ("prompt", "answer", NotGrantable),
    ("prompt", "reply", NotGrantable),
    ("schedule", "jobs", Listed),
    ("search", "admin", Sensitive),
    ("search", "query", Basic),
    ("secrets", "read", NotGrantable),
    ("secrets", "redact", Listed),
    ("secrets", "write", NotGrantable),
    ("settings", "read", Basic),
    ("storage", "read", Basic),
    ("storage", "write", Listed),
    ("tasks", "schedule", Basic),
    ("theme", "define", Basic),
    ("theme", "read", Basic),
    // Only the person's own windows move a thread to another account.
    ("thread", "approve", NotGrantable),
    ("thread", "close", NotGrantable),
    ("thread", "control", Sensitive),
    ("thread", "edit", Listed),
    ("thread", "fork", Listed),
    ("thread", "init", NotGrantable),
    ("thread", "send", Sensitive),
    ("thread", "spawn", NotGrantable),
    ("threads", "create", Sensitive),
    ("threads", "read", Basic),
    ("tools", "invoke", Listed),
    ("tools", "read", Basic),
    ("tools", "register", Listed),
    ("ui", "broadcast", Listed),
    ("ui", "show", Basic),
    ("usage", "read", Basic),
    // `list` is I0, so `read` cannot be basic.
    ("workspace", "open", Sensitive),
    ("workspace", "read", Listed),
];

#[test]
fn every_scope_sits_in_the_column_the_plan_gives_it() {
    let ir = real();
    let mut got: Vec<(&str, &str, Column)> = ir
        .services
        .iter()
        .flat_map(|s| {
            s.scopes
                .iter()
                .map(move |sc| (s.key.as_str(), sc.name.as_str(), column(sc)))
        })
        .collect();
    got.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    assert_eq!(got, TABLE);
}

/// `NEVER_GRANTED` in `server/plugins/host/src/catalog.rs` before scopes
/// moved into the schema, `accounts:use` (owner decision, 31 Dec),
/// `plugins:hooks` (plugin API v3 8.3) and `plugins:dev` (plugin API v3
/// 16.1).
const NEVER_GRANTED: &[&str] = &[
    "plugins:manage",
    "logs:read",
    "server:stop",
    "debug:tap",
    "secrets:read",
    "secrets:write",
    "thread:approve",
    "thread:init",
    "thread:spawn",
    "thread:close",
    "gateway:deliver",
    "catalog:follow",
    "accounts:use",
    "plugins:hooks",
    "plugins:dev",
];

#[test]
fn no_tool_the_host_never_granted_becomes_grantable() {
    let ir = real();
    let mut not_grantable: BTreeSet<String> =
        LEGACY_TOOLS.iter().map(ToString::to_string).collect();
    for s in &ir.services {
        for sc in s.scopes.iter().filter(|sc| !sc.grantable) {
            not_grantable.insert(format!("{}:{}", s.key, sc.name));
        }
    }
    for tool in NEVER_GRANTED {
        assert!(not_grantable.contains(*tool), "{tool} became grantable");
    }
}

#[test]
fn every_tool_in_the_schema_is_held_by_a_declared_scope() {
    let ir = real();
    for s in &ir.services {
        let tools = (s.calls.iter().map(|c| (&c.name, &c.requires.tool)))
            .chain(s.remotes.iter().map(|r| (&r.name, &r.requires.tool)));
        for (name, tool) in tools {
            if LEGACY_TOOLS.contains(&tool.as_str()) {
                continue;
            }
            let (key, scope) = tool.split_once(':').unwrap();
            let owner = ir.service(key).unwrap();
            assert!(
                owner.scope(scope).is_some(),
                "{}.{name} requires {tool}, which no scope holds",
                s.key
            );
        }
    }
}

#[test]
fn consent_eager_and_params_match_the_old_host_tables() {
    let ir = real();
    let scope = |key: &str, name: &str| ir.service(key).unwrap().scope(name).unwrap().clone();
    // A fetch runs credential helpers: asked the first time, not at install.
    assert_eq!(scope("git", "remote").consent, Consent::FirstUse);
    assert_eq!(scope("git", "write").consent, Consent::Install);
    // `FORCED_EAGER`: a plugin that narrows approvals loads at start.
    assert!(scope("approvals", "write").eager);
    let params = |key: &str| ir.service(key).unwrap().params.clone();
    let list = |name: &str, kind: ParamKind, required: bool| Param {
        name: name.to_string(),
        kind,
        required,
        values: Vec::new(),
        token_tiers: Vec::new(),
    };
    assert_eq!(
        params("exec"),
        [list("programs", ParamKind::Programs, true)]
    );
    assert_eq!(params("net"), [list("hosts", ParamKind::Hosts, true)]);
    let home = vec![(
        "$home".to_string(),
        ["official", "verified", "unverified"]
            .map(ToString::to_string)
            .to_vec(),
    )];
    assert_eq!(
        params("files"),
        [
            Param {
                token_tiers: home.clone(),
                ..list("read", ParamKind::Paths, false)
            },
            Param {
                token_tiers: home,
                ..list("write", ParamKind::Paths, false)
            },
        ]
    );
}

/// Plugin tools run (plugin API v3 14.1): no call is parked now.
#[test]
fn every_call_is_served() {
    let ir = real();
    let mut parked = Vec::new();
    for s in &ir.services {
        for c in s.calls.iter().filter(|c| c.status == CallStatus::Parked) {
            parked.push(format!("{}.{}", s.key, c.name));
        }
    }
    assert!(parked.is_empty(), "{parked:?}");
}

#[test]
fn the_runtime_local_services_are_at_version_3() {
    let ir = real();
    let mut local: Vec<(&str, &str)> = (ir.services.iter().filter(|s| s.local))
        .map(|s| (s.key.as_str(), s.version.as_str()))
        .collect();
    local.sort_unstable();
    assert_eq!(
        local,
        [
            ("hooks", "3.1.0"),
            ("input", "3.0.0"),
            ("log", "3.0.0"),
            ("settings", "3.2.0"),
            ("tasks", "3.0.0"),
            ("theme", "3.0.0"),
            ("ui", "3.0.0"),
        ]
    );
}
