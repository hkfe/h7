#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `prompt.before_send` (plugin API v3 8.3): before a message goes to
//! the agent, sent, queued or continued, plugins may rewrite it, add a
//! chip to it, or hold it back in the queue. A fault passes.

use crate::queue::{answer as answer_question, asking};
use crate::settings::{call, created_on, state, turn};
use crate::support;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_store::catchup::CatchUp;
use h7_threads::hooks::HookChains;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_warden::Taint;
use prost::Message;
use support::{Rig, a, rig_with};

/// A plugin host where plugins hold `prompt.before_send`, and
/// `turn.on_stop` when `stop` is set. It answers each `before_send` run
/// with the next of `replies`, else with a pass, and keeps every input
/// it got. `down` makes every run fail, as a host that does not answer.
/// While `starting` is set the host has not run yet: nobody holds a
/// point.
#[derive(Default)]
struct Host {
    holds: bool,
    down: bool,
    starting: Arc<AtomicBool>,
    replies: Mutex<VecDeque<RunHookReply>>,
    always: Option<RunHookReply>,
    stop: Mutex<VecDeque<RunHookReply>>,
    inputs: Mutex<Vec<t::BeforeSend>>,
}

impl Host {
    fn holding() -> Host {
        Host {
            holds: true,
            ..Host::default()
        }
    }

    fn answering(replies: Vec<RunHookReply>) -> Host {
        Host {
            holds: true,
            replies: Mutex::new(replies.into()),
            ..Host::default()
        }
    }

    fn inputs(&self) -> Vec<t::BeforeSend> {
        self.inputs.lock().unwrap().clone()
    }
}

impl HookChains for Host {
    fn held(&self, point: &str) -> usize {
        match point {
            "prompt.before_send" => {
                usize::from(self.holds && !self.starting.load(Ordering::SeqCst))
            }
            "turn.on_stop" => usize::from(!self.stop.lock().unwrap().is_empty()),
            _ => 0,
        }
    }

    fn fail(&self, _point: &str) -> Option<String> {
        Some("pass".into())
    }

    fn starting(&self) -> bool {
        self.starting.load(Ordering::SeqCst)
    }

