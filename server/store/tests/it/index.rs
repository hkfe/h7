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

/// Every read and write the store makes on an index, on a possibly damaged
/// file: each one is `Ok` or an `Index` error. Stops at the first error.
fn use_index(ix: &Index) -> Result<(), h7_store::StoreError> {
    let _ = ix.clean_shutdown();
    for i in 0..4 {
        let a = format!("h7://o/n/thread/{i}");
        ix.thread(&a)?;
        ix.latest_snapshot(&a)?;
        ix.snapshot_seqs(&a)?;
    }
    ix.threads_under("h7://o/n/", 100)?;
    ix.state("tree/root")?;
    ix.set_clean_shutdown(false)?;
    ix.set_heads(&[row("h7://o/n/thread/0", 1_000)])?;
    ix.refill_heads(&[row("h7://o/n/thread/1", 1_000)])?;
    let snap = Snapshot {
        seq: 1_000,
        hash: Hash([7; 32]),
        state: vec![1; 100],
    };
    ix.put_snapshot("h7://o/n/thread/0", &snap, 2)?;
    ix.put_state("tree/root", b"again")?;
    ix.set_clean_shutdown(true)
}

/// What one damaged copy did.
enum Outcome {
    Opened,
    /// An `Index` error; `later` is what a read after it returned.
    Reported {
        err: h7_store::StoreError,
        later: Result<(), h7_store::StoreError>,
    },
}

/// The index is derived from the logs. A damaged `index.redb` (cut short,
/// or a range overwritten) opens, or every call on it is `Ok` or
/// `h7/store_index`, whose next step is to delete it. It never panics, also
/// when redb panics inside: after a redb panic every later call is refused
/// with `h7/store_index`. Deleting the file gives a fresh index that asks
/// for a rebuild.
#[test]
fn a_damaged_index_opens_or_is_reported_and_deleting_it_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let good_path = dir.path().join("good.redb");
    {
        let ix = Index::open(&good_path).unwrap();
        let rows: Vec<ThreadRow> = (0..200)
            .map(|i| row(&format!("h7://o/n/thread/{i}"), i + 1))
            .collect();
        ix.set_heads(&rows).unwrap();
        for i in 0..4 {
            for seq in 1..=4u64 {
                let snap = Snapshot {
                    seq,
                    hash: Hash([seq as u8; 32]),
                    state: vec![i as u8; 2_000],
                };
                ix.put_snapshot(&format!("h7://o/n/thread/{i}"), &snap, 2)
                    .unwrap();
            }
        }
        ix.put_state("tree/root", b"tree bytes").unwrap();
    }
    let good = std::fs::read(&good_path).unwrap();
    let len = good.len();
    assert!(len > 8192, "index.redb is {len} bytes");
    enum Damage {
        Cut(usize),
        Garbage(std::ops::Range<usize>),
    }
    // Cuts, small garbage ranges, and garbage over every 4 KiB page. A
    // garbage page under a redb btree makes redb 5 panic (its first byte is
    // no known page type), so some rows below go through the panic path.
    let mut rows = vec![
        Damage::Cut(0),
        Damage::Cut(1),
        Damage::Cut(16),
        Damage::Cut(512),
        Damage::Cut(4096),
        Damage::Cut(len / 2),
        Damage::Cut(len - 1),
        Damage::Garbage(0..8),
        Damage::Garbage(64..128),
    ];
    rows.extend(
        (0..len)
            .step_by(4096)
            .map(|at| Damage::Garbage(at..(at + 4096).min(len))),
    );
    let path = dir.path().join("index.redb");
    let (mut opened, mut reported, mut redb_panics) = (0, 0, 0);
    for damage in rows {
        let mut bytes = good.clone();
        let what = match damage {
            Damage::Cut(n) => {
                bytes.truncate(n);
                format!("cut to {n} of {len} bytes")
            }
            Damage::Garbage(r) => {
                let what = format!("garbage over bytes {r:?} of {len}");
                for (i, b) in bytes[r].iter_mut().enumerate() {
                    *b = (i as u8).wrapping_mul(151).wrapping_add(0x5A);
                }
                what
            }
        };
        std::fs::write(&path, &bytes).unwrap();
        let outcome = std::panic::catch_unwind(|| match Index::open(&path) {
            Err(err) => Outcome::Reported {
                err,
                later: Err(h7_store::StoreError::from_index("not opened")),
            },
            Ok(ix) => match use_index(&ix) {
                Ok(()) => Outcome::Opened,
                Err(err) => Outcome::Reported {
                    err,
                    later: ix.state("tree/root").map(|_| ()),
                },
            },
        });
        match outcome {
            Ok(Outcome::Opened) => opened += 1,
            Ok(Outcome::Reported { err, later }) => {
                assert_eq!(err.code(), "h7/store_index", "{what}: {err}");
                reported += 1;
                if err.to_string().contains("redb panicked") {
                    redb_panics += 1;
                    let later = later.err().map(|e| e.code().as_str());
                    assert_eq!(
                        later,
                        Some("h7/store_index"),
                        "{what}: a call after a redb panic is refused"
                    );
                }
            }
            Err(_) => panic!("{what}: the index panicked"),
        }
        std::fs::remove_file(&path).unwrap();
        let fresh = Index::open(&path).unwrap();
        assert!(
            fresh.was_created(),
            "{what}: a fresh index asks for a rebuild"
        );
        assert!(fresh.thread("h7://o/n/thread/1").unwrap().is_none());
    }
    println!("damaged index: {opened} opened, {reported} reported, {redb_panics} redb panics");
    assert!(reported > 0, "no damage was reported as h7/store_index");
    assert!(
        redb_panics > 0,
        "no damage made redb panic, so the panic guard was not tested"
    );
}
