#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The approvals service's deny and ask rules as the gate applies them
//! (G8): the matcher 0.5's approvals plugin ran, now in core.

use std::path::Path;

use h7_services_api::pb::approvals::Rule;
use h7_threads::approval::gate::Narrow;
use h7_threads::approval::narrow::{MAX_GLOB_CELLS, glob, narrow};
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
        Narrow::Pass,
        "the tool must match too"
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
