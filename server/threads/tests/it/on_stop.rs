#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `turn.on_stop` (plugin API v3 8.3): after a turn that completed, a
//! plugin may keep the agent going with a new message. It runs at most
//! `max_continues` times per message of the person's, never after a
//! failed turn, and never once the thread is out of budget.

use crate::support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_services_api::pb::plugins::{HookAnswer, RunHookReply};
use h7_services_api::pb::thread as t;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_store::catchup::CatchUp;
use h7_threads::hooks::HookChains;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{CreateThread, Say, ThreadKind, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use prost::Message;
use support::{Rig, a, create, rig_with, root_chain};

const KEEP_GOING: &str = "run the tests again";

/// A plugin host where `keepgoing` holds `turn.on_stop`. It answers
/// each run with the next of `replies`, else with `always`, and keeps
/// every input it got.
#[derive(Default)]
struct Host {
    replies: Mutex<VecDeque<RunHookReply>>,
    always: Option<RunHookReply>,
    inputs: Mutex<Vec<t::OnStop>>,
}

impl Host {
    fn inputs(&self) -> Vec<t::OnStop> {
        self.inputs.lock().unwrap().clone()
    }
}

impl HookChains for Host {
    fn held(&self, point: &str) -> usize {
        usize::from(point == "turn.on_stop")
    }

    fn fail(&self, _point: &str) -> Option<String> {
        Some("pass".into())
    }

    fn run(
        &self,
        point: &'static HookInfo,
        input: Vec<u8>,
        _deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        assert_eq!(point.name, "turn.on_stop");
        let got = t::OnStop::decode(input.as_slice()).unwrap();
        self.inputs.lock().unwrap().push(got);
        let next = self.replies.lock().unwrap().pop_front();
        let reply = next.or_else(|| self.always.clone()).unwrap_or_default();
        Box::pin(async move { Ok(reply) })
    }
}

/// `keepgoing` answers continue with `text`.
fn keep_going(text: &str) -> RunHookReply {
    let out = t::HookVerdictOut {
        verdict: t::HookVerdict::Continue as i32,
        text: Some(text.into()),
        ..Default::default()
    };
    RunHookReply {
        out: Some(out.clone()),
        chips: Vec::new(),
        answers: vec![HookAnswer {
            plugin: "keepgoing".into(),
            out: Some(out),
            ms: 4,
            code: None,
            lost: false,
        }],
    }
}

async fn rig_on(host: Arc<Host>, max: u32) -> Rig {
    rig_with(move |d| d.with_chains(host).with_max_continues(max)).await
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

/// How many main turns the thread has seen end. Only `TurnEnded`
/// clears `Busy` here, and it does so before `turn.on_stop` runs.
/// `Active` would not do: a create, a say and a send also send it.
fn ended(r: &Rig) -> usize {
    let events = r.tiers.0.lock().unwrap();
    (events.iter())
        .filter(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
        .count()
}

/// Waits for `n` turns of `t` to end, then for the actor to finish what
/// the last one led to: it answers a call only after that.
async fn settle(r: &mut Rig, t: &Address, n: usize) {
    r.until("the turns to end", || ended(r) >= n).await;
    assert!(matches!(
        r.call(t, ThreadMsg::Status).await,
        ThreadReply::Info(_)
    ));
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
async fn a_continue_sends_its_message_once_and_is_recorded() {
    let host = Arc::new(Host::default());
    host.replies
        .lock()
        .unwrap()
        .push_back(keep_going(KEEP_GOING));
    let mut r = rig_on(host.clone(), 3).await;
    let t = a("h7://you/laptop/thread/61");
    r.call(&t, create("on stop")).await;
    assert_eq!(r.call(&t, say("say:all done")).await, ThreadReply::Accepted);
    settle(&mut r, &t, 2).await;
    assert_eq!(inputs(&r), ["say:all done", KEEP_GOING]);
    // The point ran after each turn: the second time it passed.
    let seen = host.inputs();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].thread, t.to_string());
    assert_eq!(seen[0].status, t::TurnStatus::Completed as i32);
    assert_eq!(seen[0].last_text, "all done");
    assert!(seen[0].turn > 0);
    assert_eq!((seen[0].rounds, seen[1].rounds), (0, 1));
    assert!(seen[1].turn > seen[0].turn);
    // One row: continued by keepgoing.
    let rows = hooked(&r, &t).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].point, "turn.on_stop");
    assert_eq!(rows[0].plugin, "keepgoing");
    assert_eq!(rows[0].verdict, t::HookVerdict::Continue as i32);
}

