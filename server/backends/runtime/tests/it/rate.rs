#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_backend_runtime::rate::{Bucket, RateError, RateGate, RateKey};

fn key(model: &str) -> RateKey {
    RateKey::new("work", model)
}

#[test]
fn keys_parse_at_the_first_slash() {
    assert_eq!(
        RateKey::parse("work/claude-opus-5-6"),
        Some(key("claude-opus-5-6"))
    );
    assert_eq!(RateKey::parse("a/b/c"), Some(RateKey::new("a", "b/c")));
    assert_eq!(RateKey::parse("nokey"), None);
    assert_eq!(RateKey::parse("/m"), None);
    assert_eq!(RateKey::parse("a/"), None);
}

#[test]
fn a_zero_bucket_is_refused_at_load() {
    let err = RateGate::new([(
        key("m"),
        Bucket {
            per_minute: 0,
            burst: 1,
        },
    )])
    .err()
    .unwrap();
    assert_eq!(
        err,
        RateError::Zero {
            key: "work/m".into()
        }
    );
    assert_eq!(err.code(), "h7/config_invalid");
    assert!(
        RateGate::new([(
            key("m"),
            Bucket {
                per_minute: 5,
                burst: 0
            }
        )])
        .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unlimited_key_never_waits() {
    let gate = RateGate::new([(
        key("limited"),
        Bucket {
            per_minute: 1,
            burst: 1,
        },
    )])
    .unwrap();
    assert!(!gate.is_limited(&key("free")));
    for _ in 0..100 {
        assert_eq!(gate.acquire(&key("free")).await, Duration::ZERO);
    }
    assert_eq!(
        RateGate::unlimited().acquire(&key("x")).await,
        Duration::ZERO
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_burst_passes_then_requests_wait_their_turn() {
    // 600 a minute is one every 100 ms; a burst of 2 passes at once.
    let gate = RateGate::new([(
        key("m"),
        Bucket {
            per_minute: 600,
            burst: 2,
        },
    )])
    .unwrap();
    assert_eq!(gate.acquire(&key("m")).await, Duration::ZERO);
    assert_eq!(gate.acquire(&key("m")).await, Duration::ZERO);
    let start = Instant::now();
    let waited = gate.acquire(&key("m")).await;
    assert!(waited >= Duration::from_millis(50), "{waited:?}");
    assert!(start.elapsed() >= Duration::from_millis(50));
    assert_eq!(gate.waiting(&key("m")), 0, "a served waiter stops counting");
}

/// Polls until `key` has `want` waiters, for up to 2 s.
async fn wait_for_waiting(gate: &RateGate, key: &RateKey, want: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while gate.waiting(key) != want && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_is_counted_per_key_and_a_dropped_wait_stops_counting() {
    // One a minute: after the first, everyone waits.
    let gate = Arc::new(
        RateGate::new([
            (
                key("a"),
                Bucket {
                    per_minute: 1,
                    burst: 1,
                },
            ),
            (
                key("b"),
                Bucket {
                    per_minute: 1,
                    burst: 1,
                },
            ),
        ])
        .unwrap(),
    );
    gate.acquire(&key("a")).await;
    let waiters: Vec<_> = (0..3)
        .map(|_| {
            let gate = gate.clone();
            tokio::spawn(async move { gate.acquire(&key("a")).await })
        })
        .collect();
    wait_for_waiting(&gate, &key("a"), 3).await;
    assert_eq!(gate.waiting(&key("a")), 3);
    assert_eq!(
        gate.waiting(&key("b")),
        0,
        "another model has its own bucket"
    );
    assert_eq!(gate.acquire(&key("b")).await, Duration::ZERO);
    assert_eq!(gate.waiting_all(), [(key("a"), 3), (key("b"), 0)]);
    for waiter in &waiters {
        waiter.abort();
    }
    wait_for_waiting(&gate, &key("a"), 0).await;
    assert_eq!(gate.waiting(&key("a")), 0);
}
