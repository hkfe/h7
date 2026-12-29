#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Criterion benches for the thread log (`h7_store::log`) and its frames.
//!
//! Groups (ids are the keys of `devtools/bench/baselines/h7-store.json`):
//! - `store.log/append/1`: one appender, 50 ms sync window (the default),
//!   so no fsync is on the append path. At setup the same loop runs once
//!   against a store whose syncer cannot fire and asserts `syncs()` stayed
//!   put: a sync on the send path is a bug.
//! - `store.log/append/50`: 50 tasks, one thread log each, appending at
//!   once; the measure is the median latency of one append.
//! - `store.log/flush`: 32 appends then `flush` (the durable turn-end cost).
//! - `store.log/wake_cold/2000`: the first `head` of an evicted 2,000-entry
//!   thread (load from its checkpoint). `wake_cold/100000` runs only with
//!   `BENCH_LARGE=1`. The OS page cache stays warm: this is the store's own
//!   load cost, not a disk read.
//! - `store.log/verify/2000`: a full verify of a 2,000-entry thread.
//! - `store.frame/encode_frame/1000`, `store.frame/verify_chain/1000`.
//! - `store.catchup/since/{10,1000}`: entries missing from a 10,000-entry log.
//!
//! Async work runs on a multi-thread tokio runtime and is timed with
//! `iter_custom`. Every store lives in a temp dir on the local disk.
//!
//! These benches never gate a PR: `cargo test` does not run benches. The
//! nightly bench suite (`devtools/bench/run.sh`) runs them and compares them against
//! the baseline file; until it has one, only `devtools/bench/alarms.toml` applies.

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use h7_store::StoreError;
use h7_store::frame::{ChainStart, encode_frame, verify_chain};
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, MsgId, hash_entry};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use tokio::runtime::Runtime;

/// Payload of every benched entry: about one short chat message.
const PAYLOAD: usize = 256;
/// A window the syncer never reaches inside one bench.
const NEVER_MS: u64 = 3_600_000;
const COLD: u64 = 2_000;
const COLD_LARGE: u64 = 100_000;
const WRITERS: usize = 50;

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

/// `max_tail_bytes` is raised above the default (4 MiB) so a tight append
/// loop rarely hits `Busy` back-pressure: a loop on one core makes entries
/// faster than a busy disk fsyncs them. The append benches time the append
/// itself and leave out the waits `Busy` asks for (see [`append_one`]).
fn opts(window_ms: u64) -> LogOptions {
    LogOptions {
        sync_window: Duration::from_millis(window_ms),
        max_tail_bytes: 64 << 20,
        checkpoint_every: 256,
    }
}

fn open(rt: &Runtime, window_ms: u64) -> (tempfile::TempDir, LogStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = rt.block_on(async { LogStore::open(dir.path(), opts(window_ms)) });
    (dir, store.unwrap())
}

/// Appends `n` entries to `a`, flushing every 1,000 so the tail stays small.
/// Returns the hash of every entry, index 0 = #1.
async fn fill(s: &LogStore, a: &Address, n: u64) -> Vec<Hash> {
    let mut hashes = Vec::with_capacity(n as usize);
    for i in 1..=n {
        hashes.push(s.append(a, ne()).await.unwrap().hash);
        if i % 1_000 == 0 {
            s.flush(a).await.unwrap();
        }
    }
    s.flush(a).await.unwrap();
    hashes
}

