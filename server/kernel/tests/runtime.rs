#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 5: router, directory, admission, gate, ensure, span hook,
//! what actors' letters carry, routes and depth.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use common::*;
use h7_kernel::gate::Gate;
use h7_kernel::mailbox::{MAX_RETRY, MIN_RETRY};
use h7_kernel::{
    AddrPattern, Address, Body, Grant, Kernel, KernelConfig, KernelError, Kind, Letter, MsgId,
    Presence, SendError, SpanHook,
};
use tokio::sync::oneshot;

#[tokio::test]
async fn send_delivers_and_appends_in_order() {
    let (fx, store) = start(64);
    let t = thread(1);
    for i in 1..=3 {
        assert_eq!(append_ok(&fx.kernel, &t, &format!("m{i}")).await, i);
    }
    assert_eq!(store.kinds(&t), ["send", "send", "send"]);
    assert_eq!(
        store.entries(&t)[0].actor,
        t,
        "entries carry the writing actor"
    );
    assert_eq!(fx.starts.load(Ordering::SeqCst), 1, "one wake");
    assert_eq!(fx.kernel.presence(&t), Presence::Live);
}

#[tokio::test]
async fn an_unregistered_address_has_no_route() {
    let (fx, _) = start(8);
    let p = a("h7://t/n/plugin/x");
    assert!(matches!(
        send(&fx.kernel, &p, TestMsg::Panic),
        Err(SendError::NoRoute { .. })
    ));
    assert!(matches!(
        fx.kernel.ensure(&p).await,
        Err(KernelError::NoRoute { .. })
    ));
    assert_eq!(fx.kernel.stats().live, 0);
}

#[tokio::test]
async fn a_full_mailbox_answers_busy_and_hands_the_letter_back() {
    let (fx, _) = start(2);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let queued = append(&fx.kernel, &t, "queued").unwrap();
    let l = call(
        &t,
        TestMsg::Append {
            text: "late".into(),
            reply: None,
        },
    );
    let id = l.id;
    let Err(SendError::Busy {
        retry_after,
        letter,
    }) = fx.kernel.router().send(l)
    else {
        panic!("expected busy");
    };
    assert!((MIN_RETRY..=MAX_RETRY).contains(&retry_after));
    assert_eq!(letter.id, id, "the same letter comes back");
    sem.add_permits(1);
    assert_eq!(queued.await.unwrap(), 1);
    send_retry(&fx.kernel, *letter).await;
}

/// Where a letter came from: `None` locally, else (link, peer key).
type Origin = Option<(u64, [u8; 32])>;

struct Spy {
    refuse: Address,
    seen: Mutex<Vec<Origin>>,
}

impl Gate<Body> for Spy {
    fn admit(
        &self,
        env: Letter,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        self.seen.lock().unwrap().push(remote);
        if env.to == self.refuse {
            return Err(("h7/test_refused", "not for you".into()));
        }
        Ok(env)
    }
}

#[tokio::test]
async fn the_gate_sees_every_letter_and_refusals_are_not_delivered() {
    let store = Arc::new(MemStore::new());
    let gate = Arc::new(Spy {
        refuse: thread(1),
        seen: Mutex::new(vec![]),
    });
    let k = Kernel::start(KernelConfig::new(store.clone(), gate.clone()).with_mailbox(1)).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    let err = send(&k, &thread(1), TestMsg::Panic).unwrap_err();
    assert!(matches!(
        err,
        SendError::Refused {
            code: "h7/test_refused",
            ..
        }
    ));
    let err = k
        .router()
        .send_remote(call(&thread(1), TestMsg::Panic), 7, [1; 32])
        .unwrap_err();
    assert!(matches!(err, SendError::Refused { .. }));
    assert_eq!(*gate.seen.lock().unwrap(), vec![None, Some((7, [1; 32]))]);
    assert_eq!(
        k.stats().live,
        0,
        "a refused letter wakes nothing (the gate runs before any spawn)"
    );
    assert_eq!(k.presence(&thread(1)), Presence::Parked);
    assert_eq!(append_ok(&k, &thread(2), "ok").await, 1);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        store.entries(&thread(1)).is_empty(),
        "nothing refused reached the actor"
    );
    assert_eq!(k.stats().restarts, 0, "the refused panic letter never ran");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn actors_send_to_each_other_by_address() {
    let (fx, store) = start(64);
    send(
        &fx.kernel,
        &thread(1),
        TestMsg::Forward {
            to: thread(2),
            text: "hop".into(),
        },
    )
    .unwrap();
    until("thread 2 appended", || store.entries(&thread(2)).len() == 1).await;
    assert_eq!(
        store.entries(&thread(2))[0].payload,
        Bytes::from_static(b"hop")
    );
    assert!(store.entries(&thread(1)).is_empty());
}