#[tokio::test]
async fn the_cap_stops_the_fourth() {
    let host = Arc::new(Host {
        always: Some(keep_going(KEEP_GOING)),
        ..Host::default()
    });
    let mut r = rig_on(host.clone(), 3).await;
    let t = a("h7://you/laptop/thread/62");
    r.call(&t, create("on stop")).await;
    r.call(&t, say("hi")).await;
    settle(&mut r, &t, 4).await;
    assert_eq!(inputs(&r), ["hi", KEEP_GOING, KEEP_GOING, KEEP_GOING]);
    let rounds: Vec<u32> = host.inputs().iter().map(|i| i.rounds).collect();
    assert_eq!(rounds, [0, 1, 2], "the fourth turn's end asks no plugin");
    assert_eq!(hooked(&r, &t).await.len(), 3);
}

#[tokio::test]
async fn a_failed_turn_does_not_run_the_point() {
    let host = Arc::new(Host {
        always: Some(keep_going(KEEP_GOING)),
        ..Host::default()
    });
    let mut r = rig_on(host.clone(), 3).await;
    let t = a("h7://you/laptop/thread/63");
    r.call(&t, create("on stop")).await;
    r.call(&t, say("failturn")).await;
    settle(&mut r, &t, 1).await;
    assert_eq!(inputs(&r), ["failturn"]);
    assert!(host.inputs().is_empty());
}

#[tokio::test]
async fn a_spend_limit_stops_it() {
    let host = Arc::new(Host {
        always: Some(keep_going(KEEP_GOING)),
        ..Host::default()
    });
    let mut r = rig_on(host.clone(), 3).await;
    let t = a("h7://you/laptop/thread/64");
    // Each fake turn uses 120 tokens: the first spends the budget.
    let mut chain = root_chain();
    chain[0].token_budget = Some(100);
    let create = ThreadMsg::Create(CreateThread {
        kind: ThreadKind::Thread,
        title: "on stop".into(),
        backend: "fake".into(),
        model: None,
        mode: None,
        cwd: std::env::temp_dir(),
        background: false,
        mirrored: false,
        seen: Vec::new(),
        chain,
    });
    assert!(matches!(
        r.call(&t, create).await,
        ThreadReply::Created { .. }
    ));
    r.call(&t, say("hi")).await;
    settle(&mut r, &t, 1).await;
    assert_eq!(inputs(&r), ["hi"]);
    assert!(
        host.inputs().is_empty(),
        "no plugin is asked past the budget"
    );
}

#[tokio::test]
async fn a_persons_new_message_starts_the_count_again() {
    let host = Arc::new(Host {
        always: Some(keep_going(KEEP_GOING)),
        ..Host::default()
    });
    let mut r = rig_on(host.clone(), 2).await;
    let t = a("h7://you/laptop/thread/65");
    r.call(&t, create("on stop")).await;
    r.call(&t, say("hi")).await;
    settle(&mut r, &t, 3).await;
    assert_eq!(inputs(&r), ["hi", KEEP_GOING, KEEP_GOING]);
    r.call(&t, say("again")).await;
    settle(&mut r, &t, 6).await;
    assert_eq!(
        inputs(&r),
        [
            "hi", KEEP_GOING, KEEP_GOING, "again", KEEP_GOING, KEEP_GOING
        ]
    );
    let rounds: Vec<u32> = host.inputs().iter().map(|i| i.rounds).collect();
    assert_eq!(rounds, [0, 1, 0, 1]);
}

#[test]
fn the_last_text_keeps_the_end_on_a_character_boundary() {
    use h7_threads::hooks::{LAST_TEXT, keep_text};
    let mut kept = String::new();
    keep_text(&mut kept, "first");
    keep_text(&mut kept, "");
    keep_text(&mut kept, "second");
    assert_eq!(kept, "first\n\nsecond");
    // Three bytes a character: the cut never splits one.
    keep_text(&mut kept, &"\u{20ac}".repeat(LAST_TEXT));
    assert!(kept.len() <= LAST_TEXT && kept.len() > LAST_TEXT - 3);
    assert!(kept.chars().all(|c| c == '\u{20ac}'));
}
