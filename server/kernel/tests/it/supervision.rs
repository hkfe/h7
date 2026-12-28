#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 8: failures outside a handler (a wake or rebuild that
//! fails or panics) take ractor's ActorFailed path: the supervisor forgets
//! the incarnation, counts the queued letters, charges the budget, says so
//! with coded notices, and the next letter wakes a fresh incarnation.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use h7_kernel::budget::{MIN_HOLD, RestartPolicy};
use h7_kernel::notice::codes;
use h7_kernel::{Presence, SendError};

// Holds are never shorter than `MIN_HOLD` (1 s), so the hold test uses it.
fn policy(limit: usize) -> RestartPolicy {
    RestartPolicy::new(limit, Duration::from_secs(10), MIN_HOLD)
}

fn faulty(limit: usize) -> (Fx, Arc<FakeStore>) {
    let store = fake_store();
    (start_with(64, policy(limit), store.clone()), store)
}

#[tokio::test(start_paused = true)]
async fn a_failed_wake_takes_the_actor_failed_path() {
    let (fx, store) = faulty(3);
    let t = thread(1);
    store.fail_heads(1);
    // Queued before the actor first runs (current-thread runtime): all
    // three wait behind the failing wake.
    let replies: Vec<_> = (0..3)
        .map(|i| append(&fx.kernel, &t, &format!("{i}")).unwrap())
        .collect();
    for rx in replies {
        assert!(rx.await.is_err(), "dropped with the failed incarnation");
    }
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    let failed = &fx.notices.of(codes::ACTOR_FAILED)[0];
    assert_eq!(failed.addr, t);
    assert!(
        failed.detail.contains("could not rebuild its state"),
        "{}",
        failed.detail
    );
    assert!(
        failed.detail.contains("injected store fault"),
        "{}",
        failed.detail
    );
    fx.notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await;
    let lost = &fx.notices.of(codes::ACTOR_UNDELIVERED)[0];
    assert!(lost.detail.starts_with("3 "), "{}", lost.detail);
    settle().await;
    let s = fx.kernel.stats();
    assert_eq!((s.failures, s.undelivered), (1, 3), "counted");
    assert_eq!(
        fx.notices.count(codes::ACTOR_RESTARTED),
        0,
        "an escape is not a restart in place"
    );
    settle().await;
    assert_eq!(fx.kernel.presence(&t), Presence::Parked, "forgotten");
    assert_eq!(
        append_ok(&fx.kernel, &t, "healed").await,
        1,
        "the next letter wakes a fresh incarnation"
    );
    settle().await;
    assert_eq!(
        fx.kernel.stats().tracked,
        1,
        "supervisor bookkeeping settled"
    );
}

