//! The test's handle on its chaos: kill, partition, change faults, heal,
//! read the event log, and fail loudly (seed plus events) on a hang.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use h7_kernel::MsgId;
use tokio::time::Instant;

use crate::{Fault, Faults, Rng};

/// Events a `ChaosCtl` keeps by default (the oldest go first).
pub const DEFAULT_LOG_CAP: usize = 100_000;

/// How many of the last events a watchdog or panic report prints.
pub const REPORT_EVENTS: usize = 200;

/// Which way an envelope (or byte-stream operation) went, as seen by the
/// wrapped end. `Ctl` is an action of the test itself (`kill_all`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dir {
    Tx,
    Rx,
    Ctl,
}

/// One logged step. `id` is the envelope's id (`MsgId::NIL` for
/// connection-level events and byte streams); `conn` numbers the wrapped
/// connections of one `ChaosCtl` in creation order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub at: Instant,
    pub conn: u64,
    pub dir: Dir,
    pub id: MsgId,
    pub fault: Option<Fault>,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fault = match self.fault {
            Some(fault) => format!("{fault:?}"),
            None => "ok".to_owned(),
        };
        write!(f, "conn {} {:?} {} {fault}", self.conn, self.dir, self.id)
    }
}

/// Totals since the `ChaosCtl` was made; unlike the event log they never
/// drop old entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Envelopes seen (both directions), faulted or not.
    pub envelopes: u64,
    pub drop: u64,
    pub dup: u64,
    pub reorder: u64,
    pub delay: u64,
    pub truncate: u64,
    pub kill: u64,
    pub split: u64,
}

/// A wrapped connection or stream the controller can reach.
pub(crate) trait Member: Send + Sync {
    fn kill(&self);
    /// Stops this member's faults (`heal`).
    fn heal(&self);
    /// New envelope-level faults; byte streams ignore them.
    fn set_faults(&self, _faults: &Faults) {}
}

struct Log {
    events: VecDeque<Event>,
    stats: Stats,
}

struct Inner {
    seed: u64,
    cap: usize,
    faults: Mutex<Faults>,
    partitioned: AtomicBool,
    next_conn: AtomicU64,
    log: Mutex<Log>,
    members: Mutex<Vec<Weak<dyn Member>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cheap to clone; every clone controls the same connections.
#[derive(Clone)]
pub struct ChaosCtl {
    inner: Arc<Inner>,
}

impl fmt::Debug for ChaosCtl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChaosCtl")
            .field("seed", &self.inner.seed)
            .field("partitioned", &self.is_partitioned())
            .finish_non_exhaustive()
    }
}

impl ChaosCtl {
    /// A controller for one run. `seed` is only reported (watchdog, panic
    /// dump); the faults draw from the `Rng`s handed to the wrappers.
    /// Starts with `Faults::none()` as the default for new connections.
    pub fn new(seed: u64) -> ChaosCtl {
        ChaosCtl::with_log_cap(seed, DEFAULT_LOG_CAP)
    }

