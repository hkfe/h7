#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 6: park drains, flushes and evicts; wake is lazy; the
//! admission count and the restart budget survive park and wake.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::*;
use futures::stream::{self, StreamExt};
use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::codes;
use h7_kernel::park::Parked;
use h7_kernel::{ChainHead, Kernel, KernelError, Presence, SendError, verify_chain};

#[tokio::test(start_paused = true)]
async fn park_then_send_wakes_with_the_seq_restored() {
    let (fx, store) = start(64);
    let t = thread(1);
    assert_eq!(append_ok(&fx.kernel, &t, "a").await, 1);
    assert_eq!(append_ok(&fx.kernel, &t, "b").await, 2);
    assert_eq!(
        fx.kernel.park(&t).await.unwrap(),
        Parked::Parked { evicted: true }
    );
    assert_eq!(fx.kernel.presence(&t), Presence::Parked);
    assert_eq!(store.loaded(), 0, "park evicted the log");
    assert_eq!(store.evicted(), vec![t.clone()]);
    assert_eq!(
        append_ok(&fx.kernel, &t, "c").await,
        3,
        "the woken incarnation rebuilt from the store"
    );
    assert_eq!(fx.starts.load(Ordering::SeqCst), 2);
    let s = fx.kernel.stats();
    assert_eq!((s.parks, s.evictions), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn parking_nothing_is_a_no_op() {
    let (fx, store) = start(8);
    assert_eq!(fx.kernel.park(&thread(9)).await.unwrap(), Parked::NotLive);
    assert!(store.evicted().is_empty());
}

#[tokio::test(start_paused = true)]
async fn queued_letters_finish_before_the_park() {
    let (fx, store) = start(64);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let replies: Vec<_> = (0..5)
        .map(|i| append(&fx.kernel, &t, &format!("{i}")).unwrap())
        .collect();
    let parking = fx.kernel.park(&t);
    tokio::pin!(parking);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut parking)
            .await
            .is_err(),
        "held: still draining"
    );
    assert_eq!(fx.kernel.presence(&t), Presence::Parking);
    sem.add_permits(1);
    assert_eq!(parking.await.unwrap(), Parked::Parked { evicted: true });
    for (i, rx) in replies.into_iter().enumerate() {
        assert_eq!(rx.await.unwrap(), u64::try_from(i).unwrap() + 1);
    }
    assert_eq!(store.kinds(&t).len(), 5);
}

