#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_store::StoreError;
use h7_store::frame::{
    ChainStart, MAX_ENTRY, read_checkpoints, read_header, scan_file, verify_stored,
};
use h7_store::import::ImportEntry;
use h7_store::kernel::{Address, Bytes, MsgId, genesis_hash};
use h7_store::log::*;

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn opts() -> LogOptions {
    LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4096,
        checkpoint_every: 64,
    }
}

fn old(i: u64) -> ImportEntry {
    ImportEntry {
        time_ms: 1_700_000_000_000 + i,
        actor: "h7://you/laptop/user/1".parse().unwrap(),
        kind: "user".into(),
        cause: None,
        taint: 0,
        payload: Bytes::from(format!("old message {i}")),
    }
}

fn no_temp_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .unwrap()
        .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp"))
}

#[tokio::test]
async fn imports_atomically_keeps_times_and_is_durable() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let last = {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        // Far more than max_tail_bytes: the import does not go through the tail.
        let last = s
            .import_thread(&a, (1..=1000).map(old).collect())
            .await
            .unwrap();
        assert_eq!(last.seq, 1000);
        assert_eq!(s.durable_head(&a).await.unwrap(), (1000, last.hash));
        last
    };
    assert!(no_temp_files(dir.path()));
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), (1000, last.hash));
    let path = s.path_for(&a);
    let header = read_header(&path).unwrap().unwrap();
    assert_eq!(header.address, a.to_string());
    let entries = scan_file(
        &path,
        header.len,
        None,
        ChainStart::genesis(&a),
        Some(0),
        usize::MAX,
    )
    .unwrap()
    .entries;
    assert_eq!(entries.len(), 1000);
    assert_eq!(entries[0].entry.prev_hash, genesis_hash(&a));
    assert_eq!(entries[41].entry.time_ms, 1_700_000_000_042);
    assert_eq!(entries[41].entry.payload.as_ref(), b"old message 42");
    assert_eq!(
        verify_stored(ChainStart::genesis(&a), &entries)
            .unwrap()
            .hash,
        last.hash
    );
    assert_eq!(
        read_checkpoints(&path.with_extension("idx")).unwrap().len(),
        15,
        "every 64th entry"
    );
}

#[tokio::test]
async fn refuses_a_thread_that_has_entries() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(2);
    s.append(&a, NewEntry::new(a.clone(), "user", Bytes::new()))
        .await
        .unwrap();
    assert!(matches!(
        s.import_thread(&a, vec![old(1)]).await,
        Err(StoreError::NotEmpty { .. })
    ));
    let b = addr(3);
    s.import_thread(&b, vec![old(1)]).await.unwrap();
    assert!(matches!(
        s.import_thread(&b, vec![old(2)]).await,
        Err(StoreError::NotEmpty { .. })
    ));
}

#[tokio::test]
async fn a_failed_import_leaves_nothing_and_runs_again() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(4);
    let mut entries: Vec<ImportEntry> = (1..=10).map(old).collect();
    entries[5].payload = Bytes::from(vec![1u8; MAX_ENTRY + 1]);
    assert!(matches!(
        s.import_thread(&a, entries).await,
        Err(StoreError::TooLarge { .. })
    ));
    assert!(!s.path_for(&a).exists());
    assert_eq!(s.head(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert_eq!(
        s.import_thread(&a, (1..=10).map(old).collect())
            .await
            .unwrap()
            .seq,
        10
    );
    assert!(no_temp_files(dir.path()));
}

#[tokio::test]
async fn empty_import_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(5);
    assert_eq!(
        s.import_thread(&a, vec![]).await.unwrap(),
        Appended {
            seq: 0,
            hash: genesis_hash(&a)
        }
    );
    assert!(!s.path_for(&a).exists());
}

