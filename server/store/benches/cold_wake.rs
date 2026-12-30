#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Spec 1.2 "wake a cold thread < 50 ms" (Plan 1B Task 11). The time from a
//! letter to a parked thread until its reply: the kernel starts the actor,
//! `start` loads the log's head from its file, the first letter appends one
//! entry. Each sample parks the thread again (flush and evict, not timed),
//! so every timed letter wakes a thread that is on disk only. Ids are
//! `store.kernel/<op>`; the baseline goes in `devtools/bench/baselines/h7-store.json`.
//!
//! `H7_BENCH_COLD_THREADS` sets how many threads are on disk (default
//! 100,000, the spec size). Planting them takes minutes.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{Criterion, criterion_group, criterion_main};
use h7_kernel::gate::Gate;
use h7_kernel::park::Parked;
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Envelope, Kernel, KernelConfig, Kind, Letter,
};
use h7_store::StoreConfig;
use h7_store::log::{LogOptions, LogStore};
use tokio::sync::oneshot;

fn a(i: u64) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

struct AllowAll;

impl Gate<Body> for AllowAll {
    fn admit(
        &self,
        env: Letter,
        _remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, (&'static str, String)> {
        Ok(env)
    }
}

/// Reads its head on start; appends one entry per letter and replies.
struct Writer;

impl Behaviour for Writer {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            ctx.store().head(ctx.addr()).await?;
            Ok(())
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            if let Ok(reply) = letter.payload.take::<oneshot::Sender<u64>>() {
                let head = ctx
                    .append(&NewEntry::new(
                        ctx.addr().clone(),
                        "send",
                        Bytes::from_static(b"x"),
                    ))
                    .await?;
                let _ = reply.send(head.seq);
            }
            Ok(())
        })
    }
}

/// One flushed, evicted log per thread: every thread is on disk only.
async fn plant(logs: &LogStore, n: u64) {
    let mut set = tokio::task::JoinSet::new();
    for i in 0..n {
        if set.len() >= 256 {
            set.join_next().await.unwrap().unwrap();
        }
        let logs = logs.clone();
        set.spawn(async move {
            let t = a(i);
            let e = h7_store::log::NewEntry::new(t.clone(), "send", Bytes::from_static(b"x"));
            logs.append(&t, e).await.unwrap();
            logs.flush(&t).await.unwrap();
            assert!(logs.evict(&t));
        });
    }
    while let Some(done) = set.join_next().await {
        done.unwrap();
    }
    assert_eq!(logs.loaded_threads(), 0);
}

fn open(home: &Path) -> LogStore {
    let cfg = StoreConfig::new(home);
    std::fs::create_dir_all(cfg.logs_dir()).unwrap();
    LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg)).unwrap()
}

fn wake_cold(c: &mut Criterion) {
    let n: u64 = std::env::var("H7_BENCH_COLD_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100_000)
        .max(1);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    // The store's syncer and the kernel's actors run on `rt`.
    let (logs, k) = rt.block_on(async {
        let logs = open(home.path());
        plant(&logs, n).await;
        let k = Kernel::start(KernelConfig::new(
            Arc::new(logs.clone()),
            Arc::new(AllowAll),
        ))
        .unwrap();
        (logs, k)
    });
    k.register(
        "h7://you/laptop/thread/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Writer) as Box<dyn Behaviour>),
    );
    let client: Address = "h7://you/laptop/client/bench".parse().unwrap();

    let mut g = c.benchmark_group("store.kernel");
    g.sample_size(20);
    g.measurement_time(Duration::from_secs(10));
    let mut next = 0u64;
    g.bench_function("wake_cold", |b| {
        b.iter_custom(|iters| {
            rt.block_on(async {
                let mut total = Duration::ZERO;
                for _ in 0..iters {
                    // A stride coprime with most sizes spreads the wakes
                    // over the folder.
                    let t = a(next.wrapping_mul(7_919) % n);
                    next += 1;
                    let (tx, rx) = oneshot::channel::<u64>();
                    let t0 = Instant::now();
                    k.router()
                        .send(Envelope::new(
                            Kind::Call,
                            client.clone(),
                            t.clone(),
                            Body::local(tx),
                        ))
                        .unwrap();
                    rx.await.unwrap();
                    total += t0.elapsed();
                    assert_eq!(k.park(&t).await.unwrap(), Parked::Parked { evicted: true });
                }
                total
            })
        });
    });
    g.finish();
    assert_eq!(logs.loaded_threads(), 0);
}

criterion_group!(benches, wake_cold);
criterion_main!(benches);
