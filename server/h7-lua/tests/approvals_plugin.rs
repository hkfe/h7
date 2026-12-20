//! The default `approvals` plugin (`plugin-registry/approvals`): deny and
//! ask lists from config.toml, on top of the gate. With nothing set it
//! registers no hook, so approvals never wait for plugins.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_core::gate::{Eligible, GateRequest, Narrow, Offer, OfferChoice, RuleScope, Verdicts};
use h7_core::{Core, Rule};
use h7_lua::{Scripts, Setup};
use serde_json::{Value, json};

fn plugin() -> &'static str {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/approvals/init.luau");
    Box::leak(fs::read_to_string(file).unwrap().into_boxed_str())
}

/// The plugin, loaded with `config` as the home's config.toml.
fn load(config: &str) -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("config.toml"), config).unwrap();
    let core = Core::new(home, temp.path().join("claude")).unwrap();
    let scripts = Scripts::load_with(Setup {
        bundled: vec![("approvals.luau", plugin())],
        core: Some(Arc::new(core)),
        ..Setup::default()
    });
    (temp, scripts)
}

fn request(tool: &str, input: Value) -> GateRequest {
    let rule = Rule::for_request(tool, &input);
    let eligible = (rule.clone().into_iter())
        .map(|rule| Eligible {
            label: rule.label(),
            rule,
            scope: RuleScope::Session,
        })
        .collect();
    GateRequest {
        session_id: "s1-1".into(),
        request_id: "r1".into(),
        generation: 1,
        tool: tool.into(),
        input,
        cwd: PathBuf::from("."),
        agent_id: None,
        mode: "default".into(),
        eligible,
        offer: rule.map(|rule| Offer {
            label: rule.label(),
            rule,
            scopes: vec![RuleScope::Session],
        }),
    }
}

fn ask(scripts: &mut Scripts, tool: &str, input: Value) -> Verdicts {
    let mut verdicts = Verdicts::default();
    let until = Instant::now() + Duration::from_secs(2);
    scripts.approvals(&request(tool, input), None, until, &mut verdicts);
    verdicts
}

const LISTS: &str = r#"
[plugins.approvals]
deny = ["Bash(rm -rf *)", "Write(**/.env)", "Edit(**/.env)"]
ask = ["Bash(git push*)", "WebFetch(*.internal)"]
"#;

#[test]
fn with_nothing_set_it_registers_no_hook() {
    let (_temp, mut scripts) = load("");
    assert_eq!(scripts.take_output(), []);
    assert_eq!(scripts.guards(), (0, vec![]));
}

#[test]
fn a_denied_file_is_refused_with_the_pattern() {
    let (_temp, mut scripts) = load(LISTS);
    assert_eq!(scripts.take_output(), []);
    assert_eq!(scripts.guards().0, 1);
    let v = ask(
        &mut scripts,
        "Write",
        json!({"file_path": "/repo/app/.env"}),
    );
    assert_eq!(
        v.answers[0].1,
        Narrow::Deny {
            reason: "matches Write(**/.env)".into()
        }
    );
    // `**/` also matches no folder at all.
    let v = ask(&mut scripts, "Edit", json!({"file_path": ".env"}));
    assert!(matches!(v.answers[0].1, Narrow::Deny { .. }));
    let v = ask(
        &mut scripts,
        "Write",
        json!({"file_path": "/repo/app/.envrc"}),
    );
    assert_eq!(v.answers[0].1, Narrow::Pass);
}

#[test]
fn an_ask_pattern_turns_a_rule_allow_into_a_question() {
    let (_temp, mut scripts) = load(LISTS);
    let v = ask(
        &mut scripts,
        "Bash",
        json!({"command": "git push origin main"}),
    );
    assert_eq!(v.answers[0].1, Narrow::Ask);
    // Part of a compound command counts too.
    let v = ask(
        &mut scripts,
        "Bash",
        json!({"command": "cargo test && git push"}),
    );
    assert_eq!(v.answers[0].1, Narrow::Ask);
    let v = ask(&mut scripts, "Bash", json!({"command": "git status"}));
    assert_eq!(v.answers[0].1, Narrow::Pass);
    let v = ask(
        &mut scripts,
        "WebFetch",
        json!({"url": "https://user@wiki.corp.internal:8443/page"}),
    );
    assert_eq!(v.answers[0].1, Narrow::Ask);
    let v = ask(
        &mut scripts,
        "WebFetch",
        json!({"url": "https://docs.rs/serde"}),
    );
    assert_eq!(v.answers[0].1, Narrow::Pass);
}

