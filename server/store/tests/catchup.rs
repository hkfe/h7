// server/store/tests/catchup.rs
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_store::catchup::*;
use h7_store::frame::{ChainStart, IDX_HEADER_LEN, verify_stored};
use h7_store::kernel::{Address, Hash, genesis_hash};
use h7_store::log::*;

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn opts(every: u64) -> LogOptions {
    LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4 << 20,
        checkpoint_every: every,
    }
}

fn ne(i: usize) -> NewEntry {
    NewEntry::new(
        "h7://you/laptop/user/1".parse().unwrap(),
        "user",
        format!("m{i}").into_bytes(),
    )
}

fn seqs(c: &CatchUp) -> Vec<u64> {
    match c {
        CatchUp::Entries { entries, .. } => entries.iter().map(|e| e.entry.seq).collect(),
        other => panic!("expected entries, got {other:?}"),
    }
}

/// Appends 5; flushes after `flush_after` of them (0 = never).
async fn five(s: &LogStore, a: &Address, flush_after: usize) -> Vec<Appended> {
    let mut out = Vec::new();
    for i in 1..=5 {
        out.push(s.append(a, ne(i)).await.unwrap());
        if i == flush_after {
            s.flush(a).await.unwrap();
        }
    }
    out
}

#[tokio::test]
async fn returns_only_missing_entries_from_tail_file_and_both() {
    for flush_after in [0, 5, 3] {
        let dir = tempfile::tempdir().unwrap();
        let s = LogStore::open(dir.path(), opts(2)).unwrap();
        let a = addr(1);
        let g = genesis_hash(&a);
        let ap = five(&s, &a, flush_after).await;
        assert_eq!(
            seqs(&s.catch_up(&a, 0, g, 100).await.unwrap()),
            [1, 2, 3, 4, 5],
            "flush_after {flush_after}"
        );
        assert_eq!(
            seqs(&s.catch_up(&a, 2, ap[1].hash, 100).await.unwrap()),
            [3, 4, 5]
        );
        assert_eq!(
            seqs(&s.catch_up(&a, 3, ap[2].hash, 100).await.unwrap()),
            [4, 5]
        );
        assert_eq!(
            seqs(&s.catch_up(&a, 5, ap[4].hash, 100).await.unwrap()),
            Vec::<u64>::new()
        );
        if let CatchUp::Entries { entries, .. } = s.catch_up(&a, 2, ap[1].hash, 100).await.unwrap()
        {
            verify_stored(
                ChainStart {
                    seq: 2,
                    hash: ap[1].hash,
                },
                &entries,
            )
            .unwrap();
            assert_eq!(entries[0].hash, ap[2].hash);
        }
    }
}

#[tokio::test]
async fn wrong_hash_is_a_fork_and_too_far_is_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(2)).unwrap();
    let a = addr(2);
    let ap = five(&s, &a, 3).await;
    let bad = Hash([7; 32]);
    assert_eq!(
        s.catch_up(&a, 2, bad, 100).await.unwrap(),
        CatchUp::Fork {
            seq: 2,
            ours: ap[1].hash
        }
    );
    assert_eq!(
        s.catch_up(&a, 4, bad, 100).await.unwrap(),
        CatchUp::Fork {
            seq: 4,
            ours: ap[3].hash
        }
    );
    assert_eq!(
        s.catch_up(&a, 0, bad, 100).await.unwrap(),
        CatchUp::Fork {
            seq: 0,
            ours: genesis_hash(&a)
        }
    );
    assert_eq!(
        s.catch_up(&a, 6, ap[4].hash, 100).await.unwrap(),
        CatchUp::Ahead { head: 5 }
    );
}

#[tokio::test]
async fn unknown_thread() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(2)).unwrap();
    let (a, g) = (addr(9), genesis_hash(&addr(9)));
    assert_eq!(
        s.catch_up(&a, 0, g, 10).await.unwrap(),
        CatchUp::Entries {
            entries: vec![],
            more: false
        }
    );
    assert_eq!(
        s.catch_up(&a, 3, g, 10).await.unwrap(),
        CatchUp::Ahead { head: 0 }
    );
    assert_eq!(
        s.catch_up(&a, 0, Hash([1; 32]), 10).await.unwrap(),
        CatchUp::Fork { seq: 0, ours: g }
    );
}

#[tokio::test]
async fn pages_with_max_and_more() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts(2)).unwrap();
    let a = addr(3);
    five(&s, &a, 5).await;
    let g = genesis_hash(&a);
    let CatchUp::Entries { entries, more } = s.catch_up(&a, 0, g, 2).await.unwrap() else {
        panic!()
    };
    assert_eq!((entries.len(), more), (2, true));
    let last = entries.last().unwrap();
    let CatchUp::Entries { entries, more } =
        s.catch_up(&a, last.entry.seq, last.hash, 10).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (
            entries.iter().map(|e| e.entry.seq).collect::<Vec<_>>(),
            more
        ),
        (vec![3, 4, 5], false)
    );
    assert_eq!(
        s.catch_up(&a, 0, g, 0).await.unwrap(),
        CatchUp::Entries {
            entries: vec![],
            more: true
        }
    );
    assert_eq!(
        s.catch_up(&a, 0, Hash([2; 32]), 0).await.unwrap(),
        CatchUp::Fork { seq: 0, ours: g }
    );
}

#[tokio::test]
async fn tampering_is_an_error_not_a_fork_and_a_stale_sidecar_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(4);
    let (path, ap) = {
        let s = LogStore::open(dir.path(), opts(2)).unwrap();
        let ap = five(&s, &a, 5).await;
        (s.path_for(&a), ap)
    };
    // A sidecar record pointing into the middle of a frame: catch-up still works.
    let idx = path.with_extension("idx");
    let mut cps = std::fs::read(&idx).unwrap();
    cps[IDX_HEADER_LEN + 8] = cps[IDX_HEADER_LEN + 8].wrapping_sub(3); // end offset of the #2 record
    std::fs::write(&idx, &cps).unwrap();
    {
        let s = LogStore::open(dir.path(), opts(2)).unwrap();
        assert_eq!(
            seqs(&s.catch_up(&a, 2, ap[1].hash, 100).await.unwrap()),
            [3, 4, 5]
        );
    }
    // A flipped payload byte in #1: reading from the start errors.
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes.windows(2).position(|w| w == b"m1").unwrap();
    bytes[at + 1] ^= 0x01;
    std::fs::write(&path, bytes).unwrap();
    let _ = std::fs::remove_file(&idx);
    let s = LogStore::open(dir.path(), opts(2)).unwrap();
    assert!(s.catch_up(&a, 0, genesis_hash(&a), 100).await.is_err());
}
