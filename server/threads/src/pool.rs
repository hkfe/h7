//! A small pool of pre-started CLI processes (spec 7.3: "A small process
//! pool pre-starts CLI processes"), Decision 14. The keeper calls
//! `refill` and `sweep` on its tick; a heating thread `take`s.
//!
//! The pool fills the most recently wanted folders first: when room is
//! short, a ready process of a less recently wanted folder is stopped to
//! make room for a newer one. A folder nobody wanted for `WANT_TTL_IDLES`
//! times `idle` is forgotten, and at most `WANTED_PER_SLOT` folders per
//! `max_total` slot are remembered. A folder whose start fails backs off
//! (30 s, 2 min, 10 min) and is forgotten after the fourth failure in a
//! row, until the next `want`. Each start is bounded by a timeout.
//!
//! The pool does not watch a pooled process while it waits: a process
//! that died idle is still handed out by `take`, so the taker must fall
//! back to its own start when the first send fails.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use h7_accounts::PaidBy;
use h7_backend_runtime::{BoxFuture, Engine, SessionEvent};
use h7_kernel::Address;
use tokio::sync::mpsc;

use crate::logins::Login;
use crate::{ThreadError, codes};

/// How long one pre-start may take before it counts as failed.
pub const PRESTART_TIMEOUT: Duration = Duration::from_secs(30);

/// Waits after the first, second and third failed start of a folder in a
/// row; the fourth failure forgets the folder until the next `want`.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];

/// A folder not wanted for this many `idle` periods is forgotten.
const WANT_TTL_IDLES: u32 = 6;

/// At most this many remembered folders per `max_total` slot.
const WANTED_PER_SLOT: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoolKey {
    pub backend: String,
    pub cwd: PathBuf,
    /// The login its processes start on: one from before another login is
    /// never handed out.
    pub login: Login,
}

pub struct Prestarted {
    pub engine: Box<dyn Engine>,
    pub events: mpsc::Receiver<SessionEvent>,
    pub pid: Option<u32>,
    /// For a pooled process on an account: the settings it started with that
    /// can make somebody else pay. It keeps them when a file changes.
    pub paid_by: Vec<PaidBy>,
}

pub trait Prestart: Send + Sync + 'static {
    fn prestart(&self, key: &PoolKey) -> BoxFuture<'static, Result<Prestarted, ThreadError>>;

    /// Whether processes of `key` may still be used. The pool asks at every
    /// refill and stops those that may not. Must not block.
    fn current(&self, key: &PoolKey) -> bool {
        let _ = key;
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PoolConfig {
    pub per_key: usize,
    pub max_total: usize,
    pub idle: Duration,
    pub grace: Duration,
}

impl Default for PoolConfig {
    fn default() -> PoolConfig {
        PoolConfig {
            per_key: 1,
            max_total: 4,
            idle: Duration::from_secs(600),
            grace: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    pub ready: usize,
    pub wanted: usize,
    pub started: u64,
    pub taken: u64,
    pub failed: u64,
}

/// When a folder was last wanted: `seq` orders by recency (ties are
/// impossible), `at` ages it out.
struct Want {
    seq: u64,
    at: Instant,
}

/// Failed starts of a folder in a row, and when it may be tried again.
struct Backoff {
    fails: usize,
    until: Instant,
}

/// A pre-start that did not finish within `PRESTART_TIMEOUT`.
#[derive(Debug, thiserror::Error)]
#[error("pre-starting {backend} in {cwd} took longer than {secs} s")]
struct PrestartTimedOut {
    backend: String,
    cwd: String,
    secs: u64,
}

#[derive(Default)]
struct Inner {
    ready: HashMap<PoolKey, VecDeque<(Instant, Prestarted)>>,
    wanted: HashMap<PoolKey, Want>,
    seq: u64,
    backoff: HashMap<PoolKey, Backoff>,
    started: u64,
    taken: u64,
    failed: u64,
    /// Starts handed out by a `refill` that have not come back yet, per
    /// folder; they count toward `per_key` and `max_total` so overlapping
    /// refills cannot overshoot.
    in_flight: HashMap<PoolKey, usize>,
    /// Set by `shutdown`: no new starts, no new wants, and a start that
    /// finishes after it is stopped instead of stored.
    closed: bool,
}

impl Inner {
    fn total(&self) -> usize {
        self.ready.values().map(VecDeque::len).sum()
    }

    fn ready_of(&self, key: &PoolKey) -> usize {
        self.ready.get(key).map_or(0, VecDeque::len)
    }

    fn in_flight_of(&self, key: &PoolKey) -> usize {
        self.in_flight.get(key).copied().unwrap_or(0)
    }

    fn in_flight_total(&self) -> usize {
        self.in_flight.values().sum()
    }

    fn release(&mut self, key: &PoolKey) {
        if let Some(n) = self.in_flight.get_mut(key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.in_flight.remove(key);
            }
        }
    }

    fn backing_off(&self, key: &PoolKey, now: Instant) -> bool {
        self.backoff.get(key).is_some_and(|b| now < b.until)
    }

    fn record_failure(&mut self, key: &PoolKey, now: Instant) {
        let fails = self.backoff.get(key).map_or(0, |b| b.fails) + 1;
        match BACKOFF.get(fails - 1) {
            Some(wait) => {
                self.backoff.insert(
                    key.clone(),
                    Backoff {
                        fails,
                        until: now + *wait,
                    },
                );
            }
            None => {
                self.backoff.remove(key);
                self.wanted.remove(key);
            }
        }
    }
}

/// The reservations of one `refill`: a start whose future is dropped
/// before it comes back (a cancelled tick, a panic in a `Prestart`) gives
/// its room back here instead of holding it for good.
struct Reserved<'a> {
    pool: &'a ProcessPool,
    left: VecDeque<PoolKey>,
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        if self.left.is_empty() {
            return;
        }
        let mut inner = self.pool.lock();
        for key in self.left.drain(..) {
            inner.release(&key);
        }
    }
}

