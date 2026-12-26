#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plan 1B Task 11: the kernel's store trait over the thread logs; park
//! evicts from the real store; 100,000 cold threads.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::gate::Gate;
use h7_kernel::park::Parked;
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Kernel, KernelConfig, Kind,
    Letter, verify_chain,
};
use h7_store::StoreConfig;
use h7_store::actor_store::SINCE_PAGE;
use h7_store::log::{LogOptions, LogStore};
use tokio::sync::oneshot;

/// No background sync, for tests that count syncs or fill the tail. The
/// tests named `..._sync_window` run the syncer on purpose.
const NO_SYNC: Duration = Duration::from_secs(3600);

fn a(i: u64) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn open(home: &Path, sync_window: Duration, max_tail_bytes: usize) -> LogStore {
    let cfg = StoreConfig::new(home);
    let mut opts = LogOptions::from(&cfg);
    opts.sync_window = sync_window;
    opts.max_tail_bytes = max_tail_bytes;
    std::fs::create_dir_all(cfg.logs_dir()).unwrap();
    LogStore::open(&cfg.logs_dir(), opts).unwrap()
}

/// The store as the server opens it: the default sync window.
fn open_default(home: &Path) -> LogStore {
    let cfg = StoreConfig::new(home);
    std::fs::create_dir_all(cfg.logs_dir()).unwrap();
    LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg)).unwrap()
}

#[tokio::test]
async fn the_trait_speaks_chain_heads_and_stored_bytes() {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), NO_SYNC, 4 << 20);
    let store: &dyn ActorStore = &logs;
    let t = a(1);
    assert_eq!(store.head(&t).await.unwrap(), ChainHead::genesis(&t));
    let e = NewEntry::new(t.clone(), "send", Bytes::from_static(b"one"));
    let h1 = store.append(&t, &e).await.unwrap();
    let h2 = store.append(&t, &e).await.unwrap();
    assert_eq!((h1.seq, h2.seq), (1, 2));
    assert_eq!(store.head(&t).await.unwrap(), h2);
    store.flush(&t).await.unwrap();
    let Since::Entries { entries, more } =
        store.since(&t, ChainHead::genesis(&t), 10).await.unwrap()
    else {
        panic!("expected entries");
    };
    assert!(!more);
    assert_eq!(
        verify_chain(ChainHead::genesis(&t), &entries).unwrap(),
        h2,
        "stored bytes verify to the head"
    );
    let Since::Entries { entries, .. } = store.since(&t, h1, 10).await.unwrap() else {
        panic!("expected entries");
    };
    assert_eq!(entries.len(), 1);
    assert_eq!(verify_chain(h1, &entries).unwrap(), h2);
    let forked = ChainHead {
        seq: 1,
        hash: h2.hash,
    };
    assert_eq!(
        store.since(&t, forked, 10).await.unwrap(),
        Since::Fork {
            seq: 1,
            ours: h1.hash
        }
    );
    let ahead = ChainHead {
        seq: 9,
        hash: h2.hash,
    };
    assert_eq!(
        store.since(&t, ahead, 10).await.unwrap(),
        Since::Ahead { head: 2 }
    );
    assert!(store.evict(&t));
    assert_eq!(logs.loaded_threads(), 0);
    assert_eq!(
        store.head(&t).await.unwrap(),
        h2,
        "an evicted thread reloads its head from the file"
    );
}

#[tokio::test]
async fn a_full_tail_is_a_typed_busy() {
    let home = tempfile::tempdir().unwrap();
    // A 1-byte tail cap and no background sync for an hour.
    let logs = open(home.path(), NO_SYNC, 1);
    let store: &dyn ActorStore = &logs;
    let t = a(1);
    let e = NewEntry::new(t.clone(), "send", Bytes::from_static(b"x"));
    store.append(&t, &e).await.unwrap();
    // The wait comes through: `Ctx::append` sleeps for it before a retry.
    assert!(matches!(
        store.append(&t, &e).await,
        Err(StoreFault::Busy { retry_after }) if retry_after == NO_SYNC
    ));
}

