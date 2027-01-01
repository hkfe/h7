#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Hook coverage per backend (plugin API v3 8.6): a guard on a backend
//! that lets H7 see only the tool calls it asks about is told so once per
//! thread, and a move to another backend keeps the same chain. Claude
//! asks the chain before it decides (`PreToolUse`), once per call.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_backend_contract::{Approval, Precheck, Reach};
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::plugins::HookAnswer;
use h7_services_api::pb::plugins::RunHookReply;
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_store::catchup::CatchUp;
use h7_threads::approval::gate::{ApprovalHooks, NoHooks, coverage_gap};
use h7_threads::approval::plugins::{GateHooks, PluginHooks};
use h7_threads::codes;
use h7_threads::hooks::HookChains;
use prost::Message;

use crate::approve::{prompts, reply};
use crate::support::{Rig, a, create, rig, rig_with};
use crate::swap::{Shop, shop_over};

/// A plugin host where `held` plugins hold `tool.check`. The chain passes;
/// `runs` counts how often it ran.
struct Held {
    held: usize,
    runs: Arc<AtomicUsize>,
}

impl HookChains for Held {
    fn held(&self, point: &str) -> usize {
        if point == "tool.check" { self.held } else { 0 }
    }

    fn fail(&self, _point: &str) -> Option<String> {
        Some("ask".into())
    }

    fn run(
        &self,
        _point: &'static HookInfo,
        _input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(RunHookReply::default()) })
    }
}

/// The gate's hooks with `held` plugins on `tool.check`, and how often
/// their chain ran.
fn guards_counted(held: usize) -> (Arc<dyn ApprovalHooks>, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let chains = Arc::new(Held {
        held,
        runs: runs.clone(),
    });
    let hooks = Arc::new(GateHooks::new(
        Arc::new(NoHooks),
        Arc::new(PluginHooks::new(chains)),
    ));
    (hooks, runs)
}

fn guards(held: usize) -> Arc<dyn ApprovalHooks> {
    guards_counted(held).0
}

/// The coverage notices in the thread's log.
async fn told(s: &Shop) -> Vec<t::NoticeEvent> {
    let genesis = h7_kernel::genesis_hash(&s.at);
    let logs = s.rig.store.logs();
    let got = logs.catch_up(&s.at, 0, genesis, 100_000).await.unwrap();
    let CatchUp::Entries { entries, .. } = got else {
        panic!("entries")
    };
    (entries.iter())
        .filter(|e| e.entry.kind == "thread.notice")
        .map(|e| t::NoticeEvent::decode(e.entry.payload.as_ref()).unwrap())
        .filter(|n| n.code.as_deref() == Some(codes::THREAD_HOOK_COVERAGE))
        .collect()
}

/// How many times the node heard the coverage notice.
fn raised(s: &Shop) -> usize {
    (s.rig.notices.codes().iter())
        .filter(|c| **c == codes::THREAD_HOOK_COVERAGE)
        .count()
}

#[test]
fn only_a_held_guard_on_a_backend_that_asks_owes_the_notice() {
    assert!(coverage_gap(true, Reach::Asked, false));
    assert!(!coverage_gap(true, Reach::All, false), "Claude sees all");
    assert!(!coverage_gap(false, Reach::Asked, false), "no guard");
    assert!(!coverage_gap(true, Reach::Asked, true), "told already");
}

#[test]
fn the_gate_is_guarded_only_while_a_plugin_holds_tool_check() {
    assert!(guards(1).guarded());
    assert!(!guards(0).guarded());
    assert!(!NoHooks.guarded());
}

#[tokio::test]
async fn a_move_from_claude_to_codex_keeps_the_chain_and_tells_once() {
    let (hooks, runs) = guards_counted(1);
    let mut s = shop_over(None, Some(hooks)).await;
    s.say("one").await;
    assert!(told(&s).await.is_empty(), "Claude lets the guard see all");
    assert!(s.swap("codex").await.unwrap());
    s.say("two").await;
    let notices = told(&s).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].level, t::Level::Warn as i32);
    assert!(
        notices[0].text.contains("tool.check") && notices[0].text.contains("codex"),
        "{}",
        notices[0].text
    );
    assert_eq!(
        notices[0].next.as_deref(),
        Some(codes::next_step(codes::THREAD_HOOK_COVERAGE))
    );
    assert_eq!(raised(&s), 1);
    // Once per thread: more messages, and a move back and forth again,
    // say nothing new.
    s.say("three").await;
    assert!(s.swap("claude").await.unwrap());
    s.say("four").await;
    assert!(s.swap("codex").await.unwrap());
    s.say("five").await;
    assert_eq!(told(&s).await.len(), 1);
    assert_eq!(raised(&s), 1);
    // The same chain still runs for what Codex asks about: nothing
    // registered again.
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    s.say("ask:six").await;
    let ran = async {
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ran)
        .await
        .expect("tool.check ran on codex");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_thread_without_a_guard_is_never_told() {
    let mut s = shop_over(None, Some(guards(0))).await;
    assert!(s.swap("codex").await.unwrap());
    s.say("one").await;
    assert!(told(&s).await.is_empty());
    assert_eq!(raised(&s), 0);
}

