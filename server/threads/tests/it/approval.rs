#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 4: the ported gate with async hooks, typed rule errors and
//! kept rules (session, folder, global, config).

use std::path::Path;
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_threads::ThreadError;
use h7_threads::approval::gate::{
    ApprovalHooks, Final, GateRequest, Narrow, NoHooks, OfferChoice, RuleScope, Verdicts,
    ask_hooks, compose,
};
use h7_threads::approval::kept::{
    ApprovalsConfig, KeptRules, SharedRules, eligible, everywhere_ok, offer,
};
use h7_threads::approval::rules::Rule;
use h7_threads::codes;
use serde_json::json;

fn request(cwd: &Path) -> GateRequest {
    GateRequest {
        thread: "h7://you/laptop/thread/1".parse::<Address>().unwrap(),
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "cargo test"}),
        cwd: cwd.to_path_buf(),
        agent_id: None,
        tool_use_id: None,
        mode: "default".into(),
        eligible: vec![],
        offer: None,
    }
}

struct Slow(Duration, Narrow);

impl ApprovalHooks for Slow {
    fn active(&self, _cwd: &Path) -> bool {
        true
    }
    fn decide(&self, _req: GateRequest, _deadline: Duration) -> BoxFuture<'static, Verdicts> {
        let (wait, narrow) = (self.0, self.1.clone());
        Box::pin(async move {
            tokio::time::sleep(wait).await;
            Verdicts {
                answers: vec![("p".into(), narrow, OfferChoice::default())],
                ..Verdicts::default()
            }
        })
    }
}

#[tokio::test(start_paused = true)]
async fn hooks_answer_within_the_deadline_or_count_as_missing() {
    let dir = tempfile::tempdir().unwrap();
    let fast = ask_hooks(
        &Slow(Duration::from_millis(10), Narrow::Pass),
        request(dir.path()),
    )
    .await;
    assert_eq!(fast.unwrap().answers[0].1, Narrow::Pass);
    let late = ask_hooks(
        &Slow(Duration::from_secs(5), Narrow::Pass),
        request(dir.path()),
    )
    .await;
    assert_eq!(late, None, "past GATE_DEADLINE the gate asks");
    let none = ask_hooks(&NoHooks, request(dir.path())).await;
    assert_eq!(
        none,
        Some(Verdicts::default()),
        "no active hook: every hook passed"
    );
}

#[test]
fn a_rule_allows_only_when_every_hook_passed() {
    let rule = Rule::parse_spec("Bash(cargo test)").unwrap();
    let kept = KeptRules {
        session: vec![rule],
        config: vec![],
    };
    let dir = tempfile::tempdir().unwrap();
    let shared = SharedRules::open(dir.path().join("rules.json"));
    let input = json!({"command": "cargo test"});
    let el = eligible(&kept, &shared, dir.path(), "Bash", &input);
    assert_eq!(el.len(), 1);
    assert_eq!(el[0].scope, RuleScope::Session);
    let got = compose(&el, offer("Bash", &input, true), Some(&Verdicts::default()));
    assert!(
        matches!(
            got,
            Final::Allow {
                scope: RuleScope::Session,
                ..
            }
        ),
        "{got:?}"
    );
    let other = json!({"command": "cargo publish"});
    assert!(eligible(&kept, &shared, dir.path(), "Bash", &other).is_empty());
}

#[test]
fn rule_errors_are_typed_and_coded() {
    let err = Rule::parse_spec("Bash(a && b)").unwrap_err();
    assert_eq!(err.spec, "Bash(a && b)");
    let e: ThreadError = err.into();
    assert_eq!(e.code(), codes::RULE_INVALID);
    let (kept, bad) =
        KeptRules::from_config(&["Glob".into(), "Edit".into(), "WebFetch(docs.rs)".into()]);
    assert_eq!(kept.config.len(), 2);
    assert_eq!(bad.len(), 1, "Edit names no folder");
}

