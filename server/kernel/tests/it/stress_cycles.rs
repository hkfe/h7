#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Kernel-only leak check (test track kernel-stress, item stress-cycles-rss):
//! many ensure / park / evict cycles over a store that keeps almost
//! nothing, so whatever memory stays behind is the kernel's. Checks that
//! every park evicts, that `KernelStats` goes back to zero, that every
//! behaviour drops, that the store ends empty, and (on Linux, release, the
//! ignored variants) that RSS stays flat.
//!
//! Plan 1B Task 11 runs 100k cold threads on the real `h7-store`; this file
//! never touches it.
//!
//! The tests in this file take one lock each: RSS is per process, so two
//! of them running side by side would measure each other.
//!
//! Every test runs many threads on a real clock, so all of them are nightly
//! (`#[ignore = "nightly"]`): `cargo test -p h7-kernel --release --test it
//! stress_cycles -- --ignored --nocapture`. Each prints one JSON line.

use crate::common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use common::*;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::gate::Gate;
use h7_kernel::park::Parked;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{Address, Body, ChainHead, Kernel, KernelStats, Letter, LogEntry, entry_hash};
use tokio::sync::oneshot;

/// Concurrent workers in the distinct and mixed shapes.
const WORKERS: usize = 16;
/// Mailbox bound for every kernel here (the cycles never queue much).
const MAILBOX: usize = 64;
/// Longest any one phase may take before it counts as a hang.
const PHASE_LIMIT: Duration = Duration::from_secs(600);
/// Longest the supervisor may take to hear about every stopped incarnation.
const SETTLE_LIMIT: Duration = Duration::from_secs(60);

/// RSS budget for 100,000 distinct addresses cycled once (heavy shape 1).
/// Five devbox release runs grew 1.66 to 1.80 MiB; 8 MiB leaves 4x room
/// and still catches a leak of about 65 bytes a cycle.
const DISTINCT_RSS_MIB: f64 = 8.0;
/// RSS budget between cycle 10,000 and 100,000 on one address (shape 2).
/// Five devbox release runs grew 0.15 to 0.24 MiB.
const ONE_RSS_MIB: f64 = 8.0;
/// Wall clock budget for heavy shape 1 in release (spike cold_ms ~3.3 s).
const DISTINCT_RELEASE_LIMIT: Duration = Duration::from_secs(30);

// ---- the store

/// Keeps one `ChainHead` per address while its log is loaded (`resident`),
/// and one per address that ever appended (`durable`, the stand-in for the
/// file on disk, so a woken address gets its seq back). `evict` removes the
/// resident entry. Addresses that never append cost nothing once evicted,
/// so the store's own memory does not hide a kernel leak (`FakeStore` keeps
/// every entry it was given).
#[derive(Default)]
struct TinyStore {
    resident: Mutex<HashMap<Address, ChainHead>>,
    durable: Mutex<HashMap<Address, ChainHead>>,
    evicts: AtomicU64,
}

impl TinyStore {
    fn current(&self, addr: &Address) -> ChainHead {
        if let Some(head) = self.resident.lock().unwrap().get(addr) {
            return *head;
        }
        self.durable
            .lock()
            .unwrap()
            .get(addr)
            .copied()
            .unwrap_or_else(|| ChainHead::genesis(addr))
    }

    fn resident(&self) -> usize {
        self.resident.lock().unwrap().len()
    }

    fn durable(&self) -> usize {
        self.durable.lock().unwrap().len()
    }

    fn evicts(&self) -> u64 {
        self.evicts.load(Ordering::SeqCst)
    }
}

