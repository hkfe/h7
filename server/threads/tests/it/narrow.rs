#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The approvals service's deny and ask rules as the gate applies them
//! (G8): the matcher 0.5's approvals plugin ran, now in core.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::approvals::Rule;
use h7_threads::approval::gate::{ApprovalHooks, GateRequest, Narrow};
use h7_threads::approval::narrow::{
    ApprovalRules, MAX_GLOB_CELLS, RulesSource, backend_bound, glob, narrow,
};
use serde_json::{Value, json};

fn rule(tool: &str, pattern: &str, decision: &str) -> Rule {
    Rule {
        id: format!("{tool}-{pattern}-{decision}"),
        tool: tool.into(),
        pattern: pattern.into(),
        decision: decision.into(),
        ..Rule::default()
    }
}

fn cwd() -> &'static Path {
    Path::new(if cfg!(windows) { "C:\\proj" } else { "/proj" })
}

fn says(rules: &[Rule], tool: &str, input: Value) -> Narrow {
    narrow(rules, tool, &input, cwd(), false)
}

fn deny(why: &str) -> Narrow {
    Narrow::Deny {
        reason: format!("matches {why}"),
    }
}

#[test]
fn globs_match_as_0_5_did() {
    let rows: [(&str, &str, bool, bool); 12] = [
        ("cargo *", "cargo test", false, true),
        ("cargo *", "npm test", false, false),
        ("src/*.rs", "src/a.rs", true, true),
        ("src/*.rs", "src/x/a.rs", true, false),
        ("src/**/*.rs", "src/a.rs", true, true),
        ("src/**/*.rs", "src/x/y/a.rs", true, true),
        ("**/.env", "/proj/.env", true, true),
        ("a?c", "abc", false, true),
        ("a?c", "a/c", true, false),
        ("*", "a/b", false, true),
        ("*", "a/b", true, false),
        ("mcp__h7__*", "mcp__h7__git_status", false, true),
    ];
    for (pat, text, path, want) in rows {
        assert_eq!(
            glob(pat, text, path),
            Some(want),
            "{pat} on {text} (path {path})"
        );
    }
    // Many stars stay quick: each position is tried once.
    let stars = "*a".repeat(30);
    assert_eq!(glob(&stars, &"b".repeat(200), false), Some(false));
}

#[test]
fn a_pair_too_big_to_weigh_is_asked_about_never_passed() {
    let huge = "x".repeat(MAX_GLOB_CELLS);
    assert_eq!(glob("*y*", &huge, false), None);
    let rules = [rule("Bash", "*y*", "deny")];
    assert_eq!(
        says(&rules, "Bash", json!({ "command": huge })),
        Narrow::Ask
    );
}

#[test]
fn a_host_rule_covers_every_port_of_the_host() {
    let rules = [rule("WebFetch", "*.example.com", "deny")];
    assert_eq!(
        says(
            &rules,
            "WebFetch",
            json!({"url": "https://a.example.com:8443/x"})
        ),
        deny("WebFetch(*.example.com)")
    );
}

#[test]
fn a_deny_rule_denies_a_command_or_any_part_of_it() {
    let rules = [rule("Bash", "rm -rf *", "deny")];
    assert_eq!(
        says(&rules, "Bash", json!({"command": "rm -rf /tmp/x"})),
        deny("Bash(rm -rf *)")
    );
    assert_eq!(
        says(&rules, "Bash", json!({"command": "ls; rm -rf /"})),
        deny("Bash(rm -rf *)")
    );
    assert_eq!(says(&rules, "Bash", json!({"command": "ls"})), Narrow::Pass);
    assert_eq!(
        says(&rules, "PowerShell", json!({"command": "rm -rf /"})),
        deny("Bash(rm -rf *)"),
        "Bash reads as run: every shell"
    );
    assert_eq!(
        says(&rules, "Grep", json!({"pattern": "rm -rf x"})),
        Narrow::Pass,
        "the kind must match too"
    );
}

#[test]
fn deny_wins_over_ask_and_allow_rules_are_not_applied() {
    let rules = [
        rule("Bash", "*", "ask"),
        rule("Bash", "git push*", "deny"),
        rule("Bash", "*", "allow"),
    ];
    assert_eq!(
        says(&rules, "Bash", json!({"command": "git push"})),
        deny("Bash(git push*)")
    );
    assert_eq!(says(&rules, "Bash", json!({"command": "ls"})), Narrow::Ask);
    let only_allow = [rule("Bash", "*", "allow")];
    assert_eq!(
        says(&only_allow, "Bash", json!({"command": "ls"})),
        Narrow::Pass
    );
}

