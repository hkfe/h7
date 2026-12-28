// server/store/tests/e2e.rs
//! End-to-end checks of the store (spec 6, spec 1.2 store targets): the
//! `Store` facade, the logs, the thread index, catch-up, import and blobs
//! working together. Each module's own behaviour is tested in its own file;
//! these tests cover only what crosses modules.
//!
//! Counts only, never clocks: the wall-clock budgets (append p50/p99, open
//! of a big home, cold wake) are criterion benches in `benches/budget.rs`,
//! run by the nightly job. Every store here has a 1 h sync window, so the
//! background syncer never fires inside a test and every durability point
//! is an explicit `end_turn`, `flush` or `close`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::StoreConfig;
use h7_store::blob::BlobSpace;
use h7_store::catchup::{CatchUp, StoredEntry};
use h7_store::import::ImportEntry;
use h7_store::kernel::{Address, Bytes, Hash, genesis_hash};
use h7_store::log::NewEntry;
use h7_store::store::Store;

const PREFIX: &str = "h7://you/laptop/thread/";
/// A window the syncer never reaches inside one test.
const NEVER_MS: u64 = 3_600_000;

fn addr(i: usize) -> Address {
    format!("{PREFIX}{i}").parse().unwrap()
}

fn cfg(home: &std::path::Path) -> StoreConfig {
    let mut c = StoreConfig::new(home).with_sync_window_ms(NEVER_MS);
    c.search_heap_bytes = 15_000_000;
    c.checkpoint_every = 16;
    c
}

fn msg(t: usize, i: usize) -> NewEntry {
    NewEntry::new(addr(t), "user", format!("{t}:{i}").into_bytes())
}

fn entries(c: CatchUp) -> (Vec<StoredEntry>, bool) {
    match c {
        CatchUp::Entries { entries, more } => (entries, more),
        other => panic!("expected entries, got {other:?}"),
    }
}

/// Each entry links to the one before it, the first to `from`.
fn assert_chained(from: Hash, got: &[StoredEntry]) {
    let mut prev = from;
    for e in got {
        assert_eq!(e.entry.prev_hash, prev, "entry #{}", e.entry.seq);
        prev = e.hash;
    }
}

/// Spec 1.2: 0 disk syncs on the send path with 50 busy threads; spec 6:
/// the end of a turn makes each thread durable and its index row current.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fifty_busy_threads_append_with_no_sync_and_end_turn_makes_them_durable_and_indexed() {
    const THREADS: usize = 50;
    const EACH: usize = 20;
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    for i in 0..EACH {
        for t in 0..THREADS {
            s.logs().append(&addr(t), msg(t, i)).await.unwrap();
        }
    }
    assert_eq!(s.logs().syncs(), 0, "an append synced");
    assert_eq!(s.logs().loaded_threads(), THREADS);

    for t in 0..THREADS {
        s.end_turn(&addr(t)).await.unwrap();
    }
    assert!(s.logs().syncs() >= THREADS as u64);
    for t in 0..THREADS {
        let head = s.logs().head(&addr(t)).await.unwrap();
        assert_eq!(head.0, EACH as u64);
        assert_eq!(s.logs().durable_head(&addr(t)).await.unwrap(), head);
    }
    let rows = s.index().threads_under(PREFIX, 100).unwrap();
    assert_eq!(rows.len(), THREADS);
    assert!(rows.iter().all(|r| r.head_seq == EACH as u64), "{rows:?}");
    assert_eq!(s.index_errors(), 0);
}

/// Spec 1.2: a reconnect costs only the entries after the last one seen,
/// also after a server restart; opening the home loads no thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_reconnecting_after_a_restart_gets_only_the_new_entries() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let seen = {
        let s = Store::open(cfg(dir.path())).unwrap();
        let mut seen = None;
        for i in 1..=103 {
            let at = s.logs().append(&a, msg(1, i)).await.unwrap();
            if i == 100 {
                seen = Some(at);
            }
        }
        s.close().await.unwrap();
        assert_clean_close(&s);
        seen.unwrap()
    };
    assert_eq!(seen.seq, 100);

    let s = Store::open(cfg(dir.path())).unwrap();
    assert_eq!(s.logs().loaded_threads(), 0);
    let (got, more) = entries(
        s.logs()
            .catch_up(&a, seen.seq, seen.hash, 1000)
            .await
            .unwrap(),
    );
    assert!(!more);
    assert_eq!(
        got.iter().map(|e| e.entry.seq).collect::<Vec<_>>(),
        [101, 102, 103]
    );
    assert_chained(seen.hash, &got);
}