impl ActorStore for TinyStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let head = self.current(addr);
            let stored = LogEntry {
                seq: head.seq + 1,
                prev_hash: head.hash,
                time_ms: 0,
                cause: entry.cause,
                actor: entry.actor.clone(),
                kind: entry.kind.clone(),
                taint: entry.taint,
                payload: entry.payload.clone(),
            }
            .encode_to_vec();
            let next = ChainHead {
                seq: head.seq + 1,
                hash: entry_hash(&stored),
            };
            self.resident.lock().unwrap().insert(addr.clone(), next);
            self.durable.lock().unwrap().insert(addr.clone(), next);
            Ok(next)
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let head = self.current(addr);
            self.resident.lock().unwrap().insert(addr.clone(), head);
            Ok(head)
        })
    }

    fn since<'a>(
        &'a self,
        _addr: &'a Address,
        _have: ChainHead,
        _max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async {
            Ok(Since::Entries {
                entries: vec![],
                more: false,
            })
        })
    }

    fn flush<'a>(&'a self, _addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async { Ok(()) })
    }

    fn evict(&self, addr: &Address) -> bool {
        self.evicts.fetch_add(1, Ordering::SeqCst);
        self.resident.lock().unwrap().remove(addr).is_some()
    }
}

/// Admits everything and keeps nothing: `fake_gate()` records every letter
/// it sees, which would grow the RSS this file measures.
struct Open;

impl Gate<Body> for Open {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Ok(env)
    }
}

// ---- harness

/// Sleeps on the real clock. Every caller is a nightly test.
async fn nap(d: Duration) {
    // test-rules: allow(sleep): nightly-only stress helper on a real multi-thread clock
    tokio::time::sleep(d).await;
}

/// `f`, or `Err` once `limit` passes. Every caller is a nightly test: a
/// hang fails with a message.
async fn within<F: Future>(
    limit: Duration,
    f: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    // test-rules: allow(timeout): nightly-only stress helper; a hang fails with a message
    tokio::time::timeout(limit, f).await
}

static SERIAL: Mutex<()> = Mutex::new(());

/// Runs `body` alone (see the module doc) on an 8-worker runtime.
fn run<F: Future<Output = ()>>(body: impl FnOnce() -> F) {
    let _alone = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(body());
}

/// VmRSS in KiB; `None` off Linux (the counts are still checked there).
fn rss_kib() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
}

fn mib(kib: Option<u64>) -> Option<f64> {
    kib.map(|k| k as f64 / 1024.0)
}

struct Fixture {
    kernel: Arc<Kernel>,
    store: Arc<TinyStore>,
    starts: Arc<AtomicU64>,
    census: Arc<Census>,
}

fn fixture() -> Fixture {
    let store = Arc::new(TinyStore::default());
    let fx = start_gated(
        MAILBOX,
        RestartPolicy::default(),
        store.clone(),
        Arc::new(Open),
    );
    Fixture {
        kernel: Arc::new(fx.kernel),
        store,
        starts: fx.starts,
        census: fx.census,
    }
}

/// Waits until nothing is live, parking or tracked; a timeout is a leak.
async fn settled(k: &Kernel, what: &str) -> KernelStats {
    let t0 = Instant::now();
    loop {
        let s = k.stats();
        if (s.live, s.parking, s.tracked) == (0, 0, 0) {
            return s;
        }
        assert!(
            t0.elapsed() < SETTLE_LIMIT,
            "{what}: the kernel did not settle in {SETTLE_LIMIT:?}: {s:?}"
        );
        nap(Duration::from_millis(5)).await;
    }
}

async fn ping(k: &Kernel, t: &Address) -> u64 {
    let (tx, rx) = oneshot::channel();
    send_when_free(k, call(t, TestMsg::Ping(tx))).await;
    within(PHASE_LIMIT, rx)
        .await
        .unwrap_or_else(|_| panic!("ping of {t} hung"))
        .expect("an accepted ping was dropped")
}

async fn park_evicted(k: &Kernel, t: &Address) {
    let parked = within(PHASE_LIMIT, k.park(t))
        .await
        .unwrap_or_else(|_| panic!("park of {t} hung"))
        .unwrap();
    assert_eq!(parked, Parked::Parked { evicted: true }, "park of {t}");
}

/// Runs `job(i)` for every `i` in `0..n` on `WORKERS` tasks.
async fn fan_out<F, Fut>(n: u64, job: F)
where
    F: Fn(u64) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let next = Arc::new(AtomicU64::new(0));
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (next, job) = (next.clone(), job.clone());
            tokio::spawn(async move {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    job(i).await;
                }
            })
        })
        .collect();
    for w in workers {
        within(PHASE_LIMIT, w)
            .await
            .expect("a worker hung")
            .expect("a worker panicked");
    }
}

