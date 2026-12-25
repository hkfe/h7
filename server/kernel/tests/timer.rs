#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 7: detached timers send through the router when they fire
//! (the gate and the bound apply, busy is waited out, a failure is
//! announced); incarnation timers wake the actor itself and end with the
//! incarnation.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use common::*;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::codes;
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Factory, Kind, Letter, Presence,
};
use tokio::sync::oneshot;

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
    until("three beats", || store.entries(&t).len() >= 3).await;
    timer.cancel();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let n = store.entries(&t).len();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(store.entries(&t).len(), n, "no beat after cancel");
}

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
async fn an_unroutable_timer_letter_is_announced() {
    let (fx, _) = start(8);
    let nowhere = a("h7://t/n/plugin/x");
    let timer = fx
        .kernel
        .router()
        .send_after(Duration::ZERO, call(&nowhere, TestMsg::Panic));
    assert!(fx.notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await);
    let n = &fx.notices.of(codes::ACTOR_UNDELIVERED)[0];
    assert_eq!(n.addr, nowhere);
    assert!(n.detail.contains("h7://t/n/client/test"), "{}", n.detail);
    until("the timer task ends", || timer.is_finished()).await;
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

#[tokio::test]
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
    until("the alarm rang", || store.kinds(&alarm) == ["ring"]).await;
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

#[tokio::test]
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
    assert!(fx.notices.wait_for(codes::ACTOR_RESTARTED, 1).await);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        store.kinds(&r),
        ["ring"],
        "the failed behaviour's timer died with it; the rebuilt one rang once"
    );
}

#[tokio::test]
async fn incarnation_timers_end_with_the_incarnation_and_never_wake_it() {
    let (fx, store) = start(8);
    let policy = RestartPolicy::new(0, Duration::from_secs(10), Duration::from_secs(60));
    fx.kernel
        .register_with("h7://t/n/beat/*".parse().unwrap(), wakeups(true), policy);
    let b = a("h7://t/n/beat/1");
    fx.kernel.ensure(&b).await.unwrap();
    until("three beats", || store.entries(&b).len() >= 3).await;
    fx.kernel
        .router()
        .send(Envelope::new(
            Kind::Call,
            client(),
            b.clone(),
            Body::local("panic"),
        ))
        .unwrap();
    assert!(
        fx.notices.wait_for(codes::ACTOR_COLD, 1).await,
        "limit 0: the panic stops the incarnation"
    );
    until("stopped", || fx.kernel.presence(&b) != Presence::Live).await;
    let n = store.entries(&b).len();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        store.entries(&b).len(),
        n,
        "no beat after the incarnation ended"
    );
    assert!(
        matches!(fx.kernel.presence(&b), Presence::Cold { .. }),
        "a heartbeat never wakes an address (spec 7.3)"
    );
    assert_eq!(fx.kernel.stats().live, 0);
}