#[test]
fn a_bare_tool_name_matches_every_call() {
    let (_temp, mut scripts) = load("[plugins.approvals]\ndeny = [\"NotebookEdit\"]\n");
    let v = ask(
        &mut scripts,
        "NotebookEdit",
        json!({"notebook_path": "a.ipynb"}),
    );
    assert!(matches!(v.answers[0].1, Narrow::Deny { .. }));
    let v = ask(&mut scripts, "Read", json!({"file_path": "a.ipynb"}));
    assert_eq!(v.answers[0].1, Narrow::Pass);
}

#[test]
fn offer_scopes_limit_where_dont_ask_again_keeps_a_rule() {
    let (_temp, mut scripts) =
        load("[plugins.approvals]\noffer_scopes = [\"session\", \"nowhere\"]\n");
    let v = ask(&mut scripts, "Bash", json!({"command": "cargo test"}));
    assert_eq!(v.answers[0].1, Narrow::Pass);
    assert_eq!(
        v.answers[0].2,
        OfferChoice {
            suppress: false,
            scopes: Some(vec![RuleScope::Session]),
        }
    );
}

#[test]
fn lists_added_later_apply_from_the_next_message() {
    let (temp, mut scripts) = load("");
    assert_eq!(scripts.guards().0, 0);
    fs::write(temp.path().join("h7").join("config.toml"), LISTS).unwrap();
    scripts.dispatch(&json!({"kind": "user", "text": "hi"}), None);
    assert_eq!(scripts.guards().0, 1);
    let v = ask(&mut scripts, "Bash", json!({"command": "rm -rf /"}));
    assert!(matches!(v.answers[0].1, Narrow::Deny { .. }));
}

#[test]
fn notebooks_hosts_and_globs_match_as_documented() {
    let (_temp, mut scripts) = load(
        r#"
[plugins.approvals]
deny = ["NotebookEdit(**/*.ipynb)", "WebFetch(*.Internal)", "Bash(echo **/report)", "Read(?.txt)"]
"#,
    );
    let deny = |v: &Verdicts| matches!(v.answers[0].1, Narrow::Deny { .. });
    // A notebook's path is `notebook_path`, whatever `file_path` says.
    let v = ask(
        &mut scripts,
        "NotebookEdit",
        json!({"notebook_path": "/w/a.ipynb", "file_path": 3}),
    );
    assert!(deny(&v));
    let v = ask(
        &mut scripts,
        "NotebookEdit",
        json!({"notebook_path": "/w/a.py", "file_path": "/w/a.ipynb"}),
    );
    assert!(!deny(&v));
    // Hosts are matched in any case.
    let v = ask(
        &mut scripts,
        "WebFetch",
        json!({"url": "https://wiki.internal/x"}),
    );
    assert!(deny(&v));
    // `**/` drops a folder only in paths.
    let v = ask(&mut scripts, "Bash", json!({"command": "echo report"}));
    assert!(!deny(&v));
    let v = ask(&mut scripts, "Bash", json!({"command": "echo a/b/report"}));
    assert!(deny(&v));
    // `?` is one character, not one byte.
    let v = ask(&mut scripts, "Read", json!({"file_path": "é.txt"}));
    assert!(deny(&v));
    let v = ask(&mut scripts, "Read", json!({"file_path": "ab.txt"}));
    assert!(!deny(&v));
}

#[test]
fn many_stars_stay_quick() {
    let (_temp, mut scripts) = load(
        r#"
[plugins.approvals]
deny = ["Bash(*a*a*a*a*a*a*a*a*b)"]
"#,
    );
    let begun = Instant::now();
    // Tried naively, this pattern takes billions of steps on 60 `a`s.
    let command = "a".repeat(60);
    let v = ask(&mut scripts, "Bash", json!({ "command": command }));
    assert_eq!(v.answers[0].1, Narrow::Pass);
    assert!(begun.elapsed() < Duration::from_secs(2));
}
