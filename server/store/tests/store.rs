// server/store/tests/store.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use h7_store::blob::BlobSpace;
use h7_store::catchup::CatchUp;
use h7_store::kernel::{Address, Bytes};
use h7_store::log::{LogOptions, LogStore, NewEntry};
use h7_store::search::{NullSearch, SearchDoc};
use h7_store::store::Store;
use h7_store::{StoreConfig, StoreError};

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn ne(a: &Address) -> NewEntry {
    NewEntry::new(a.clone(), "user", Bytes::from_static(b"x"))
}

fn ws(handle: &str) -> BlobSpace {
    BlobSpace::Workspace(handle.parse().unwrap())
}

fn cfg(home: &std::path::Path) -> StoreConfig {
    let mut c = StoreConfig::new(home).with_sync_window_ms(3_600_000);
    c.snapshot_every = 3;
    c.search_heap_bytes = 15_000_000;
    c
}

#[tokio::test]
async fn open_makes_the_layout_and_refuses_a_second_server() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    for p in [
        s.config().logs_dir(),
        s.config().search_dir(),
        s.config().index_path(),
        s.config().blobs_dir(),
    ] {
        assert!(p.exists(), "{}", p.display());
    }
    assert!(matches!(
        Store::open(cfg(dir.path())),
        Err(StoreError::Locked { .. })
    ));
    assert!(matches!(
        Store::open_with_search(cfg(dir.path()), Arc::new(NullSearch)),
        Err(StoreError::Locked { .. })
    ));
}

#[tokio::test]
async fn end_turn_makes_the_thread_durable_and_indexed() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(1);
    s.logs().append(&a, ne(&a)).await.unwrap();
    let last = s.logs().append(&a, ne(&a)).await.unwrap();
    assert_eq!(s.logs().syncs(), 0);
    assert!(s.index().thread(&a.to_string()).unwrap().is_none());
    s.before_tool(&a).await.unwrap();
    assert!(s.logs().syncs() >= 1);
    assert_eq!(s.logs().durable_head(&a).await.unwrap(), (2, last.hash));
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (2, last.hash));
    assert!(row.updated_ms > 0);
    let third = s.logs().append(&a, ne(&a)).await.unwrap();
    s.end_turn(&a).await.unwrap();
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (3, third.hash));
    assert_eq!((s.index_errors(), s.last_index_error()), (0, None));
}

#[tokio::test]
async fn flush_points_on_an_unknown_thread_are_no_ops() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(99);
    s.before_tool(&a).await.unwrap();
    s.end_turn(&a).await.unwrap();
    assert!(s.index().thread(&a.to_string()).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flush_point_after_a_background_sync_leaves_the_row_current() {
    // A short window: the background syncer may have written the tail (and
    // not yet run its hook) when the flush point runs. The row must still
    // be current when `end_turn` returns.
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(StoreConfig::new(dir.path()).with_sync_window_ms(1)).unwrap();
    let a = addr(4);
    for round in 1..=20u64 {
        let at = s.logs().append(&a, ne(&a)).await.unwrap();
        if round % 2 == 0 {
            let start = std::time::Instant::now();
            while s.logs().durable_head(&a).await.unwrap().0 < at.seq
                && start.elapsed() < Duration::from_secs(5)
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        s.end_turn(&a).await.unwrap();
        let row = s.index().thread(&a.to_string()).unwrap().unwrap();
        assert_eq!(
            (row.head_seq, row.head_hash),
            (at.seq, at.hash),
            "round {round}"
        );
    }
    assert_eq!(s.index_errors(), 0);
}

#[tokio::test]
async fn snapshots_are_due_every_n_and_checked_against_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(2);
    assert!(!s.snapshot_due(&a, 0).unwrap());
    let mut last = None;
    for _ in 0..2 {
        last = Some(s.logs().append(&a, ne(&a)).await.unwrap());
    }
    assert!(!s.snapshot_due(&a, 2).unwrap());
    let third = s.logs().append(&a, ne(&a)).await.unwrap();
    assert!(s.snapshot_due(&a, 3).unwrap());
    assert_eq!(s.logs().durable_head(&a).await.unwrap().0, 0);
    s.put_snapshot(&a, third, b"state at 3".to_vec())
        .await
        .unwrap();
    assert_eq!(
        s.logs().durable_head(&a).await.unwrap(),
        (3, third.hash),
        "flushed before the snapshot"
    );
    assert!(!s.snapshot_due(&a, 5).unwrap());
    assert!(s.snapshot_due(&a, 6).unwrap());
    let snap = s.latest_snapshot(&a).unwrap().unwrap();
    assert_eq!(
        (snap.seq, snap.hash, snap.state.as_slice()),
        (3, third.hash, &b"state at 3"[..])
    );
    let mut wrong = third;
    wrong.hash.0[0] ^= 1;
    assert!(matches!(
        s.put_snapshot(&a, wrong, vec![]).await,
        Err(StoreError::HashMismatch { seq: 3 })
    ));
    let mut ahead = third;
    ahead.seq = 9;
    assert!(matches!(
        s.put_snapshot(&a, ahead, vec![]).await,
        Err(StoreError::SeqAhead { seq: 9, head: 3 })
    ));
    s.put_snapshot(&a, last.unwrap(), b"older".to_vec())
        .await
        .unwrap();
    assert_eq!(s.latest_snapshot(&a).unwrap().unwrap().seq, 3);
    assert_eq!(s.index().snapshot_seqs(&a.to_string()).unwrap(), [2, 3]);
}

#[tokio::test]
async fn a_snapshot_on_a_thread_with_no_log_is_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(6);
    let other = addr(7);
    let at = s.logs().append(&other, ne(&other)).await.unwrap();
    assert!(matches!(
        s.put_snapshot(&a, at, vec![]).await,
        Err(StoreError::SeqAhead { seq: 1, head: 0 })
    ));
    assert!(s.latest_snapshot(&a).unwrap().is_none());
}