    pub fn with_log_cap(seed: u64, cap: usize) -> ChaosCtl {
        ChaosCtl {
            inner: Arc::new(Inner {
                seed,
                cap: cap.max(1),
                faults: Mutex::new(Faults::none()),
                partitioned: AtomicBool::new(false),
                next_conn: AtomicU64::new(0),
                log: Mutex::new(Log {
                    events: VecDeque::new(),
                    stats: Stats::default(),
                }),
                members: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn seed(&self) -> u64 {
        self.inner.seed
    }

    /// A generator seeded with the run's seed.
    pub fn rng(&self) -> Rng {
        Rng::new(self.inner.seed)
    }

    /// Kills every live wrapped connection and stream now. New ones (a
    /// redial through `ChaosTransport`) are not affected.
    pub fn kill_all(&self) {
        for member in self.live_members() {
            member.kill();
        }
    }

    /// While on, every envelope on every connection is silently lost (both
    /// directions) and `ChaosTransport` dials fail. Byte streams
    /// (`ChaosIo`) are not affected.
    pub fn partition(&self, on: bool) {
        self.inner.partitioned.store(on, Ordering::SeqCst);
    }

    pub fn is_partitioned(&self) -> bool {
        self.inner.partitioned.load(Ordering::SeqCst)
    }

    /// New envelope faults for every live connection and the default for
    /// the ones `ChaosTransport` makes from now on.
    pub fn set_faults(&self, faults: Faults) {
        for member in self.live_members() {
            member.set_faults(&faults);
        }
        *lock(&self.inner.faults) = faults;
    }

    /// The default faults for new connections.
    pub fn faults(&self) -> Faults {
        lock(&self.inner.faults).clone()
    }

    /// Ends the partition and stops every fault, on envelopes and byte
    /// streams. Connections killed so far stay dead.
    pub fn heal(&self) {
        self.partition(false);
        for member in self.live_members() {
            member.heal();
        }
        *lock(&self.inner.faults) = Faults::none();
    }

    /// The event log, oldest first (at most the log cap).
    pub fn events(&self) -> Vec<Event> {
        lock(&self.inner.log).events.iter().cloned().collect()
    }

    pub fn stats(&self) -> Stats {
        lock(&self.inner.log).stats
    }

    /// The seed, how to replay it, and the last `REPORT_EVENTS` events.
    pub fn report(&self, headline: &str) -> String {
        let seed = self.inner.seed;
        let log = lock(&self.inner.log);
        let total = log.events.len();
        let skip = total.saturating_sub(REPORT_EVENTS);
        let mut out = format!(
            "{headline}\nh7-chaos seed={seed} (replay with H7_CHAOS_SEED={seed})\nstats: {:?}\nlast {} of {total} logged events:\n",
            log.stats,
            total - skip
        );
        for event in log.events.iter().skip(skip) {
            out.push_str("  ");
            out.push_str(&event.to_string());
            out.push('\n');
        }
        out
    }

    /// A guard that prints `report` to stderr if the test panics while it
    /// is alive. Hold it for the whole test: `let _dump = ctl.dump_on_panic();`.
    pub fn dump_on_panic(&self) -> PanicDump {
        PanicDump { ctl: self.clone() }
    }

    pub(crate) fn next_conn(&self) -> u64 {
        self.inner.next_conn.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn register(&self, member: Weak<dyn Member>) {
        let mut members = lock(&self.inner.members);
        members.retain(|m| m.strong_count() > 0);
        members.push(member);
    }

    fn live_members(&self) -> Vec<Arc<dyn Member>> {
        lock(&self.inner.members)
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    pub(crate) fn log(&self, conn: u64, dir: Dir, id: MsgId, fault: Option<Fault>) {
        let event = Event {
            at: Instant::now(),
            conn,
            dir,
            id,
            fault,
        };
        let mut log = lock(&self.inner.log);
        if dir != Dir::Ctl && !id.is_nil() {
            log.stats.envelopes += 1;
        }
        match fault {
            None => {}
            Some(Fault::Drop) => log.stats.drop += 1,
            Some(Fault::Dup) => log.stats.dup += 1,
            Some(Fault::Reorder) => log.stats.reorder += 1,
            Some(Fault::Delay(_)) => log.stats.delay += 1,
            Some(Fault::Truncate) => log.stats.truncate += 1,
            Some(Fault::Kill) => log.stats.kill += 1,
            Some(Fault::Split) => log.stats.split += 1,
        }
        if log.events.len() >= self.inner.cap {
            log.events.pop_front();
        }
        log.events.push_back(event);
    }
}

/// Prints the controller's report if dropped during a panic.
pub struct PanicDump {
    ctl: ChaosCtl,
}

impl Drop for PanicDump {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.ctl.report("h7-chaos: test panicked"));
        }
    }
}

/// Runs `fut`, failing the test instead of hanging: if it is not done
/// within `within`, panics with the seed and the last `REPORT_EVENTS`
/// events. Use it only under `tokio::test(start_paused = true)`, where
/// `within` is virtual time: a hang then fails at once and costs no real
/// time. Never use it as a real-time budget.
pub async fn watchdog<F: Future>(within: Duration, ctl: &ChaosCtl, fut: F) -> F::Output {
    match tokio::time::timeout(within, fut).await {
        Ok(out) => out,
        Err(_) => panic!(
            "{}",
            ctl.report(&format!("h7-chaos watchdog: no result within {within:?}"))
        ),
    }
}