#[tokio::test]
async fn append_after_import_continues_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(6);
    let imported = s
        .import_thread(&a, (1..=3).map(old).collect())
        .await
        .unwrap();
    assert_eq!(imported.seq, 3);
    let next = s
        .append(&a, NewEntry::new(a.clone(), "user", Bytes::from("new")))
        .await
        .unwrap();
    assert_eq!(next.seq, 4);
    s.flush(&a).await.unwrap();
    assert_eq!(s.verify(&a).await.unwrap(), (4, next.hash));
}

#[tokio::test]
async fn import_reports_the_head_to_the_sync_hook() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let seen: Arc<Mutex<Vec<SyncedHead>>> = Arc::default();
    let sink = seen.clone();
    s.set_sync_hook(Arc::new(move |heads: &[SyncedHead]| {
        sink.lock().unwrap().extend_from_slice(heads);
    }));
    let a = addr(7);
    let last = s
        .import_thread(&a, (1..=5).map(old).collect())
        .await
        .unwrap();
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[SyncedHead {
            address: a.clone(),
            seq: 5,
            hash: last.hash
        }]
    );
}

#[tokio::test]
async fn keeps_actor_cause_kind_and_taint() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(8);
    let mut e = old(1);
    e.actor = "h7://you/laptop/agent/9".parse().unwrap();
    e.kind = "tool_result".into();
    e.cause = Some(MsgId::from_bytes([7; 16]));
    e.taint = 1;
    s.import_thread(&a, vec![e.clone()]).await.unwrap();
    let path = s.path_for(&a);
    let header = read_header(&path).unwrap().unwrap();
    let got = scan_file(
        &path,
        header.len,
        None,
        ChainStart::genesis(&a),
        Some(0),
        usize::MAX,
    )
    .unwrap()
    .entries;
    assert_eq!(got.len(), 1);
    let entry = &got[0].entry;
    assert_eq!(entry.seq, 1);
    assert_eq!(entry.actor, e.actor);
    assert_eq!(entry.kind, e.kind);
    assert_eq!(entry.cause, e.cause);
    assert_eq!(entry.taint, 1);
    assert_eq!(entry.time_ms, e.time_ms);
    assert_eq!(entry.payload, e.payload);
}

/// An append that races the import's blocking write wins: the import removes
/// its file and returns `NotEmpty`, and the append's log is the one kept.
/// Either way the chain verifies after a flush and a reopen.
#[tokio::test]
async fn an_append_racing_the_import_keeps_one_valid_chain() {
    const N: u64 = 20_000;
    let dir = tempfile::tempdir().unwrap();
    let mut appended = Vec::new();
    {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        for (i, yields) in [0usize, 1, 2, 8, 64, 512].into_iter().enumerate() {
            let a = addr(100 + i);
            // Load the thread first, so the import's early check passes and the
            // append lands while the write runs on its blocking thread.
            assert_eq!(s.head(&a).await.unwrap().0, 0);
            let (imported, append) = tokio::join!(
                s.import_thread(&a, (1..=N).map(old).collect()),
                async {
                    for _ in 0..yields {
                        tokio::task::yield_now().await;
                    }
                    s.append(&a, NewEntry::new(a.clone(), "user", Bytes::from("live")))
                        .await
                        .unwrap()
                }
            );
            match imported {
                Ok(last) => {
                    assert_eq!(last.seq, N);
                    assert_eq!(append.seq, N + 1, "the append continues the import");
                }
                Err(StoreError::NotEmpty { .. }) => {
                    assert_eq!(append.seq, 1, "the append won the race");
                }
                Err(e) => panic!("unexpected error: {e}"),
            }
            if yields == 0 {
                assert_eq!(append.seq, 1, "with no yield the append always wins");
            }
            s.flush(&a).await.unwrap();
            assert_eq!(s.verify(&a).await.unwrap(), (append.seq, append.hash));
            appended.push((a, append));
        }
    }
    assert!(no_temp_files(dir.path()));
    let s = LogStore::open(dir.path(), opts()).unwrap();
    for (a, append) in appended {
        assert_eq!(s.head(&a).await.unwrap(), (append.seq, append.hash));
        assert_eq!(s.verify(&a).await.unwrap(), (append.seq, append.hash));
    }
}