#[tokio::test]
async fn since_pages_are_clamped() {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), NO_SYNC, 4 << 20);
    let store: &dyn ActorStore = &logs;
    let t = a(1);
    let e = NewEntry::new(t.clone(), "send", Bytes::from_static(b"x"));
    let mut head = ChainHead::genesis(&t);
    for _ in 0..=SINCE_PAGE {
        head = store.append(&t, &e).await.unwrap();
    }
    store.flush(&t).await.unwrap();
    let Since::Entries { entries, more } = store
        .since(&t, ChainHead::genesis(&t), usize::MAX)
        .await
        .unwrap()
    else {
        panic!("expected entries");
    };
    assert_eq!(entries.len(), SINCE_PAGE, "one page, whatever `max` asks");
    assert!(more);
    let last = verify_chain(ChainHead::genesis(&t), &entries).unwrap();
    let Since::Entries { entries, more } = store.since(&t, last, usize::MAX).await.unwrap() else {
        panic!("expected entries");
    };
    assert_eq!((entries.len(), more), (1, false));
    assert_eq!(verify_chain(last, &entries).unwrap(), head);
}

/// A background sync pass that is queued or running must not keep a flushed
/// thread in memory: park flushes, then evicts, and the eviction must win.
/// A 1 ms window keeps a pass running for most of the test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flush_then_evict_evicts_during_a_sync_window() {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), Duration::from_millis(1), 4 << 20);
    let n = 2_000u64;
    for i in 0..n {
        let t = a(i);
        let e = h7_store::log::NewEntry::new(t.clone(), "send", Bytes::from_static(b"x"));
        logs.append(&t, e).await.unwrap();
    }
    let mut kept = Vec::new();
    for i in 0..n {
        let t = a(i);
        logs.flush(&t).await.unwrap();
        if !logs.evict(&t) {
            kept.push(i);
        }
    }
    assert!(kept.is_empty(), "flushed threads kept in memory: {kept:?}");
    assert_eq!(logs.loaded_threads(), 0);
    for i in [0, n / 2, n - 1] {
        assert_eq!(
            logs.head(&a(i)).await.unwrap().0,
            1,
            "evicted after the sync"
        );
    }
}

#[tokio::test]
async fn other_store_errors_keep_their_code() {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), NO_SYNC, 4 << 20);
    let store: &dyn ActorStore = &logs;
    let (t, other) = (a(1), a(2));
    // Thread 2's log copied to thread 1's path: its header names another
    // thread, so loading thread 1 is a corrupt log, not a busy store.
    let e = NewEntry::new(other.clone(), "send", Bytes::from_static(b"x"));
    store.append(&other, &e).await.unwrap();
    store.flush(&other).await.unwrap();
    assert!(store.evict(&other));
    std::fs::copy(logs.path_for(&other), logs.path_for(&t)).unwrap();
    match store.head(&t).await {
        Err(StoreFault::Failed { code, .. }) => assert_eq!(code, "h7/store_corrupt"),
        got => panic!("expected a coded failure, got {got:?}"),
    }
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

/// Appends one entry per letter and replies with its seq.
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

fn kernel(logs: &LogStore) -> Kernel {
    let k = Kernel::start(KernelConfig::new(
        Arc::new(logs.clone()),
        Arc::new(AllowAll),
    ))
    .unwrap();
    k.register(
        "h7://you/laptop/thread/*".parse().unwrap(),
        Arc::new(|_: &Address| Box::new(Writer) as Box<dyn Behaviour>),
    );
    k
}

async fn write(k: &Kernel, t: &Address) -> u64 {
    let (tx, rx) = oneshot::channel();
    let client: Address = "h7://you/laptop/client/test".parse().unwrap();
    k.router()
        .send(Envelope::new(
            Kind::Call,
            client,
            t.clone(),
            Body::local(tx),
        ))
        .unwrap();
    rx.await.unwrap()
}

