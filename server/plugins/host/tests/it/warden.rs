//! The real Warden against plugin grants. G4: what a plugin may do to a
//! thread is a tool of its grant, so a plugin that did not declare the
//! service is refused at the gate, whatever its code asks for. G6: a
//! plugin reads in the person's workspaces, and writes only with the
//! consent recorded in its grant. Once the person agreed to their scopes
//! it also runs commands and fetches from git remotes (`consent:exec`,
//! `consent:git`), still in the workspace.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::Level;
use h7_identity::{KeyKind, Keypair, Keyring, TrustedIssuers};
use h7_kernel::{Address, Body, Envelope, Grant, Kind, MsgId};
use h7_plugins_host::catalog;
use h7_plugins_host::consent;
use h7_plugins_host::grant::{self, GRANT_LIFETIME};
use h7_plugins_host::manifest::parse;
use h7_plugins_host::workspaces::{Consents, WorkspaceGrants};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::registry::GRANTS;
use h7_services_host::{admit_call, check_requires};
use h7_warden::{
    Action, MemoryBudgets, NullAudit, Origin, PathAccess, Paths, Refusal, Request,
    StaticWorkspaces, Warden, WardenConfig,
};
use prost::Message;

const NOW_SECS: u64 = 1_000;
const PLUGIN: &str = "h7://you/laptop/plugin/p";
const THREAD: &str = "h7://you/laptop/thread/t1";

const PROJ: &str = "ws://you/laptop/proj";

struct Fx {
    warden: Warden,
    key: Arc<Keypair>,
    home: tempfile::TempDir,
}

fn fx() -> Fx {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("proj/src")).unwrap();
    std::fs::write(home.path().join("proj/src/a.rs"), "x").unwrap();
    std::fs::write(home.path().join("outside.txt"), "x").unwrap();
    let key = Arc::new(Keypair::from_seed(KeyKind::Node, &[7; 32]));
    let mut issuers = TrustedIssuers::new();
    issuers.trust(key.public());
    let mut workspaces = StaticWorkspaces::new();
    workspaces.insert(PROJ.parse().unwrap(), home.path().join("proj"));
    let warden = Warden::new(
        issuers,
        Keyring::open(&home.path().join("keys")).unwrap(),
        Arc::new(workspaces),
        Arc::new(MemoryBudgets::new()),
        Arc::new(NullAudit),
        WardenConfig::default(),
    );
    Fx { warden, key, home }
}

/// The grant the plugin host mints for a plugin with these `[services]`.
fn grant_for(f: &Fx, services: &str) -> Grant {
    let toml = format!(
        "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
    );
    let uses = catalog::uses(&parse(&toml, "plugin.toml").unwrap(), GRANTS).unwrap();
    let token = grant::mint_for(&f.key, "you", &uses, 3, NOW_SECS, GRANT_LIFETIME).unwrap();
    Grant::Token(Bytes::from(token.into_bytes()))
}

fn call(f: &Fx, grant: &Grant, to: &str, tool: &str) -> Result<(), Refusal> {
    call_paths(f, grant, to, tool, Paths::None)
}

