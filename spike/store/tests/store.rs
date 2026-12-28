//! FileStore behaviour: append without I/O, sync window, flush, reopen,
//! hash chain verification, catch-up with `since`, concurrent writers.

use std::time::{Duration, Instant};

use spike_core::{Address, Hash, LogStore, entry_hash, pb};
use spike_store::{FileStore, StoreError};
use tempfile::TempDir;

const ZERO: Hash = [0; 32];

fn addr(i: usize) -> Address {
    format!("h7://o/n/thread/{i}").parse().unwrap()
}

fn seqs(entries: &[pb::LogEntry]) -> Vec<u64> {
    entries.iter().map(|e| e.seq).collect()
}

fn store_err(err: &anyhow::Error) -> &StoreError {
    err.downcast_ref::<StoreError>()
        .unwrap_or_else(|| panic!("not a StoreError: {err:#}"))
}

/// Frame: [u32 LE len][u32 len check][len bytes entry][32 bytes blake3].
const HEADER: usize = 8;

/// Byte offset of each frame in a log file.
fn frame_offsets(bytes: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + HEADER <= bytes.len() {
        out.push(off);
        let len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += HEADER + len + 32;
    }
    out
}

/// Asserts seqs run 1..=n and every `prev_hash` is the previous entry's hash.
fn assert_chain(entries: &[pb::LogEntry]) {
    let mut prev = ZERO;
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1);
        assert_eq!(e.prev_hash, prev.to_vec(), "chain broken at #{}", e.seq);
        prev = entry_hash(e);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn append_returns_seq_without_sync() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(1)).unwrap();
    let a = addr(1);
    for i in 1..=100u64 {
        let seq = s.append(&a, "msg", b"", vec![i as u8]).await.unwrap();
        assert_eq!(seq, i);
    }
    assert_eq!(s.syncs(), 0);
    assert!(!s.path_for(&a).exists(), "append must not touch the disk");
}

#[tokio::test(flavor = "multi_thread")]
async fn flush_makes_durable_across_reopen() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    let head = {
        let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
        for p in ["one", "two", "three"] {
            s.append(&a, "msg", b"cause", p.as_bytes().to_vec())
                .await
                .unwrap();
        }
        s.flush(&a).await.unwrap();
        assert!(s.syncs() >= 1);
        s.head(&a).await.unwrap()
    };
    assert_eq!(head.0, 3);

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), head);
    let all = s.since(&a, 0, ZERO).await.unwrap();
    assert_eq!(seqs(&all), [1, 2, 3]);
    let payloads: Vec<&[u8]> = all.iter().map(|e| e.payload.as_slice()).collect();
    assert_eq!(payloads, [&b"one"[..], b"two", b"three"]);
    assert!(all.iter().all(|e| e.kind == "msg" && e.cause == b"cause"));
    assert_chain(&all);
    assert_eq!(entry_hash(&all[2]), head.1);
}

#[tokio::test(flavor = "multi_thread")]
async fn hash_chain_detects_tamper() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    let path = {
        let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
        for i in 0..5u8 {
            s.append(&a, "msg", b"", vec![b'a' + i; 8]).await.unwrap();
        }
        s.flush(&a).await.unwrap();
        s.path_for(&a)
    };

    // The payload is the last field encoded, so the last body byte of
    // entry #2 is payload.
    let mut bytes = std::fs::read(&path).unwrap();
    let offs = frame_offsets(&bytes);
    let idx = offs[2] - 32 - 1;
    assert_eq!(bytes[idx], b'b');
    bytes[idx] ^= 0xff;
    std::fs::write(&path, &bytes).unwrap();

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let err = s.since(&a, 0, ZERO).await.unwrap_err();
    assert!(
        matches!(store_err(&err), StoreError::HashMismatch { seq: 2 }),
        "{err:#}"
    );
}

/// A flipped length byte mid-file must read as corrupt, not as a torn tail
/// (which would drop #2..#5 and let the next write destroy them).
#[tokio::test(flavor = "multi_thread")]
async fn len_flip_mid_file_errors() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    let path = {
        let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
        for i in 0..5u8 {
            s.append(&a, "msg", b"", vec![b'a' + i; 8]).await.unwrap();
        }
        s.flush(&a).await.unwrap();
        s.path_for(&a)
    };
    let mut bytes = std::fs::read(&path).unwrap();
    let offs = frame_offsets(&bytes);
    assert_eq!(offs.len(), 5);
    bytes[offs[1] + 2] ^= 0x01;
    std::fs::write(&path, &bytes).unwrap();
    let size = bytes.len() as u64;

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let err = s.since(&a, 0, ZERO).await.unwrap_err();
    assert!(
        matches!(store_err(&err), StoreError::Corrupt { offset, .. } if *offset == offs[1] as u64),
        "{err:#}"
    );
    assert!(s.head(&a).await.is_err());
    assert!(s.append(&a, "msg", b"", vec![1]).await.is_err());
    s.flush_all().await.unwrap();
    assert_eq!(s.torn_tails(), 0);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
}