#[test]
fn folder_and_global_rules_persist_and_apply_by_folder() {
    let home = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let path = home.path().join("threads").join("rules.json");
    let shared = SharedRules::open(path.clone());
    shared
        .add(
            RuleScope::Folder,
            a.path(),
            Rule::parse_spec("Bash(cargo test)").unwrap(),
        )
        .unwrap();
    shared
        .add(
            RuleScope::Global,
            a.path(),
            Rule::parse_spec("Glob").unwrap(),
        )
        .unwrap();
    let reopened = SharedRules::open(path);
    let (folder_a, global) = reopened.scoped(a.path());
    assert_eq!(folder_a.len(), 1);
    assert_eq!(global, vec![Rule::Tool("Glob".into())]);
    let (folder_b, _) = reopened.scoped(b.path());
    assert!(
        folder_b.is_empty(),
        "a folder rule applies in its folder only"
    );
    let kept = KeptRules::default();
    let el = eligible(
        &kept,
        &reopened,
        a.path(),
        "Bash",
        &json!({"command": "cargo test"}),
    );
    assert_eq!(el[0].scope, RuleScope::Folder);
}

#[test]
fn a_session_or_config_scope_is_not_written_to_the_file() {
    let home = tempfile::tempdir().unwrap();
    let shared = SharedRules::open(home.path().join("rules.json"));
    let err = shared
        .add(RuleScope::Session, home.path(), Rule::Tool("Glob".into()))
        .unwrap_err();
    assert_eq!(err.code(), codes::RULE_INVALID);
    assert!(!home.path().join("rules.json").exists());
}

#[test]
fn a_corrupt_file_allows_nothing_and_is_never_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("rules.json");
    std::fs::write(&path, "{ not json").unwrap();
    let shared = SharedRules::open(path.clone());
    assert!(shared.error().is_some());
    assert_eq!(shared.scoped(home.path()), (vec![], vec![]));
    let err = shared
        .add(RuleScope::Global, home.path(), Rule::Tool("Glob".into()))
        .unwrap_err();
    assert_eq!(err.code(), codes::RULE_SAVE_FAILED);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

#[test]
fn a_file_with_one_bad_rule_is_refused_whole_and_copied_aside_once() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("rules.json");
    let text = r#"{"format":1,"global":[{"tool":"Glob"},{"tool":"Bash"}]}"#; // a whole shell is not a rule H7 keeps
    std::fs::write(&path, text).unwrap();
    let shared = SharedRules::open(path.clone());
    assert!(
        shared.error().is_some(),
        "0.5 rejects the whole file, never skips a rule quietly"
    );
    assert_eq!(shared.scoped(home.path()), (vec![], vec![]));
    let _again = SharedRules::open(path.clone());
    let copies: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("rules.json.bad-")
        })
        .collect();
    assert_eq!(
        copies.len(),
        1,
        "one copy aside, however often it is opened"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "never written over"
    );
}

#[test]
fn a_newer_format_or_a_relative_global_file_rule_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let newer = home.path().join("newer.json");
    std::fs::write(&newer, r#"{"format":2,"global":[{"tool":"Glob"}]}"#).unwrap();
    let shared = SharedRules::open(newer.clone());
    assert!(shared.error().is_some(), "format 2 is newer than this H7's");
    assert!(
        shared
            .add(RuleScope::Global, home.path(), Rule::Tool("Grep".into()))
            .is_err()
    );
    assert!(
        std::fs::read_to_string(&newer)
            .unwrap()
            .contains("\"format\":2"),
        "a newer file is never overwritten"
    );
    let relative = home.path().join("relative.json");
    std::fs::write(
        &relative,
        r#"{"format":1,"global":[{"files":{"tool":"Edit","dir":"src"}}]}"#,
    )
    .unwrap();
    assert!(
        SharedRules::open(relative).error().is_some(),
        "a global file rule must name an absolute folder"
    );
}

#[test]
fn add_refuses_a_rule_h7_would_not_keep() {
    let home = tempfile::tempdir().unwrap();
    let shared = SharedRules::open(home.path().join("rules.json"));
    let bad = Rule::Tool("Bash".into()); // a whole shell (0.5's own example)
    assert!(!bad.is_valid());
    let err = shared.add(RuleScope::Folder, home.path(), bad).unwrap_err();
    assert_eq!(err.code(), codes::RULE_INVALID);
    assert!(!home.path().join("rules.json").exists());
}