/// One JSON line of numbers for the run log.
fn report(
    shape: &str,
    cycles: u64,
    before: Option<u64>,
    after: Option<u64>,
    elapsed: Duration,
) -> Option<f64> {
    let delta = match (mib(before), mib(after)) {
        (Some(b), Some(a)) => Some(a - b),
        _ => None,
    };
    let cycle_ms = elapsed.as_secs_f64() * 1000.0;
    println!(
        "{}",
        serde_json::json!({
            "shape": shape,
            "cycles": cycles,
            "rss_mb_before": mib(before),
            "rss_mb_after": mib(after),
            "rss_mb_delta": delta,
            "cycle_ms": cycle_ms,
            "per_cycle_us": cycle_ms * 1000.0 / cycles.max(1) as f64,
        })
    );
    delta
}

fn assert_clean(s: &KernelStats, what: &str) {
    assert_eq!(
        (s.live, s.parking, s.tracked, s.held),
        (0, 0, 0, 0),
        "{what}: {s:?}"
    );
    assert_eq!(
        (s.restarts, s.failures, s.undelivered, s.park_flush_failures),
        (0, 0, 0, 0),
        "{what}: {s:?}"
    );
}

// ---- shape 1: distinct addresses, ensure then park

/// Returns the RSS delta in MiB (Linux only) and the cycle time.
async fn distinct(n: u64) -> (Option<f64>, Duration) {
    let fx = fixture();
    let before = rss_kib();
    let t0 = Instant::now();
    let k = fx.kernel.clone();
    fan_out(n, move |i| {
        let k = k.clone();
        async move {
            let t = thread(i);
            within(PHASE_LIMIT, k.ensure(&t))
                .await
                .unwrap_or_else(|_| panic!("ensure of {t} hung"))
                .unwrap();
            park_evicted(&k, &t).await;
        }
    })
    .await;
    let elapsed = t0.elapsed();
    let s = settled(&fx.kernel, "distinct").await;
    let after = rss_kib();
    assert_clean(&s, "distinct");
    assert_eq!((s.parks, s.evictions), (n, n), "{s:?}");
    assert_eq!(fx.starts.load(Ordering::SeqCst), n);
    assert_eq!(fx.census.live(), 0, "every behaviour dropped");
    assert_eq!(fx.store.resident(), 0, "every log was evicted");
    assert_eq!(fx.store.durable(), 0, "nothing appended");
    assert_eq!(fx.store.evicts(), n);
    (report("distinct", n, before, after, elapsed), elapsed)
}

// ---- shape 2: one address, ensure / append / park

/// Cycles one address `n` times; RSS is taken at cycle `mark` and at the
/// end. Returns the RSS delta in MiB between the two (Linux only).
async fn one_address(n: u64, mark: u64) -> Option<f64> {
    let fx = fixture();
    let k = &fx.kernel;
    let t = thread(1);
    let mut before = None;
    let mut since_mark = Instant::now();
    for i in 1..=n {
        within(PHASE_LIMIT, k.ensure(&t))
            .await
            .unwrap_or_else(|_| panic!("ensure hung at cycle {i}"))
            .unwrap();
        assert_eq!(ping(k, &t).await, i - 1, "seq restored on wake {i}");
        let seq = within(PHASE_LIMIT, append_ok(k, &t, "x"))
            .await
            .unwrap_or_else(|_| panic!("append hung at cycle {i}"));
        assert_eq!(seq, i, "append at cycle {i}");
        park_evicted(k, &t).await;
        if i == mark {
            settled(k, "one address mark").await;
            before = rss_kib();
            since_mark = Instant::now();
        }
    }
    let elapsed = since_mark.elapsed();
    let s = settled(k, "one address").await;
    let after = rss_kib();
    assert_clean(&s, "one address");
    assert_eq!((s.parks, s.evictions), (n, n), "{s:?}");
    assert_eq!(fx.starts.load(Ordering::SeqCst), n);
    assert_eq!(fx.census.peak(), 1, "never two incarnations");
    assert_eq!(fx.census.live(), 0, "every behaviour dropped");
    assert_eq!(fx.store.resident(), 0);
    assert_eq!(fx.store.durable(), 1);
    assert_eq!(fx.store.evicts(), n);
    report("one_address", n - mark, before, after, elapsed)
}

