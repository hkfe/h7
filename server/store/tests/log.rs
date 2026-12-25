// server/store/tests/log.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_store::StoreError;
use h7_store::frame::{
    CHECKPOINT_LEN, ChainStart, IDX_HEADER_LEN, StoredEntry, read_header, scan_file, verify_chain,
};
use h7_store::kernel::{Address, LogEntry, MsgId, genesis_hash};
use h7_store::log::*;

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn opts(window_ms: u64) -> LogOptions {
    LogOptions {
        sync_window: Duration::from_millis(window_ms),
        max_tail_bytes: 4 << 20,
        checkpoint_every: 256,
    }
}

/// The writer of test entries (an actor address, not the thread's).
fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn ne(payload: &str) -> NewEntry {
    NewEntry::new(actor(), "user", payload.as_bytes().to_vec())
}

fn stored(path: &Path) -> Vec<StoredEntry> {
    let header = read_header(path).unwrap().unwrap();
    let start = ChainStart::genesis(&header.address.parse().unwrap());
    scan_file(path, header.len, None, start, Some(0), usize::MAX)
        .unwrap()
        .entries
}

fn file_entries(path: &Path) -> Vec<LogEntry> {
    stored(path).into_iter().map(|s| s.entry).collect()
}

#[tokio::test]
async fn append_returns_seq_and_hash_without_any_sync() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(1000)).unwrap();
    let a = addr(1);
    let mut last = None;
    for i in 1..=100u64 {
        let got = s.append(&a, ne(&format!("m{i}"))).await.unwrap();
        assert_eq!(got.seq, i);
        last = Some(got);
    }
    assert_eq!(s.syncs(), 0);
    assert_eq!(s.head(&a).await.unwrap(), (100, last.unwrap().hash));
    assert_eq!(s.durable_head(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert!(!s.path_for(&a).exists());
}

#[tokio::test]
async fn flush_makes_durable_across_reopen_and_keeps_actor_and_taint() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let head = {
        let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
        s.append(&a, ne("one")).await.unwrap();
        let agent: Address = "h7://you/laptop/thread/1/agent/2".parse().unwrap();
        let e = NewEntry::new(agent, "tool_call", &b"two"[..])
            .caused_by(MsgId::from_bytes([9; 16]))
            .with_taint(1);
        let two = s.append(&a, e).await.unwrap();
        s.flush(&a).await.unwrap();
        assert!(s.syncs() >= 1);
        assert_eq!(s.durable_head(&a).await.unwrap(), (2, two.hash));
        two
    };
    let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), (2, head.hash));
    assert_eq!(
        read_header(&s.path_for(&a)).unwrap().unwrap().address,
        a.to_string()
    );
    let entries = file_entries(&s.path_for(&a));
    assert_eq!(
        entries[1].actor.to_string(),
        "h7://you/laptop/thread/1/agent/2"
    );
    assert_eq!(entries[1].cause, Some(MsgId::from_bytes([9; 16])));
    assert_eq!(
        (
            entries[1].taint,
            entries[1].kind.as_str(),
            entries[1].payload.as_ref()
        ),
        (1, "tool_call", &b"two"[..])
    );
    assert_eq!(entries[0].cause, None);
    assert!(entries[1].time_ms > 0);
    assert_eq!(entries[0].prev_hash, genesis_hash(&a));
    verify_chain(ChainStart::genesis(&a), &entries).unwrap();
}

#[tokio::test]
async fn background_syncer_makes_durable_without_flush() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(3);
    {
        let s = LogStore::open(dir.path(), opts(10)).unwrap();
        for i in 0..5 {
            s.append(&a, ne(&i.to_string())).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(s.syncs() >= 1);
    }
    let s = LogStore::open(dir.path(), opts(10)).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 5);
}

#[tokio::test]
async fn sync_hook_gets_the_durable_heads() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
    let seen: Arc<Mutex<Vec<SyncedHead>>> = Arc::default();
    let sink = seen.clone();
    s.set_sync_hook(Arc::new(move |heads: &[SyncedHead]| {
        sink.lock().unwrap().extend_from_slice(heads)
    }));
    let a = addr(4);
    s.append(&a, ne("x")).await.unwrap();
    let last = s.append(&a, ne("y")).await.unwrap();
    s.flush(&a).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [SyncedHead {
            address: a,
            seq: 2,
            hash: last.hash
        }]
    );
}

