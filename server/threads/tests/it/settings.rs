#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A thread's model, mode and effort (thread.toml `set_model`, `set_mode`,
//! `set_effort`): logged when the thread does not run, sent live when the
//! backend takes it live, and a restart before the next message when it
//! takes it only at launch. The fake host's backends: `launch` (effort at
//! launch), `turn` (effort per turn), `noeffort`; all take `low` and
//! `high` and the modes `default` and `bypassPermissions` (bypass).

use crate::support;

use std::sync::atomic::Ordering;

use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_threads::facts::SchemaFacts;
use h7_threads::kinds::backend::stored;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, rig};

fn call(method: &str, args: Vec<u8>) -> Body {
    Body::wire(
        pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args,
        }
        .encode_to_vec(),
    )
}

/// One setting call; `Err` is the service error's code.
async fn set(r: &mut Rig, t: &Address, what: &str, value: &str) -> Result<(), String> {
    let args = match what {
        "model" => pb::thread::SetModelRequest {
            model: value.into(),
        }
        .encode_to_vec(),
        "mode" => pb::thread::SetModeRequest { mode: value.into() }.encode_to_vec(),
        "effort" => pb::thread::SetEffortRequest {
            effort: value.into(),
        }
        .encode_to_vec(),
        other => panic!("no setting {other}"),
    };
    let body = r.call_body(t, call(&format!("set_{what}"), args)).await;
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(_) => Ok(()),
        pb::common::reply::Result::Error(e) => {
            assert!(!e.next.is_empty(), "{}: a next step", e.code);
            Err(e.code)
        }
    }
}

async fn created_on(r: &mut Rig, t: &Address, backend: &str) {
    let ThreadMsg::Create(mut c) = create("x") else {
        panic!("a create")
    };
    c.backend = backend.into();
    assert!(matches!(
        r.call(t, ThreadMsg::Create(c)).await,
        ThreadReply::Created { .. }
    ));
}

/// Sends one message and waits for its turn to end.
async fn turn(r: &mut Rig, t: &Address, text: &str) {
    let ended = |r: &Rig| {
        r.tiers
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
            .count()
    };
    let before = ended(r);
    let say = ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    });
    assert_eq!(r.call(t, say).await, ThreadReply::Accepted);
    let r: &Rig = r;
    r.until("the turn to end", || ended(r) > before).await;
}

async fn state(r: &Rig, t: &Address) -> ThreadState {
    let mut s = ThreadState::new(t);
    let got = r
        .store
        .logs()
        .catch_up(t, 0, h7_kernel::genesis_hash(t), 10_000)
        .await
        .unwrap();
    let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
        panic!("entries")
    };
    for e in entries {
        s.apply(t, &e.entry, e.hash, &SchemaFacts);
    }
    s
}

fn last_start(r: &Rig) -> h7_backend_runtime::SessionStart {
    r.host.seen.starts.lock().unwrap().last().cloned().unwrap()
}

#[tokio::test]
async fn settings_of_a_thread_not_running_are_logged_and_its_next_session_starts_with_them() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    created_on(&mut r, &t, "launch").await;
    set(&mut r, &t, "model", "opus").await.unwrap();
    set(&mut r, &t, "mode", "default").await.unwrap();
    set(&mut r, &t, "effort", "high").await.unwrap();
    let kinds = r.kinds(&t).await;
    for kind in [
        stored::MODEL_CHANGED,
        stored::MODE_CHANGED,
        tk::EFFORT_CHANGED,
    ] {
        assert!(kinds.contains(&kind.to_string()), "{kind}");
    }
    let s = state(&r, &t).await;
    assert_eq!(
        (s.model.as_deref(), s.mode.as_deref(), s.effort.as_deref()),
        (Some("opus"), Some("default"), Some("high"))
    );
    turn(&mut r, &t, "one").await;
    let start = last_start(&r);
    assert_eq!(
        (
            start.model.as_deref(),
            start.mode.as_deref(),
            start.effort.as_deref()
        ),
        (Some("opus"), Some("default"), Some("high"))
    );
}

#[tokio::test]
async fn a_running_session_takes_what_its_backend_changes_live() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    created_on(&mut r, &t, "turn").await;
    turn(&mut r, &t, "one").await;
    set(&mut r, &t, "model", "m2").await.unwrap();
    set(&mut r, &t, "mode", "default").await.unwrap();
    set(&mut r, &t, "effort", "low").await.unwrap();
    assert_eq!(
        r.host.seen.settings.lock().unwrap().clone(),
        ["model:m2", "mode:default", "effort:low"]
    );
    assert_eq!(state(&r, &t).await.effort.as_deref(), Some("low"));
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_effort_taken_at_launch_restarts_the_session_before_the_next_message() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3");
    created_on(&mut r, &t, "launch").await;
    turn(&mut r, &t, "one").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    // Nothing happens to the session until the next message.
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
    assert!(r.host.seen.settings.lock().unwrap().is_empty());
    turn(&mut r, &t, "two").await;
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 1);
    assert_eq!(r.host.seen.heats.load(Ordering::SeqCst), 2);
    let start = last_start(&r);
    assert_eq!(
        (start.resume.as_deref(), start.effort.as_deref()),
        (Some("s-1"), Some("high"))
    );
    assert_eq!(r.host.seen.inputs.lock().unwrap().clone(), ["one", "two"]);
}

#[tokio::test]
async fn default_clears_the_effort() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    created_on(&mut r, &t, "turn").await;
    set(&mut r, &t, "effort", "high").await.unwrap();
    set(&mut r, &t, "effort", "default").await.unwrap();
    assert_eq!(state(&r, &t).await.effort, None);
    turn(&mut r, &t, "one").await;
    assert_eq!(last_start(&r).effort, None);
}

#[tokio::test]
async fn a_value_the_thread_cannot_take_is_refused_and_not_logged() {
    let mut r = rig().await;
    let launch = a("h7://you/laptop/thread/5");
    created_on(&mut r, &launch, "launch").await;
    let none = a("h7://you/laptop/thread/6");
    created_on(&mut r, &none, "noeffort").await;
    let missing = a("h7://you/laptop/thread/7");
    let cases = [
        (&launch, "mode", "bypassPermissions", "h7/bad_argument"),
        (&launch, "mode", "nosuch", "h7/bad_argument"),
        (&launch, "mode", " ", "h7/bad_argument"),
        (&launch, "model", " ", "h7/bad_argument"),
        (&launch, "effort", "max", "h7/bad_argument"),
        (&none, "effort", "high", "h7/bad_argument"),
        (&missing, "model", "opus", "h7/thread_not_created"),
    ];
    for (t, what, value, code) in cases {
        let got = set(&mut r, t, what, value).await;
        assert_eq!(got, Err(code.to_string()), "{what} {value:?} on {t}");
    }
    for t in [&launch, &none] {
        let kinds = r.kinds(t).await;
        for kind in [
            stored::MODEL_CHANGED,
            stored::MODE_CHANGED,
            tk::EFFORT_CHANGED,
        ] {
            assert!(!kinds.contains(&kind.to_string()), "{t}: {kind}");
        }
    }
}

#[tokio::test]
async fn a_change_the_running_session_refuses_is_the_calls_error() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/8");
    created_on(&mut r, &t, "turn").await;
    turn(&mut r, &t, "one").await;
    assert!(set(&mut r, &t, "model", "refused").await.is_err());
    let s = state(&r, &t).await;
    assert_ne!(s.model.as_deref(), Some("refused"));
}
