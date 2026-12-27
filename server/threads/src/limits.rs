//! Shared limits (spec 10.1): one governor bucket per account and model,
//! a bounded helper queue, and the numbers sent to clients. Waiting
//! replaces refusing everywhere.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use h7_backend_runtime::rate::{Bucket, RateError, RateGate, RateKey};
use h7_config::{Limits as ConfigLimits, RateLimits};
use h7_services_api::pb;
use tokio::sync::Semaphore;
// Moves under `tokio::time::pause`, so `waited_ms` is right in paused tests.
use tokio::time::Instant;

use crate::ThreadError;

/// One governor bucket per `"<account>/<model>"` entry of `[limits.rate]`,
/// shared by every agent. Plan 11a already refuses keys without both halves
/// and zero values, so nothing is dropped and `RateError` cannot fire in
/// practice; the `Result` passes the gate's own check through.
pub fn rate_gate(rate: &RateLimits) -> Result<RateGate, RateError> {
    let entries = rate.iter().filter_map(|(key, r)| {
        RateKey::parse(key).map(|k| {
            (
                k,
                Bucket {
                    per_minute: r.per_minute,
                    burst: r.burst,
                },
            )
        })
    });
    RateGate::new(entries)
}

/// Counts a waiting or running caller while it is alive (also when the
/// caller's future is dropped).
struct Count(Arc<AtomicUsize>);

impl Count {
    fn new(n: &Arc<AtomicUsize>) -> Count {
        n.fetch_add(1, Ordering::SeqCst);
        Count(n.clone())
    }
}

impl Drop for Count {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A bounded queue for helper calls (Decision 12): at most `slots` run at
/// once, at most `queue` wait for a slot, and later callers wait for a place
/// in the queue. The timeout counts from the call until a slot is held; a
/// helper that started runs to its end.
pub struct HelperQueue {
    slots: Arc<Semaphore>,
    places: Arc<Semaphore>,
    timeout: Duration,
    waiting: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
}

impl HelperQueue {
    /// A queue with `slots` running and `queue` waiting places (each at
    /// least 1).
    pub fn new(slots: usize, queue: usize, timeout: Duration) -> HelperQueue {
        HelperQueue {
            slots: Arc::new(Semaphore::new(slots.max(1))),
            places: Arc::new(Semaphore::new(queue.max(1))),
            timeout,
            waiting: Arc::new(AtomicUsize::new(0)),
            running: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// A queue sized by `[limits] helper_queue` and `helper_timeout_s`.
    pub fn from_limits(limits: &ConfigLimits, slots: usize) -> HelperQueue {
        let queue = usize::try_from(limits.helper_queue).unwrap_or(usize::MAX);
        HelperQueue::new(slots, queue, limits.helper_timeout())
    }

    /// Runs `f` once a slot is free. `HelperTimeout` if no slot came within
    /// the timeout; `f` is then never polled.
    pub async fn run<F, T>(&self, f: F) -> Result<T, ThreadError>
    where
        F: Future<Output = T>,
    {
        let started = Instant::now();
        let held = tokio::time::timeout(self.timeout, async {
            let _place = self.places.acquire().await?;
            let _waiting = Count::new(&self.waiting);
            self.slots.acquire().await
        })
        .await;
        // The semaphores are never closed, so `Ok(Err(_))` cannot happen; it
        // is reported as a timeout rather than given a code of its own.
        let Ok(Ok(_slot)) = held else {
            let waited_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Err(ThreadError::HelperTimeout { waited_ms });
        };
        let _running = Count::new(&self.running);
        Ok(f.await)
    }

    /// Callers holding a queue place (waiting for a slot).
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    /// Helpers running now.
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }
}

/// The numbers the limits keeper sends to clients (`limits.changed`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitsSnapshot {
    pub hot: u32,
    pub warm: u32,
    pub parked: u32,
    pub hot_mb: u64,
    pub budget_mb: u64,
    /// Waiting callers per `"<account>/<model>"` bucket.
    pub rate: Vec<(String, u32)>,
    pub spawns_waiting: u32,
    pub helpers_waiting: u32,
}

impl LimitsSnapshot {
    /// The `limits.changed` event for this snapshot, taken at `at_ms`.
    pub fn to_event(&self, at_ms: u64) -> pb::limits::ChangedEvent {
        pb::limits::ChangedEvent {
            hot: self.hot,
            warm: self.warm,
            parked: self.parked,
            hot_mb: self.hot_mb,
            budget_mb: self.budget_mb,
            rate: self
                .rate
                .iter()
                .map(|(key, waiting)| pb::limits::RateWait {
                    key: key.clone(),
                    waiting: *waiting,
                })
                .collect(),
            spawns_waiting: self.spawns_waiting,
            helpers_waiting: self.helpers_waiting,
            at_ms,
        }
    }
}
