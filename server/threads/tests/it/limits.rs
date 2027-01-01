#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 9 Task 12: shared rate buckets, the helper queue and the limits
//! snapshot clients see.

use std::sync::Arc;
use std::time::Duration;

use h7_backend_runtime::rate::RateKey;
use h7_config::{Config, Host, Layer};
use h7_threads::codes;
use h7_threads::limits::{HelperQueue, LimitsSnapshot, rate_gate};

fn config(text: &str) -> Config {
    Config::from_layers(
        &[Layer::inline("test", text).unwrap()],
        Host {
            total_ram_mb: 16_384,
        },
    )
    .unwrap()
}

/// Governor waits on its own (real-time) timer, so this test runs on the
/// real clock: the second caller waits about one second for the next cell.
#[tokio::test]
async fn one_bucket_per_account_and_model_shared_by_all() {
    let cfg = config("[limits.rate]\n\"work/opus\" = { per_minute = 60, burst = 1 }\n");
    let gate = Arc::new(rate_gate(cfg.limits().rate()).unwrap());
    let key = RateKey::new("work", "opus");
    assert!(gate.is_limited(&key));
    assert!(!gate.is_limited(&RateKey::new("work", "haiku")));
    assert_eq!(gate.acquire(&key).await, Duration::ZERO);
    let g2 = gate.clone();
    let k2 = key.clone();
    let waiter = tokio::spawn(async move { g2.acquire(&k2).await });
    for _ in 0..100 {
        if gate.waiting(&key) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        gate.waiting(&key),
        1,
        "a second agent waits in the same bucket"
    );
    assert!(waiter.await.unwrap() > Duration::ZERO);
    assert_eq!(gate.waiting(&key), 0);
}

#[tokio::test(start_paused = true)]
async fn helpers_wait_for_a_slot_then_time_out() {
    let q = Arc::new(HelperQueue::new(1, 4, Duration::from_secs(30)));
    let q2 = q.clone();
    let long =
        tokio::spawn(async move { q2.run(tokio::time::sleep(Duration::from_secs(60))).await });
    tokio::task::yield_now().await;
    assert_eq!(q.running(), 1);
    let q3 = q.clone();
    let late = tokio::spawn(async move { q3.run(async { 7 }).await });
    tokio::task::yield_now().await;
    assert_eq!(q.waiting(), 1);
    tokio::time::advance(Duration::from_secs(31)).await;
    let err = late.await.unwrap().unwrap_err();
    assert_eq!(err.code(), codes::HELPER_TIMEOUT);
    assert!(
        matches!(err, h7_threads::ThreadError::HelperTimeout { waited_ms } if waited_ms >= 30_000),
        "{err:?}"
    );
    assert_eq!(q.waiting(), 0);
    long.await.unwrap().unwrap();
    assert_eq!(q.running(), 0);
    assert_eq!(q.run(async { 7 }).await.unwrap(), 7);
}

#[tokio::test(start_paused = true)]
async fn callers_beyond_the_queue_wait_for_a_place() {
    let q = Arc::new(HelperQueue::new(1, 1, Duration::from_secs(30)));
    let q1 = q.clone();
    let long =
        tokio::spawn(async move { q1.run(tokio::time::sleep(Duration::from_secs(10))).await });
    tokio::task::yield_now().await;
    let q2 = q.clone();
    let queued = tokio::spawn(async move { q2.run(async { 1 }).await });
    tokio::task::yield_now().await;
    let q3 = q.clone();
    let outside = tokio::spawn(async move { q3.run(async { 2 }).await });
    tokio::task::yield_now().await;
    assert_eq!(
        (q.running(), q.waiting()),
        (1, 1),
        "only the queued caller counts"
    );
    long.await.unwrap().unwrap();
    assert_eq!(queued.await.unwrap().unwrap(), 1);
    assert_eq!(outside.await.unwrap().unwrap(), 2);
    assert_eq!((q.running(), q.waiting()), (0, 0));
}

#[test]
fn helper_limits_come_from_config() {
    let cfg = config("[limits]\nhelper_queue = 2\nhelper_timeout_s = 5\n");
    let q = HelperQueue::from_limits(cfg.limits(), 1);
    assert_eq!((q.waiting(), q.running()), (0, 0));
}

#[test]
fn the_snapshot_becomes_the_event_clients_see() {
    let s = LimitsSnapshot {
        hot: 1,
        warm: 2,
        parked: 3,
        hot_mb: 300,
        budget_mb: 4000,
        rate: vec![("work/opus".into(), 3)],
        spawns_waiting: 1,
        helpers_waiting: 0,
    };
    let e = s.to_event(9);
    assert_eq!(
        (e.hot, e.warm, e.parked, e.hot_mb, e.budget_mb, e.at_ms),
        (1, 2, 3, 300, 4000, 9)
    );
    assert_eq!(e.rate[0].key, "work/opus");
    assert_eq!(e.rate[0].waiting, 3);
    assert_eq!((e.spawns_waiting, e.helpers_waiting), (1, 0));
}
