#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 4: the ported gate with async hooks, typed rule errors and
//! kept rules (session, folder, global, config). Plugin API v3 V1.4:
//! plugins' `tool.check` in the gate, and one decision per call.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_threads::ThreadError;
use h7_threads::approval::gate::{
    ApprovalHooks, DECIDED_MAX, Decided, Eligible, Final, GateRequest, Narrow, NoHooks, Offer,
    OfferChoice, RuleScope, Verdicts, ask_hooks, compose,
};
use h7_threads::approval::kept::{
    ApprovalsConfig, KeptRules, SharedRules, eligible, everywhere_ok, offer,
};
use h7_threads::approval::narrow;
use h7_threads::approval::plugins::{GateHooks, HOST, PluginHooks, tool_check};
use h7_threads::approval::rules::Rule;
use h7_threads::codes;
use h7_threads::hooks::HookChains;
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
        turn: 2,
        backend: "codex".into(),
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

/// Until the accounts, `.codex` was a folder like any other: "don't ask
/// again" for an edit in a project's `.codex` wrote this rule.
#[test]
fn a_rule_for_a_codex_folder_from_before_does_not_break_the_others() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("rules.json");
    let text = r#"{"format":1,"folders":{},"global":[{"tool":"Glob"},{"files":{"tool":"Edit","dir":"/work/app/.codex"}}]}"#;
    std::fs::write(&path, text).unwrap();
    let shared = SharedRules::open(path);
    assert_eq!(shared.error(), None);
    assert!(
        shared
            .scoped(home.path())
            .1
            .contains(&Rule::Tool("Glob".into()))
    );
}

/// A plugin host whose `tool.check` chain answers `reply` (or never),
/// with `fail` as its holders' strictest `fail` choice, counting runs.
struct Chains {
    reply: Option<RunHookReply>,
    fail: Option<&'static str>,
    runs: Arc<AtomicUsize>,
}

impl Chains {
    fn answering(answers: Vec<HookAnswer>) -> Chains {
        Chains {
            reply: Some(RunHookReply {
                answers,
                ..RunHookReply::default()
            }),
            fail: Some("ask"),
            runs: Arc::default(),
        }
    }

    fn stuck(fail: &'static str) -> Chains {
        Chains {
            reply: None,
            fail: Some(fail),
            runs: Arc::default(),
        }
    }
}

impl HookChains for Chains {
    fn held(&self, _point: &str) -> usize {
        1
    }

    fn fail(&self, _point: &str) -> Option<String> {
        self.fail.map(String::from)
    }

    fn run(
        &self,
        _point: &'static HookInfo,
        _input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
        Box::pin(async move {
            match reply {
                Some(r) => Ok(r),
                None => std::future::pending().await,
            }
        })
    }
}

fn verdict(v: t::HookVerdict, reason: Option<&str>) -> t::HookVerdictOut {
    t::HookVerdictOut {
        verdict: v as i32,
        reason: reason.map(String::from),
        ..t::HookVerdictOut::default()
    }
}

fn said(plugin: &str, out: t::HookVerdictOut) -> HookAnswer {
    HookAnswer {
        plugin: plugin.into(),
        out: Some(out),
        ms: 4,
        code: None,
        lost: false,
    }
}

fn cargo_rule() -> Eligible {
    Eligible {
        rule: Rule::parse_spec("Bash(cargo test)").unwrap(),
        scope: RuleScope::Session,
        label: "cargo test".into(),
    }
}

fn cargo_offer() -> Offer {
    Offer {
        rule: Rule::parse_spec("Bash(cargo test)").unwrap(),
        label: "cargo test".into(),
        scopes: RuleScope::OFFERABLE.to_vec(),
    }
}

/// The gate's decision for `request` with a rule covering it, over the
/// approvals rules `rules` and plugins answering through `chains`.
async fn gate(rules: Arc<dyn ApprovalHooks>, chains: Chains) -> (Final, Option<Verdicts>) {
    let dir = tempfile::tempdir().unwrap();
    let hooks = GateHooks::new(rules, Arc::new(PluginHooks::new(Arc::new(chains))));
    let v = ask_hooks(&hooks, request(dir.path())).await;
    let got = compose(&[cargo_rule()], Some(cargo_offer()), v.as_ref());
    (got, v)
}