/// Appends one entry. On `Busy` it waits `retry_after` and tries again, as a
/// caller must; returns the time spent waiting, which the benches leave out.
async fn append_one(s: &LogStore, a: &Address) -> Duration {
    let mut waited = Duration::ZERO;
    loop {
        match s.append(a, ne()).await {
            Ok(got) => {
                black_box(got);
                return waited;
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

/// The timed loop of `append/1`, `Busy` waits left out.
async fn append_loop(s: &LogStore, a: &Address, iters: u64) -> Duration {
    let start = Instant::now();
    let mut waited = Duration::ZERO;
    for _ in 0..iters {
        waited += append_one(s, a).await;
    }
    start.elapsed().saturating_sub(waited)
}

fn report_busy(id: &str) {
    let n = BUSY.swap(0, Ordering::Relaxed);
    eprintln!("{id}: {n} Busy waits (left out of the time)");
}

/// Evicts `a`, waiting out a syncer pass that holds it for a moment.
fn evict(s: &LogStore, a: &Address) {
    for _ in 0..1_000 {
        if s.evict(a) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("thread {a} never became evictable");
}

/// Setup check: the append path does no fsync. The syncer of this store
/// cannot fire inside the check, so any sync counted came from `append`.
fn assert_append_never_syncs(rt: &Runtime) {
    let (_dir, s) = open(rt, NEVER_MS);
    let a = addr(1);
    let before = s.syncs();
    rt.block_on(append_loop(&s, &a, 10_000));
    assert_eq!(s.syncs(), before, "append ran an fsync on the send path");
}

fn append(c: &mut Criterion) {
    let rt = runtime();
    assert_append_never_syncs(&rt);
    let mut g = c.benchmark_group("store.log");

    let (_dir, s) = open(&rt, 50);
    let a = addr(1);
    g.bench_function(BenchmarkId::new("append", 1), |b| {
        b.iter_custom(|iters| rt.block_on(append_loop(&s, &a, iters)));
    });
    report_busy("store.log/append/1");
    drop(s);

    let (_dir50, s) = open(&rt, 50);
    g.bench_function(BenchmarkId::new("append", WRITERS), |b| {
        b.iter_custom(|iters| {
            let per = iters.div_ceil(WRITERS as u64);
            let mut lat: Vec<Duration> = rt.block_on(async {
                let gate = Arc::new(tokio::sync::Barrier::new(WRITERS));
                let mut set = tokio::task::JoinSet::new();
                for w in 0..WRITERS {
                    let (s, gate, a) = (s.clone(), gate.clone(), addr(w));
                    set.spawn(async move {
                        gate.wait().await;
                        let mut lat = Vec::with_capacity(per as usize);
                        for _ in 0..per {
                            let t = Instant::now();
                            let waited = append_one(&s, &a).await;
                            lat.push(t.elapsed().saturating_sub(waited));
                        }
                        lat
                    });
                }
                let mut all = Vec::new();
                while let Some(r) = set.join_next().await {
                    all.extend(r.unwrap());
                }
                all
            });
            lat.sort_unstable();
            lat[lat.len() / 2] * u32::try_from(iters).unwrap_or(u32::MAX)
        });
    });
    report_busy("store.log/append/50");
    drop(s);

    let (_dirf, s) = open(&rt, NEVER_MS);
    let a = addr(1);
    g.bench_function("flush", |b| {
        b.iter_custom(|iters| {
            rt.block_on(async {
                let start = Instant::now();
                for _ in 0..iters {
                    for _ in 0..32 {
                        black_box(s.append(&a, ne()).await.unwrap());
                    }
                    s.flush(&a).await.unwrap();
                }
                start.elapsed()
            })
        });
    });
    drop(s);
    g.finish();
}

fn wake_and_verify(c: &mut Criterion) {
    let rt = runtime();
    let mut g = c.benchmark_group("store.log");
    let mut sizes = vec![COLD];
    if std::env::var("BENCH_LARGE").is_ok_and(|v| v == "1") {
        sizes.push(COLD_LARGE);
    }
    for n in sizes {
        let (_dir, s) = open(&rt, 50);
        let a = addr(1);
        rt.block_on(fill(&s, &a, n));
        g.bench_function(BenchmarkId::new("wake_cold", n), |b| {
            b.iter_custom(|iters| {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    evict(&s, &a);
                    total += rt.block_on(async {
                        let t = Instant::now();
                        let head = s.head(&a).await.unwrap();
                        let took = t.elapsed();
                        assert_eq!(head.0, n);
                        took
                    });
                }
                total
            });
        });
        if n == COLD {
            g.bench_function(BenchmarkId::new("verify", n), |b| {
                b.iter_custom(|iters| {
                    rt.block_on(async {
                        let t = Instant::now();
                        for _ in 0..iters {
                            black_box(s.verify(&a).await.unwrap());
                        }
                        t.elapsed()
                    })
                });
            });
        }
    }
    g.finish();
}

/// A chain of `n` entries like the ones the log writes.
fn chain(n: u64) -> (ChainStart, Vec<LogEntry>) {
    let start = ChainStart::genesis(&addr(1));
    let mut prev = start.hash;
    let mut out = Vec::with_capacity(n as usize);
    for seq in 1..=n {
        let e = LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 1_766_000_000_000 + seq,
            cause: Some(MsgId::from_bytes([1; 16])),
            actor: actor(),
            kind: "user".into(),
            taint: 0,
            payload: Bytes::from(vec![b'x'; PAYLOAD]),
        };
        prev = hash_entry(&e);
        out.push(e);
    }
    (start, out)
}

fn frames(c: &mut Criterion) {
    const N: u64 = 1_000;
    let (start, entries) = chain(N);
    let mut g = c.benchmark_group("store.frame");
    g.throughput(Throughput::Elements(N));
    g.bench_function(BenchmarkId::new("encode_frame", N), |b| {
        b.iter(|| {
            for e in &entries {
                black_box(encode_frame(e).unwrap());
            }
        });
    });
    g.bench_function(BenchmarkId::new("verify_chain", N), |b| {
        b.iter(|| black_box(verify_chain(start, &entries).unwrap()));
    });
    g.finish();
}

criterion_group!(benches, append, wake_and_verify, frames);
criterion_main!(benches);