#[test]
fn approvals_config_reads_allow_and_the_prompt_timeout() {
    let none = ApprovalsConfig::from_toml("[limits]\nmailbox = 8\n").unwrap();
    assert_eq!(none, ApprovalsConfig::default());
    assert_eq!(none.prompt_timeout, Duration::from_secs(600));
    let some = ApprovalsConfig::from_toml(
        "[approvals]\nallow = [\"Glob\", \"Bash(cargo test)\"]\nprompt_timeout_s = 30\n",
    )
    .unwrap();
    assert_eq!(
        some.allow,
        vec!["Glob".to_string(), "Bash(cargo test)".to_string()]
    );
    assert_eq!(some.prompt_timeout, Duration::from_secs(30));
    let err = ApprovalsConfig::from_toml("[approvals]\nprompt_timeout_s = 0\n").unwrap_err();
    assert_eq!(err.code(), codes::RULE_INVALID);
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        ApprovalsConfig::load(home.path()).unwrap(),
        ApprovalsConfig::default(),
        "no config.toml: defaults"
    );
}

#[test]
fn offers_name_only_scopes_the_rule_means_the_same_in() {
    let input = json!({"changes": [{"path": "src/a.rs"}]});
    let patch = offer("Patch", &input, true).unwrap();
    assert_eq!(
        patch.scopes,
        vec![RuleScope::Session, RuleScope::Folder],
        "a Patch rule is never global"
    );
    assert!(!everywhere_ok(&patch.rule));
    let glob = offer("Glob", &json!({}), false).unwrap();
    assert_eq!(
        glob.scopes,
        vec![RuleScope::Session],
        "without a home, session only"
    );
    assert_eq!(offer("AskUserQuestion", &json!({}), true), None);
}

#[test]
fn a_rule_kept_on_claude_applies_after_a_swap_to_codex() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let shared = SharedRules::open(home.path().join("threads").join("rules.json"));
    let file = dir.path().join("src").join("a.rs");
    let file = file.to_string_lossy();

    // Claude asked to edit a file and the person kept the folder rule.
    let claude = json!({"file_path": file, "old_string": "a", "new_string": "b"});
    let kept = offer("Edit", &claude, true).unwrap();
    assert_eq!(kept.rule.tool(), "edit", "kept in the kind form");
    shared
        .add(RuleScope::Folder, dir.path(), kept.rule.clone())
        .unwrap();
    let reopened = SharedRules::open(home.path().join("threads").join("rules.json"));
    assert_eq!(reopened.scoped(dir.path()).0, vec![kept.rule]);

    // The thread moved to Codex: its patch of the same folder is allowed.
    let other = dir.path().join("src").join("b.rs");
    let codex = json!({"changes": [{"path": other.to_string_lossy(), "kind": {"type": "update", "move_path": null}}]});
    let none = KeptRules::default();
    let el = eligible(&none, &reopened, dir.path(), "Patch", &codex);
    assert_eq!(el.len(), 1, "{el:?}");
    assert_eq!(el[0].scope, RuleScope::Folder);

    // A shell rule kept on Claude allows the same command from any shell.
    let bash = json!({"command": "cargo test -p x"});
    let session = KeptRules {
        session: vec![offer("Bash", &bash, true).unwrap().rule],
        config: vec![],
    };
    for (tool, input) in [
        ("Bash", json!({"command": "cargo test", "cwd": "/w"})),
        ("PowerShell", json!({"command": "cargo test"})),
    ] {
        assert_eq!(
            eligible(&session, &reopened, dir.path(), tool, &input).len(),
            1,
            "{tool}"
        );
    }
}

#[test]
fn a_rule_kept_by_name_before_reads_as_its_kind() {
    let home = tempfile::tempdir().unwrap();
    let shared = SharedRules::open(home.path().join("rules.json"));
    let kept = KeptRules {
        session: vec![Rule::parse_spec("Bash(cargo test)").unwrap()],
        config: vec![Rule::parse_spec("Write(src)").unwrap()],
    };
    let cwd = home.path();
    let ps = json!({"command": "cargo test"});
    assert_eq!(eligible(&kept, &shared, cwd, "PowerShell", &ps).len(), 1);
    let edit = json!({"file_path": "src/a.rs"});
    assert_eq!(eligible(&kept, &shared, cwd, "Edit", &edit).len(), 1);
    let codex = json!({"changes": [{"path": "src/a.rs", "kind": {"type": "update"}}]});
    assert_eq!(eligible(&kept, &shared, cwd, "Patch", &codex).len(), 1);
    let read = json!({"file_path": "src/a.rs"});
    assert!(eligible(&kept, &shared, cwd, "Read", &read).is_empty());
}