    fn started(&self) -> BoxFuture<'static, ()> {
        let starting = Arc::clone(&self.starting);
        Box::pin(async move {
            while starting.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    }

    fn run(
        &self,
        point: &'static HookInfo,
        input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        if point.name == "turn.on_stop" {
            let next = self.stop.lock().unwrap().pop_front().unwrap_or_default();
            return Box::pin(async move { Ok(next) });
        }
        assert_eq!(point.name, "prompt.before_send");
        let got = t::BeforeSend::decode(input.as_slice()).unwrap();
        self.inputs.lock().unwrap().push(got);
        if self.down {
            return Box::pin(async {
                Err(ServiceError::new(
                    "h7/svc_call_timeout",
                    "the plugin host did not answer",
                    "try again",
                ))
            });
        }
        let next = self.replies.lock().unwrap().pop_front();
        let reply = next.or_else(|| self.always.clone()).unwrap_or_default();
        Box::pin(async move { Ok(reply) })
    }
}

fn out(verdict: t::HookVerdict) -> t::HookVerdictOut {
    t::HookVerdictOut {
        verdict: verdict as i32,
        ..Default::default()
    }
}

fn answer(plugin: &str, out: t::HookVerdictOut) -> HookAnswer {
    HookAnswer {
        plugin: plugin.into(),
        out: Some(out),
        ms: 3,
        code: None,
        lost: false,
    }
}

/// `plugin` rewrote the message to `text`.
fn rewrite(plugin: &str, text: &str) -> RunHookReply {
    let o = t::HookVerdictOut {
        text: Some(text.into()),
        ..out(t::HookVerdict::Rewrite)
    };
    RunHookReply {
        out: Some(o.clone()),
        chips: Vec::new(),
        answers: vec![answer(plugin, o)],
    }
}

/// `plugin` held the message back for `reason`.
fn block(plugin: &str, reason: &str) -> RunHookReply {
    let o = t::HookVerdictOut {
        reason: Some(reason.into()),
        ..out(t::HookVerdict::Block)
    };
    RunHookReply {
        out: Some(o.clone()),
        chips: Vec::new(),
        answers: vec![answer(plugin, o)],
    }
}

fn chip(title: &str, body: &str) -> t::ContextChip {
    t::ContextChip {
        id: String::new(),
        title: title.into(),
        kind: String::new(),
        body: body.into(),
    }
}

async fn rig_on(host: Arc<Host>) -> Rig {
    rig_with(move |d| d.with_chains(host)).await
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

fn inputs(r: &Rig) -> Vec<String> {
    r.host.seen.inputs.lock().unwrap().clone()
}

fn taints(r: &Rig) -> Vec<u32> {
    r.host.seen.taints.lock().unwrap().clone()
}

/// The thread's `thread.hooked` entries.
async fn hooked(r: &Rig, t: &Address) -> Vec<t::HookedEvent> {
    let CatchUp::Entries { entries, .. } = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap()
    else {
        panic!("entries")
    };
    (entries.iter())
        .filter(|e| e.entry.kind == tk::HOOKED)
        .map(|e| t::HookedEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect()
}

#[tokio::test]
async fn no_hook_call_when_nobody_holds_the_point() {
    let host = Arc::new(Host::default());
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/71");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "hi").await;
    assert_eq!(inputs(&r), ["hi"]);
    assert_eq!(taints(&r), [Taint::NONE.bits()]);
    assert!(host.inputs().is_empty(), "no plugin was asked");
}

#[tokio::test]
async fn a_pass_sends_the_message_as_it_is() {
    let host = Arc::new(Host::holding());
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/72");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "hi").await;
    assert_eq!(inputs(&r), ["hi"]);
    assert_eq!(taints(&r), [Taint::NONE.bits()]);
    let seen = host.inputs();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].thread, t.to_string());
    assert_eq!(seen[0].text, "hi");
    assert_eq!(seen[0].images, 0);
    assert_eq!(seen[0].origin, t::SendOrigin::Person as i32);
    assert!(hooked(&r, &t).await.is_empty(), "a pass leaves no row");
}

#[tokio::test]
async fn a_rewrite_replaces_the_text_and_marks_it() {
    let host = Arc::new(Host::answering(vec![rewrite("polish", "hi, please")]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/73");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "hi").await;
    assert_eq!(inputs(&r), ["hi, please"]);
    assert_eq!(taints(&r), [Taint::PLUGIN.bits()]);
    let rows = hooked(&r, &t).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].point, "prompt.before_send");
    assert_eq!(rows[0].plugin, "polish");
    assert_eq!(rows[0].verdict, t::HookVerdict::Rewrite as i32);
    // The next message is the person's own again.
    turn(&mut r, &t, "thanks").await;
    assert_eq!(inputs(&r), ["hi, please", "thanks"]);
    assert_eq!(taints(&r)[1], Taint::NONE.bits());
}

#[tokio::test]
async fn two_rewriters_run_in_sequence() {
    // The host passes the text along the chain: the thread sends the
    // last one's and records both.
    let o = t::HookVerdictOut {
        text: Some("HI, PLEASE".into()),
        ..out(t::HookVerdict::Rewrite)
    };
    let first = t::HookVerdictOut {
        text: Some("hi, please".into()),
        ..out(t::HookVerdict::Rewrite)
    };
    let reply = RunHookReply {
        out: Some(o.clone()),
        chips: Vec::new(),
        answers: vec![answer("polish", first), answer("shout", o)],
    };
    let host = Arc::new(Host::answering(vec![reply]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/74");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "hi").await;
    assert_eq!(inputs(&r), ["HI, PLEASE"]);
    assert_eq!(taints(&r), [Taint::PLUGIN.bits()]);
    let plugins: Vec<String> = hooked(&r, &t).await.into_iter().map(|h| h.plugin).collect();
    assert_eq!(plugins, ["polish", "shout"]);
}

#[tokio::test]
async fn add_context_attaches_a_chip_the_message_takes() {
    let o = t::HookVerdictOut {
        chip: Some(chip("git: diff", "+fixed")),
        ..out(t::HookVerdict::AddContext)
    };
    let reply = RunHookReply {
        out: Some(out(t::HookVerdict::AddContext)),
        chips: vec![chip("git: diff", "+fixed")],
        answers: vec![answer("differ", o)],
    };
    let host = Arc::new(Host::answering(vec![reply]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/75");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "review it").await;
    assert_eq!(
        inputs(&r),
        ["<context source=\"git: diff\">\n+fixed\n</context>\n\nreview it"]
    );
    // A chip is not a rewrite: the person's text is not marked.
    assert_eq!(taints(&r), [Taint::NONE.bits()]);
    let kinds = r.kinds(&t).await;
    assert!(kinds.contains(&tk::CONTEXT_ATTACHED.to_string()));
    assert!(kinds.contains(&tk::CONTEXT_REMOVED.to_string()));
    assert!(state(&r, &t).await.chips.is_empty(), "the message took it");
    let rows = hooked(&r, &t).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].verdict, t::HookVerdict::AddContext as i32);
}

#[tokio::test]
async fn a_block_leaves_the_message_queued_and_visible() {
    let host = Arc::new(Host::answering(vec![block("guard", "tests are red")]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/76");
    created_on(&mut r, &t, "fake").await;
    assert_eq!(r.call(&t, say("push it")).await, ThreadReply::Accepted);
    assert!(inputs(&r).is_empty(), "the agent never got it");
    let s = state(&r, &t).await;
    let queued: Vec<&str> = s.queue.items().iter().map(|i| i.text.as_str()).collect();
    assert_eq!(queued, ["push it"]);
    assert!(s.queue.is_paused(), "it waits for the person");
    let rows = hooked(&r, &t).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].plugin, "guard");
    assert_eq!(rows[0].verdict, t::HookVerdict::Block as i32);
    assert_eq!(rows[0].reason.as_deref(), Some("tests are red"));
    // Sent again from the queue, the point runs again; now it passes.
    let now = pb::thread::QueueSendNowRequest {
        id: "q1".into(),
        rev: 1,
    };
    let _ = r
        .call_body(&t, call("queue_send_now", now.encode_to_vec()))
        .await;
    r.until("the held message sent", || inputs(&r).len() == 1)
        .await;
    assert_eq!(inputs(&r), ["push it"]);
    let origins: Vec<i32> = host.inputs().iter().map(|i| i.origin).collect();
    assert_eq!(
        origins,
        [t::SendOrigin::Person as i32, t::SendOrigin::Queue as i32]
    );
}

#[tokio::test]
async fn a_fault_passes() {
    let host = Arc::new(Host {
        holds: true,
        down: true,
        ..Host::default()
    });
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/77");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "hi").await;
    assert_eq!(inputs(&r), ["hi"]);
    assert_eq!(host.inputs().len(), 1, "the chain was asked");
    assert!(hooked(&r, &t).await.is_empty());
}

#[tokio::test]
async fn a_continue_runs_the_point_too() {
    let host = Arc::new(Host::holding());
    let o = t::HookVerdictOut {
        text: Some("run the tests".into()),
        ..out(t::HookVerdict::Continue)
    };
    host.stop.lock().unwrap().push_back(RunHookReply {
        out: Some(o.clone()),
        chips: Vec::new(),
        answers: vec![answer("keepgoing", o)],
    });
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/78");
    created_on(&mut r, &t, "fake").await;
    assert_eq!(r.call(&t, say("say:done")).await, ThreadReply::Accepted);
    r.until("the continue sent", || inputs(&r).len() == 2).await;
    assert_eq!(inputs(&r), ["say:done", "run the tests"]);
    let origins: Vec<i32> = host.inputs().iter().map(|i| i.origin).collect();
    assert_eq!(
        origins,
        [t::SendOrigin::Person as i32, t::SendOrigin::Continue as i32]
    );
}

#[tokio::test]
async fn the_same_plugin_works_on_every_backend() {
    // The thread runs the point itself, so the backend a thread's route
    // names makes no difference.
    let host = Arc::new(Host {
        holds: true,
        always: Some(rewrite("polish", "hi, please")),
        ..Host::default()
    });
    let mut r = rig_on(host.clone()).await;
    for (n, backend) in ["claude", "codex", "acp", "api"].iter().enumerate() {
        let t = a(&format!("h7://you/laptop/thread/8{n}"));
        created_on(&mut r, &t, backend).await;
        turn(&mut r, &t, "hi").await;
        assert_eq!(inputs(&r).last().unwrap(), "hi, please", "{backend}");
        assert_eq!(hooked(&r, &t).await.len(), 1, "{backend}");
    }
    assert_eq!(taints(&r), [Taint::PLUGIN.bits(); 4]);
}

/// The queue's texts, polled until it is paused (a chain's block is
/// logged just after the chain runs).
async fn paused_queue(r: &Rig, t: &Address) -> Vec<String> {
    for _ in 0..500 {
        let s = state(r, t).await;
        if s.queue.is_paused() {
            return s.queue.items().iter().map(|i| i.text.clone()).collect();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the queue never paused")
}

#[tokio::test]
async fn a_blocked_steer_does_not_stop_what_was_queued_before_it() {
    // The question's send passes, the steer is held back, the queued
    // message passes, and the steer is held back again when its turn
    // comes.
    let host = Arc::new(Host::answering(vec![
        RunHookReply::default(),
        block("guard", "not now"),
        RunHookReply::default(),
        block("guard", "still not"),
    ]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/79");
    asking(&mut r, &t).await;
    assert_eq!(r.call(&t, say("first")).await, ThreadReply::Accepted);
    let steer = pb::thread::SteerRequest { text: "now".into() };
    let _ = r.call_body(&t, call("steer", steer.encode_to_vec())).await;
    let s = state(&r, &t).await;
    let queued: Vec<&str> = s.queue.items().iter().map(|i| i.text.as_str()).collect();
    assert_eq!(queued, ["first", "now"]);
    assert!(!s.queue.is_paused(), "what was queued first still goes");
    answer_question(&mut r, &t).await;
    r.until("the queued message sent", || inputs(&r).len() == 2)
        .await;
    assert_eq!(paused_queue(&r, &t).await, ["now"]);
    assert_eq!(inputs(&r), ["question", "first"]);
    assert_eq!(host.inputs().len(), 4);
}

#[tokio::test]
async fn a_message_waits_for_the_host_to_start() {
    // A guard that has not loaded yet still holds the message back.
    let host = Arc::new(Host {
        holds: true,
        replies: Mutex::new(vec![block("guard", "tests are red")].into()),
        ..Host::default()
    });
    host.starting.store(true, Ordering::SeqCst);
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/7a");
    created_on(&mut r, &t, "fake").await;
    let starting = Arc::clone(&host.starting);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        starting.store(false, Ordering::SeqCst);
    });
    assert_eq!(r.call(&t, say("push it")).await, ThreadReply::Accepted);
    assert!(inputs(&r).is_empty(), "the agent never got it");
    assert_eq!(host.inputs().len(), 1, "the chain ran once the host did");
    let s = state(&r, &t).await;
    let queued: Vec<&str> = s.queue.items().iter().map(|i| i.text.as_str()).collect();
    assert_eq!(queued, ["push it"]);
}

#[tokio::test]
async fn a_message_that_fails_to_go_drops_the_chips_its_chain_added() {
    let o = t::HookVerdictOut {
        chip: Some(chip("git: diff", "+fixed")),
        ..out(t::HookVerdict::AddContext)
    };
    let reply = RunHookReply {
        out: Some(out(t::HookVerdict::AddContext)),
        chips: vec![chip("git: diff", "+fixed")],
        answers: vec![answer("differ", o)],
    };
    let host = Arc::new(Host::answering(vec![reply]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/7b");
    created_on(&mut r, &t, "fake").await;
    // The fake CLI's `gone` makes the write fail.
    let got = r.call(&t, say("gone")).await;
    assert!(matches!(got, ThreadReply::Failed { .. }), "{got:?}");
    assert!(state(&r, &t).await.chips.is_empty(), "the chip went too");
    // The next message does not carry it.
    turn(&mut r, &t, "hi").await;
    let sent = "<context source=\"git: diff\">\n+fixed\n</context>\n\ngone";
    assert_eq!(inputs(&r), [sent, "hi"]);
}

#[tokio::test]
async fn a_chip_the_thread_refuses_is_told() {
    let bad = chip("", "+fixed");
    let o = t::HookVerdictOut {
        chip: Some(bad.clone()),
        ..out(t::HookVerdict::AddContext)
    };
    let reply = RunHookReply {
        out: Some(out(t::HookVerdict::AddContext)),
        chips: vec![bad],
        answers: vec![answer("differ", o)],
    };
    let host = Arc::new(Host::answering(vec![reply]));
    let mut r = rig_on(host.clone()).await;
    let t = a("h7://you/laptop/thread/7c");
    created_on(&mut r, &t, "fake").await;
    turn(&mut r, &t, "review it").await;
    assert_eq!(inputs(&r), ["review it"]);
    assert!(
        (r.notices.codes()).contains(&"h7/plugin_hook_bad_verdict"),
        "{:?}",
        r.notices.codes()
    );
    let notices = r.notices.0.lock().unwrap();
    let told = notices
        .iter()
        .find(|n| n.code == "h7/plugin_hook_bad_verdict")
        .unwrap();
    assert!(told.detail.contains("differ"), "{}", told.detail);
}
