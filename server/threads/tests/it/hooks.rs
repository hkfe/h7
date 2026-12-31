#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread actor's side of hook chains (plugin API v3 8.3): no call
//! when nobody holds the point, a failed chain counts as the point's
//! `fail`, the `thread.hooked` entries and the rewrite taint.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_kernel::store::BoxFuture;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::pb::thread as t;
use h7_services_api::registry;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_threads::hooks::{self, HookChains, Hooked, NoChains};
use h7_warden::Taint;

/// A host with `held` holders on every point, whose strictest `fail` is
/// `fail`, answering `reply` (or never), counting its calls.
struct Host {
    held: usize,
    fail: Option<&'static str>,
    reply: Option<RunHookReply>,
    calls: Arc<AtomicUsize>,
}

impl HookChains for Host {
    fn held(&self, _point: &str) -> usize {
        self.held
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.clone();
        Box::pin(async move {
            match reply {
                Some(r) => Ok(r),
                None => std::future::pending().await,
            }
        })
    }
}

fn point(name: &str) -> &'static HookInfo {
    registry::hook_named(name).unwrap()
}

fn out(v: t::HookVerdict, reason: Option<&str>) -> t::HookVerdictOut {
    t::HookVerdictOut {
        verdict: v as i32,
        reason: reason.map(String::from),
        ..Default::default()
    }
}

fn answer(plugin: &str, out: t::HookVerdictOut, code: Option<&str>, lost: bool) -> HookAnswer {
    HookAnswer {
        plugin: plugin.into(),
        out: Some(out),
        ms: 3,
        code: code.map(String::from),
        lost,
    }
}

#[tokio::test]
async fn no_host_call_when_nobody_holds_the_point() {
    let calls = Arc::new(AtomicUsize::new(0));
    let host = Host {
        held: 0,
        fail: None,
        reply: Some(RunHookReply::default()),
        calls: Arc::clone(&calls),
    };
    let check = point("tool.check");
    let ran = hooks::run(&host, check, &t::ToolCheck::default()).await;
    assert_eq!(ran, Hooked::Skipped);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(ran.out().verdict, t::HookVerdict::Pass as i32);
    let ran = hooks::run(&NoChains, check, &t::ToolCheck::default()).await;
    assert_eq!(ran, Hooked::Skipped);
}

#[tokio::test]
async fn a_held_point_calls_the_host_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let reply = RunHookReply {
        out: Some(out(t::HookVerdict::Deny, Some("tests are red"))),
        ..Default::default()
    };
    let host = Host {
        held: 1,
        fail: None,
        reply: Some(reply.clone()),
        calls: Arc::clone(&calls),
    };
    let check = point("tool.check");
    let ran = hooks::run(&host, check, &t::ToolCheck::default()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(ran.out(), out(t::HookVerdict::Deny, Some("tests are red")));
    assert_eq!(ran, Hooked::Ran(reply));
}

#[tokio::test(start_paused = true)]
async fn a_host_that_never_answers_counts_as_the_points_fail() {
    let host = Host {
        held: 1,
        fail: None,
        reply: None,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let check = point("tool.check");
    let ran = hooks::run(&host, check, &t::ToolCheck::default()).await;
    let Hooked::Failed(e, _) = &ran else {
        panic!("{ran:?}")
    };
    assert_eq!(e.code, "h7/svc_call_timeout");
    // tool.check never passes on a failure; turn.on_stop passes.
    assert_eq!(ran.out().verdict, t::HookVerdict::Ask as i32);
    assert!(ran.out().reason.is_some());
    let stop = point("turn.on_stop");
    let ran = hooks::run(&host, stop, &t::OnStop::default()).await;
    assert_eq!(ran.out(), out(t::HookVerdict::Pass, None));
}

#[tokio::test(start_paused = true)]
async fn a_failed_chain_keeps_a_guards_own_deny() {
    let host = Host {
        held: 1,
        fail: Some("deny"),
        reply: None,
        calls: Arc::new(AtomicUsize::new(0)),
    };
    let check = point("tool.check");
    let ran = hooks::run(&host, check, &t::ToolCheck::default()).await;
    assert_eq!(ran.out().verdict, t::HookVerdict::Deny as i32);
    assert!(ran.out().reason.is_some());
}

#[test]
fn hooked_entries_are_every_answer_but_a_quiet_pass() {
    let check = point("tool.check");
    let reply = RunHookReply {
        out: Some(out(t::HookVerdict::Deny, Some("no"))),
        chips: Vec::new(),
        answers: vec![
            answer("quiet", out(t::HookVerdict::Pass, None), None, false),
            answer(
                "careful",
                out(t::HookVerdict::Ask, Some("look first")),
                None,
                false,
            ),
            answer(
                "broken",
                out(t::HookVerdict::Ask, Some("broken failed")),
                Some("h7/plugin_hook_fault"),
                false,
            ),
            answer(
                "gone",
                out(t::HookVerdict::Deny, Some("gone is stopped")),
                None,
                true,
            ),
        ],
    };
    let rows = hooks::hooked(check, &reply);
    let seen: Vec<(&str, i32, Option<&str>)> = (rows.iter())
        .map(|r| (r.plugin.as_str(), r.verdict, r.code.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [
            ("careful", t::HookVerdict::Ask as i32, None),
            (
                "broken",
                t::HookVerdict::Ask as i32,
                Some("h7/plugin_hook_fault")
            ),
            ("gone", t::HookVerdict::Deny as i32, None),
        ]
    );
    assert!(rows.iter().all(|r| r.point == "tool.check" && r.ms == 3));
    assert_eq!(rows[0].reason.as_deref(), Some("look first"));
    // A fault that answered pass (its fail choice) is still a row.
    let reply = RunHookReply {
        answers: vec![answer(
            "slow",
            out(t::HookVerdict::Pass, None),
            Some("h7/plugin_hook_timeout"),
            false,
        )],
        ..Default::default()
    };
    assert_eq!(hooks::hooked(point("turn.on_stop"), &reply).len(), 1);
}

#[test]
fn a_rewritten_message_carries_the_plugin_taint() {
    let rewrote = Hooked::Ran(RunHookReply {
        out: Some(out(t::HookVerdict::Rewrite, None)),
        answers: vec![answer(
            "tidy",
            out(t::HookVerdict::Rewrite, None),
            None,
            false,
        )],
        ..Default::default()
    });
    assert_eq!(hooks::taint_of(&rewrote), Taint::PLUGIN);
    let added = Hooked::Ran(RunHookReply {
        answers: vec![answer(
            "notes",
            out(t::HookVerdict::AddContext, None),
            None,
            false,
        )],
        ..Default::default()
    });
    assert_eq!(hooks::taint_of(&added), Taint::NONE);
    assert_eq!(hooks::taint_of(&Hooked::Skipped), Taint::NONE);
}