#[tokio::test(start_paused = true)]
async fn park_right_after_send_loses_nothing() {
    let (fx, _) = start(64);
    let t = thread(1);
    let mut replies = Vec::new();
    for i in 0..200 {
        replies.push(append(&fx.kernel, &t, &format!("{i}")).unwrap());
        fx.kernel.park(&t).await.unwrap();
    }
    for rx in replies {
        rx.await.expect("an accepted send was dropped");
    }
    assert_eq!(fx.kernel.stats().live, 0);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_park_future_does_not_wedge_the_address() {
    let (fx, _) = start(64);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    // Start a park and drop it at once (a timeout or a lost select).
    let _ = tokio::time::timeout(Duration::ZERO, fx.kernel.park(&t)).await;
    sem.add_permits(1);
    settle().await;
    assert_eq!(
        fx.kernel.presence(&t),
        Presence::Parked,
        "the drain finished"
    );
    assert_eq!(append_ok(&fx.kernel, &t, "after").await, 1);
}

#[tokio::test(start_paused = true)]
async fn the_mailbox_bound_holds_across_a_park() {
    let (fx, _) = start(2);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let queued = append(&fx.kernel, &t, "queued").unwrap();
    let kernel = Arc::new(fx.kernel);
    let parking = tokio::spawn({
        let kernel = kernel.clone();
        let t = t.clone();
        async move { kernel.park(&t).await }
    });
    settle().await;
    assert_eq!(kernel.presence(&t), Presence::Parking);
    // The parking incarnation still holds two letters: a new one inherits the count.
    let err = append(&kernel, &t, "over").unwrap_err();
    assert!(matches!(err, SendError::Busy { .. }));
    sem.add_permits(1);
    assert_eq!(queued.await.unwrap(), 1);
    // The busy send started nothing (busy answers come before the gate and
    // only an admitted letter wakes an incarnation), so the drain evicts.
    assert_eq!(
        parking.await.unwrap().unwrap(),
        Parked::Parked { evicted: true }
    );
    assert_eq!(append_ok(&kernel, &t, "room").await, 2);
}

#[tokio::test(start_paused = true)]
async fn a_send_during_the_drain_waits_for_the_old_incarnation() {
    let (fx, store) = start(64);
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let first = append(&fx.kernel, &t, "first").unwrap();
    let kernel = Arc::new(fx.kernel);
    let parking = tokio::spawn({
        let kernel = kernel.clone();
        let t = t.clone();
        async move { kernel.park(&t).await }
    });
    settle().await;
    assert_eq!(kernel.presence(&t), Presence::Parking);
    let second = append(&kernel, &t, "second").unwrap();
    assert_eq!(
        kernel.presence(&t),
        Presence::Live,
        "a new incarnation queued the letter"
    );
    sem.add_permits(1);
    assert_eq!(first.await.unwrap(), 1);
    assert_eq!(
        second.await.unwrap(),
        2,
        "it ran only after the old one stopped"
    );
    assert_eq!(
        parking.await.unwrap().unwrap(),
        Parked::Parked { evicted: false },
        "the log is in use again"
    );
    assert_eq!(store.kinds(&t).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_restart_budget_survives_park_and_wake() {
    let policy = RestartPolicy::new(2, Duration::from_secs(10), Duration::from_secs(60));
    let fx = start_with(64, policy, fake_store());
    let t = thread(1);
    for _ in 0..2 {
        send(&fx.kernel, &t, TestMsg::Panic).unwrap();
        append_ok(&fx.kernel, &t, "x").await;
        fx.kernel.park(&t).await.unwrap();
    }
    send(&fx.kernel, &t, TestMsg::Panic).unwrap();
    // The third failure across incarnations goes cold.
    fx.notices.wait_for(codes::ACTOR_COLD, 1).await;
    settle().await;
    assert!(
        matches!(fx.kernel.presence(&t), Presence::Cold { .. }),
        "held"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_flush_keeps_the_log_and_says_so() {
    let store = fake_store();
    let fx = start_with(64, RestartPolicy::default(), store.clone());
    let t = thread(1);
    append_ok(&fx.kernel, &t, "a").await;
    store.fail_flushes(1);
    assert_eq!(
        fx.kernel.park(&t).await.unwrap(),
        Parked::Parked { evicted: false }
    );
    assert_eq!(
        store.loaded(),
        1,
        "not evicted: the log may hold unsynced entries"
    );
    assert_eq!(fx.kernel.stats().park_flush_failures, 1);
    assert_eq!(
        fx.notices.count("h7/internal"),
        1,
        "the store's own code, with the address"
    );
}

/// Wakes and parks `n` addresses, `width` at a time.
async fn wake_and_park_many(k: &Kernel, n: u64, width: usize) {
    stream::iter(0..n)
        .map(|i| async move {
            let t = thread(i);
            k.ensure(&t).await.unwrap();
            k.park(&t).await.unwrap();
        })
        .buffer_unordered(width)
        .collect::<Vec<_>>()
        .await;
}

#[tokio::test(start_paused = true)]
async fn many_parked_addresses_leave_nothing_behind() {
    let (fx, store) = start(8);
    let k = &fx.kernel;
    wake_and_park_many(k, 200, 16).await;
    settle().await;
    let s = k.stats();
    assert_eq!((s.live, s.parking, s.tracked, s.restarts), (0, 0, 0, 0));
    assert_eq!((s.parks, s.evictions), (200, 200));
    assert_eq!(store.loaded(), 0, "every log was evicted");
}

/// The same on real threads at scale (nightly).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn many_parked_addresses_on_threads_leave_nothing_behind() {
    let (fx, store) = start(8);
    let k = &fx.kernel;
    wake_and_park_many(k, 10_000, 256).await;
    // Supervisor events land on other threads; there is no signal for them.
    while k.stats().tracked != 0 {
        tokio::task::yield_now().await;
    }
    let s = k.stats();
    assert_eq!((s.live, s.parking, s.tracked, s.restarts), (0, 0, 0, 0));
    assert_eq!((s.parks, s.evictions), (10_000, 10_000));
    assert_eq!(store.loaded(), 0, "every log was evicted");
}

#[tokio::test(start_paused = true)]
async fn concurrent_parks_and_sends_lose_nothing() {
    parks_and_sends_race(4, 50).await;
}

/// The same on real threads with more letters (nightly).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn concurrent_parks_and_sends_on_threads_lose_nothing() {
    parks_and_sends_race(4, 500).await;
}

/// `writers` tasks each append `each` letters to one address while
/// another task parks it in a loop.
async fn parks_and_sends_race(writers: usize, each: u64) {
    let (fx, store) = start(64);
    let census = fx.census.clone();
    let kernel = Arc::new(fx.kernel);
    let t = thread(1);
    let stop = Arc::new(AtomicBool::new(false));
    let parker = tokio::spawn({
        let (kernel, t, stop) = (kernel.clone(), t.clone(), stop.clone());
        async move {
            let mut parks = 0u32;
            while !stop.load(Ordering::Relaxed) {
                kernel.park(&t).await.unwrap();
                parks += 1;
                tokio::task::yield_now().await;
            }
            parks
        }
    });
    let senders: Vec<_> = (0..writers)
        .map(|_| {
            let (kernel, t) = (kernel.clone(), t.clone());
            tokio::spawn(async move {
                let mut seqs = Vec::new();
                for i in 0..each {
                    seqs.push(append_ok(&kernel, &t, &format!("{i}")).await);
                }
                seqs
            })
        })
        .collect();
    for s in senders {
        let seqs = s.await.unwrap();
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "a sender's seqs only grow: {seqs:?}"
        );
    }
    stop.store(true, Ordering::Relaxed);
    assert!(parker.await.unwrap() > 0, "the parker ran");
    assert_eq!(
        census.peak(),
        1,
        "never two incarnations of one address at once (decision 10)"
    );
    let total = u64::try_from(writers).unwrap() * each;
    let raw = store.raw(&t);
    assert_eq!(
        u64::try_from(raw.len()).unwrap(),
        total,
        "every accepted append landed once"
    );
    assert_eq!(
        verify_chain(ChainHead::genesis(&t), &raw).unwrap().seq,
        total,
        "one unbroken chain"
    );
}

#[tokio::test(start_paused = true)]
async fn a_parking_busy_letter_never_reaches_the_gate() {
    let gate = fake_gate();
    let fx = start_gated(2, RestartPolicy::default(), fake_store(), gate.clone());
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let queued = append(&fx.kernel, &t, "queued").unwrap();
    let kernel = Arc::new(fx.kernel);
    let parking = tokio::spawn({
        let kernel = kernel.clone();
        let t = t.clone();
        async move { kernel.park(&t).await }
    });
    settle().await;
    assert_eq!(kernel.presence(&t), Presence::Parking);
    let seen = gate.count();
    let err = append(&kernel, &t, "over").unwrap_err();
    assert!(matches!(err, SendError::Busy { .. }));
    assert_eq!(
        gate.count(),
        seen,
        "a busy answer comes before the gate (decision 4)"
    );
    assert_eq!(kernel.stats().live, 0, "the busy send woke nothing");
    assert_eq!(kernel.presence(&t), Presence::Parking);
    sem.add_permits(1);
    assert_eq!(queued.await.unwrap(), 1);
    parking.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_busy_flush_is_retried_then_evicts() {
    let store = fake_store();
    let fx = start_with(64, RestartPolicy::default(), store.clone());
    let t = thread(1);
    append_ok(&fx.kernel, &t, "a").await;
    store.busy_flushes(1);
    assert_eq!(
        fx.kernel.park(&t).await.unwrap(),
        Parked::Parked { evicted: true },
        "the second attempt flushed"
    );
    assert_eq!(store.loaded(), 0);
    let s = fx.kernel.stats();
    assert_eq!((s.park_flush_failures, s.evictions), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn a_store_that_stays_busy_is_counted_and_keeps_the_log() {
    let store = fake_store();
    let fx = start_with(64, RestartPolicy::default(), store.clone());
    let t = thread(1);
    append_ok(&fx.kernel, &t, "a").await;
    store.busy_flushes(100);
    assert_eq!(
        fx.kernel.park(&t).await.unwrap(),
        Parked::Parked { evicted: false }
    );
    assert_eq!(store.loaded(), 1, "not evicted: unsynced entries");
    assert_eq!(fx.kernel.stats().park_flush_failures, 1);
    assert_eq!(fx.kernel.presence(&t), Presence::Parked);
    store.busy_flushes(0);
    assert_eq!(append_ok(&fx.kernel, &t, "b").await, 2);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_flush_does_not_wedge_the_address() {
    let store = fake_store();
    let fx = start_with(64, RestartPolicy::default(), store.clone());
    let t = thread(1);
    append_ok(&fx.kernel, &t, "a").await;
    store.panic_flushes(1);
    let err = fx.kernel.park(&t).await.unwrap_err();
    assert!(matches!(err, KernelError::Park { .. }), "{err:?}");
    assert_eq!(
        fx.kernel.presence(&t),
        Presence::Parked,
        "the drop guard removed the parking entry"
    );
    assert_eq!(
        append_ok(&fx.kernel, &t, "b").await,
        2,
        "the next letter wakes it with the seq restored"
    );
}

#[tokio::test(start_paused = true)]
async fn a_successor_parked_before_the_first_drain_ends() {
    let (fx, store) = start(64);
    let census = fx.census.clone();
    let t = thread(1);
    let sem = hold(&fx.kernel, &t);
    let kernel = Arc::new(fx.kernel);
    let first = tokio::spawn({
        let kernel = kernel.clone();
        let t = t.clone();
        async move { kernel.park(&t).await }
    });
    settle().await;
    assert_eq!(kernel.presence(&t), Presence::Parking);
    let reply = append(&kernel, &t, "second").unwrap();
    assert_eq!(kernel.presence(&t), Presence::Live, "a successor waits");
    let second = tokio::spawn({
        let kernel = kernel.clone();
        let t = t.clone();
        async move { kernel.park(&t).await }
    });
    settle().await;
    assert_eq!(
        (kernel.presence(&t), kernel.stats().live),
        (Presence::Parking, 0),
        "the successor is parking too"
    );
    sem.add_permits(1);
    assert_eq!(
        first.await.unwrap().unwrap(),
        Parked::Parked { evicted: false },
        "a newer incarnation owns the log"
    );
    assert_eq!(reply.await.unwrap(), 1);
    assert_eq!(
        second.await.unwrap().unwrap(),
        Parked::Parked { evicted: true }
    );
    assert_eq!(census.peak(), 1, "never two incarnations at once");
    assert_eq!(store.loaded(), 0);
    assert_eq!(kernel.presence(&t), Presence::Parked);
}