#[tokio::test(start_paused = true)]
async fn a_panicking_wake_is_caught_and_reported() {
    let (fx, store) = faulty(3);
    let t = thread(1);
    store.panic_heads(1);
    let rx = append(&fx.kernel, &t, "x").unwrap();
    assert!(rx.await.is_err());
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    let failed = &fx.notices.of(codes::ACTOR_FAILED)[0];
    assert!(
        failed.detail.contains("panicked while rebuilding"),
        "{}",
        failed.detail
    );
    assert!(
        failed.detail.contains("injected panic in head"),
        "{}",
        failed.detail
    );
    settle().await;
    assert_eq!(fx.kernel.presence(&t), Presence::Parked, "forgotten");
    assert_eq!(append_ok(&fx.kernel, &t, "healed").await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_rebuild_after_a_panic_escapes_and_is_charged_once() {
    // A budget of 1: charging the panic and then the failed rebuild would
    // put the address on hold; charging once must not.
    let (fx, store) = faulty(1);
    let t = thread(1);
    assert_eq!(append_ok(&fx.kernel, &t, "a").await, 1);
    store.fail_heads(1);
    send(&fx.kernel, &t, TestMsg::Panic).unwrap();
    let queued = append(&fx.kernel, &t, "b").unwrap();
    assert!(queued.await.is_err(), "queued behind the failed rebuild");
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    assert_eq!(
        fx.notices.count(codes::ACTOR_RESTARTED),
        1,
        "the panic restarted in place first"
    );
    fx.notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await;
    settle().await;
    assert_eq!(fx.kernel.presence(&t), Presence::Parked, "forgotten");
    assert_eq!(
        fx.notices.count(codes::ACTOR_COLD),
        0,
        "one failure, one charge"
    );
    assert_eq!(
        append_ok(&fx.kernel, &t, "c").await,
        2,
        "rebuilt from the store: only `a` was written"
    );
}

#[tokio::test(start_paused = true)]
async fn repeated_escapes_hold_the_address() {
    let (fx, store) = faulty(1);
    let t = thread(1);
    store.fail_heads(2);
    for n in 1..=2 {
        let rx = append(&fx.kernel, &t, "x").unwrap();
        assert!(rx.await.is_err());
        fx.notices.wait_for(codes::ACTOR_FAILED, n).await;
        settle().await;
        assert_ne!(fx.kernel.presence(&t), Presence::Live, "forgotten");
        if n == 1 {
            // The cold notice goes out with the failed one, so none yet
            // means the first escape was charged once and left in budget.
            assert_eq!(
                fx.notices.count(codes::ACTOR_COLD),
                0,
                "one escape is within a budget of 1"
            );
        }
    }
    // The second escape is past a budget of 1.
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    let cold = fx.notices.of(codes::ACTOR_COLD);
    assert_eq!(cold.len(), 1, "one hold, one notice: {cold:?}");
    assert_eq!(cold[0].addr, t);
    assert!(
        cold[0].detail.contains("failed more than 1 times"),
        "{}",
        cold[0].detail
    );
    assert!(cold[0].detail.contains("held for"), "{}", cold[0].detail);
    assert!(matches!(fx.kernel.presence(&t), Presence::Cold { .. }));
    let err = append(&fx.kernel, &t, "held").unwrap_err();
    assert!(matches!(err, SendError::Busy { retry_after, .. } if retry_after <= MIN_HOLD));
    tokio::time::advance(MIN_HOLD).await;
    assert_eq!(append_ok(&fx.kernel, &t, "after").await, 1);
}

#[tokio::test(start_paused = true)]
async fn an_escape_can_hold_until_revived() {
    // Spec 7.4 "then park": limit 0 and no timed holds, so the first
    // escape parks the address until `Kernel::revive`.
    let store = fake_store();
    let park = RestartPolicy {
        limit: 0,
        window: Duration::from_secs(600),
        holds: vec![],
        then_revive: true,
    };
    let fx = start_with(64, park, store.clone());
    let t = thread(1);
    store.fail_heads(1);
    let rx = append(&fx.kernel, &t, "x").unwrap();
    assert!(rx.await.is_err());
    fx.notices.wait_for(codes::ACTOR_FAILED, 1).await;
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    let cold = &fx.notices.of(codes::ACTOR_COLD)[0];
    assert_eq!(cold.addr, t);
    assert!(
        cold.detail.contains("held until revived"),
        "{}",
        cold.detail
    );
    settle().await;
    assert_eq!(
        fx.kernel.presence(&t),
        Presence::Cold { retry_after: None },
        "held"
    );
    assert!(append(&fx.kernel, &t, "waits").is_err(), "still held");
    assert!(fx.kernel.revive(&t));
    assert_eq!(fx.kernel.presence(&t), Presence::Parked);
    assert_eq!(append_ok(&fx.kernel, &t, "back").await, 1);
    assert_eq!(fx.notices.count(codes::ACTOR_COLD), 1);
}

#[tokio::test(start_paused = true)]
async fn a_busy_store_is_waited_out_not_reported() {
    let (fx, store) = faulty(3);
    let t = thread(1);
    store.busy_appends(3);
    assert_eq!(append_ok(&fx.kernel, &t, "x").await, 1);
    assert!(fx.notices.all().is_empty(), "{:?}", fx.notices.all());
    assert_eq!(fx.kernel.stats().restarts, 0);
}