#[test]
fn a_file_rule_matches_the_path_as_given_and_from_the_threads_folder() {
    let rules = [rule("Edit", "/proj/secrets/*", "deny")];
    let full = if cfg!(windows) {
        rule("Edit", "C:/proj/secrets/*", "deny")
    } else {
        rule("Edit", "/proj/secrets/*", "deny")
    };
    assert_eq!(
        says(
            std::slice::from_ref(&full),
            "Edit",
            json!({"file_path": "secrets/key.pem"})
        ),
        Narrow::Deny {
            reason: format!("matches Edit({})", full.pattern)
        },
        "a relative path is also read from the thread's folder"
    );
    assert_eq!(
        says(&rules, "Edit", json!({"file_path": "/proj/src/a.rs"})),
        Narrow::Pass
    );
    // A path rule's `*` stays in one folder.
    assert_eq!(
        says(
            &rules,
            "Edit",
            json!({"file_path": "/proj/secrets/a/b.pem"})
        ),
        Narrow::Pass
    );
}

#[test]
fn on_windows_paths_ignore_case_and_backslashes() {
    let rules = [rule("Write", "C:\\Proj\\*.env", "deny")];
    let input = json!({"file_path": "c:\\proj\\.env"});
    assert_eq!(
        narrow(&rules, "Write", &input, Path::new("C:\\proj"), true),
        deny("Write(C:\\Proj\\*.env)")
    );
}

#[test]
fn a_web_rule_matches_the_host_in_any_case() {
    let rules = [rule("WebFetch", "*.example.com", "ask")];
    assert_eq!(
        says(
            &rules,
            "WebFetch",
            json!({"url": "https://API.Example.com/x"})
        ),
        Narrow::Ask
    );
    assert_eq!(
        says(&rules, "WebFetch", json!({"url": "https://other.org/"})),
        Narrow::Pass
    );
}

#[test]
fn a_codex_change_is_checked_against_file_rules_and_asked_when_its_files_are_unknown() {
    let rules = [rule("Edit", "/proj/locked/*", "deny")];
    let change = json!({"changes": [{"path": "/proj/locked/a.rs", "kind": {"type": "update"}}]});
    assert_eq!(says(&rules, "Patch", change), deny("Edit(/proj/locked/*)"));
    let moved =
        json!({"changes": [{"path": "/proj/a.rs", "kind": {"move_path": "/proj/locked/a.rs"}}]});
    assert_eq!(says(&rules, "Patch", moved), deny("Edit(/proj/locked/*)"));
    assert_eq!(says(&rules, "Patch", json!({})), Narrow::Ask);
}

/// The same calls as Claude, Codex and an ACP agent send them.
fn backends(command: &str) -> [(&'static str, &'static str, Value); 3] {
    [
        ("claude", "Bash", json!({ "command": command })),
        (
            "codex",
            "Bash",
            json!({ "command": command, "cwd": "/proj" }),
        ),
        (
            "acp",
            "Bash",
            json!({ "command": command, "title": command }),
        ),
    ]
}

fn edits(path: &str) -> [(&'static str, &'static str, Value); 3] {
    [
        (
            "claude",
            "Edit",
            json!({ "file_path": path, "old_string": "a", "new_string": "b" }),
        ),
        (
            "codex",
            "Patch",
            json!({"changes": [{"path": path, "kind": {"type": "update", "move_path": null}}]}),
        ),
        ("acp", "Edit", json!({ "file_path": path, "title": "Edit" })),
    ]
}

#[test]
fn a_name_rule_and_its_kind_rule_deny_the_same_call_on_every_backend() {
    for tool in ["Bash", "run"] {
        let rules = [rule(tool, "rm -rf *", "deny")];
        for (backend, name, input) in backends("rm -rf /tmp/x") {
            assert_eq!(
                says(&rules, name, input),
                deny(&format!("{tool}(rm -rf *)")),
                "{tool} on {backend}"
            );
        }
        for (backend, name, input) in backends("ls") {
            assert_eq!(
                says(&rules, name, input),
                Narrow::Pass,
                "{tool} on {backend}"
            );
        }
    }
    for tool in ["Write", "edit"] {
        let rules = [rule(tool, "**/.env", "deny")];
        for (backend, name, input) in edits("/proj/.env") {
            assert_eq!(
                says(&rules, name, input),
                deny(&format!("{tool}(**/.env)")),
                "{tool} on {backend}"
            );
        }
        for (backend, name, input) in edits("/proj/src/a.rs") {
            assert_eq!(
                says(&rules, name, input),
                Narrow::Pass,
                "{tool} on {backend}"
            );
        }
    }
}