#[tokio::test]
async fn torn_tail_is_ignored_then_cut_on_the_next_write() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(5);
    let path = {
        let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
        for i in 0..3 {
            s.append(&a, ne(&i.to_string())).await.unwrap();
        }
        s.flush(&a).await.unwrap();
        s.path_for(&a)
    };
    let len = std::fs::metadata(&path).unwrap().len();
    {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[1, 2, 3, 4, 5])
            .unwrap();
    }
    let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 3);
    assert_eq!(s.torn_tails(), 1);
    s.append(&a, ne("3")).await.unwrap();
    s.flush(&a).await.unwrap();
    assert_eq!(file_entries(&path).len(), 4);
    assert!(
        path.with_file_name(format!(
            "{}.torn-{len}",
            path.file_name().unwrap().to_string_lossy()
        ))
        .exists()
    );
}

#[tokio::test]
async fn append_is_busy_not_blocking_when_the_tail_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let o = LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 1024,
        checkpoint_every: 256,
    };
    let s = LogStore::open(dir.path(), o).unwrap();
    let a = addr(6);
    s.append(&a, NewEntry::new(actor(), "user", vec![7u8; 2000]))
        .await
        .unwrap();
    let err = s.append(&a, ne("more")).await.unwrap_err();
    assert!(
        matches!(err, StoreError::Busy { retry_after } if retry_after == Duration::from_secs(3600))
    );
    s.flush(&a).await.unwrap();
    assert_eq!(s.append(&a, ne("more")).await.unwrap().seq, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_writers_no_cross_talk() {
    let dir = tempfile::tempdir().unwrap();
    {
        let s = LogStore::open(dir.path(), opts(10)).unwrap();
        let mut tasks = Vec::new();
        for t in 0..50 {
            let s = s.clone();
            tasks.push(tokio::spawn(async move {
                for i in 1..=200u64 {
                    assert_eq!(
                        s.append(&addr(t), ne(&format!("{t}:{i}")))
                            .await
                            .unwrap()
                            .seq,
                        i
                    );
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        s.flush_all().await.unwrap();
    }
    let s = LogStore::open(dir.path(), opts(10)).unwrap();
    for t in 0..50 {
        assert_eq!(s.head(&addr(t)).await.unwrap().0, 200);
        let entries = file_entries(&s.path_for(&addr(t)));
        assert_eq!(entries.len(), 200);
        assert_eq!(entries[199].payload.as_ref(), format!("{t}:200").as_bytes());
        verify_chain(ChainStart::genesis(&addr(t)), &entries).unwrap();
    }
}

#[tokio::test]
async fn checkpoints_are_written_and_a_bad_sidecar_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(7);
    let o = LogOptions {
        checkpoint_every: 4,
        ..opts(3_600_000)
    };
    let (path, head) = {
        let s = LogStore::open(dir.path(), o).unwrap();
        let mut last = None;
        for i in 0..10 {
            last = Some(s.append(&a, ne(&i.to_string())).await.unwrap());
        }
        s.flush(&a).await.unwrap();
        (s.path_for(&a), last.unwrap())
    };
    let idx = path.with_extension("idx");
    assert_eq!(
        std::fs::metadata(&idx).unwrap().len(),
        (IDX_HEADER_LEN + 2 * CHECKPOINT_LEN) as u64
    ); // #4 and #8
    // Reload from the #8 checkpoint (#9 and #10 follow and confirm it).
    {
        let s = LogStore::open(dir.path(), o).unwrap();
        assert_eq!(s.head(&a).await.unwrap(), (10, head.hash));
        assert_eq!(s.checkpoint_loads(), 1);
    }
    // A sidecar whose hash does not match the log: dropped, full scan used.
    let mut bytes = std::fs::read(&idx).unwrap();
    bytes[IDX_HEADER_LEN + CHECKPOINT_LEN + 16] ^= 0xff; // hash of the #8 record
    std::fs::write(&idx, bytes).unwrap();
    let s = LogStore::open(dir.path(), o).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), (10, head.hash));
    assert_eq!(s.checkpoint_loads(), 0);
    assert!(!idx.exists());
}

#[tokio::test]
async fn a_checkpoint_at_the_end_of_the_file_is_never_trusted_alone() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(11);
    let o = LogOptions {
        checkpoint_every: 4,
        ..opts(3_600_000)
    };
    let (path, head) = {
        let s = LogStore::open(dir.path(), o).unwrap();
        let mut last = None;
        for i in 0..8 {
            last = Some(s.append(&a, ne(&i.to_string())).await.unwrap());
        }
        s.flush(&a).await.unwrap();
        (s.path_for(&a), last.unwrap())
    };
    // Damage the newest record, #8, which ends exactly at the end of the file.
    let idx = path.with_extension("idx");
    let mut bytes = std::fs::read(&idx).unwrap();
    bytes[IDX_HEADER_LEN + CHECKPOINT_LEN + 16] ^= 0xff;
    std::fs::write(&idx, bytes).unwrap();
    let s = LogStore::open(dir.path(), o).unwrap();
    assert_eq!(
        s.head(&a).await.unwrap(),
        (8, head.hash),
        "loaded from #4, which #5 confirms"
    );
    assert_eq!(s.checkpoint_loads(), 1);
    let next = s.append(&a, ne("8")).await.unwrap();
    s.flush(&a).await.unwrap();
    assert_eq!(s.verify(&a).await.unwrap(), (9, next.hash));
}

#[tokio::test]
async fn verify_catches_tampering_that_a_checkpoint_load_skips() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(8);
    let o = LogOptions {
        checkpoint_every: 2,
        ..opts(3_600_000)
    };
    let path = {
        let s = LogStore::open(dir.path(), o).unwrap();
        s.append(&a, ne("PAYLOAD-FIRST")).await.unwrap();
        for i in 0..5 {
            s.append(&a, ne(&i.to_string())).await.unwrap();
        }
        s.flush(&a).await.unwrap();
        s.path_for(&a)
    };
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes
        .windows(13)
        .position(|w| w == b"PAYLOAD-FIRST")
        .unwrap();
    bytes[at] ^= 0x01;
    std::fs::write(&path, bytes).unwrap();
    let s = LogStore::open(dir.path(), o).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 6);
    assert!(s.verify(&a).await.is_err());
}

