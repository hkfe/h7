#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The thread service's calls a thread serves over the wire: rename, pin
//! and fork (thread.toml).

mod support;

use h7_kernel::{Address, Body};
use h7_services_api::pb;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{Say, ThreadMsg, ThreadReply};
use h7_threads::signals::TierEvent;
use h7_threads::state::ThreadState;
use prost::Message;
use support::{Rig, a, create, rig};

/// A wire call of `method` with `args`, as a client sends it.
fn call(method: &str, args: Vec<u8>) -> Body {
    Body::wire(
        pb::common::Call {
            target: Some(pb::common::call::Target::Method(method.into())),
            args,
            ..pb::common::Call::default()
        }
        .encode_to_vec(),
    )
}

/// The reply's ok bytes, or its error.
fn result(body: Body) -> Result<Vec<u8>, pb::common::ServiceError> {
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(bytes) => Ok(bytes),
        pb::common::reply::Result::Error(e) => Err(e),
    }
}

async fn rename(
    r: &mut Rig,
    t: &Address,
    title: &str,
) -> Result<Vec<u8>, pb::common::ServiceError> {
    let args = pb::thread::RenameRequest {
        title: title.into(),
    };
    result(r.call_body(t, call("rename", args.encode_to_vec())).await)
}

async fn pin(r: &mut Rig, t: &Address, pinned: bool) -> Result<Vec<u8>, pb::common::ServiceError> {
    let args = pb::thread::PinRequest { pinned };
    result(r.call_body(t, call("pin", args.encode_to_vec())).await)
}

async fn fork(
    r: &mut Rig,
    t: &Address,
    at_seq: Option<u64>,
) -> Result<pb::thread::ForkReply, pb::common::ServiceError> {
    let args = pb::thread::ForkRequest {
        at_seq,
        title: None,
    };
    result(r.call_body(t, call("fork", args.encode_to_vec())).await)
        .map(|b| pb::thread::ForkReply::decode(b.as_slice()).unwrap())
}

fn say(text: &str) -> ThreadMsg {
    ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    })
}

/// A thread on `backend` that ran one turn and was cooled: its warm
/// state holds session `s-1` (the fake host's).
async fn cooled(r: &mut Rig, t: &Address, backend: &str) {
    let ThreadMsg::Create(mut c) = create("fix the bug") else {
        panic!("a create")
    };
    c.backend = backend.into();
    r.call(t, ThreadMsg::Create(c)).await;
    r.call(t, say("one")).await;
    r.until("the turn to end", || {
        r.tiers
            .has(|e| matches!(e, TierEvent::Busy { busy: false, .. }))
    })
    .await;
    r.call(t, ThreadMsg::Cool).await;
}

/// The thread's state folded from its log.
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
        s.apply(t, &e.entry, e.hash, &h7_threads::facts::JsonFacts);
    }
    s
}

#[tokio::test]
async fn rename_logs_the_new_title_as_one_line() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/1");
    r.call(&t, create("old")).await;
    rename(&mut r, &t, "  new\n name ").await.unwrap();
    let ThreadReply::Info(info) = r.call(&t, ThreadMsg::Status).await else {
        panic!("info")
    };
    assert_eq!(info.title, "new name");
    assert!(r.kinds(&t).await.contains(&tk::RENAMED.to_string()));
}

#[tokio::test]
async fn an_empty_title_is_a_bad_argument() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/2");
    r.call(&t, create("old")).await;
    let e = rename(&mut r, &t, " \n ").await.unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert!(!r.kinds(&t).await.contains(&tk::RENAMED.to_string()));
}

#[tokio::test]
async fn pin_logs_only_a_change() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/3");
    r.call(&t, create("x")).await;
    pin(&mut r, &t, true).await.unwrap();
    pin(&mut r, &t, true).await.unwrap();
    assert!(state(&r, &t).await.pinned);
    pin(&mut r, &t, false).await.unwrap();
    let kinds = r.kinds(&t).await;
    assert_eq!(kinds.iter().filter(|k| *k == tk::PINNED).count(), 2);
    assert!(!state(&r, &t).await.pinned);
}

#[tokio::test]
async fn rename_and_pin_need_a_created_thread() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/4");
    let renamed = rename(&mut r, &t, "x").await.unwrap_err();
    let pinned = pin(&mut r, &t, true).await.unwrap_err();
    assert_eq!(
        (renamed.code.as_str(), pinned.code.as_str()),
        ("h7/thread_not_created", "h7/thread_not_created")
    );
}

#[tokio::test]
async fn a_fork_is_a_new_thread_that_forks_the_session_on_its_first_message() {
    let mut r = rig().await;
    let t = a("h7://you/laptop/thread/5");
    cooled(&mut r, &t, "fake").await;
    let head = state(&r, &t).await.head_seq;
    let child = fork(&mut r, &t, None).await.unwrap().thread;
    let child: Address = child.parse().unwrap();
    assert_ne!(child, t);
    let forked = state(&r, &child).await;
    let created = forked.created.expect("the fork is created");
    assert_eq!(created.fork_session.as_deref(), Some("s-1"));
    assert_eq!(forked.title, "fork: fix the bug");
    let first = r.kinds(&child).await;
    assert_eq!(first[0], tk::CREATED);
    let ev = {
        let got = r
            .store
            .logs()
            .catch_up(&child, 0, h7_kernel::genesis_hash(&child), 1)
            .await
            .unwrap();
        let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
            panic!("entries")
        };
        pb::thread::CreatedEvent::decode(entries[0].entry.payload.as_ref()).unwrap()
    };
    assert_eq!(
        (ev.forked_from.as_deref(), ev.from_seq),
        (Some(t.to_string().as_str()), Some(head))
    );
    assert_eq!(r.call(&child, say("two")).await, ThreadReply::Accepted);
    let starts = r.host.seen.starts.lock().unwrap().clone();
    let last = starts.last().expect("the fork heated");
    assert_eq!((last.resume.as_deref(), last.fork), (Some("s-1"), true));
}

#[tokio::test]
async fn a_fork_is_refused_with_a_coded_reason() {
    let mut r = rig().await;
    // A backend that cannot fork.
    let nofork = a("h7://you/laptop/thread/6");
    cooled(&mut r, &nofork, "nofork").await;
    // No session yet: created, never sent to.
    let fresh = a("h7://you/laptop/thread/7");
    r.call(&fresh, create("x")).await;
    // An entry before the last turn.
    let early = a("h7://you/laptop/thread/8");
    cooled(&mut r, &early, "fake").await;
    // Not created.
    let none = a("h7://you/laptop/thread/9");
    let cases = [
        (&nofork, None, "h7/thread_cannot_fork"),
        (&fresh, None, "h7/thread_cannot_fork"),
        (&early, Some(1), "h7/thread_cannot_fork"),
        (&early, Some(u64::MAX), "h7/thread_cannot_fork"),
        (&none, None, "h7/thread_not_created"),
    ];
    for (t, at, code) in cases {
        let e = fork(&mut r, t, at).await.unwrap_err();
        assert_eq!(e.code, code, "{t} at {at:?}: {}", e.message);
        assert!(!e.next.is_empty(), "{t}: a next step");
    }
}