/// Park right after a write, with the server's sync window: every park
/// evicts, so nothing parked stays in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn park_after_a_write_evicts_with_the_default_sync_window() {
    let home = tempfile::tempdir().unwrap();
    let logs = open_default(home.path());
    let k = Arc::new(kernel(&logs));
    let n = 500u64;
    let mut set = tokio::task::JoinSet::new();
    for i in 0..n {
        if set.len() >= 64 {
            set.join_next().await.unwrap().unwrap();
        }
        let k = k.clone();
        set.spawn(async move {
            let t = a(i);
            assert_eq!(write(&k, &t).await, 1);
            assert_eq!(
                k.park(&t).await.unwrap(),
                Parked::Parked { evicted: true },
                "thread {i}"
            );
        });
    }
    while let Some(done) = set.join_next().await {
        done.unwrap();
    }
    let s = k.stats();
    assert_eq!((s.live, s.parks, s.evictions), (0, n, n));
    assert_eq!(logs.loaded_threads(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn park_evicts_the_thread_from_the_real_store() {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), NO_SYNC, 4 << 20);
    let k = kernel(&logs);
    let t = a(1);
    for want in 1..=3 {
        assert_eq!(write(&k, &t).await, want);
    }
    assert_eq!(logs.loaded_threads(), 1);
    assert_eq!(k.park(&t).await.unwrap(), Parked::Parked { evicted: true });
    assert_eq!(
        logs.loaded_threads(),
        0,
        "park flushed and evicted the thread"
    );
    assert_eq!(write(&k, &t).await, 4, "woken from its file");
}

/// Plants a one-entry log for each of `n` threads (flushed and evicted, so
/// each lives on disk only), then wakes and parks every one through the
/// kernel, 256 at a time: `start` loads the log from its file and park must
/// evict it again. Nothing stays resident. Returns the kernel, the store,
/// its home and the time the wake-and-park cycle took.
async fn cold_threads(n: u64) -> (Arc<Kernel>, LogStore, tempfile::TempDir, Duration) {
    let home = tempfile::tempdir().unwrap();
    let logs = open(home.path(), NO_SYNC, 4 << 20);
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
            assert!(logs.evict(&t), "planted thread {i} evicts");
        });
    }
    while let Some(done) = set.join_next().await {
        done.unwrap();
    }
    assert_eq!(logs.loaded_threads(), 0);

    let k = Arc::new(kernel(&logs));
    let t0 = std::time::Instant::now();
    for i in 0..n {
        if set.len() >= 256 {
            set.join_next().await.unwrap().unwrap();
        }
        let k = k.clone();
        set.spawn(async move {
            let t = a(i);
            k.ensure(&t).await.unwrap();
            k.park(&t).await.unwrap();
        });
    }
    while let Some(done) = set.join_next().await {
        done.unwrap();
    }
    let cycle = t0.elapsed();
    assert_eq!(
        logs.loaded_threads(),
        0,
        "every parked thread left the store's memory"
    );
    let s = k.stats();
    assert_eq!(
        (s.live, s.parking, s.parks, s.evictions),
        (0, 0, n, n),
        "every park evicted its thread"
    );
    (k, logs, home, cycle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_thousand_cold_threads() {
    let (k, logs, _home, _) = cold_threads(10_000).await;
    // A parked thread wakes from its file: entry #1 was planted.
    assert_eq!(write(&k, &a(42)).await, 2);
    assert_eq!(logs.loaded_threads(), 1);
}

/// Spec 1.2 sizes (100,000 cold threads). Counts only: no `#[test]` asserts
/// a time (Global Constraints). The wake time is the `store.kernel/wake_cold`
/// bench (`benches/cold_wake.rs`); this run prints its numbers too, for the
/// record: `cargo test -p h7-store --release --test actor_store -- --ignored
/// --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "spec 1.2 size, release build: cargo test -p h7-store --release --test actor_store -- --ignored --nocapture"]
async fn a_hundred_thousand_cold_threads() {
    let (k, logs, _home, cycle) = cold_threads(100_000).await;
    let cold_ms = cycle.as_millis();
    // The first letter to 1,000 parked threads, timed from send to the
    // reply (wake, start, append).
    let mut wake = Vec::with_capacity(1_000);
    for i in (0..100_000u64).step_by(100) {
        let t1 = std::time::Instant::now();
        write(&k, &a(i)).await;
        wake.push(t1.elapsed());
    }
    wake.sort();
    let (p50, p99) = (wake[wake.len() / 2], wake[wake.len() * 99 / 100 - 1]);
    println!(
        "{{\"cold_threads\":100000,\"cold_ms\":{cold_ms},\"wake_ms_p50\":{:.2},\"wake_ms_p99\":{:.2}}}",
        p50.as_secs_f64() * 1e3,
        p99.as_secs_f64() * 1e3
    );
    assert_eq!(logs.loaded_threads(), 1_000, "only the woken threads");
}