#[tokio::test]
async fn unknown_thread_has_zero_head_and_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(10)).unwrap();
    let g = genesis_hash(&addr(99));
    assert_eq!(s.head(&addr(99)).await.unwrap(), (0, g));
    assert_eq!(s.durable_head(&addr(99)).await.unwrap(), (0, g));
    assert_eq!(s.verify(&addr(99)).await.unwrap(), (0, g));
    s.flush(&addr(99)).await.unwrap();
    assert_eq!(s.loaded_threads(), 0);
    assert!(!s.path_for(&addr(99)).exists());
}

#[tokio::test]
async fn evict_drops_idle_threads_only() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
    let a = addr(10);
    let e = s.append(&a, ne("x")).await.unwrap();
    assert!(!s.evict(&a), "pending tail");
    s.flush(&a).await.unwrap();
    assert!(s.evict(&a));
    assert_eq!(s.loaded_threads(), 0);
    assert_eq!(s.head(&a).await.unwrap(), (1, e.hash));
    assert_eq!(stored(&s.path_for(&a))[0].hash, e.hash);
}

#[tokio::test]
async fn durable_heads_are_read_back_from_the_log_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut want = Vec::new();
    {
        let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
        for t in 20..23 {
            s.append(&addr(t), ne("a")).await.unwrap();
            let last = s.append(&addr(t), ne("b")).await.unwrap();
            want.push(SyncedHead {
                address: addr(t),
                seq: 2,
                hash: last.hash,
            });
        }
        s.flush_all().await.unwrap();
    }
    let s = LogStore::open(dir.path(), opts(3_600_000)).unwrap();
    let unsynced = s.append(&addr(23), ne("c")).await.unwrap();
    want.push(SyncedHead {
        address: addr(23),
        seq: 1,
        hash: unsynced.hash,
    });
    let mut got = s.durable_heads().await.unwrap();
    got.sort_by_key(|h| h.address.to_string());
    assert_eq!(got, want, "unsynced tails are flushed first");
    let mut on_disk = s.disk_heads().unwrap();
    on_disk.sort_by_key(|h| h.address.to_string());
    assert_eq!(on_disk, want);
}

#[tokio::test]
async fn open_removes_only_stale_temp_files_of_logs() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["ab.log.12-0.tmp", "notes.txt.12-0.tmp"] {
        std::fs::write(dir.path().join(name), "x").unwrap();
    }
    let _s = LogStore::open(dir.path(), opts(10)).unwrap();
    assert!(!dir.path().join("ab.log.12-0.tmp").exists());
    assert!(dir.path().join("notes.txt.12-0.tmp").exists());
}

#[tokio::test]
async fn second_store_on_the_same_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let _s = LogStore::open(dir.path(), opts(10)).unwrap();
    assert!(matches!(
        LogStore::open(dir.path(), opts(10)),
        Err(StoreError::Locked { .. })
    ));
}