async fn plugins_only(chains: Chains) -> (Final, Option<Verdicts>) {
    gate(Arc::new(NoHooks), chains).await
}

#[tokio::test]
async fn a_plugin_deny_stops_the_tool_even_where_a_rule_allows() {
    let chains = Chains::answering(vec![said(
        "guard",
        verdict(t::HookVerdict::Deny, Some("tests are red")),
    )]);
    let (got, v) = plugins_only(chains).await;
    assert_eq!(
        got,
        Final::Deny {
            by: "guard".into(),
            reason: "tests are red".into()
        }
    );
    let rows = v.unwrap().hooked;
    assert_eq!(rows.len(), 1, "the deny is logged as thread.hooked");
    assert_eq!(rows[0].point, "tool.check");
    assert_eq!(rows[0].plugin, "guard");
}

#[tokio::test]
async fn a_plugin_ask_opens_the_approval_card() {
    let chains = Chains::answering(vec![said("guard", verdict(t::HookVerdict::Ask, None))]);
    let (got, _) = plugins_only(chains).await;
    assert_eq!(
        got,
        Final::Ask {
            offer: Some(cargo_offer())
        }
    );
}

#[tokio::test]
async fn a_plugin_pass_leaves_the_decision_as_it_was() {
    let chains = Chains::answering(vec![said("guard", verdict(t::HookVerdict::Pass, None))]);
    let (got, v) = plugins_only(chains).await;
    assert!(matches!(got, Final::Allow { .. }), "{got:?}");
    assert!(v.unwrap().hooked.is_empty(), "a pass is not logged");
    // With no rule covering it, a pass still asks.
    let v = Verdicts {
        answers: vec![("guard".into(), Narrow::Pass, OfferChoice::default())],
        ..Verdicts::default()
    };
    assert!(matches!(
        compose(&[], Some(cargo_offer()), Some(&v)),
        Final::Ask { offer: Some(_) }
    ));
}

#[tokio::test(start_paused = true)]
async fn a_plugin_that_does_not_answer_in_time_counts_as_its_fail_choice() {
    let (got, v) = plugins_only(Chains::stuck("deny")).await;
    assert!(
        matches!(&got, Final::Deny { by, .. } if by == HOST),
        "a guard that chose deny still denies: {got:?}"
    );
    assert_eq!(v.unwrap().missing, vec![HOST.to_string()]);
    let (got, _) = plugins_only(Chains::stuck("ask")).await;
    assert!(matches!(got, Final::Ask { .. }), "{got:?}");
    // A timeout the host saw: the answer is the plugin's fail choice.
    let mut slow = said(
        "slow",
        verdict(t::HookVerdict::Deny, Some("slow took too long")),
    );
    slow.code = Some("h7/plugin_hook_timeout".into());
    let (got, v) = plugins_only(Chains::answering(vec![slow])).await;
    assert!(
        matches!(&got, Final::Deny { by, .. } if by == "slow"),
        "{got:?}"
    );
    let v = v.unwrap();
    assert_eq!(v.missing, vec!["slow".to_string()]);
    assert_eq!(v.hooked[0].code.as_deref(), Some("h7/plugin_hook_timeout"));
}

#[tokio::test]
async fn a_lost_guard_makes_a_covered_request_ask() {
    let mut lost = said(
        "guard",
        verdict(t::HookVerdict::Ask, Some("guard is stopped")),
    );
    lost.lost = true;
    let (got, v) = plugins_only(Chains::answering(vec![lost])).await;
    assert!(
        matches!(got, Final::Ask { .. }),
        "never auto-allowed: {got:?}"
    );
    assert_eq!(v.unwrap().lost, vec!["guard".to_string()]);
}

#[tokio::test]
async fn a_hook_can_take_the_offer_away_or_narrow_its_scopes() {
    let with_offer = |suppress: bool, scopes: &[&str]| {
        let mut out = verdict(t::HookVerdict::Ask, None);
        out.offer = Some(t::OfferChoice {
            suppress,
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
        });
        Chains::answering(vec![said("guard", out)])
    };
    let (got, _) = plugins_only(with_offer(true, &[])).await;
    assert_eq!(got, Final::Ask { offer: None }, "Offer = \"none\"");
    let (got, _) = plugins_only(with_offer(false, &["session", "global"])).await;
    let Final::Ask { offer: Some(o) } = got else {
        panic!("expected an offer: {got:?}");
    };
    assert_eq!(o.scopes, vec![RuleScope::Session, RuleScope::Global]);
    let (got, _) = plugins_only(with_offer(false, &["everywhere"])).await;
    assert_eq!(
        got,
        Final::Ask { offer: None },
        "no scope the gate knows: nothing left to offer"
    );
}