/// A plugin host whose one `tool.check` guard answers `verdict`, counting
/// runs.
struct Guard {
    verdict: t::HookVerdict,
    runs: Arc<AtomicUsize>,
}

impl HookChains for Guard {
    fn held(&self, point: &str) -> usize {
        usize::from(point == "tool.check")
    }

    fn fail(&self, _point: &str) -> Option<String> {
        Some("ask".into())
    }

    fn run(
        &self,
        _point: &'static HookInfo,
        _input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let out = t::HookVerdictOut {
            verdict: self.verdict as i32,
            reason: (self.verdict == t::HookVerdict::Deny).then(|| "no rm".into()),
            ..t::HookVerdictOut::default()
        };
        Box::pin(async move {
            Ok(RunHookReply {
                answers: vec![HookAnswer {
                    plugin: "guard".into(),
                    out: Some(out),
                    ms: 2,
                    code: None,
                    lost: false,
                }],
                ..RunHookReply::default()
            })
        })
    }
}

/// A rig whose gate has the guard answering `verdict`, a thread on it,
/// and how often the guard ran.
async fn guarded(verdict: t::HookVerdict) -> (Rig, Address, Arc<AtomicUsize>) {
    let runs = Arc::new(AtomicUsize::new(0));
    let guard = Arc::new(PluginHooks::new(Arc::new(Guard {
        verdict,
        runs: runs.clone(),
    })));
    let hooks = Arc::new(GateHooks::new(Arc::new(NoHooks), guard));
    let mut r = rig_with(|d| d.with_hooks(hooks)).await;
    let at = a("h7://you/laptop/thread/7");
    r.call(&at, create("x")).await;
    (r, at, runs)
}

fn say(text: &str) -> h7_threads::msg::ThreadMsg {
    h7_threads::msg::ThreadMsg::Say(h7_threads::msg::Say {
        text: text.into(),
        images: vec![],
    })
}

#[tokio::test]
async fn the_same_guard_denies_the_call_before_claude_decides_and_when_others_ask() {
    // Claude asks before it decides (`PreToolUse`).
    let (mut r, at, runs) = guarded(t::HookVerdict::Deny).await;
    r.call(&at, say("pre:Bash")).await;
    r.until("the precheck", || {
        r.host.seen.prechecks.lock().unwrap().len() == 1
    })
    .await;
    let (id, precheck) = r.host.seen.prechecks.lock().unwrap()[0].clone();
    assert_eq!(id, "h1");
    let Precheck::Deny(why) = precheck else {
        panic!("deny, not {precheck:?}")
    };
    assert!(why.contains("guard: no rm"), "{why}");
    assert!(why.starts_with(codes::APPROVAL_DENIED), "{why}");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(prompts(&r, &at).await.0.is_empty(), "no card");
    // Codex and ACP send only an approval request: the same guard denies
    // the same call in that shape. This uses the fake session's shapes,
    // not the real drivers; the recorded fixtures are a follow-up.
    let (mut r, at, _) = guarded(t::HookVerdict::Deny).await;
    r.call(&at, say("ask:Bash")).await;
    r.until("the deny", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    let Approval::Deny(asked) = r.host.seen.approvals.lock().unwrap()[0].1.clone() else {
        panic!("deny")
    };
    assert_eq!(asked, why, "the same answer on every backend");
}

#[tokio::test]
async fn an_ask_before_claude_decides_runs_the_chain_once_and_shows_one_card() {
    let (mut r, at, runs) = guarded(t::HookVerdict::Ask).await;
    r.call(&at, say("pre:Bash")).await;
    // The precheck answers ask; Claude then asks for approval of the same
    // call, which opens the card.
    let card = async {
        loop {
            if let Some(p) = prompts(&r, &at).await.0.last() {
                return p.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let card = tokio::time::timeout(Duration::from_secs(10), card)
        .await
        .expect("a card");
    assert_eq!(
        r.host.seen.prechecks.lock().unwrap().clone(),
        [("h1".to_owned(), Precheck::Ask)]
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1, "tool.check ran once");
    reply(&mut r, &at, &card, Some("allow"), false).await;
    r.until("the allow", || {
        r.host.seen.approvals.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(r.host.seen.approvals.lock().unwrap()[0].1, Approval::Allow);
    assert_eq!(prompts(&r, &at).await.0.len(), 1, "one card for the call");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_pass_before_claude_decides_leaves_claudes_own_flow() {
    let (mut r, at, runs) = guarded(t::HookVerdict::Pass).await;
    r.call(&at, say("pre:Bash")).await;
    r.until("the precheck", || {
        r.host.seen.prechecks.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(r.host.seen.prechecks.lock().unwrap()[0].1, Precheck::Pass);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(r.host.seen.approvals.lock().unwrap().is_empty());
    assert!(prompts(&r, &at).await.0.is_empty(), "no card");
}

#[tokio::test]
async fn a_thread_without_hooks_passes_before_claude_decides() {
    let mut r = rig().await;
    let at = a("h7://you/laptop/thread/8");
    r.call(&at, create("x")).await;
    r.call(&at, say("pre:Bash")).await;
    r.until("the precheck", || {
        r.host.seen.prechecks.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(r.host.seen.prechecks.lock().unwrap()[0].1, Precheck::Pass);
}
