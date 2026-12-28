#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 7: detached timers send through the router when they fire
//! (the gate and the bound apply, busy is waited out, a failure is
//! announced); incarnation timers wake the actor itself and end with the
//! incarnation.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use common::*;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::gate::Gate;
use h7_kernel::notice::codes;
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Factory, Kernel, KernelConfig, Kind,
    Letter, Presence, SendError, Timer,
};
use tokio::sync::oneshot;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn send_after_delivers_after_the_delay_and_wakes_the_target() {
    let (fx, store) = start(64);
    let t = thread(1);
    let (tx, rx) = oneshot::channel();
    let t0 = Instant::now();
    let _timer = fx.kernel.router().send_after(
        Duration::from_millis(50),
        call(
            &t,
            TestMsg::Append {
                text: "tick".into(),
                reply: Some(tx),
            },
        ),
    );
    assert_eq!(rx.await.unwrap(), 1, "the parked target woke for the timer");
    assert!(t0.elapsed() >= Duration::from_millis(50));
    assert_eq!(store.kinds(&t), ["send"]);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_timer_never_fires() {
    let (fx, store) = start(64);
    let t = thread(1);
    let timer = fx.kernel.router().send_after(
        Duration::from_millis(30),
        call(
            &t,
            TestMsg::Append {
                text: "x".into(),
                reply: None,
            },
        ),
    );
    timer.cancel();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(store.entries(&t).is_empty());
    assert!(timer.is_finished());
}

#[tokio::test(start_paused = true)]
async fn every_repeats_until_cancelled() {
    let (fx, store) = start(64);
    let t = thread(1);
    let target = t.clone();
    let timer = fx
        .kernel
        .router()
        .every(Duration::from_millis(10), move || {
            call(
                &target,
                TestMsg::Append {
                    text: "beat".into(),
                    reply: None,
                },
            )
        });
    store.wait_until(|s| s.entries(&t).len() >= 3).await;
    timer.cancel();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let n = store.entries(&t).len();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(store.entries(&t).len(), n, "no beat after cancel");
}

#[tokio::test(start_paused = true)]
async fn a_busy_target_makes_the_timer_wait_not_drop() {
    let (fx, _) = start(1);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let (tx, rx) = oneshot::channel();
    let _timer = fx.kernel.router().send_after(
        Duration::ZERO,
        call(
            &t,
            TestMsg::Append {
                text: "late".into(),
                reply: Some(tx),
            },
        ),
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    sem.add_permits(1);
    assert_eq!(rx.await.unwrap(), 1, "delivered once there was room");
    assert_eq!(fx.notices.count(codes::ACTOR_UNDELIVERED), 0);
}

#[tokio::test(start_paused = true)]
async fn send_waiting_waits_out_a_full_mailbox() {
    let (fx, _) = start(1);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let router = fx.kernel.router();
    let (tx, rx) = oneshot::channel();
    let letter = call(
        &t,
        TestMsg::Append {
            text: "w".into(),
            reply: Some(tx),
        },
    );
    let sending = tokio::spawn(async move { router.send_waiting(letter).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!sending.is_finished(), "still waiting for room");
    sem.add_permits(1);
    sending.await.unwrap().unwrap();
    assert_eq!(rx.await.unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_unroutable_timer_letter_is_announced() {
    let (fx, _) = start(8);
    let nowhere = a("h7://t/n/plugin/x");
    let timer = fx
        .kernel
        .router()
        .send_after(Duration::ZERO, call(&nowhere, TestMsg::Panic));
    fx.notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await;
    let n = &fx.notices.of(codes::ACTOR_UNDELIVERED)[0];
    assert_eq!(n.addr, nowhere);
    assert!(n.detail.contains("h7://t/n/client/test"), "{}", n.detail);
    settle().await;
    assert!(timer.is_finished(), "the timer task ended");
}

/// Sets an incarnation timer for itself on a `Duration`; appends `ring` when it fires.
struct Alarm;

impl Behaviour for Alarm {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let from_self = letter.from == *ctx.addr();
            match letter.payload.take::<Duration>() {
                Ok(delay) => {
                    // Dropping the Timer does not cancel it; the incarnation's end does.
                    let _ = ctx.timer_after(delay, Body::local("ring"));
                }
                Err(body) => {
                    if from_self && body.take::<&'static str>().is_ok_and(|s| s == "ring") {
                        ctx.append(&NewEntry::new(ctx.addr().clone(), "ring", Bytes::new()))
                            .await?;
                    }
                }
            }
            Ok(())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn an_actor_can_set_a_timer_for_itself() {
    let (fx, store) = start(8);
    fx.kernel.register(
        "h7://t/n/alarm/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Alarm) as Box<dyn Behaviour>),
    );
    let alarm = a("h7://t/n/alarm/1");
    fx.kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            client(),
            alarm.clone(),
            Body::local(Duration::from_millis(20)),
        ))
        .unwrap();
    store.wait_until(|s| s.kinds(&alarm) == ["ring"]).await;
    assert_eq!(store.entries(&alarm)[0].actor, alarm);
}

/// `start` sets an incarnation timer (a `beat` every 10 ms, or one `ring`
/// after 50 ms); appends each wake-up; panics on `panic`.
struct Wakeups {
    every: bool,
}

impl Behaviour for Wakeups {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if self.every {
                let _ = ctx.timer_every(Duration::from_millis(10), || Body::local("beat"));
            } else {
                let _ = ctx.timer_after(Duration::from_millis(50), Body::local("ring"));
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
            match letter.payload.take::<&'static str>() {
                Ok("panic") => panic!("told to panic"),
                Ok(kind) => {
                    ctx.append(&NewEntry::new(ctx.addr().clone(), kind, Bytes::new()))
                        .await?;
                }
                Err(_) => {}
            }
            Ok(())
        })
    }
}