#[tokio::test]
async fn a_snapshot_survives_a_crash_with_its_entries() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(5);
    let at = {
        let s = Store::open(cfg(dir.path())).unwrap();
        s.logs().append(&a, ne(&a)).await.unwrap();
        let at = s.logs().append(&a, ne(&a)).await.unwrap();
        s.put_snapshot(&a, at, b"s".to_vec()).await.unwrap();
        s.logs().append(&a, ne(&a)).await.unwrap(); // never synced: lost in the "crash"
        at
    };
    let s = Store::open(cfg(dir.path())).unwrap();
    let snap = s.latest_snapshot(&a).unwrap().unwrap();
    assert_eq!((snap.seq, snap.hash), (2, at.hash));
    // A wake from the snapshot finds nothing missing and no fork.
    assert!(matches!(
        s.logs().catch_up(&a, snap.seq, snap.hash, 10).await.unwrap(),
        CatchUp::Entries { ref entries, more: false } if entries.is_empty()
    ));
    // The log kept every entry up to the snapshot: it is never ahead of it.
    assert_eq!(s.logs().head(&a).await.unwrap(), (2, at.hash));
    assert_eq!(s.logs().verify(&a).await.unwrap(), (2, at.hash));
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (2, at.hash));
}

#[tokio::test]
async fn a_lost_index_is_rebuilt_from_the_logs() {
    let dir = tempfile::tempdir().unwrap();
    let mut want = Vec::new();
    {
        let s = Store::open(cfg(dir.path())).unwrap();
        for t in 10..13 {
            let a = addr(t);
            s.logs().append(&a, ne(&a)).await.unwrap();
            let last = s.logs().append(&a, ne(&a)).await.unwrap();
            want.push((a.to_string(), 2, last.hash));
        }
        s.close().await.unwrap();
    }
    std::fs::remove_file(cfg(dir.path()).index_path()).unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let rows = |s: &Store| -> Vec<_> {
        s.index()
            .threads_under("h7://you/laptop/thread/", 10)
            .unwrap()
            .into_iter()
            .map(|r| (r.address, r.head_seq, r.head_hash))
            .collect()
    };
    assert_eq!(rows(&s), want);
    assert_eq!(s.rebuild_index().await.unwrap(), 3);
    assert_eq!(rows(&s), want);
}

#[tokio::test]
async fn a_rebuild_sees_new_entries_and_never_moves_a_head_back() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(20);
    s.logs().append(&a, ne(&a)).await.unwrap();
    let last = s.logs().append(&a, ne(&a)).await.unwrap();
    assert!(s.index().thread(&a.to_string()).unwrap().is_none());
    // The rebuild flushes first, so the unsynced tail is counted.
    assert_eq!(s.rebuild_index().await.unwrap(), 1);
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (2, last.hash));
    assert_eq!(s.rebuild_index().await.unwrap(), 1);
    assert_eq!(
        s.index().thread(&a.to_string()).unwrap().unwrap().head_seq,
        2
    );
}

#[tokio::test]
async fn blobs_are_cached_per_workspace_not_per_revision() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let w1 = s.blobs(&ws("ws://you/laptop/a@main")).unwrap();
    let again = s.blobs(&ws("ws://you/laptop/a@42")).unwrap();
    let w2 = s.blobs(&ws("ws://you/laptop/b@main")).unwrap();
    assert!(Arc::ptr_eq(&w1, &again));
    assert!(!Arc::ptr_eq(&w1, &w2));
    assert_ne!(w1.root(), w2.root());
    assert!(w1.root().starts_with(s.config().blobs_dir()));
    let h = w1.put(b"file snapshot").unwrap();
    assert_eq!(again.get(&h).unwrap().unwrap(), b"file snapshot");
    let imported = BlobSpace::Imported(dir.path().join("old"));
    let i1 = s.blobs(&imported).unwrap();
    assert!(Arc::ptr_eq(&i1, &s.blobs(&imported).unwrap()));
    assert_ne!(i1.root(), w1.root());
}