#[test]
fn kind_rules_match_their_kind_and_neutral_fields() {
    let create = [rule("create", "**/.env", "deny")];
    assert_eq!(
        says(&create, "Write", json!({"file_path": "/proj/.env"})),
        deny("create(**/.env)")
    );
    assert_eq!(
        says(&create, "Edit", json!({"file_path": "/proj/.env"})),
        Narrow::Pass,
        "an edit is not a create"
    );
    let added = json!({"changes": [{"path": "/proj/.env", "kind": {"type": "add"}}]});
    assert_eq!(says(&create, "Patch", added), deny("create(**/.env)"));

    let look = [rule("look", "**/secrets/**", "ask")];
    assert_eq!(
        says(&look, "Read", json!({"file_path": "/proj/secrets/k.pem"})),
        Narrow::Ask
    );
    assert_eq!(
        says(
            &look,
            "Grep",
            json!({"pattern": "x", "path": "/proj/secrets/a"})
        ),
        Narrow::Ask
    );
    assert_eq!(
        says(&look, "Edit", json!({"file_path": "/proj/secrets/k.pem"})),
        Narrow::Pass
    );

    let web = [rule("web", "*", "ask")];
    assert_eq!(says(&web, "WebSearch", json!({"query": "x"})), Narrow::Ask);
    assert_eq!(
        says(&web, "Bash", json!({"command": "curl x"})),
        Narrow::Pass
    );
    let agent = [rule("agent", "", "deny")];
    assert_eq!(
        says(&agent, "Task", json!({"description": "x"})),
        deny("agent()")
    );
}

#[test]
fn plugin_tools_are_named_as_h7_names_them() {
    let rules = [rule("github.create_issue", "*", "deny")];
    assert_eq!(
        says(&rules, "mcp__h7__github_create_issue", json!({})),
        deny("github.create_issue(*)")
    );
    assert_eq!(
        says(&rules, "mcp__h7__github_close_issue", json!({})),
        Narrow::Pass
    );
    let every = [rule("github.*", "*", "ask")];
    assert_eq!(
        says(&every, "mcp__h7__github_close_issue", json!({})),
        Narrow::Ask
    );
    assert_eq!(says(&every, "mcp__h7__git_status", json!({})), Narrow::Pass);
    let old = [rule("mcp__h7__github_*", "*", "ask")];
    assert_eq!(
        says(&old, "mcp__h7__github_close_issue", json!({})),
        Narrow::Ask
    );
}

#[test]
fn only_names_no_table_reads_are_backend_bound() {
    for tool in ["Grep", "Patch", "NotebookEdit", "WebFetch", "shell", "B*"] {
        assert!(backend_bound(&rule(tool, "*", "deny")), "{tool}");
    }
    for tool in [
        "Bash",
        "PowerShell",
        "Write",
        "Edit",
        "MultiEdit",
        "Read",
        "run",
        "edit",
        "create",
        "look",
        "web",
        "agent",
        "plan",
        "mcp",
        "other",
        "github.create_issue",
        "github.*",
        "mcp__h7__git_status",
        "*",
    ] {
        assert!(!backend_bound(&rule(tool, "*", "deny")), "{tool}");
    }
    // A bound name still matches that name only.
    let grep = [rule("Grep", "*", "ask")];
    assert_eq!(says(&grep, "Grep", json!({"pattern": "x"})), Narrow::Ask);
    assert_eq!(says(&grep, "Glob", json!({"pattern": "x"})), Narrow::Pass);
}

/// An ask rule only Claude's tool names: `Grep(*)`. The allow rule
/// `WebFetch(*)` is bound too, but allow rules are never applied, so it is
/// not reported.
struct BoundRules;

impl RulesSource for BoundRules {
    fn rules_for(&self, _folder: &Path) -> BoxFuture<'static, Option<Vec<Rule>>> {
        Box::pin(async {
            Some(vec![
                rule("WebFetch", "*", "allow"),
                rule("Grep", "*", "ask"),
                rule("run", "rm *", "deny"),
            ])
        })
    }
}

fn request(tool: &str, input: Value) -> GateRequest {
    GateRequest {
        thread: "h7://you/laptop/thread/1".parse::<Address>().unwrap(),
        request_id: "r1".into(),
        tool: tool.into(),
        input,
        cwd: cwd().to_path_buf(),
        agent_id: None,
        tool_use_id: None,
        mode: "default".into(),
        turn: 0,
        backend: String::new(),
        eligible: vec![],
        offer: None,
    }
}

#[tokio::test]
async fn a_backend_bound_rule_is_reported_once() {
    let hooks = ApprovalRules::new(Arc::new(BoundRules));
    let wait = Duration::from_secs(1);
    let first = hooks
        .decide(request("Bash", json!({"command": "ls"})), wait)
        .await;
    assert_eq!(first.backend_bound, ["Grep(*)"]);
    let again = hooks
        .decide(request("Grep", json!({"pattern": "x"})), wait)
        .await;
    assert!(again.backend_bound.is_empty(), "{:?}", again.backend_bound);
    assert_eq!(again.answers[0].1, Narrow::Ask, "it still matches Grep");
}