#[tokio::test]
async fn a_plugin_cannot_turn_an_ask_from_rules_into_an_allow() {
    let rules = Arc::new(Slow(Duration::ZERO, Narrow::Ask));
    let chains = Chains::answering(vec![said("guard", verdict(t::HookVerdict::Pass, None))]);
    let (got, v) = gate(rules, chains).await;
    assert!(matches!(got, Final::Ask { .. }), "{got:?}");
    let names: Vec<&str> = (v.as_ref().unwrap().answers.iter())
        .map(|(by, _, _)| by.as_str())
        .collect();
    assert_eq!(names, vec!["p", "guard"], "rules first, then plugins");
    // A rules deny wins over a plugin's ask.
    let rules = Arc::new(Slow(
        Duration::ZERO,
        Narrow::Deny {
            reason: "no".into(),
        },
    ));
    let chains = Chains::answering(vec![said("guard", verdict(t::HookVerdict::Ask, None))]);
    let (got, _) = gate(rules, chains).await;
    assert!(
        matches!(&got, Final::Deny { by, .. } if by == "p"),
        "{got:?}"
    );
}

#[tokio::test]
async fn no_guard_means_no_chain_runs() {
    struct Nobody(Arc<AtomicUsize>);
    impl HookChains for Nobody {
        fn held(&self, _point: &str) -> usize {
            0
        }
        fn fail(&self, _point: &str) -> Option<String> {
            None
        }
        fn run(
            &self,
            _point: &'static HookInfo,
            _input: Vec<u8>,
            _deadline: Duration,
        ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(RunHookReply::default()) })
        }
    }
    let runs = Arc::new(AtomicUsize::new(0));
    let hooks = PluginHooks::new(Arc::new(Nobody(runs.clone())));
    let dir = tempfile::tempdir().unwrap();
    assert!(!hooks.active(dir.path()));
    assert_eq!(
        ask_hooks(&GateHooks::none(), request(dir.path())).await,
        Some(Verdicts::default())
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn the_tool_check_input_says_what_the_call_does() {
    let dir = tempfile::tempdir().unwrap();
    let input = tool_check(&request(dir.path()));
    assert_eq!(input.thread, "h7://you/laptop/thread/1");
    assert_eq!(input.turn, 2);
    assert_eq!(input.call, None, "the backend asks before H7 logs the call");
    assert_eq!(input.kind, t::ToolKind::Run as i32);
    let view = input.view.unwrap();
    assert_eq!(
        (view.verb.as_str(), view.target.as_str()),
        ("Run", "cargo test")
    );
    assert_eq!(input.tool, "Bash");
    assert_eq!(input.backend, "codex");
    assert_eq!(input.mode.as_deref(), Some("default"));
    let raw: serde_json::Value = serde_json::from_str(&input.input_json).unwrap();
    assert_eq!(raw, json!({"command": "cargo test"}));
}

#[test]
fn the_gate_keeps_one_decision_per_call() {
    let mut decided = Decided::default();
    let v = Verdicts {
        answers: vec![("guard".into(), Narrow::Ask, OfferChoice::default())],
        hooked: vec![t::HookedEvent::default()],
        ..Verdicts::default()
    };
    decided.keep("tu1".into(), Some(v));
    let kept = decided.get("tu1").unwrap().as_ref().unwrap();
    assert_eq!(kept.answers.len(), 1);
    assert!(kept.hooked.is_empty(), "logged once, not again");
    decided.keep("tu2".into(), None);
    assert_eq!(
        decided.get("tu2"),
        Some(&None),
        "a missed deadline is kept too"
    );
    decided.end("tu1");
    assert_eq!(decided.get("tu1"), None, "the result ends it");
    for n in 0..DECIDED_MAX + 5 {
        decided.keep(format!("c{n}"), None);
    }
    assert_eq!(decided.len(), DECIDED_MAX);
    assert_eq!(decided.get("c0"), None, "the oldest goes first");
    decided.clear();
    assert!(decided.is_empty());
}

#[tokio::test(start_paused = true)]
async fn late_rules_never_throw_away_a_plugins_deny() {
    // Rules that never answer in time, beside a guard that denies.
    let rules = Arc::new(Slow(Duration::from_secs(60), Narrow::Pass));
    let chains = Chains::answering(vec![said(
        "guard",
        verdict(t::HookVerdict::Deny, Some("tests are red")),
    )]);
    let (got, v) = gate(rules, chains).await;
    assert_eq!(
        got,
        Final::Deny {
            by: "guard".into(),
            reason: "tests are red".into()
        }
    );
    let v = v.unwrap();
    assert_eq!(
        v.missing,
        vec![narrow::BY.to_string()],
        "the rules count as ask"
    );
    assert_eq!(v.hooked.len(), 1, "the guard's deny is still logged");
}

/// A plugin host that is still starting: it starts after `after` (never
/// when `None`), then its chain answers as `chains` does.
struct Starting {
    chains: Chains,
    starting: Arc<AtomicBool>,
    after: Option<Duration>,
}

impl HookChains for Starting {
    fn held(&self, point: &str) -> usize {
        if self.starting() {
            0
        } else {
            self.chains.held(point)
        }
    }

    fn fail(&self, point: &str) -> Option<String> {
        self.chains.fail(point)
    }

    fn starting(&self) -> bool {
        self.starting.load(Ordering::SeqCst)
    }

    fn started(&self) -> BoxFuture<'static, ()> {
        let (starting, after) = (self.starting.clone(), self.after);
        Box::pin(async move {
            match after {
                Some(after) => tokio::time::sleep(after).await,
                None => std::future::pending().await,
            }
            starting.store(false, Ordering::SeqCst);
        })
    }

    fn run(
        &self,
        point: &'static HookInfo,
        input: Vec<u8>,
        deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        self.chains.run(point, input, deadline)
    }
}