async fn check_since_missing(s: &FileStore, a: &Address) {
    let all = s.since(a, 0, ZERO).await.unwrap();
    assert_eq!(seqs(&all), [1, 2, 3, 4, 5]);
    assert_chain(&all);
    let h2 = entry_hash(&all[1]);
    let rest = s.since(a, 2, h2).await.unwrap();
    assert_eq!(seqs(&rest), [3, 4, 5]);
    let head = s.head(a).await.unwrap();
    assert_eq!(head, (5, entry_hash(&all[4])));
    assert!(s.since(a, 5, head.1).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn since_returns_only_missing() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let a = addr(1);
    for i in 1..=5u8 {
        s.append(&a, "msg", b"", vec![i]).await.unwrap();
    }
    // Tail only (nothing on disk yet), then file only, then file + tail.
    check_since_missing(&s, &a).await;
    s.flush(&a).await.unwrap();
    check_since_missing(&s, &a).await;

    let b = addr(2);
    for i in 1..=3u8 {
        s.append(&b, "msg", b"", vec![i]).await.unwrap();
    }
    s.flush(&b).await.unwrap();
    for i in 4..=5u8 {
        s.append(&b, "msg", b"", vec![i]).await.unwrap();
    }
    check_since_missing(&s, &b).await;
    // From a seq that is only in the tail.
    let all = s.since(&b, 0, ZERO).await.unwrap();
    let rest = s.since(&b, 4, entry_hash(&all[3])).await.unwrap();
    assert_eq!(seqs(&rest), [5]);
    let err = s.since(&b, 4, entry_hash(&all[2])).await.unwrap_err();
    assert!(matches!(
        store_err(&err),
        StoreError::HashMismatch { seq: 4 }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn since_with_wrong_hash_errors() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let a = addr(1);
    for i in 1..=5u8 {
        s.append(&a, "msg", b"", vec![i]).await.unwrap();
    }
    let err = s.since(&a, 2, [9; 32]).await.unwrap_err();
    assert!(matches!(
        store_err(&err),
        StoreError::HashMismatch { seq: 2 }
    ));
    let err = s.since(&a, 9, ZERO).await.unwrap_err();
    assert!(matches!(
        store_err(&err),
        StoreError::SeqAhead { seq: 9, head: 5 }
    ));
    let err = s.since(&a, 0, [1; 32]).await.unwrap_err();
    assert!(matches!(
        store_err(&err),
        StoreError::HashMismatch { seq: 0 }
    ));

    // Same answers once the entries are on disk.
    s.flush(&a).await.unwrap();
    let err = s.since(&a, 2, [9; 32]).await.unwrap_err();
    assert!(matches!(
        store_err(&err),
        StoreError::HashMismatch { seq: 2 }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn fifty_writers_no_cross_talk() {
    let dir = TempDir::new().unwrap();
    // A short window so the background syncer runs during the writes.
    let s = FileStore::open(dir.path(), Duration::from_millis(10)).unwrap();
    let mut tasks = Vec::new();
    for t in 0..50usize {
        let s = s.clone();
        tasks.push(tokio::spawn(async move {
            let a = addr(t);
            for i in 1..=200u64 {
                let seq = s
                    .append(&a, "msg", b"", format!("{t}:{i}").into_bytes())
                    .await
                    .unwrap();
                assert_eq!(seq, i, "thread {t}");
                if i % 50 == 0 {
                    tokio::task::yield_now().await;
                }
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    s.flush_all().await.unwrap();
    assert!(s.syncs() >= 50);
    drop(s);

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    for t in 0..50usize {
        let all = s.since(&addr(t), 0, ZERO).await.unwrap();
        assert_eq!(all.len(), 200, "thread {t}");
        assert_chain(&all);
        for (i, e) in all.iter().enumerate() {
            assert_eq!(e.payload, format!("{t}:{}", i + 1).into_bytes());
        }
    }
    assert_eq!(s.scan_heads().unwrap(), 50);
}

#[tokio::test(flavor = "multi_thread")]
async fn head_of_unknown_is_zero_and_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let a = addr(7);
    assert_eq!(s.head(&a).await.unwrap(), (0, ZERO));
    assert!(s.since(&a, 0, ZERO).await.unwrap().is_empty());
    s.flush(&a).await.unwrap();
    assert!(!s.path_for(&a).exists());
    assert_eq!(s.syncs(), 0);
    assert_eq!(s.append(&a, "msg", b"", vec![]).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn torn_tail_is_ignored() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    let (path, head) = {
        let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
        s.append(&a, "msg", b"", b"x".to_vec()).await.unwrap();
        s.append(&a, "msg", b"", b"y".to_vec()).await.unwrap();
        s.flush(&a).await.unwrap();
        (s.path_for(&a), s.head(&a).await.unwrap())
    };
    // A crash between write and fsync: half a frame at the end.
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(&[40, 0, 0, 0, 1, 2, 3]);
    std::fs::write(&path, &bytes).unwrap();

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), head);
    assert_eq!(s.torn_tails(), 1);
    assert_eq!(s.append(&a, "msg", b"", b"z".to_vec()).await.unwrap(), 3);
    s.flush(&a).await.unwrap();
    drop(s);
    // The cut bytes are kept beside the log, never destroyed.
    let start = bytes.len() - 7;
    let mut kept = path.as_os_str().to_owned();
    kept.push(format!(".torn-{start}"));
    assert_eq!(std::fs::read(&kept).unwrap(), [40, 0, 0, 0, 1, 2, 3]);

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let all = s.since(&a, 0, ZERO).await.unwrap();
    assert_eq!(seqs(&all), [1, 2, 3]);
    assert_chain(&all);
    assert_eq!(s.torn_tails(), 0);
}

/// A crash that grew the file but never wrote it leaves zeros: torn, not corrupt.
#[tokio::test(flavor = "multi_thread")]
async fn zero_filled_tail_is_torn() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    let (path, head) = {
        let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
        s.append(&a, "msg", b"", b"x".to_vec()).await.unwrap();
        s.flush(&a).await.unwrap();
        (s.path_for(&a), s.head(&a).await.unwrap())
    };
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(&[0; 64]);
    std::fs::write(&path, &bytes).unwrap();

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), head);
    assert_eq!(s.torn_tails(), 1);
}

// Current-thread runtime: the syncer cannot run until the test yields, so
// `syncs() == 0` right after Busy proves append itself did no fsync.
#[tokio::test]
async fn append_is_busy_not_blocking_when_tail_is_full() {
    let dir = TempDir::new().unwrap();
    let window = Duration::from_secs(3600);
    let s = FileStore::open(dir.path(), window).unwrap();
    let a = addr(1);
    // 1 MiB entries: the 4th would pass the 4 MiB unsynced-tail cap.
    let mut busy = None;
    for i in 1..=5u64 {
        match s.append(&a, "blob", b"", vec![7; 1 << 20]).await {
            Ok(seq) => assert_eq!(seq, i),
            Err(e) => {
                busy = Some((i, e));
                break;
            }
        }
    }
    let (i, err) = busy.expect("append must push back past the cap");
    assert_eq!(i, 4);
    assert!(matches!(
        store_err(&err),
        StoreError::Busy { retry_after } if *retry_after == window
    ));
    assert_eq!(s.syncs(), 0, "append must not fsync");
    assert!(!s.path_for(&a).exists());

    // Busy woke the syncer early (the window is an hour): the tail drains
    // and appends are accepted again, with the seq that was refused.
    let until = Instant::now() + Duration::from_secs(10);
    while s.syncs() == 0 {
        assert!(Instant::now() < until, "syncer was not woken");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(s.append(&a, "blob", b"", vec![7; 16]).await.unwrap(), 4);

    // One entry bigger than the cap still fits in an empty tail.
    let b = addr(2);
    assert_eq!(
        s.append(&b, "blob", b"", vec![7; 5 << 20]).await.unwrap(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn background_syncer_makes_durable_without_flush() {
    let dir = TempDir::new().unwrap();
    let a = addr(1);
    {
        let s = FileStore::open(dir.path(), Duration::from_millis(50)).unwrap();
        for i in 1..=10u8 {
            s.append(&a, "msg", b"", vec![i]).await.unwrap();
        }
        assert_eq!(s.syncs(), 0);
        tokio::time::sleep(Duration::from_millis(400)).await;
        // One dirty pass for the thread: one file sync, plus one directory
        // sync on unix for the new file. Not one per window, not one per append.
        let first = s.syncs();
        assert!((1..=2).contains(&first), "syncs {first}");
        for i in 11..=20u8 {
            s.append(&a, "msg", b"", vec![i]).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(s.syncs(), first + 1);
    }

    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 20);
    let all = s.since(&a, 0, ZERO).await.unwrap();
    assert_chain(&all);
}

#[tokio::test(flavor = "multi_thread")]
async fn evict_drops_idle_threads_only() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let (a, b) = (addr(1), addr(2));
    for i in 1..=3u8 {
        s.append(&a, "msg", b"", vec![i]).await.unwrap();
    }
    s.append(&b, "msg", b"", vec![1]).await.unwrap();
    assert_eq!(s.loaded_threads(), 2);
    // a is unsynced: it must stay.
    assert!(!s.evict(&a));
    s.flush(&a).await.unwrap();
    let head = s.head(&a).await.unwrap();
    assert!(s.evict(&a));
    assert!(!s.evict(&a));
    assert_eq!(s.loaded_threads(), 1);
    // Reloads from the file and carries on the chain.
    assert_eq!(s.head(&a).await.unwrap(), head);
    assert_eq!(s.append(&a, "msg", b"", vec![4]).await.unwrap(), 4);
    s.flush(&a).await.unwrap();
    assert_chain(&s.since(&a, 0, ZERO).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn second_store_on_same_dir_is_refused() {
    let dir = TempDir::new().unwrap();
    let s = FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
    let err = FileStore::open(dir.path(), Duration::from_secs(3600))
        .err()
        .expect("second open must fail");
    assert!(format!("{err:#}").contains("in use"), "{err:#}");
    drop(s);
    FileStore::open(dir.path(), Duration::from_secs(3600)).unwrap();
}
