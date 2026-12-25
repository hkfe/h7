#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_store::index::*;
use h7_store::kernel::Hash;

fn row(address: &str, seq: u64) -> ThreadRow {
    ThreadRow {
        address: address.into(),
        head_seq: seq,
        head_hash: Hash([seq as u8; 32]),
        updated_ms: 1000 + seq,
    }
}

#[test]
fn heads_round_trip_and_never_move_backwards() {
    let dir = tempfile::tempdir().unwrap();
    let ix = Index::open(&dir.path().join("store").join("index.redb")).unwrap();
    assert!(ix.thread("h7://o/n/thread/1").unwrap().is_none());
    ix.set_heads(&[row("h7://o/n/thread/1", 5)]).unwrap();
    assert_eq!(
        ix.thread("h7://o/n/thread/1").unwrap(),
        Some(row("h7://o/n/thread/1", 5))
    );
    ix.set_heads(&[row("h7://o/n/thread/1", 3)]).unwrap();
    // The whole row stays, not just the seq: a stale row never overwrites
    // the hash or time either.
    assert_eq!(
        ix.thread("h7://o/n/thread/1").unwrap(),
        Some(row("h7://o/n/thread/1", 5))
    );
    ix.set_heads(&[row("h7://o/n/thread/1", 9)]).unwrap();
    assert_eq!(
        ix.thread("h7://o/n/thread/1").unwrap(),
        Some(row("h7://o/n/thread/1", 9))
    );
    ix.set_heads(&[]).unwrap();
    assert_eq!(
        ix.thread("h7://o/n/thread/1").unwrap(),
        Some(row("h7://o/n/thread/1", 9))
    );
    assert!(ix.was_created());
    drop(ix);
    assert!(
        !Index::open(&dir.path().join("store").join("index.redb"))
            .unwrap()
            .was_created()
    );
}

#[test]
fn an_existing_index_with_no_heads_asks_for_a_rebuild() {
    // A crash between `open` and the first `set_heads` leaves the file with
    // empty tables; the next start must still rebuild heads from the logs.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.redb");
    drop(Index::open(&path).unwrap());
    assert!(path.exists());
    let ix = Index::open(&path).unwrap();
    assert!(ix.was_created());
    ix.put_state("tree/root", b"x").unwrap();
    drop(ix);
    // State checkpoints alone are not heads.
    assert!(Index::open(&path).unwrap().was_created());
}

#[test]
fn threads_under_a_prefix_in_order_with_a_limit() {
    let dir = tempfile::tempdir().unwrap();
    let ix = Index::open(&dir.path().join("index.redb")).unwrap();
    ix.set_heads(&[
        row("h7://o/n/thread/1", 1),
        row("h7://o/n/thread/1/agent/1", 2),
        row("h7://o/n/thread/2", 3),
        row("h7://o/n/thread/10", 5),
        row("h7://o/n/thread/1-x", 6),
        row("h7://o/x/thread/1", 4),
    ])
    .unwrap();
    let under: Vec<String> = ix
        .threads_under("h7://o/n/thread/1", 10)
        .unwrap()
        .into_iter()
        .map(|r| r.address)
        .collect();
    assert_eq!(under, ["h7://o/n/thread/1", "h7://o/n/thread/1/agent/1"]);
    assert_eq!(ix.threads_under("h7://o/n/thread/1", 1).unwrap().len(), 1);
    assert!(ix.threads_under("h7://o/n/thread/1", 0).unwrap().is_empty());
    assert_eq!(ix.threads_under("h7://o/n/", 10).unwrap().len(), 5);
    assert_eq!(ix.threads_under("h7://o/n/", 2).unwrap().len(), 2);
    assert!(
        ix.threads_under("h7://o/n/thread/3", 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn snapshots_keep_the_newest_and_return_the_latest() {
    let dir = tempfile::tempdir().unwrap();
    let ix = Index::open(&dir.path().join("index.redb")).unwrap();
    let a = "h7://o/n/thread/1";
    assert!(ix.latest_snapshot(a).unwrap().is_none());
    assert!(ix.snapshot_seqs(a).unwrap().is_empty());
    for seq in [10, 20, 30] {
        ix.put_snapshot(
            a,
            &Snapshot {
                seq,
                hash: Hash([seq as u8; 32]),
                state: vec![seq as u8; 3],
            },
            2,
        )
        .unwrap();
    }
    ix.put_snapshot(
        "h7://o/n/thread/2",
        &Snapshot {
            seq: 99,
            hash: Hash::ZERO,
            state: vec![],
        },
        2,
    )
    .unwrap();
    let latest = ix.latest_snapshot(a).unwrap().unwrap();
    assert_eq!(
        latest,
        Snapshot {
            seq: 30,
            hash: Hash([30; 32]),
            state: vec![30; 3]
        }
    );
    assert_eq!(ix.snapshot_seqs(a).unwrap(), [20, 30]);
    // Putting 25 makes it second-newest and drops 20.
    ix.put_snapshot(
        a,
        &Snapshot {
            seq: 25,
            hash: Hash([25; 32]),
            state: vec![],
        },
        2,
    )
    .unwrap();
    assert_eq!(ix.snapshot_seqs(a).unwrap(), [25, 30]);
    assert_eq!(ix.latest_snapshot(a).unwrap().unwrap().seq, 30);
    assert_eq!(ix.snapshot_seqs("h7://o/n/thread/2").unwrap(), [99]);
    assert_eq!(
        ix.latest_snapshot("h7://o/n/thread/2").unwrap().unwrap(),
        Snapshot {
            seq: 99,
            hash: Hash::ZERO,
            state: vec![]
        }
    );
    // keep 0 is clamped to 1: the newest survives.
    ix.put_snapshot(
        a,
        &Snapshot {
            seq: 40,
            hash: Hash([40; 32]),
            state: vec![],
        },
        0,
    )
    .unwrap();
    assert_eq!(ix.snapshot_seqs(a).unwrap(), [40]);
}

#[test]
fn state_checkpoints_round_trip_and_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.redb");
    {
        let ix = Index::open(&path).unwrap();
        assert!(ix.state("tree/root").unwrap().is_none());
        ix.put_state("tree/root", b"tree bytes").unwrap();
        ix.put_state("tree/empty", b"").unwrap();
        ix.set_heads(&[row("h7://o/n/thread/7", 7)]).unwrap();
    }
    let ix = Index::open(&path).unwrap();
    assert_eq!(ix.state("tree/root").unwrap(), Some(b"tree bytes".to_vec()));
    assert_eq!(ix.state("tree/empty").unwrap(), Some(Vec::new()));
    assert_eq!(ix.thread("h7://o/n/thread/7").unwrap().unwrap().head_seq, 7);
}

#[test]
fn a_second_open_of_the_same_file_is_an_index_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.redb");
    let _ix = Index::open(&path).unwrap();
    let err = Index::open(&path).err().unwrap();
    assert_eq!(err.code(), "h7/store_index");
}
