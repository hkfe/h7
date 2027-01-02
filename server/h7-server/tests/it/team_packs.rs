#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Team pack rules at the gate (plugin API v3 17.7): a pack's deny rule,
//! once accepted, denies the same call on Claude and on Codex, and does
//! nothing before.

use std::collections::BTreeSet;
use std::path::Path;

use h7_plugins_host::folders::{self, Trust};
use h7_plugins_host::packs::{self, Have};
use h7_services_api::pb::approvals::Rule;
use h7_threads::approval::gate::Narrow;
use h7_threads::approval::narrow::narrow;
use serde_json::{Value, json};

const PACK: &str = "[approvals]\ndeny = [\"run(git push*)\", \"edit(**/.env)\"]\n";

fn root() -> &'static Path {
    Path::new("/repo")
}

/// The pack's rules for the gate, after the person accepted `accepted`.
fn rules_after(accepted: &[&str]) -> Vec<Rule> {
    let p = folders::parse(PACK, None);
    let asked = packs::review(&p, None, &|_: &str| Have::None);
    let mut trust = Trust::default();
    let accepted: BTreeSet<String> = accepted.iter().map(|s| s.to_string()).collect();
    trust.record(root(), &p, &asked, &accepted);
    packs::accepted_rules(&p, trust.get(root()), root())
}

/// A push as Claude and as Codex send it.
fn pushes() -> [(&'static str, &'static str, Value); 2] {
    let command = "git push origin main";
    [
        ("claude", "Bash", json!({ "command": command })),
        (
            "codex",
            "Bash",
            json!({ "command": command, "cwd": "/repo" }),
        ),
    ]
}

/// A change to `.env` as Claude and as Codex send it.
fn env_edits() -> [(&'static str, &'static str, Value); 2] {
    [
        (
            "claude",
            "Edit",
            json!({ "file_path": "/repo/.env", "old_string": "a", "new_string": "b" }),
        ),
        (
            "codex",
            "Patch",
            json!({"changes": [{"path": "/repo/.env", "kind": {"type": "update", "move_path": null}}]}),
        ),
    ]
}

#[test]
fn a_pack_deny_rule_denies_the_same_call_on_claude_and_codex() {
    let rules = rules_after(&["deny:run(git push*)", "deny:edit(**/.env)"]);
    for (backend, tool, input) in pushes() {
        assert_eq!(
            narrow(&rules, tool, &input, root(), false),
            Narrow::Deny {
                reason: "matches run(git push*)".into()
            },
            "{backend}"
        );
    }
    for (backend, tool, input) in env_edits() {
        assert_eq!(
            narrow(&rules, tool, &input, root(), false),
            Narrow::Deny {
                reason: "matches edit(**/.env)".into()
            },
            "{backend}"
        );
    }
    let ls = json!({ "command": "ls" });
    assert_eq!(narrow(&rules, "Bash", &ls, root(), false), Narrow::Pass);
}

#[test]
fn a_pack_rule_does_nothing_before_it_is_accepted() {
    let p = folders::parse(PACK, None);
    assert!(packs::accepted_rules(&p, None, root()).is_empty());
    let declined = rules_after(&[]);
    assert!(declined.is_empty());
    for (backend, tool, input) in pushes() {
        assert_eq!(
            narrow(&declined, tool, &input, root(), false),
            Narrow::Pass,
            "{backend}"
        );
    }
}
