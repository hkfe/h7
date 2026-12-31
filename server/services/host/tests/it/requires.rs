#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_identity::{CONSENT_EXEC, CONSENT_GIT, Level, Limits, Tools};
use h7_kernel::{Body, Envelope, Kind, Letter};
use h7_services_api::{registry, rt};
use h7_services_host::testing::TestEnv;
use h7_services_host::{admit_call, check_requires, now_ms};

fn req(key: &str, method: &str) -> &'static rt::Requires {
    &registry::method(key, method).unwrap().requires
}

#[test]
fn the_tool_must_be_granted() {
    let env = TestEnv::new();
    let l = env.limits(Level::I1, &["files:read"], false);
    assert!(check_requires(req("files", "read"), &l, Level::I1).is_ok());
    assert_eq!(
        check_requires(req("files", "write"), &l, Level::I1)
            .unwrap_err()
            .code,
        "h7/tool_not_granted"
    );
}

#[test]
fn isolation_and_workspace_rules() {
    let env = TestEnv::new();
    let all = env.limits(Level::I1, &["*"], false);
    assert_eq!(
        check_requires(req("workspace", "open"), &all, Level::I1)
            .unwrap_err()
            .code,
        "h7/denied"
    );
    assert!(
        check_requires(
            req("workspace", "open"),
            &env.limits(Level::I0, &["*"], false),
            Level::I0
        )
        .is_ok()
    );
    let ro = env.limits(Level::I1, &["*"], true);
    assert_eq!(
        check_requires(req("files", "write"), &ro, Level::I1)
            .unwrap_err()
            .code,
        "h7/read_only"
    );
    assert!(check_requires(req("files", "read"), &ro, Level::I1).is_ok());
    let mut none = env.limits(Level::I1, &["*"], false);
    none.workspace = None;
    assert_eq!(
        check_requires(req("files", "read"), &none, Level::I1)
            .unwrap_err()
            .code,
        "h7/no_workspace"
    );
    let mut trusted = env.limits(Level::I0, &["*"], false);
    trusted.workspace = None;
    assert!(
        check_requires(req("files", "read"), &trusted, Level::I0).is_ok(),
        "I0 needs no workspace (spec 8)"
    );
}

/// Only a thread tells the catalog which route it runs: a caller above I0
/// is refused even when its grant names the tool, and `*` never covers it.
#[test]
fn follow_route_is_for_i0_callers_only() {
    let env = TestEnv::new();
    let follow = req("catalog", "follow_route");
    let i1 = env.limits(Level::I1, &["catalog:follow"], false);
    assert_eq!(
        check_requires(follow, &i1, Level::I1).unwrap_err().code,
        "h7/denied"
    );
    let all = env.limits(Level::I0, &["*"], false);
    assert_eq!(
        check_requires(follow, &all, Level::I0).unwrap_err().code,
        "h7/tool_not_granted"
    );
    let trusted = env.limits(Level::I0, &["catalog:follow"], false);
    assert!(check_requires(follow, &trusted, Level::I0).is_ok());
}

fn thread_letter(env: &TestEnv, limits: &Limits) -> Letter {
    Envelope::new(
        Kind::Call,
        env.addr("thread/t1"),
        env.addr("thread/t9"),
        Body::wire(Vec::new()),
    )
    .with_grant(env.grant(limits))
}

/// Plan 9's thread actor serves thread.toml itself, so it admits calls with
/// admit_call: the gate cannot see thread.init's I0 ceiling or the tool of a
/// spawn (Action::Spawn has no tool name).
#[test]
fn admit_call_holds_thread_actor_calls_to_the_schema() {
    let env = TestEnv::new();
    let now = now_ms();
    let i1 = env.limits(Level::I1, &["thread:init", "thread:spawn"], false);
    let init = admit_call(
        &env.warden,
        &thread_letter(&env, &i1),
        "thread",
        "init",
        false,
        now,
    )
    .unwrap_err();
    assert_eq!(
        init.code, "h7/denied",
        "thread.init is I0 even when an I1 grant names thread:init"
    );
    let no_spawn = env.limits(Level::I1, &["thread:send"], false);
    let spawn = admit_call(
        &env.warden,
        &thread_letter(&env, &no_spawn),
        "thread",
        "spawn_agent",
        false,
        now,
    )
    .unwrap_err();
    assert_eq!(spawn.code, "h7/tool_not_granted");
    assert!(
        admit_call(
            &env.warden,
            &thread_letter(&env, &i1),
            "thread",
            "spawn_agent",
            false,
            now
        )
        .is_ok()
    );
    let trusted = env.limits(Level::I0, &["thread:init"], false);
    assert!(
        admit_call(
            &env.warden,
            &thread_letter(&env, &trusted),
            "thread",
            "init",
            false,
            now
        )
        .is_ok()
    );
    assert_eq!(
        admit_call(
            &env.warden,
            &thread_letter(&env, &trusted),
            "thread",
            "init",
            true,
            now
        )
        .unwrap_err()
        .code,
        "h7/bad_request"
    );
}

fn letter_from(env: &TestEnv, from: &str, to: &str, limits: &Limits) -> Letter {
    Envelope::new(
        Kind::Call,
        env.addr(from),
        env.addr(to),
        Body::wire(Vec::new()),
    )
    .with_grant(env.grant(limits))
}

