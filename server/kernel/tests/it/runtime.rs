#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 5: router, directory, admission, gate, ensure, span hook,
//! what actors' letters carry, routes and depth.

use crate::common;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use bytes::Bytes;
use common::*;
use h7_kernel::gate::Gate;
use h7_kernel::mailbox::{MAX_RETRY, MIN_RETRY};
use h7_kernel::store::BoxFuture;
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Kernel, KernelConfig,
    KernelError, Kind, Letter, MsgId, Presence, SendError, SpanHook,
};
use tokio::sync::oneshot;

/// Where each letter the gate saw came from: `None` locally, else (link, peer key).
fn remotes(gate: &FakeGate) -> Vec<Option<(u64, [u8; 32])>> {
    gate.seen().into_iter().map(|s| s.remote).collect()
}

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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

/// `h7 debug` sees the router: each letter before it goes, then how it
/// went. The tap is process-wide; nextest runs each test in its own process.
#[tokio::test(start_paused = true)]
async fn the_route_tap_sees_each_letter_and_how_it_went() {
    use h7_kernel::router::{RouteSeen, RouteTap, set_route_tap};
    use std::sync::Mutex;
    let (fx, _) = start(8);
    let seen: Arc<Mutex<Vec<(Address, bool)>>> = Arc::default();
    let log = seen.clone();
    let tap: RouteTap = Arc::new(move |l: &Letter| {
        let (to, log) = (l.to.clone(), log.clone());
        let done: RouteSeen = Box::new(move |r: Result<(), &SendError>| {
            log.lock().unwrap().push((to, r.is_ok()));
        });
        Some(done)
    });
    set_route_tap(Some(tap));
    let t = thread(1);
    append_ok(&fx.kernel, &t, "m1").await;
    let p = a("h7://t/n/plugin/x");
    assert!(send(&fx.kernel, &p, TestMsg::Panic).is_err());
    set_route_tap(None);
    assert!(!h7_kernel::router::route_tap_on());
    let seen = seen.lock().unwrap().clone();
    assert!(seen.contains(&(t, true)), "{seen:?}");
    assert!(seen.contains(&(p, false)), "{seen:?}");
}

#[tokio::test(start_paused = true)]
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
    send_when_free(&fx.kernel, *letter).await;
}

#[tokio::test(start_paused = true)]
async fn the_gate_sees_every_letter_and_refusals_are_not_delivered() {
    let store = fake_store();
    let gate = fake_gate_refusing([thread(1)]);
    let k = Kernel::start(KernelConfig::new(store.clone(), gate.clone()).with_mailbox(1)).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    let err = send(&k, &thread(1), TestMsg::Panic).unwrap_err();
    assert!(matches!(
        err,
        SendError::Refused {
            code: FAKE_REFUSED,
            ..
        }
    ));
    let err = k
        .router()
        .send_remote(call(&thread(1), TestMsg::Panic), 7, [1; 32])
        .unwrap_err();
    assert!(matches!(err, SendError::Refused { .. }));
    assert_eq!(remotes(&gate), [None, Some((7, [1; 32]))]);
    assert_eq!(
        k.stats().live,
        0,
        "a refused letter wakes nothing (the gate runs before any spawn)"
    );
    assert_eq!(k.presence(&thread(1)), Presence::Parked);
    assert_eq!(append_ok(&k, &thread(2), "ok").await, 1);
    settle().await;
    assert!(
        store.entries(&thread(1)).is_empty(),
        "nothing refused reached the actor"
    );
    assert_eq!(k.stats().restarts, 0, "the refused panic letter never ran");
}