fn call_paths(f: &Fx, grant: &Grant, to: &str, tool: &str, paths: Paths) -> Result<(), Refusal> {
    let (from, to): (Address, Address) = (PLUGIN.parse().unwrap(), to.parse().unwrap());
    let action = Action::Tool {
        name: tool.to_string(),
        paths,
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
fn a_plugin_that_listed_the_thread_scopes_passes_the_gate_for_each_thread_action() {
    let f = fx();
    let g = grant_for(&f, THREAD_TOML);
    for tool in [
        "thread:send",
        "thread:control",
        "thread:edit",
        "thread:fork",
    ] {
        assert!(call(&f, &g, THREAD, tool).is_ok(), "{tool}");
    }
}

/// `thread` with every scope a plugin may list (G4).
const THREAD_TOML: &str =
    "thread = { version = \"^1\", scopes = [\"send\", \"control\", \"edit\", \"fork\"] }\n";

#[test]
fn a_plugin_that_lists_no_thread_scope_is_refused_every_thread_action() {
    let f = fx();
    let g = grant_for(&f, "thread = { version = \"^1\" }\n");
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
    let g = grant_for(&f, THREAD_TOML);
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
    let g = grant_for(&f, THREAD_TOML);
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
    let g = grant_for(&f, THREAD_TOML);
    let refused = call(&f, &g, "h7://them/laptop/thread/t1", "thread:edit").unwrap_err();
    assert_eq!(refused.code(), "h7/grant_owner_mismatch");
}

/// The grant the pump attaches to a call into `ws://you/laptop/proj` for
/// a plugin with these `[services]` and these consents.
fn workspace_grant(f: &Fx, services: &str, consents: &Consents) -> (Grant, h7_identity::Limits) {
    let toml = format!(
        "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
    );
    let uses = catalog::uses(&parse(&toml, "plugin.toml").unwrap(), GRANTS).unwrap();
    let grants = WorkspaceGrants::new(
        f.key.clone(),
        "you",
        uses,
        3,
        GRANT_LIFETIME,
        consents.clone(),
    );
    let grant = grants.grant(&PROJ.parse().unwrap(), NOW_SECS).unwrap();
    let Grant::Token(token) = &grant else {
        panic!("no token")
    };
    let mut trusted = TrustedIssuers::new();
    trusted.trust(f.key.public());
    let limits = h7_identity::verify(token, &trusted, NOW_SECS + 1)
        .unwrap()
        .effective;
    (grant, limits)
}

const FILES: &str = "h7://you/laptop/svc/files";
const FILES_TOML: &str = "files = { version = \"^1\", scopes = [\"write\"] }\n\
    git = { version = \"^1\", scopes = [\"read\", \"write\"] }\n";

/// The person agreed to these scopes, by tool.
fn agreed(tools: &[&str]) -> Consents {
    let mut c = Consents::default();
    for t in tools {
        c.allow(&consent::scope(t).unwrap());
    }
    c
}

fn reads() -> Consents {
    Consents::default()
}

/// Files writes: the workspace grant is writable, with no consent tool.
fn writes() -> Consents {
    agreed(&["files:write"])
}

fn read(f: &Fx, rel: &str) -> Paths {
    Paths::Listed(vec![PathAccess::read(f.home.path().join(rel))])
}

fn write(f: &Fx, rel: &str) -> Paths {
    Paths::Listed(vec![PathAccess::write(f.home.path().join(rel))])
}

#[test]
fn a_plugins_own_grant_has_no_workspace_so_file_calls_are_refused() {
    let f = fx();
    let g = grant_for(&f, FILES_TOML);
    let refused = call_paths(&f, &g, FILES, "files:read", read(&f, "proj/src/a.rs")).unwrap_err();
    assert_eq!(refused.code(), "h7/no_workspace");
}

#[test]
fn every_plugin_reads_in_the_workspace() {
    let f = fx();
    let (g, _) = workspace_grant(&f, FILES_TOML, &reads());
    assert!(call_paths(&f, &g, FILES, "files:read", read(&f, "proj/src/a.rs")).is_ok());
}

#[test]
fn a_write_without_consent_is_refused() {
    let f = fx();
    let (g, limits) = workspace_grant(&f, FILES_TOML, &reads());
    let refused = call_paths(&f, &g, FILES, "files:write", write(&f, "proj/src/a.rs")).unwrap_err();
    assert_eq!(refused.code(), "h7/read_only");
    // A write call that lists no path (git's) is refused by the service
    // host's check of the schema's `workspace = "write"`.
    let info = h7_services_api::registry::method("git", "delete_branch").unwrap();
    let refused = check_requires(&info.requires, &limits, Level::I1).unwrap_err();
    assert_eq!(refused.code, "h7/read_only");
}

#[test]
fn with_consent_a_plugin_writes_in_the_workspace_and_nowhere_else() {
    let f = fx();
    let (g, limits) = workspace_grant(&f, FILES_TOML, &writes());
    assert!(call_paths(&f, &g, FILES, "files:write", write(&f, "proj/src/a.rs")).is_ok());
    let info = h7_services_api::registry::method("git", "delete_branch").unwrap();
    assert!(check_requires(&info.requires, &limits, Level::I1).is_ok());
    let refused = call_paths(&f, &g, FILES, "files:write", write(&f, "outside.txt")).unwrap_err();
    assert_eq!(refused.code(), "h7/path_outside_workspace");
}

const EXEC_GIT_TOML: &str = "exec = { version = \"^1\", scopes = [\"run\"], programs = [\"npm\"] }\n\
    git = { version = \"^1\", scopes = [\"read\", \"write\", \"remote\"] }\n";

/// What the service host says to `key.method` from the plugin, sent with
/// `grant` (admit_call, the real Warden).
fn admit(f: &Fx, grant: &Grant, key: &str, method: &str) -> Result<(), String> {
    let letter = Envelope::new(
        Kind::Call,
        PLUGIN.parse().unwrap(),
        format!("h7://you/laptop/svc/{key}").parse().unwrap(),
        Body::wire(Vec::new()),
    )
    .with_grant(grant.clone());
    admit_call(&f.warden, &letter, key, method, false, NOW_SECS * 1000 + 1)
        .map(|_| ())
        .map_err(|e| e.code)
}

const I0_CALLS: [(&str, &str); 3] = [("exec", "run"), ("git", "add_worktree"), ("git", "fetch")];

#[test]
fn without_consent_a_plugin_is_denied_commands_and_git_remotes() {
    let f = fx();
    let (g, _) = workspace_grant(&f, EXEC_GIT_TOML, &writes());
    for (key, method) in I0_CALLS {
        assert_eq!(
            admit(&f, &g, key, method),
            Err("h7/denied".to_string()),
            "{key}.{method}"
        );
    }
}

#[test]
fn with_consent_a_plugin_runs_commands_and_git_remotes_at_i1() {
    let f = fx();
    let (g, limits) = workspace_grant(&f, EXEC_GIT_TOML, &Consents::all());
    for (key, method) in I0_CALLS {
        assert_eq!(admit(&f, &g, key, method), Ok(()), "{key}.{method}");
    }
    assert!(limits.tools.allows("exec:npm"));
}

#[test]
fn a_consented_command_still_runs_only_in_the_workspace() {
    let f = fx();
    let (g, _) = workspace_grant(&f, EXEC_GIT_TOML, &Consents::all());
    const EXEC: &str = "h7://you/laptop/svc/exec";
    assert!(call_paths(&f, &g, EXEC, "exec:run", write(&f, "proj/src")).is_ok());
    let refused = call_paths(&f, &g, EXEC, "exec:run", write(&f, "outside.txt")).unwrap_err();
    assert_eq!(refused.code(), "h7/path_outside_workspace");
}

#[test]
fn exec_consent_is_not_git_consent() {
    let f = fx();
    let (g, _) = workspace_grant(&f, EXEC_GIT_TOML, &agreed(&["exec:run"]));
    assert_eq!(admit(&f, &g, "exec", "run"), Ok(()));
    assert_eq!(admit(&f, &g, "git", "fetch"), Err("h7/denied".to_string()));
}

#[test]
fn a_consent_given_at_first_use_is_admitted_by_the_warden() {
    // A plugin starts with none; the pump allows its scope on a yes.
    let f = fx();
    let toml = format!(
        "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{EXEC_GIT_TOML}"
    );
    let uses = catalog::uses(&parse(&toml, "plugin.toml").unwrap(), GRANTS).unwrap();
    let grants = WorkspaceGrants::new(f.key.clone(), "you", uses, 3, GRANT_LIFETIME, reads());
    let proj = PROJ.parse().unwrap();
    let before = grants.grant(&proj, NOW_SECS).unwrap();
    assert_eq!(
        admit(&f, &before, "git", "fetch"),
        Err("h7/denied".to_string())
    );
    grants.allow(&consent::scope("git:remote").unwrap());
    let after = grants.grant(&proj, NOW_SECS).unwrap();
    assert_eq!(admit(&f, &after, "git", "fetch"), Ok(()));
    assert_eq!(
        admit(&f, &after, "exec", "run"),
        Err("h7/denied".to_string())
    );
}

#[test]
fn consent_does_not_lift_the_ceiling_for_a_plugins_own_grant() {
    // The plugin's own grant (no workspace) never names a consent tool.
    let f = fx();
    let g = grant_for(&f, EXEC_GIT_TOML);
    assert_eq!(admit(&f, &g, "exec", "run"), Err("h7/denied".to_string()));
}
