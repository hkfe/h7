#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Criterion benches for the spec 1.2 store budgets, through the `Store`
//! facade. Ids are the baseline keys in `devtools/bench/baselines/h7-store.json`;
//! the spec targets below are printed here for the reader and never asserted
//! (`tests/e2e.rs` checks the matching operation counts).
//!
//! - `store.budget/append_p50/50`, `store.budget/append_p99/50`: 50 tasks,
//!   one thread each, appending at once with the default 50 ms sync window.
//!   Each measure is the p50 (target < 1 ms) or p99 (target < 5 ms) latency
//!   of one append in a round; `Busy` waits are left out.
//! - `store.budget/open/<N>`: `Store::open` of a cleanly closed home with N
//!   one-entry threads and 5 long ones (target < 1 s).
//! - `store.budget/wake_cold/<N>`: the first `head` of a cold thread in that
//!   home (target p99 < 50 ms; the p50 and p99 of all samples go to stderr).
//! - `store.budget/wake_long/20000`: the first `head` of an evicted
//!   20,000-entry thread (target < 50 ms).
//! - `store.budget/catch_up_long/20000`: the last 10 entries of a just-woken
//!   20,000-entry thread (target < 50 ms).
//!
//! N is 10,000, or 100,000 with `BENCH_LARGE=1`. Writing the home is setup,
//! outside every timed region. The OS page cache stays warm: these are the
//! store's own costs, not disk reads.
//!
//! These benches never gate a PR: `cargo test` does not run benches. The
//! nightly job runs them and compares them against the baseline file.

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use h7_store::catchup::CatchUp;
use h7_store::kernel::Address;
use h7_store::log::{Appended, LogStore, NewEntry};
use h7_store::store::Store;
use h7_store::{StoreConfig, StoreError};
use tokio::runtime::Runtime;

/// Payload of every benched entry: about one short chat message.
const PAYLOAD: usize = 256;
/// A window the syncer never reaches inside one bench.
const NEVER_MS: u64 = 3_600_000;
const WRITERS: usize = 50;
/// Appends per writer in one timed round of the append benches.
const ROUND: usize = 200;
const COLD: usize = 10_000;
const COLD_LARGE: usize = 100_000;
const LONG: usize = 5;
const LONG_LEN: usize = 20_000;
/// `catch_up_long` asks for the entries after this one.
const SEEN: usize = LONG_LEN - 10;

/// `Busy` answers seen (the syncer fell behind the appenders); printed per bench.
static BUSY: AtomicU64 = AtomicU64::new(0);

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn ne() -> NewEntry {
    NewEntry::new(actor(), "user", vec![b'x'; PAYLOAD])
}

/// `max_tail_bytes` is raised above the default (4 MiB) so the 50 writers
/// rarely hit `Busy` back-pressure.
fn cfg(home: &std::path::Path, window_ms: u64) -> StoreConfig {
    let mut c = StoreConfig::new(home).with_sync_window_ms(window_ms);
    c.search_heap_bytes = 15_000_000;
    c.max_tail_bytes = 64 << 20;
    c
}

fn open(rt: &Runtime, c: StoreConfig) -> Store {
    let _in_rt = rt.enter();
    Store::open(c).unwrap()
}

fn close(rt: &Runtime, s: Store) {
    rt.block_on(s.close()).unwrap();
    let _in_rt = rt.enter();
    drop(s);
}

/// Appends one entry. On `Busy` it waits `retry_after` and tries again, as a
/// caller must; returns the latency without the waits.
async fn append_one(s: &LogStore, a: &Address) -> Duration {
    let mut waited = Duration::ZERO;
    let start = Instant::now();
    loop {
        match s.append(a, ne()).await {
            Ok(got) => {
                black_box(got);
                return start.elapsed().saturating_sub(waited);
            }
            Err(StoreError::Busy { retry_after }) => {
                BUSY.fetch_add(1, Ordering::Relaxed);
                let t = Instant::now();
                tokio::time::sleep(retry_after).await;
                waited += t.elapsed();
            }
            Err(e) => panic!("append failed: {e}"),
        }
    }
}

fn report_busy(id: &str) {
    let n = BUSY.swap(0, Ordering::Relaxed);
    eprintln!("{id}: {n} Busy waits (left out of the time)");
}

