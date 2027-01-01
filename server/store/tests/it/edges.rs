//! Edge rules of the log files that no other test guards: the frame size
//! limit is inclusive, zero-length payloads survive a reopen, and log files
//! with no entries (missing, empty, header only, zero-filled) reopen as
//! empty threads that can grow.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::time::Duration;

use h7_store::StoreError;
use h7_store::frame::{FRAME_OVERHEAD, MAX_ENTRY, body_of, encode_header, frame_raw};
use h7_store::kernel::{Address, Bytes, Hash, genesis_hash};
use h7_store::log::{LogOptions, LogStore, NewEntry};

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn opts() -> LogOptions {
    LogOptions {
        sync_window: Duration::from_secs(3600),
        max_tail_bytes: 4 << 20,
        checkpoint_every: 2,
    }
}

#[test]
fn the_frame_size_limit_is_inclusive() {
    for (size, fits) in [
        (0, true),
        (1, true),
        (MAX_ENTRY, true),
        (MAX_ENTRY + 1, false),
    ] {
        let raw = vec![7u8; size];
        match frame_raw(&raw) {
            Ok((frame, hash)) => {
                assert!(fits, "{size} bytes were framed past the limit");
                assert_eq!(frame.len(), size + FRAME_OVERHEAD, "{size}");
                assert_eq!(hash, Hash::of(&raw), "{size}");
                assert_eq!(body_of(&Bytes::from(frame)).len(), size, "{size}");
            }
            Err(e) => {
                assert!(!fits, "{size} bytes were refused: {e:?}");
                assert!(
                    matches!(e, StoreError::TooLarge { size: s, max } if s == size && max == MAX_ENTRY),
                    "{e:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn zero_length_payloads_round_trip_through_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let head = {
        let s = LogStore::open(dir.path(), opts()).unwrap();
        // Five entries cross the checkpoint every two, so a reopen loads
        // from a checkpoint and the scan after it.
        for _ in 0..5 {
            s.append(&a, NewEntry::new(actor(), "", Bytes::new()))
                .await
                .unwrap();
        }
        s.flush_all().await.unwrap();
        s.head(&a).await.unwrap()
    };
    assert_eq!(head.0, 5);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), head);
    assert_eq!(s.verify(&a).await.unwrap(), head);
}

/// What a log file holds before the store first loads it.
#[derive(Debug, Clone, Copy)]
enum Start {
    NoFile,
    Empty,
    HeaderOnly,
    ZeroFilled,
}

#[tokio::test]
async fn log_files_without_entries_reopen_as_empty_threads_that_grow() {
    // (start, torn tails counted at load)
    for (start, torn) in [
        (Start::NoFile, 0),
        (Start::Empty, 0),
        (Start::HeaderOnly, 0),
        (Start::ZeroFilled, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let a = addr(2);
        let path = {
            let s = LogStore::open(dir.path(), opts()).unwrap();
            let path = s.path_for(&a);
            match start {
                Start::NoFile => {}
                Start::Empty => fs::write(&path, b"").unwrap(),
                Start::HeaderOnly => {
                    fs::write(&path, encode_header(&a.to_string()).unwrap()).unwrap()
                }
                Start::ZeroFilled => fs::write(&path, vec![0u8; 100]).unwrap(),
            }
            path
        };

        let s = LogStore::open(dir.path(), opts()).unwrap();
        assert_eq!(
            s.head(&a).await.unwrap(),
            (0, genesis_hash(&a)),
            "{start:?}"
        );
        assert!(
            s.disk_heads().unwrap().is_empty(),
            "{start:?}: no entries, no head"
        );
        assert_eq!(s.torn_tails(), torn, "{start:?}");
        if let Start::NoFile = start {
            assert!(!path.exists(), "a read made a log file");
        }

        let one = s
            .append(&a, NewEntry::new(actor(), "k", &b"x"[..]))
            .await
            .unwrap();
        assert_eq!(one.seq, 1, "{start:?}");
        s.flush(&a).await.unwrap();
        assert_eq!(s.verify(&a).await.unwrap(), (1, one.hash), "{start:?}");
        if let Start::ZeroFilled = start {
            // The zero bytes were kept aside, not dropped.
            let mut aside = path.clone().into_os_string();
            aside.push(".torn-0");
            assert_eq!(fs::read(aside).unwrap(), vec![0u8; 100]);
        }
        drop(s);

        let s = LogStore::open(dir.path(), opts()).unwrap();
        assert_eq!(s.head(&a).await.unwrap(), (1, one.hash), "{start:?}");
        assert_eq!(s.disk_heads().unwrap().len(), 1, "{start:?}");
    }
}