fn admit_from(
    env: &TestEnv,
    from: &str,
    tools: &[&str],
    key: &str,
    method: &str,
) -> Result<(), String> {
    let limits = env.limits(Level::I1, tools, false);
    let to = format!("svc/{key}");
    admit_call(
        &env.warden,
        &letter_from(env, from, &to, &limits),
        key,
        method,
        false,
        now_ms(),
    )
    .map(|_| ())
    .map_err(|e| e.code)
}

#[test]
fn a_plugin_with_exec_consent_runs_commands_at_i1() {
    let env = TestEnv::new();
    let tools = ["exec:run", CONSENT_EXEC];
    assert_eq!(
        admit_from(&env, "plugin/notes", &tools, "exec", "run"),
        Ok(())
    );
}

#[test]
fn a_plugin_without_exec_consent_is_denied_commands() {
    let env = TestEnv::new();
    assert_eq!(
        admit_from(&env, "plugin/notes", &["exec:run"], "exec", "run"),
        Err("h7/denied".to_string())
    );
}

#[test]
fn a_plugin_with_git_consent_fetches_and_adds_worktrees_at_i1() {
    let env = TestEnv::new();
    let tools = ["git:write", "git:remote", CONSENT_GIT];
    assert_eq!(
        admit_from(&env, "plugin/notes", &tools, "git", "fetch"),
        Ok(())
    );
    assert_eq!(
        admit_from(&env, "plugin/notes", &tools, "git", "add_worktree"),
        Ok(())
    );
}

#[test]
fn git_consent_does_not_let_a_plugin_run_commands() {
    let env = TestEnv::new();
    let tools = ["exec:run", "git:write", CONSENT_GIT];
    assert_eq!(
        admit_from(&env, "plugin/notes", &tools, "exec", "run"),
        Err("h7/denied".to_string())
    );
}

#[test]
fn a_user_thread_naming_a_consent_tool_keeps_the_i0_ceiling() {
    let env = TestEnv::new();
    let tools = ["exec:run", CONSENT_EXEC];
    assert_eq!(
        admit_from(&env, "thread/t1", &tools, "exec", "run"),
        Err("h7/denied".to_string())
    );
}

#[test]
fn every_tool_leaves_out_the_consent_tools() {
    assert!(!Tools::All.allows(CONSENT_EXEC));
    assert!(!Tools::All.allows(CONSENT_GIT));
}

/// The I1 rule over `GRANTS` (contract spec 7.2): a call has a consent
/// tool exactly when its schema is I0 and the grantable scope that holds
/// it asks for consent, and the tool is a named-only `consent:<service>`.
#[test]
fn a_consented_scope_admits_its_i0_calls_at_i1() {
    let mut found = Vec::new();
    for m in registry::METHODS {
        let tool = h7_services_host::consent_tool(m.service, m.method);
        let (service, scope) = m.requires.tool.split_once(':').unwrap_or_default();
        let scope = registry::grant(service).and_then(|g| g.scope(scope));
        let consented = scope.is_some_and(|s| {
            s.grantable
                && !matches!(s.consent, rt::Consent::None)
                && s.methods
                    .contains(&format!("{}.{}", m.service, m.method).as_str())
        });
        let named = h7_identity::is_named_only(&format!("consent:{service}"));
        let want = m.requires.isolation == rt::Isolation::I0 && consented && named;
        assert_eq!(tool.is_some(), want, "{}.{}", m.service, m.method);
        if let Some(tool) = tool {
            assert_eq!(tool, format!("consent:{service}"));
            found.push(format!("{}.{}", m.service, m.method));
        }
    }
    for call in ["exec.run", "git.add_worktree", "git.fetch"] {
        assert!(found.iter().any(|f| f == call), "{call}: {found:?}");
    }
}

#[test]
fn a_scope_no_plugin_may_hold_gives_no_consent_tool() {
    // thread.init is I0, but thread:init is not grantable.
    assert_eq!(h7_services_host::consent_tool("thread", "init"), None);
    // workspace.open is I0 in a consented scope, but no consent tool is
    // minted for workspace.
    assert_eq!(h7_services_host::consent_tool("workspace", "open"), None);
}

#[test]
fn the_context_resolves_paths_through_the_warden() {
    let env = TestEnv::new();
    std::fs::write(env.root().join("a.txt"), "x").unwrap();
    let ctx = env.i1(&["files:read"]);
    let p = ctx.resolve_one("a.txt", false).unwrap();
    assert!(p.is_absolute() && p.ends_with("a.txt"));
    assert_eq!(
        ctx.resolve_one("../escape.txt", false).unwrap_err().code,
        "h7/path_outside_workspace"
    );
    assert_eq!(ctx.workspace_root().unwrap(), env.root());
    assert_eq!(
        env.ctx("plugin/notes", env.limits(Level::I1, &["*"], false))
            .plugin_name(),
        Some("notes")
    );
    assert_eq!(ctx.plugin_name(), None);
    // Taint (spec 8, written in 0.6.0): a plugin caller's call carries PLUGIN,
    // and a path outside the workspace that I0 may open carries OUTSIDE_WORKSPACE.
    assert!(
        env.ctx("plugin/notes", env.limits(Level::I1, &["*"], false))
            .taint()
            .contains(h7_warden::Taint::PLUGIN)
    );
    assert!(ctx.taint().is_clean());
    let trusted = env.i0(&["files:read"]);
    let outside = env.dir.path().join("elsewhere.txt");
    std::fs::write(&outside, "x").unwrap();
    trusted
        .resolve_one(&outside.to_string_lossy(), false)
        .unwrap();
    assert!(
        trusted
            .taint()
            .contains(h7_warden::Taint::OUTSIDE_WORKSPACE)
    );
}