#[tokio::test(start_paused = true)]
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
    store.wait_until(|s| s.entries(&thread(2)).len() == 1).await;
    assert_eq!(
        store.entries(&thread(2))[0].payload,
        Bytes::from_static(b"hop")
    );
    assert!(store.entries(&thread(1)).is_empty());
}

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
async fn the_span_hook_sees_every_delivered_letter() {
    let seen = Arc::new(AtomicU64::new(0));
    let s = seen.clone();
    let hook: SpanHook = Arc::new(move |_l: &Letter| {
        s.fetch_add(1, Ordering::SeqCst);
        tracing::Span::none()
    });
    let cfg = KernelConfig::new(fake_store(), fake_gate()).with_span_hook(hook);
    let k = Kernel::start(cfg).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    for _ in 0..3 {
        append_ok(&k, &thread(1), "x").await;
    }
    assert_eq!(seen.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn the_default_mailbox_is_the_spec_default() {
    let cfg = KernelConfig::new(fake_store(), fake_gate());
    assert_eq!(cfg.mailbox, 1024);
    assert_eq!(KernelConfig::DEFAULT_MAILBOX, 1024);
}

#[tokio::test(start_paused = true)]
async fn concurrent_senders_keep_their_own_order() {
    senders_keep_their_own_order().await;
}

/// The same on real threads, where the senders really race (nightly).
/// Busy answers here wait out `retry_after` in real time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn concurrent_senders_on_threads_keep_their_own_order() {
    senders_keep_their_own_order().await;
}

async fn senders_keep_their_own_order() {
    let (fx, store) = start(64);
    let k = Arc::new(fx.kernel);
    let mut tasks = Vec::new();
    // Three senders per address, each sending 20 letters without waiting
    // for replies and yielding after each, so the senders' letters
    // interleave in the mailbox on one thread too.
    for t in 0..20u64 {
        for _ in 0..3 {
            let k = k.clone();
            tasks.push(tokio::spawn(async move {
                let mut replies = Vec::new();
                for i in 0..20 {
                    let (tx, rx) = oneshot::channel();
                    send_when_free(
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
                    tokio::task::yield_now().await;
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

#[tokio::test(start_paused = true)]
async fn actor_letters_carry_the_grant_and_the_cause() {
    let gate = fake_gate();
    let k = Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap();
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
    gate.wait_seen(2).await;
    let seen: Vec<_> = gate
        .seen()
        .into_iter()
        .map(|s| (s.kind, s.to, s.cause, s.granted))
        .collect();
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

/// Contract spec 8.5: a call that is part of a request passes the
/// request's id on, so one id follows it through every hop.
#[tokio::test(start_paused = true)]
async fn a_call_made_for_a_request_carries_the_requests_id() {
    let gate = fake_gate();
    let k = Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    let request = MsgId::generate();
    let forward = call(
        &thread(1),
        TestMsg::Forward {
            to: thread(2),
            text: "hop".into(),
        },
    )
    .caused_by(request);
    k.router().send(forward).unwrap();
    gate.wait_seen(2).await;
    let seen: Vec<_> = gate.seen().into_iter().map(|s| (s.to, s.cause)).collect();
    assert_eq!(seen[1], (thread(2), Some(request)));
}

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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
    settle().await;
    assert_eq!(fx.kernel.depth(&t), 0, "drained");
}

// ---- review fixes (task-5-review.md I1, M1, M3, M8)

#[tokio::test(start_paused = true)]
async fn a_router_kept_past_the_kernel_answers_stopped() {
    let (fx, store) = start(8);
    let Fx { kernel, starts, .. } = fx;
    let router = kernel.router();
    append_ok(&kernel, &thread(1), "a").await;
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    drop(kernel);
    for t in [thread(1), thread(2)] {
        assert!(
            matches!(
                router.send(call(&t, TestMsg::Panic)),
                Err(SendError::Stopped)
            ),
            "a live and a parked address both answer stopped"
        );
    }
    settle().await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "nothing woke after the drop"
    );
    assert_eq!(store.entries(&thread(1)).len(), 1);
}

/// Admits everything; on the first letter to `trip` it removes the thread
/// route, as an `unregister` racing the send would.
struct Unregisters {
    trip: Address,
    kernel: OnceLock<Weak<Kernel>>,
}

impl Gate<Body> for Unregisters {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        if env.to == self.trip
            && let Some(k) = self.kernel.get().and_then(Weak::upgrade)
        {
            k.unregister(&"h7://t/n/thread/*".parse().unwrap());
        }
        Ok(env)
    }
}

#[tokio::test(start_paused = true)]
async fn a_checked_letter_that_loses_its_route_is_counted() {
    let gate = Arc::new(Unregisters {
        trip: thread(1),
        kernel: OnceLock::new(),
    });
    let k = Arc::new(Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap());
    assert!(gate.kernel.set(Arc::downgrade(&k)).is_ok());
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    assert!(matches!(
        send(&k, &thread(1), TestMsg::Panic),
        Err(SendError::NoRoute { .. })
    ));
    assert_eq!(
        k.stats().undelivered,
        1,
        "past the gate a letter is never handed back, so it is counted"
    );
}

/// Sets `TEST_GRANT` in its first `start` only; panics on `Panic`; sends
/// a call to `to` on `Forward`.
struct GrantOnce(Arc<AtomicBool>);

impl Behaviour for GrantOnce {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if self.0.swap(false, Ordering::SeqCst) {
                ctx.set_grant(TEST_GRANT);
            }
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            match letter.payload.take::<TestMsg>() {
                Ok(TestMsg::Panic) => panic!("test panic"),
                Ok(TestMsg::Forward { to, text }) => {
                    ctx.send(
                        to,
                        Kind::Call,
                        Body::local(TestMsg::Append { text, reply: None }),
                    )
                    .map_err(|e| ActorFault::failed("h7/internal", e))?;
                }
                _ => {}
            }
            Ok(())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_in_place_drops_the_failed_behaviours_grant() {
    let gate = fake_gate();
    let k = Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    let first = Arc::new(AtomicBool::new(true));
    let f = first.clone();
    k.register(
        "h7://t/n/granter/*".parse().unwrap(),
        Arc::new(move |_: &Address| Box::new(GrantOnce(f.clone())) as Box<dyn Behaviour>),
    );
    let g = a("h7://t/n/granter/1");
    let to_thread = |seen: &[Seen]| -> Vec<bool> {
        seen.iter()
            .filter(|s| s.to == thread(2))
            .map(|s| s.granted)
            .collect()
    };
    let forward = || TestMsg::Forward {
        to: thread(2),
        text: "x".into(),
    };
    send(&k, &g, forward()).unwrap();
    gate.wait_until(|s| to_thread(s).len() == 1).await;
    send(&k, &g, TestMsg::Panic).unwrap();
    send(&k, &g, forward()).unwrap();
    gate.wait_until(|s| to_thread(s).len() == 2).await;
    assert_eq!(
        to_thread(&gate.seen()),
        [true, false],
        "the rebuilt behaviour set no grant, so its call carries none"
    );
    assert_eq!(k.stats().restarts, 1);
}

/// What a probe actor is told to send.
enum Probe {
    /// `Ctx::reply` to the letter's sender.
    Reply,
    /// `Ctx::follow` with an explicit cause.
    Follow { to: Address, cause: MsgId },
    /// `send_letter` with a `from` that is not the actor.
    Spoof { to: Address },
}

struct Prober;

impl Behaviour for Prober {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let fail = |e: SendError| ActorFault::failed("h7/internal", e);
            match letter.payload.get::<Probe>() {
                Some(Probe::Reply) => {
                    ctx.reply(&letter, Body::local(())).map_err(fail)?;
                }
                Some(Probe::Follow { to, cause }) => {
                    ctx.follow(to.clone(), Kind::Event, *cause, Body::local(()))
                        .map_err(fail)?;
                }
                Some(Probe::Spoof { to }) => {
                    let forged = Envelope::new(Kind::Event, client(), to.clone(), Body::local(()));
                    ctx.send_letter(forged).map_err(fail)?;
                }
                None => {}
            }
            Ok(())
        })
    }
}

/// (kind, from, to, cause) of a letter the gate saw.
type Hop = (Kind, Address, Address, Option<MsgId>);

async fn probe(msg: Probe, from: Address) -> (Vec<Hop>, MsgId) {
    let gate = fake_gate();
    let k = Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    k.register(
        "h7://t/n/probe/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Prober) as Box<dyn Behaviour>),
    );
    let l = Envelope::new(Kind::Call, from, a("h7://t/n/probe/1"), Body::local(msg));
    let id = l.id;
    k.router().send(l).unwrap();
    gate.wait_seen(2).await;
    let hops = gate
        .seen()
        .into_iter()
        .map(|s| (s.kind, s.from, s.to, s.cause))
        .collect();
    (hops, id)
}

#[tokio::test(start_paused = true)]
async fn reply_goes_to_the_sender_caused_by_the_call() {
    let (hops, id) = probe(Probe::Reply, thread(9)).await;
    assert_eq!(
        hops[1],
        (Kind::Reply, a("h7://t/n/probe/1"), thread(9), Some(id))
    );
}

#[tokio::test(start_paused = true)]
async fn follow_carries_the_given_cause() {
    let other = Envelope::new(Kind::Call, client(), thread(9), ()).id;
    let (hops, id) = probe(
        Probe::Follow {
            to: thread(9),
            cause: other,
        },
        client(),
    )
    .await;
    assert_ne!(other, id);
    assert_eq!(
        hops[1],
        (Kind::Event, a("h7://t/n/probe/1"), thread(9), Some(other))
    );
}

#[tokio::test(start_paused = true)]
async fn an_actor_cannot_send_as_someone_else() {
    let (hops, _) = probe(Probe::Spoof { to: thread(9) }, client()).await;
    assert_eq!(hops[1].0, Kind::Event);
    assert_eq!(
        hops[1].1,
        a("h7://t/n/probe/1"),
        "from is forced to the actor"
    );
    assert_eq!(hops[1].2, thread(9));
}

#[tokio::test(start_paused = true)]
async fn ensure_reports_a_failed_wake() {
    let store = fake_store();
    let fx = start_with(8, Default::default(), store.clone());
    let t = thread(1);
    store.fail_heads(1);
    assert!(matches!(
        fx.kernel.ensure(&t).await,
        Err(KernelError::WakeFailed { .. })
    ));
    settle().await;
    assert_ne!(
        fx.kernel.presence(&t),
        Presence::Live,
        "the failed incarnation is forgotten"
    );
    fx.kernel.ensure(&t).await.unwrap();
    assert_eq!(fx.kernel.presence(&t), Presence::Live);
}

#[tokio::test(start_paused = true)]
async fn a_remote_letter_to_a_live_actor_passes_the_gate_once() {
    let gate = fake_gate();
    let k = Kernel::start(KernelConfig::new(fake_store(), gate.clone())).unwrap();
    register_threads(&k, Arc::new(AtomicU64::new(0)));
    assert_eq!(append_ok(&k, &thread(1), "local").await, 1);
    assert_eq!(k.presence(&thread(1)), Presence::Live);
    let (tx, rx) = oneshot::channel();
    let l = call(
        &thread(1),
        TestMsg::Append {
            text: "remote".into(),
            reply: Some(tx),
        },
    );
    k.router().send_remote(l, 7, [1; 32]).unwrap();
    assert_eq!(rx.await.unwrap(), 2);
    assert_eq!(remotes(&gate), [None, Some((7, [1; 32]))]);
}