// ---- shape 3: many addresses, several rounds, Ping between

/// `addrs` addresses, `rounds` rounds. Each round wakes every address
/// (ensure on even rounds, lazily by the Ping on odd ones), checks the seq
/// it rebuilt, appends once and parks. The counters must match exactly.
async fn mixed(addrs: u64, rounds: u64) {
    let fx = fixture();
    let t0 = Instant::now();
    for round in 0..rounds {
        let k = fx.kernel.clone();
        fan_out(addrs, move |i| {
            let k = k.clone();
            async move {
                let t = thread(i);
                if round.is_multiple_of(2) {
                    within(PHASE_LIMIT, k.ensure(&t))
                        .await
                        .unwrap_or_else(|_| panic!("ensure of {t} hung"))
                        .unwrap();
                }
                assert_eq!(ping(&k, &t).await, round, "seq of {t} in round {round}");
                assert_eq!(append_ok(&k, &t, "x").await, round + 1);
                park_evicted(&k, &t).await;
            }
        })
        .await;
    }
    let elapsed = t0.elapsed();
    let cycles = addrs * rounds;
    let s = settled(&fx.kernel, "mixed").await;
    assert_clean(&s, "mixed");
    assert_eq!(s.parks, cycles, "{s:?}");
    assert_eq!(s.evictions, cycles, "{s:?}");
    assert_eq!(fx.starts.load(Ordering::SeqCst), cycles);
    assert_eq!(fx.census.live(), 0, "every behaviour dropped");
    assert_eq!(fx.store.resident(), 0);
    assert_eq!(fx.store.durable(), usize::try_from(addrs).unwrap());
    assert_eq!(fx.store.evicts(), cycles);
    report("mixed", cycles, None, None, elapsed);
}

// ---- small variants (debug, no RSS assertions)

#[test]
#[ignore = "nightly"]
fn distinct_addresses_cycle_clean() {
    run(|| async {
        distinct(2_000).await;
    });
}

#[test]
#[ignore = "nightly"]
fn one_address_cycles_clean() {
    run(|| async {
        one_address(2_000, 200).await;
    });
}

#[test]
#[ignore = "nightly"]
fn mixed_cycles_count_exactly() {
    run(|| mixed(200, 10));
}

// ---- heavy variants

#[test]
#[ignore = "nightly"]
fn heavy_100k_distinct_addresses_leave_no_rss() {
    run(|| async {
        let (delta, elapsed) = distinct(100_000).await;
        if let Some(delta) = delta {
            assert!(
                delta < DISTINCT_RSS_MIB,
                "RSS grew {delta:.1} MiB over 100k distinct cycles (budget {DISTINCT_RSS_MIB} MiB)"
            );
        }
        if !cfg!(debug_assertions) {
            assert!(
                elapsed < DISTINCT_RELEASE_LIMIT,
                "100k distinct cycles took {elapsed:?} (budget {DISTINCT_RELEASE_LIMIT:?})"
            );
        }
    });
}

#[test]
#[ignore = "nightly"]
fn heavy_100k_cycles_of_one_address_leave_no_rss() {
    run(|| async {
        if let Some(delta) = one_address(100_000, 10_000).await {
            assert!(
                delta < ONE_RSS_MIB,
                "RSS grew {delta:.1} MiB from cycle 10k to 100k on one address (budget {ONE_RSS_MIB} MiB)"
            );
        }
    });
}

#[test]
#[ignore = "nightly"]
fn heavy_10k_addresses_by_10_rounds_count_exactly() {
    run(|| mixed(10_000, 10));
}