#[tokio::test]
async fn ensure_wakes_without_a_letter() {
    let (fx, store) = start(8);
    let t = thread(5);
    assert_eq!(fx.kernel.presence(&t), Presence::Parked);
    fx.kernel.ensure(&t).await.unwrap();
    assert_eq!(fx.kernel.presence(&t), Presence::Live);
    assert_eq!(fx.starts.load(Ordering::SeqCst), 1);
    assert_eq!(store.head_calls(), 1, "start read the head");
    fx.kernel.ensure(&t).await.unwrap();
    assert_eq!(fx.starts.load(Ordering::SeqCst), 1, "already awake");
}

#[tokio::test]
async fn the_span_hook_sees_every_delivered_letter() {
    let seen = Arc::new(AtomicU64::new(0));
    let s = seen.clone();
    let hook: SpanHook = Arc::new(move |_l: &Letter| {
        s.fetch_add(1, Ordering::SeqCst);
        tracing::Span::none()
    });
    let cfg = KernelConfig::new(Arc::new(MemStore::new()), Arc::new(AllowAll)).with_span_hook(hook);
    let k = Kernel::start(cfg).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    for _ in 0..3 {
        append_ok(&k, &thread(1), "x").await;
    }
    assert_eq!(seen.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn the_default_mailbox_is_the_spec_default() {
    let cfg = KernelConfig::new(Arc::new(MemStore::new()), Arc::new(AllowAll));
    assert_eq!(cfg.mailbox, 1024);
    assert_eq!(KernelConfig::DEFAULT_MAILBOX, 1024);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_senders_keep_their_own_order() {
    let (fx, store) = start(64);
    let k = Arc::new(fx.kernel);
    let mut tasks = Vec::new();
    // Three senders per address, each sending 20 letters without waiting
    // for replies, so the senders' letters interleave in the mailbox.
    for t in 0..20u64 {
        for _ in 0..3 {
            let k = k.clone();
            tasks.push(tokio::spawn(async move {
                let mut replies = Vec::new();
                for i in 0..20 {
                    let (tx, rx) = oneshot::channel();
                    send_retry(
                        &k,
                        call(
                            &thread(t),
                            TestMsg::Append {
                                text: format!("{i}"),
                                reply: Some(tx),
                            },
                        ),
                    )
                    .await;
                    replies.push(rx);
                }
                let mut seqs = Vec::new();
                for rx in replies {
                    seqs.push(rx.await.unwrap());
                }
                seqs
            }));
        }
    }
    for task in tasks {
        let seqs = task.await.unwrap();
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "one sender's letters run in its order: {seqs:?}"
        );
    }
    for t in 0..20u64 {
        assert_eq!(store.entries(&thread(t)).len(), 60);
    }
    assert_eq!(k.stats().live, 20);
}

/// Admits everything and keeps (kind, to, cause, has a grant) of each letter.
type Seen = (Kind, Address, Option<MsgId>, bool);

#[derive(Default)]
struct Keep(Mutex<Vec<Seen>>);

impl Gate<Body> for Keep {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        let granted = !matches!(env.grant, Grant::None);
        self.0
            .lock()
            .unwrap()
            .push((env.kind, env.to.clone(), env.cause, granted));
        Ok(env)
    }
}

#[tokio::test]
async fn actor_letters_carry_the_grant_and_the_cause() {
    let gate = Arc::new(Keep::default());
    let k = Kernel::start(KernelConfig::new(Arc::new(MemStore::new()), gate.clone())).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    let forward = call(
        &thread(1),
        TestMsg::Forward {
            to: thread(2),
            text: "hop".into(),
        },
    );
    let id = forward.id;
    k.router().send(forward).unwrap();
    until("the hop passed the gate", || {
        gate.0.lock().unwrap().len() == 2
    })
    .await;
    let seen = gate.0.lock().unwrap().clone();
    assert_eq!(
        seen[0],
        (Kind::Call, thread(1), None, false),
        "the test's own letter"
    );
    assert_eq!(
        seen[1],
        (Kind::Call, thread(2), Some(id), true),
        "the cause is the letter being handled (spec 10.3); a call carries the incarnation's grant"
    );
}

#[tokio::test]
async fn unregister_removes_the_route() {
    let (fx, _) = start(8);
    let pattern: AddrPattern = "h7://t/n/thread/*".parse().unwrap();
    assert!(fx.kernel.unregister(&pattern));
    assert!(!fx.kernel.unregister(&pattern), "already gone");
    assert!(matches!(
        send(&fx.kernel, &thread(1), TestMsg::Panic),
        Err(SendError::NoRoute { .. })
    ));
}

#[tokio::test]
async fn depth_counts_waiting_and_running_letters() {
    let (fx, _) = start(64);
    let t = thread(1);
    assert_eq!(fx.kernel.depth(&t), 0);
    let sem = hold(&fx.kernel, &t);
    let r1 = append(&fx.kernel, &t, "a").unwrap();
    let r2 = append(&fx.kernel, &t, "b").unwrap();
    assert_eq!(fx.kernel.depth(&t), 3, "one running, two waiting");
    sem.add_permits(1);
    r1.await.unwrap();
    r2.await.unwrap();
    until("drained", || fx.kernel.depth(&t) == 0).await;
}