fn wakeups(every: bool) -> Arc<dyn Factory> {
    Arc::new(move |_: &Address| Box::new(Wakeups { every }) as Box<dyn Behaviour>)
}

#[tokio::test(start_paused = true)]
async fn a_restart_cancels_the_incarnation_timers() {
    let (fx, store) = start(8);
    fx.kernel
        .register("h7://t/n/ringer/*".parse().unwrap(), wakeups(false));
    let r = a("h7://t/n/ringer/1");
    fx.kernel.ensure(&r).await.unwrap();
    fx.kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            client(),
            r.clone(),
            Body::local("panic"),
        ))
        .unwrap();
    fx.notices.wait_for(codes::ACTOR_RESTARTED, 1).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        store.kinds(&r),
        ["ring"],
        "the failed behaviour's timer died with it; the rebuilt one rang once"
    );
}

#[tokio::test(start_paused = true)]
async fn incarnation_timers_end_with_the_incarnation_and_never_wake_it() {
    let (fx, store) = start(8);
    let policy = RestartPolicy::new(0, Duration::from_secs(10), Duration::from_secs(60));
    fx.kernel
        .register_with("h7://t/n/beat/*".parse().unwrap(), wakeups(true), policy);
    let b = a("h7://t/n/beat/1");
    fx.kernel.ensure(&b).await.unwrap();
    store.wait_until(|s| s.entries(&b).len() >= 3).await;
    fx.kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            client(),
            b.clone(),
            Body::local("panic"),
        ))
        .unwrap();
    // Limit 0: the panic stops the incarnation.
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    settle().await;
    assert_ne!(fx.kernel.presence(&b), Presence::Live, "stopped");
    let n = store.entries(&b).len();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        store.entries(&b).len(),
        n,
        "no beat after the incarnation ended"
    );
    assert!(
        matches!(fx.kernel.presence(&b), Presence::Cold { .. }),
        "still held cold by the policy (the spec 7.3 park case is tested with Task 6)"
    );
    assert_eq!(fx.kernel.stats().live, 0);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_builder_stops_a_detached_timer_with_a_notice() {
    let (fx, store) = start(64);
    let t = thread(1);
    let target = t.clone();
    let calls = Arc::new(AtomicU32::new(0));
    let n = calls.clone();
    let timer: Timer = fx
        .kernel
        .router()
        .every(Duration::from_millis(10), move || {
            if n.fetch_add(1, Ordering::SeqCst) == 1 {
                panic!("builder panic on call 2");
            }
            call(
                &target,
                TestMsg::Append {
                    text: "beat".into(),
                    reply: None,
                },
            )
        });
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    settle().await;
    assert!(timer.is_finished(), "the timer task ended");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let failed = fx.notices.of(codes::ACTOR_FAILED);
    assert_eq!(failed.len(), 1, "exactly one coded notice");
    assert_eq!(failed[0].addr, client(), "about the sender of its letters");
    assert!(
        failed[0].detail.contains("builder panic on call 2"),
        "{}",
        failed[0].detail
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2, "no build after the panic");
    assert_eq!(store.kinds(&t), ["send"], "the one good beat landed");
}

/// `start` sets a detached `every` to `to` whose builder panics at once.
struct BadEvery {
    to: Address,
}