pub struct ProcessPool {
    cfg: PoolConfig,
    starter: Arc<dyn Prestart>,
    inner: Mutex<Inner>,
    start_timeout: Duration,
}

impl ProcessPool {
    pub fn new(cfg: PoolConfig, starter: Arc<dyn Prestart>) -> ProcessPool {
        ProcessPool {
            cfg,
            starter,
            inner: Mutex::new(Inner::default()),
            start_timeout: PRESTART_TIMEOUT,
        }
    }

    /// Bounds each pre-start by `timeout` instead of `PRESTART_TIMEOUT`.
    pub fn with_start_timeout(mut self, timeout: Duration) -> ProcessPool {
        self.start_timeout = timeout;
        self
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wanted_cap(&self) -> usize {
        self.cfg.max_total.saturating_mul(WANTED_PER_SLOT).max(1)
    }

    pub fn want(&self, key: &PoolKey) {
        let cap = self.wanted_cap();
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        if !inner.wanted.contains_key(key) {
            // A folder wanted again after it was forgotten starts afresh.
            inner.backoff.remove(key);
        }
        inner.seq += 1;
        let seq = inner.seq;
        inner.wanted.insert(
            key.clone(),
            Want {
                seq,
                at: Instant::now(),
            },
        );
        while inner.wanted.len() > cap {
            let oldest = inner
                .wanted
                .iter()
                .min_by_key(|(_, w)| w.seq)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    inner.wanted.remove(&k);
                    inner.backoff.remove(&k);
                }
                None => break,
            }
        }
    }

    pub fn take(&self, key: &PoolKey) -> Option<Prestarted> {
        let mut inner = self.lock();
        let got = inner
            .ready
            .get_mut(key)
            .and_then(VecDeque::pop_front)
            .map(|(_, p)| p);
        if got.is_some() {
            inner.taken += 1;
        }
        got
    }

    pub async fn refill(&self) -> Vec<ThreadError> {
        let (missing, evicted) = {
            let mut inner = self.lock();
            if inner.closed {
                return Vec::new();
            }
            self.plan(&mut inner, Instant::now())
        };
        stop_all(evicted, self.cfg.grace).await;
        let mut reserved = Reserved {
            pool: self,
            left: missing.into(),
        };
        let mut errors = Vec::new();
        while let Some(key) = reserved.left.front().cloned() {
            let result =
                match tokio::time::timeout(self.start_timeout, self.starter.prestart(&key)).await {
                    Ok(result) => result,
                    Err(_) => Err(self.timed_out(&key)),
                };
            let late = {
                let mut inner = self.lock();
                reserved.left.pop_front();
                inner.release(&key);
                match result {
                    // The login can have changed while it started.
                    Ok(p) if inner.closed || !self.starter.current(&key) => Some(p),
                    Ok(p) => {
                        inner.started += 1;
                        inner.backoff.remove(&key);
                        inner
                            .ready
                            .entry(key)
                            .or_default()
                            .push_back((Instant::now(), p));
                        None
                    }
                    Err(e) => {
                        inner.failed += 1;
                        inner.record_failure(&key, Instant::now());
                        errors.push(e);
                        None
                    }
                }
            };
            if let Some(p) = late {
                let _ = p.engine.stop(self.cfg.grace).await;
            }
        }
        errors
    }

    /// Under the lock: which starts to make (reserved in `in_flight`) and
    /// which ready processes to stop so newer folders get the room.
    fn plan(&self, inner: &mut Inner, now: Instant) -> (Vec<PoolKey>, Vec<Prestarted>) {
        inner.wanted.retain(|k, _| self.starter.current(k));
        let mut keys: Vec<(PoolKey, u64)> = inner
            .wanted
            .iter()
            .map(|(k, w)| (k.clone(), w.seq))
            .collect();
        keys.sort_unstable_by_key(|(_, seq)| std::cmp::Reverse(*seq));
        // Room per folder, most recently wanted first. A folder backing off
        // keeps what it has but reserves no more.
        let mut budget = self.cfg.max_total;
        let mut target: HashMap<PoolKey, usize> = HashMap::new();
        for (key, _) in &keys {
            let held = inner.ready_of(key) + inner.in_flight_of(key);
            let goal = if inner.backing_off(key, now) {
                held.min(self.cfg.per_key)
            } else {
                self.cfg.per_key
            };
            let n = goal.min(budget);
            budget -= n;
            target.insert(key.clone(), n);
        }
        let mut evicted = Vec::new();
        let mut keep_of: Vec<(PoolKey, usize)> = Vec::new();
        for key in inner.ready.keys() {
            let keep = target
                .get(key)
                .copied()
                .unwrap_or(0)
                .saturating_sub(inner.in_flight_of(key));
            keep_of.push((key.clone(), keep));
        }
        for (key, keep) in keep_of {
            if let Some(list) = inner.ready.get_mut(&key) {
                while list.len() > keep {
                    match list.pop_front() {
                        Some((_, p)) => evicted.push(p),
                        None => break,
                    }
                }
            }
        }
        inner.ready.retain(|_, list| !list.is_empty());
        let mut room = self
            .cfg
            .max_total
            .saturating_sub(inner.total() + inner.in_flight_total());
        let mut out = Vec::new();
        for (key, _) in &keys {
            if inner.backing_off(key, now) {
                continue;
            }
            let goal = target.get(key).copied().unwrap_or(0);
            let have = inner.ready_of(key) + inner.in_flight_of(key);
            for _ in have..goal {
                if room == 0 {
                    break;
                }
                room -= 1;
                out.push(key.clone());
            }
        }
        for key in &out {
            *inner.in_flight.entry(key.clone()).or_default() += 1;
        }
        (out, evicted)
    }

    fn timed_out(&self, key: &PoolKey) -> ThreadError {
        ThreadError::Session {
            addr: pool_addr(),
            code: codes::THREAD_SESSION_FAILED,
            source: ThreadError::source_of(PrestartTimedOut {
                backend: key.backend.clone(),
                cwd: key.cwd.display().to_string(),
                secs: self.start_timeout.as_secs(),
            }),
        }
    }

    pub async fn sweep(&self, now: Instant) {
        let ttl = self
            .cfg
            .idle
            .checked_mul(WANT_TTL_IDLES)
            .unwrap_or(Duration::MAX);
        let idle: Vec<Prestarted> = {
            let mut inner = self.lock();
            let mut out = Vec::new();
            for list in inner.ready.values_mut() {
                while list
                    .front()
                    .is_some_and(|(at, _)| now.saturating_duration_since(*at) > self.cfg.idle)
                {
                    if let Some((_, p)) = list.pop_front() {
                        out.push(p);
                    }
                }
            }
            inner.ready.retain(|_, list| !list.is_empty());
            inner
                .wanted
                .retain(|_, w| now.saturating_duration_since(w.at) <= ttl);
            let Inner {
                wanted, backoff, ..
            } = &mut *inner;
            backoff.retain(|k, _| wanted.contains_key(k));
            out
        };
        stop_all(idle, self.cfg.grace).await;
    }

    pub async fn shutdown(&self) {
        let all: Vec<Prestarted> = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.wanted.clear();
            inner.backoff.clear();
            inner
                .ready
                .drain()
                .flat_map(|(_, list)| list.into_iter().map(|(_, p)| p))
                .collect()
        };
        stop_all(all, self.cfg.grace).await;
    }

    pub fn stats(&self) -> PoolStats {
        let inner = self.lock();
        PoolStats {
            ready: inner.total(),
            wanted: inner.wanted.len(),
            started: inner.started,
            taken: inner.taken,
            failed: inner.failed,
        }
    }
}

/// Stops every process at once, so `n` processes take one `grace`, not
/// `n`. Each stop runs as its own task: a cancelled caller leaves the
/// stops running to the end instead of cutting them short.
async fn stop_all(list: Vec<Prestarted>, grace: Duration) {
    let handles: Vec<_> = list
        .into_iter()
        .map(|p| tokio::spawn(p.engine.stop(grace)))
        .collect();
    for h in handles {
        let _ = h.await;
    }
}

/// The address pool failures are reported under (the same as the backend
/// host's, Task 17): a pool start belongs to no thread yet.
fn pool_addr() -> Address {
    Address::new("h7", "host").unwrap_or_else(|_| unreachable!("a constant, valid address"))
}