#[tokio::test(start_paused = true)]
async fn a_guard_is_not_skipped_while_the_plugin_host_starts() {
    let dir = tempfile::tempdir().unwrap();
    let deny = || {
        Chains::answering(vec![said(
            "guard",
            verdict(t::HookVerdict::Deny, Some("tests are red")),
        )])
    };
    // The host starts a second later: the gate waits for it.
    let hooks = PluginHooks::new(Arc::new(Starting {
        chains: deny(),
        starting: Arc::new(AtomicBool::new(true)),
        after: Some(Duration::from_secs(1)),
    }));
    assert!(hooks.active(dir.path()), "asked though nobody holds it yet");
    assert!(hooks.warming() > Duration::ZERO);
    let v = ask_hooks(&hooks, request(dir.path())).await;
    let got = compose(&[cargo_rule()], Some(cargo_offer()), v.as_ref());
    assert!(
        matches!(&got, Final::Deny { by, .. } if by == "guard"),
        "{got:?}"
    );
    // A host that never starts: the request asks, never auto-allowed.
    let hooks = PluginHooks::new(Arc::new(Starting {
        chains: deny(),
        starting: Arc::new(AtomicBool::new(true)),
        after: None,
    }));
    let v = ask_hooks(&hooks, request(dir.path())).await;
    let got = compose(&[cargo_rule()], Some(cargo_offer()), v.as_ref());
    assert!(matches!(got, Final::Ask { .. }), "{got:?}");
    assert_eq!(v.unwrap().missing, vec![HOST.to_string()]);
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

/// "Always allow" on a plugin tool is kept by its H7 name (plugin API v3
/// 14.1), so it holds on every backend: Claude and Codex both call it
/// `mcp__h7__<plugin>_<tool>`, the `api` backend `<plugin>.<tool>`.
#[test]
fn always_allow_on_a_plugin_tool_made_on_claude_holds_after_a_swap_to_codex() {
    let input = json!({"query": "todo"});
    let on_claude = Rule::for_request("mcp__h7__notes_search", &input).unwrap();
    let kept = on_claude.in_kind_form(&input);
    assert_eq!(kept, Rule::Tool("notes.search".into()));
    assert!(kept.allows("mcp__h7__notes_search", &input), "Codex's call");
    assert!(
        kept.allows("notes.search", &input),
        "the api backend's call"
    );
    assert!(!kept.allows("mcp__h7__notes_delete", &input));
    assert!(!kept.allows("mcp__other__notes_search", &input));
}