impl Behaviour for BadEvery {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let _ = ctx.every(
                Duration::from_millis(10),
                self.to.clone(),
                Kind::Event,
                || -> Body { panic!("detached builder panic") },
            );
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        _letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test(start_paused = true)]
async fn a_panicking_ctx_every_builder_is_announced_about_the_actor() {
    let (fx, _) = start(8);
    let to = thread(1);
    fx.kernel.register(
        "h7://t/n/bad/*".parse().unwrap(),
        Arc::new(move |_: &Address| Box::new(BadEvery { to: to.clone() }) as Box<dyn Behaviour>),
    );
    let bad = a("h7://t/n/bad/1");
    fx.kernel.ensure(&bad).await.unwrap();
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let failed = fx.notices.of(codes::ACTOR_FAILED);
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].addr, bad, "about the actor that set the timer");
    assert!(
        failed[0].detail.contains("detached builder panic"),
        "{}",
        failed[0].detail
    );
    assert_eq!(
        fx.notices.count(codes::ACTOR_RESTARTED),
        0,
        "detached: no restart"
    );
}

/// `start` sets a `timer_every` whose builder panics on its 2nd call ever
/// (the count is shared across incarnations); appends each beat.
struct PanickyBeat {
    calls: Arc<AtomicU32>,
}

impl Behaviour for PanickyBeat {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let calls = self.calls.clone();
            let _ = ctx.timer_every(Duration::from_millis(10), move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                    panic!("incarnation builder panic");
                }
                Body::local("beat")
            });
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if let Ok(kind) = letter.payload.take::<&'static str>() {
                ctx.append(&NewEntry::new(ctx.addr().clone(), kind, Bytes::new()))
                    .await?;
            }
            Ok(())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn a_panicking_incarnation_timer_builder_restarts_the_actor() {
    let (fx, store) = start(8);
    let calls = Arc::new(AtomicU32::new(0));
    let c = calls.clone();
    fx.kernel.register(
        "h7://t/n/pbeat/*".parse().unwrap(),
        Arc::new(move |_: &Address| {
            Box::new(PanickyBeat { calls: c.clone() }) as Box<dyn Behaviour>
        }),
    );
    let b = a("h7://t/n/pbeat/1");
    fx.kernel.ensure(&b).await.unwrap();
    fx.notices.wait_for(codes::ACTOR_RESTARTED, 1).await;
    let restarted = fx.notices.of(codes::ACTOR_RESTARTED);
    assert_eq!(restarted[0].addr, b);
    assert!(
        restarted[0].detail.contains("incarnation builder panic"),
        "{}",
        restarted[0].detail
    );
    // The rebuilt behaviour's timer beats.
    store.wait_until(|s| s.entries(&b).len() >= 3).await;
    assert_eq!(
        fx.notices.count(codes::ACTOR_RESTARTED),
        1,
        "one panic, one restart"
    );
    assert_eq!(fx.notices.count(codes::ACTOR_FAILED), 0);
    assert_eq!(fx.kernel.presence(&b), Presence::Live);
}

/// Refuses every self-addressed letter and every letter to `thread/9`.
struct Picky;

impl Gate<Body> for Picky {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        if env.from == env.to || env.to == thread(9) {
            Err(("h7/denied", String::from("picky")))
        } else {
            Ok(env)
        }
    }
}

fn picky_kernel() -> (Kernel, Arc<NoticeLog>, Arc<FakeStore>) {
    let store = fake_store();
    let notices = fake_notices();
    let cfg = KernelConfig::new(store.clone(), Arc::new(Picky))
        .with_mailbox(8)
        .with_notices(notices.clone());
    let kernel = Kernel::start(cfg).unwrap();
    register_threads(&kernel, Arc::new(Default::default()));
    (kernel, notices, store)
}

#[tokio::test(start_paused = true)]
async fn incarnation_timers_never_pass_the_gate() {
    let (kernel, notices, store) = picky_kernel();
    kernel.register("h7://t/n/beat/*".parse().unwrap(), wakeups(true));
    let b = a("h7://t/n/beat/1");
    kernel.ensure(&b).await.unwrap();
    // The gate does refuse a self-addressed letter sent through the router.
    let refused = kernel.router().send(Envelope::new(
        Kind::Event,
        b.clone(),
        b.clone(),
        Body::local("beat"),
    ));
    assert!(
        matches!(refused, Err(SendError::Refused { .. })),
        "{refused:?}"
    );
    // Three beats past the gate.
    store.wait_until(|s| s.entries(&b).len() >= 3).await;
    assert_eq!(notices.count(codes::ACTOR_UNDELIVERED), 0);
}

#[tokio::test(start_paused = true)]
async fn a_refused_detached_timer_letter_is_announced() {
    let (kernel, notices, store) = picky_kernel();
    let t = thread(9);
    let timer = kernel.router().send_after(
        Duration::ZERO,
        call(
            &t,
            TestMsg::Append {
                text: "no".into(),
                reply: None,
            },
        ),
    );
    notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await;
    let n = &notices.of(codes::ACTOR_UNDELIVERED)[0];
    assert_eq!(n.addr, t);
    assert!(n.detail.contains("h7/denied"), "{}", n.detail);
    settle().await;
    assert!(timer.is_finished(), "the timer task ended");
    assert!(store.entries(&t).is_empty());
}