/// Evicts `a` if loaded, waiting out a syncer pass that holds it for a moment.
fn evict(s: &LogStore, a: &Address) {
    for _ in 0..1_000 {
        if !s.is_loaded(a) || s.evict(a) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("thread {a} never became evictable");
}

/// The `q` quantile (0.0 to 1.0) of `lat`, which it sorts.
fn quantile(lat: &mut [Duration], q: f64) -> Duration {
    lat.sort_unstable();
    let last = lat.len().saturating_sub(1);
    let at = ((last as f64) * q).round() as usize;
    lat.get(at.min(last)).copied().unwrap_or_default()
}

/// One round: every writer appends `ROUND` entries to its own thread, all
/// at once on the runtime's workers; returns every append's latency.
async fn append_round(s: &Arc<Store>) -> Vec<Duration> {
    let mut set = tokio::task::JoinSet::new();
    for t in 0..WRITERS {
        let s = s.clone();
        set.spawn(async move {
            let a = addr(t);
            let mut lat = Vec::with_capacity(ROUND);
            for _ in 0..ROUND {
                lat.push(append_one(s.logs(), &a).await);
            }
            lat
        });
    }
    let mut out = Vec::with_capacity(WRITERS * ROUND);
    while let Some(lat) = set.join_next().await {
        out.extend(lat.unwrap());
    }
    out
}

fn append_budget(c: &mut Criterion) {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let window = u64::try_from(StoreConfig::DEFAULT_SYNC_WINDOW.as_millis()).unwrap();
    let s = Arc::new(open(&rt, cfg(dir.path(), window)));
    rt.block_on(async {
        for t in 0..WRITERS {
            append_one(s.logs(), &addr(t)).await;
        }
    });
    let mut g = c.benchmark_group("store.budget");
    // One sample is a full round of `WRITERS` x `ROUND` appends whatever
    // `iters` is, so the default 100 samples would write millions of entries.
    g.sample_size(10);
    for (name, q) in [("append_p50", 0.5), ("append_p99", 0.99)] {
        g.bench_function(BenchmarkId::new(name, WRITERS), |b| {
            b.iter_custom(|iters| {
                let mut lat = rt.block_on(append_round(&s));
                quantile(&mut lat, q) * u32::try_from(iters).unwrap_or(u32::MAX)
            });
        });
        report_busy(&format!("store.budget/{name}/{WRITERS}"));
    }
    g.finish();
    let s = Arc::try_unwrap(s).unwrap_or_else(|_| panic!("a writer still holds the store"));
    close(&rt, s);
}

/// Writes a home of `cold` one-entry threads (evicted every 1,000) and
/// `LONG` threads of `LONG_LEN` entries, then closes it cleanly. Returns
/// each long thread's entry #`SEEN`.
fn write_home(rt: &Runtime, c: &StoreConfig, cold: usize) -> Vec<Appended> {
    let s = open(rt, c.clone());
    let seen = rt.block_on(async {
        for t in 0..cold {
            s.logs().append(&addr(t), ne()).await.unwrap();
            if t % 1_000 == 999 || t + 1 == cold {
                s.logs().flush_all().await.unwrap();
                for u in (t - (t % 1_000))..=t {
                    evict(s.logs(), &addr(u));
                }
            }
        }
        let mut seen = Vec::with_capacity(LONG);
        for l in 0..LONG {
            let a = addr(cold + l);
            for i in 1..=LONG_LEN {
                let at = s.logs().append(&a, ne()).await.unwrap();
                if i == SEEN {
                    seen.push(at);
                }
                if i % 1_000 == 0 {
                    s.logs().flush(&a).await.unwrap();
                }
            }
            s.logs().flush(&a).await.unwrap();
            evict(s.logs(), &a);
        }
        seen
    });
    close(rt, s);
    seen
}

fn home_budget(c: &mut Criterion) {
    let cold = if std::env::var_os("BENCH_LARGE").is_some() {
        COLD_LARGE
    } else {
        COLD
    };
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let conf = cfg(dir.path(), NEVER_MS);
    let seen = write_home(&rt, &conf, cold);

    let mut g = c.benchmark_group("store.budget");
    g.sample_size(10);
    g.bench_function(BenchmarkId::new("open", cold), |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let start = Instant::now();
                let s = open(&rt, conf.clone());
                total += start.elapsed();
                close(&rt, s);
            }
            total
        });
    });

    let s = open(&rt, conf.clone());
    let mut next = 0usize;
    let mut samples = Vec::new();
    g.bench_function(BenchmarkId::new("wake_cold", cold), |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let a = addr(next % cold);
                next += 1;
                let start = Instant::now();
                black_box(rt.block_on(s.logs().head(&a)).unwrap());
                let took = start.elapsed();
                total += took;
                samples.push(took);
                evict(s.logs(), &a);
            }
            total
        });
    });
    let p50 = quantile(&mut samples, 0.5);
    let p99 = quantile(&mut samples, 0.99);
    eprintln!(
        "store.budget/wake_cold/{cold}: p50 {p50:?} p99 {p99:?} over {} wakes",
        samples.len()
    );

    let long = addr(cold);
    g.bench_function(BenchmarkId::new("wake_long", LONG_LEN), |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                evict(s.logs(), &long);
                let start = Instant::now();
                black_box(rt.block_on(s.logs().head(&long)).unwrap());
                total += start.elapsed();
            }
            total
        });
    });

    let at = seen[0];
    g.bench_function(BenchmarkId::new("catch_up_long", LONG_LEN), |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                evict(s.logs(), &long);
                rt.block_on(s.logs().head(&long)).unwrap();
                let start = Instant::now();
                let got = rt
                    .block_on(s.logs().catch_up(&long, at.seq, at.hash, 100))
                    .unwrap();
                total += start.elapsed();
                assert!(
                    matches!(&got, CatchUp::Entries { entries, more: false } if entries.len() == 10)
                );
                black_box(got);
            }
            total
        });
    });
    g.finish();
    close(&rt, s);
}

criterion_group!(benches, append_budget, home_budget);
criterion_main!(benches);