#[tokio::test]
async fn search_is_reachable_and_can_be_swapped() {
    let dir = tempfile::tempdir().unwrap();
    {
        let s = Store::open(cfg(dir.path())).unwrap();
        s.search()
            .add(&[SearchDoc {
                thread: "t".into(),
                seq: 1,
                kind: "user".into(),
                text: "hello world".into(),
            }])
            .unwrap();
        s.close().await.unwrap();
        assert_eq!(s.search().search("hello", None, 5).unwrap().len(), 1);
    }
    let dir2 = tempfile::tempdir().unwrap();
    let s = Store::open_with_search(cfg(dir2.path()), Arc::new(NullSearch)).unwrap();
    assert!(s.search().search("hello", None, 5).unwrap().is_empty());
}

#[tokio::test]
async fn close_flushes_everything_for_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(3);
    let last = {
        let s = Store::open(cfg(dir.path())).unwrap();
        let last = s.logs().append(&a, ne(&a)).await.unwrap();
        s.close().await.unwrap();
        last
    };
    let s = Store::open(cfg(dir.path())).unwrap();
    assert_eq!(s.logs().head(&a).await.unwrap(), (1, last.hash));
    assert_eq!(
        s.index().thread(&a.to_string()).unwrap().unwrap().head_seq,
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_behind_the_logs_after_a_crash_are_rebuilt_at_open() {
    // A crash between a log sync and its hook leaves the row behind the
    // log. Here: a run that never closes (the crash), then the logs move on
    // with no hook at all; the next open must still catch the row up.
    let dir = tempfile::tempdir().unwrap();
    let a = addr(30);
    {
        let s = Store::open(cfg(dir.path())).unwrap();
        s.logs().append(&a, ne(&a)).await.unwrap();
        s.end_turn(&a).await.unwrap();
        s.close().await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(Store::open(cfg(dir.path())).unwrap()); // crashed: no close
    tokio::time::sleep(Duration::from_millis(300)).await;
    let c = cfg(dir.path());
    let last = {
        let logs = LogStore::open(&c.logs_dir(), LogOptions::from(&c)).unwrap();
        logs.append(&a, ne(&a)).await.unwrap();
        let last = logs.append(&a, ne(&a)).await.unwrap();
        logs.flush_all().await.unwrap();
        last
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = Store::open(cfg(dir.path())).unwrap();
    assert_eq!(s.logs().durable_head(&a).await.unwrap(), (3, last.hash));
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (3, last.hash));
    assert!(!s.index().clean_shutdown(), "open clears the marker");
    s.close().await.unwrap();
    assert!(s.index().clean_shutdown(), "a clean close sets it");
}

#[tokio::test]
async fn a_rebuild_keeps_the_time_of_rows_that_did_not_move() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(31);
    let b = addr(32);
    {
        let s = Store::open(cfg(dir.path())).unwrap();
        s.logs().append(&a, ne(&a)).await.unwrap();
        s.end_turn(&a).await.unwrap();
        s.logs().append(&b, ne(&b)).await.unwrap();
        s.end_turn(&b).await.unwrap();
        let before = s.index().thread(&a.to_string()).unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        s.logs().append(&b, ne(&b)).await.unwrap();
        assert_eq!(s.rebuild_index().await.unwrap(), 2);
        assert_eq!(s.index().thread(&a.to_string()).unwrap().unwrap(), before);
        assert_eq!(
            s.index().thread(&b.to_string()).unwrap().unwrap().head_seq,
            2
        );
        s.close().await.unwrap();
    }
    // A rebuild from nothing dates each row by its log file, not by now.
    std::fs::remove_file(cfg(dir.path()).index_path()).unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let s = Store::open(cfg(dir.path())).unwrap();
    let mtime = std::fs::metadata(s.logs().path_for(&a))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.updated_ms), (1, mtime));
}

#[tokio::test]
async fn a_flush_point_on_an_evicted_thread_does_not_load_it() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(cfg(dir.path())).unwrap();
    let a = addr(33);
    let at = s.logs().append(&a, ne(&a)).await.unwrap();
    s.end_turn(&a).await.unwrap();
    assert!(s.logs().evict(&a));
    assert!(!s.logs().is_loaded(&a));
    s.before_tool(&a).await.unwrap();
    s.end_turn(&a).await.unwrap();
    assert!(!s.logs().is_loaded(&a));
    assert_eq!(s.logs().loaded_threads(), 0);
    let row = s.index().thread(&a.to_string()).unwrap().unwrap();
    assert_eq!((row.head_seq, row.head_hash), (1, at.hash));
}
