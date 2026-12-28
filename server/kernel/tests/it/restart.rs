#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 5: catch-in-place restarts, the restart budget, held
//! addresses and counted dead letters.

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::mailbox::MAX_RETRY;
use h7_kernel::notice::codes;
use h7_kernel::{KernelError, Presence};
use tokio::sync::oneshot;

#[tokio::test(start_paused = true)]
async fn a_panic_restarts_in_place_and_keeps_the_queue() {
    let (fx, store) = start(64);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    send(&fx.kernel, &t, TestMsg::Panic).unwrap();
    let r1 = append(&fx.kernel, &t, "a").unwrap();
    let r2 = append(&fx.kernel, &t, "b").unwrap();
    sem.add_permits(1);
    assert_eq!(r1.await.unwrap(), 1);
    assert_eq!(r2.await.unwrap(), 2);
    assert_eq!(fx.notices.count(codes::ACTOR_RESTARTED), 1);
    assert_eq!(fx.kernel.stats().restarts, 1);
    assert_eq!(
        fx.starts.load(Ordering::SeqCst),
        2,
        "a fresh behaviour started from the store"
    );
    assert_eq!(fx.notices.count(codes::ACTOR_UNDELIVERED), 0);
    assert_eq!(store.kinds(&t).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_fault_restarts_like_a_panic() {
    let (fx, _) = start(64);
    let t = thread(1);
    send(&fx.kernel, &t, TestMsg::Fail).unwrap();
    assert_eq!(append_ok(&fx.kernel, &t, "after").await, 1);
    let n = fx.notices.of(codes::ACTOR_RESTARTED);
    assert_eq!(n.len(), 1);
    assert!(n[0].detail.contains("h7/internal"), "{}", n[0].detail);
    assert_eq!(n[0].addr, t);
}

#[tokio::test(start_paused = true)]
async fn a_restart_rebuilds_state_from_the_store() {
    let (fx, _) = start(64);
    let t = thread(1);
    append_ok(&fx.kernel, &t, "a").await;
    append_ok(&fx.kernel, &t, "b").await;
    send(&fx.kernel, &t, TestMsg::Panic).unwrap();
    let (tx, rx) = oneshot::channel();
    send(&fx.kernel, &t, TestMsg::Ping(tx)).unwrap();
    assert_eq!(rx.await.unwrap(), 2, "the new behaviour read the head");
}

#[tokio::test(start_paused = true)]
async fn past_the_budget_the_address_is_held_and_queued_letters_are_counted() {
    let policy = RestartPolicy::new(2, Duration::from_secs(10), Duration::from_secs(2));
    let store = fake_store();
    let fx = start_with(64, policy, store.clone());
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    for _ in 0..3 {
        send(&fx.kernel, &t, TestMsg::Panic).unwrap();
    }
    let queued: Vec<_> = (0..3)
        .map(|i| append(&fx.kernel, &t, &format!("q{i}")).unwrap())
        .collect();
    sem.add_permits(1);
    for rx in queued {
        assert!(
            rx.await.is_err(),
            "a held actor's queued letters are dropped, not handled"
        );
    }
    fx.notices.wait_for(codes::ACTOR_UNDELIVERED, 1).await;
    let n = &fx.notices.of(codes::ACTOR_UNDELIVERED)[0];
    assert!(n.detail.starts_with("3 "), "{}", n.detail);
    assert_eq!(fx.notices.count(codes::ACTOR_RESTARTED), 2);
    assert_eq!(fx.notices.count(codes::ACTOR_COLD), 1);
    assert_eq!(
        fx.notices.count(codes::ACTOR_FAILED),
        0,
        "a give-up is not reported twice"
    );
    settle().await;
    assert_eq!(
        fx.kernel.stats().undelivered,
        3,
        "the dead letters are counted"
    );
    assert_ne!(
        fx.kernel.presence(&t),
        Presence::Live,
        "the actor is forgotten"
    );
    let err = append(&fx.kernel, &t, "late").unwrap_err();
    let left = err.retry_after().unwrap();
    assert!(
        left > Duration::ZERO && left <= Duration::from_secs(2),
        "{left:?}"
    );
    assert!(matches!(fx.kernel.presence(&t), Presence::Cold { .. }));
    assert!(matches!(
        fx.kernel.ensure(&t).await,
        Err(KernelError::Cold { .. })
    ));
    assert_eq!(fx.kernel.stats().held, 1);
    assert!(store.entries(&t).is_empty());
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        append_ok(&fx.kernel, &t, "after").await,
        1,
        "the hold ends and the next letter wakes it"
    );
}

#[tokio::test(start_paused = true)]
async fn a_held_address_does_not_hold_its_neighbours() {
    let policy = RestartPolicy::new(0, Duration::from_secs(10), Duration::from_secs(60));
    let fx = start_with(64, policy, fake_store());
    send(&fx.kernel, &thread(1), TestMsg::Panic).unwrap();
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    assert_eq!(append_ok(&fx.kernel, &thread(2), "fine").await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_route_policy_can_hold_until_revived() {
    let (fx, _) = start(64);
    let p = a("h7://t/n/plugin/x");
    let policy = RestartPolicy {
        limit: 0,
        window: Duration::from_secs(600),
        holds: vec![],
        then_revive: true,
    };
    fx.kernel.register_with(
        "h7://t/n/plugin/*".parse().unwrap(),
        recorder(fx.starts.clone(), fx.census.clone()),
        policy,
    );
    send(&fx.kernel, &p, TestMsg::Panic).unwrap();
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    assert_eq!(
        fx.notices.count(codes::ACTOR_RESTARTED),
        0,
        "limit 0: no restart in place"
    );
    assert!(
        fx.notices.of(codes::ACTOR_COLD)[0]
            .detail
            .contains("until revived")
    );
    settle().await;
    assert_eq!(
        fx.kernel.presence(&p),
        Presence::Cold { retry_after: None },
        "held"
    );
    let err = append(&fx.kernel, &p, "waits").unwrap_err();
    assert_eq!(
        err.retry_after(),
        Some(MAX_RETRY),
        "held until revived: senders wait, they are not refused"
    );
    assert!(matches!(
        fx.kernel.ensure(&p).await,
        Err(KernelError::Cold {
            retry_after: None,
            ..
        })
    ));
    assert_eq!(
        append_ok(&fx.kernel, &thread(1), "x").await,
        1,
        "routes without a policy keep the default"
    );
    assert!(fx.kernel.revive(&p));
    assert!(!fx.kernel.revive(&p), "nothing left to revive");
    assert_eq!(fx.kernel.presence(&p), Presence::Parked);
    assert_eq!(append_ok(&fx.kernel, &p, "back").await, 1);
}