/// The import path Plan 13 uses: an imported thread with a diff in the
/// imported blob space takes normal appends and catch-up like any other
/// thread, keeps its original times, and survives a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_imported_thread_with_a_blob_diff_takes_normal_appends_and_catch_up() {
    const DIFF: &[u8] = b"--- a\n+++ b\n";
    let dir = tempfile::tempdir().unwrap();
    let a = addr(2);
    {
        let s = Store::open(cfg(dir.path())).unwrap();
        let blobs = s
            .blobs(&BlobSpace::Imported("/home/you/project".into()))
            .unwrap();
        let diff = blobs.put(DIFF).unwrap();
        let old: Vec<ImportEntry> = (0..50u8)
            .map(|i| ImportEntry {
                time_ms: 1_600_000_000_000 + u64::from(i),
                actor: a.clone(),
                kind: if i == 7 { "file_diff" } else { "user" }.into(),
                cause: None,
                taint: 0,
                payload: if i == 7 {
                    Bytes::copy_from_slice(diff.as_bytes())
                } else {
                    Bytes::from(vec![i])
                },
            })
            .collect();
        let last = s.logs().import_thread(&a, old).await.unwrap();
        assert_eq!(last.seq, 50);
        let row = s.index().thread(&a.to_string()).unwrap().unwrap();
        assert_eq!((row.head_seq, row.head_hash), (50, last.hash));

        let next = s.logs().append(&a, msg(2, 0)).await.unwrap();
        assert_eq!(next.seq, 51);
        let (got, more) = entries(
            s.logs()
                .catch_up(&a, 0, genesis_hash(&a), 100)
                .await
                .unwrap(),
        );
        assert!(!more);
        assert_eq!(got.len(), 51);
        assert_chained(genesis_hash(&a), &got);
        assert_eq!(got[49].hash, last.hash);
        assert_eq!(got[50].hash, next.hash);
        assert_eq!(got[0].entry.time_ms, 1_600_000_000_000);
        assert_eq!(got[7].entry.kind, "file_diff");
        let diff_hash = Hash::from_slice(&got[7].entry.payload).unwrap();
        assert_eq!(diff_hash, diff);
        assert_eq!(blobs.get(&diff_hash).unwrap().unwrap(), DIFF);
        s.close().await.unwrap();
    }

    let s = Store::open(cfg(dir.path())).unwrap();
    assert_eq!(s.logs().head(&a).await.unwrap().0, 51);
    let blobs = s
        .blobs(&BlobSpace::Imported("/home/you/project".into()))
        .unwrap();
    let (got, more) = entries(s.logs().catch_up(&a, 0, genesis_hash(&a), 8).await.unwrap());
    assert!(more);
    assert_eq!(got.len(), 8);
    let diff_hash = Hash::from_slice(&got[7].entry.payload).unwrap();
    assert_eq!(blobs.get(&diff_hash).unwrap().unwrap(), DIFF);
}

/// The close set the clean-shutdown marker, so the next `Store::open`
/// skips the `disk_heads` rebuild. Without this, `loaded_threads() == 0`
/// after open would also hold if open read every log header.
fn assert_clean_close(s: &Store) {
    assert_eq!(s.index_errors(), 0, "{:?}", s.last_index_error());
    assert!(s.index().clean_shutdown(), "close left the marker unset");
}

/// `H7_COLD_THREADS` overrides the cold-thread count of the nightly test.
fn cold_threads() -> usize {
    std::env::var("H7_COLD_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100_000)
}

/// Spec 1.2: more than 100,000 cold threads per node. Opening the home
/// loads no thread; waking one loads only that one (memory stays bounded);
/// a long thread wakes from a checkpoint, never from #1, also after
/// `evict`. Counts only; the times are the `store.budget` benches. Writing
/// the home takes minutes, so it runs nightly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn a_home_with_100000_cold_threads_opens_without_loading_any_and_wakes_one_at_a_time() {
    const LONG: usize = 5;
    const LONG_LEN: usize = 20_000;
    const SAMPLES: usize = 500;
    let cold = cold_threads();
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.checkpoint_every = 256;

    let mut seen = Vec::with_capacity(LONG);
    {
        let s = Store::open(c.clone()).unwrap();
        for t in 0..cold {
            s.logs().append(&addr(t), msg(t, 0)).await.unwrap();
            if t % 1_000 == 999 || t + 1 == cold {
                s.logs().flush_all().await.unwrap();
                for u in (t - (t % 1_000))..=t {
                    assert!(s.logs().evict(&addr(u)), "thread {u} stayed loaded");
                }
            }
        }
        for l in 0..LONG {
            let t = cold + l;
            for i in 1..=LONG_LEN {
                let at = s.logs().append(&addr(t), msg(t, i)).await.unwrap();
                if i == LONG_LEN - 10 {
                    seen.push(at);
                }
                if i % 1_000 == 0 {
                    s.logs().flush(&addr(t)).await.unwrap();
                }
            }
        }
        s.close().await.unwrap();
        assert_clean_close(&s);
    }

    let s = Store::open(c).unwrap();
    assert_eq!(s.logs().loaded_threads(), 0, "open loaded a thread");
    let rows = s.index().threads_under(PREFIX, cold + LONG + 1).unwrap();
    assert_eq!(rows.len(), cold + LONG);

    for t in (0..cold).step_by((cold / SAMPLES).max(1)) {
        assert_eq!(s.logs().head(&addr(t)).await.unwrap().0, 1);
        assert_eq!(s.logs().loaded_threads(), 1, "waking {t} loaded others");
        assert!(s.logs().evict(&addr(t)));
        assert_eq!(s.logs().loaded_threads(), 0);
    }

    let loads = s.logs().checkpoint_loads();
    for (l, seen) in seen.iter().enumerate() {
        let a = addr(cold + l);
        assert_eq!(s.logs().head(&a).await.unwrap().0, LONG_LEN as u64);
        let (got, more) = entries(
            s.logs()
                .catch_up(&a, seen.seq, seen.hash, 100)
                .await
                .unwrap(),
        );
        assert_eq!((got.len(), more), (10, false));
        assert_chained(seen.hash, &got);
        assert!(s.logs().evict(&a));
        assert_eq!(s.logs().head(&a).await.unwrap().0, LONG_LEN as u64);
        assert!(s.logs().evict(&a));
    }
    assert!(
        s.logs().checkpoint_loads() - loads >= 2 * LONG as u64,
        "long threads load from checkpoints"
    );
}
