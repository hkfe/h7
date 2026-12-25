// server/store/tests/coverage_errors.rs
//! Every `StoreError` code, reached by causing the real failure (never by
//! building the variant by hand), with its `.code()` text asserted. Codes
//! whose producer is still in an open PR are listed at the end.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_store::StoreError;
use h7_store::blob::{BlobSpace, BlobStore};
use h7_store::frame::{
    self, ChainStart, MAX_ENTRY, StoredEntry, encode_frame, encode_header, header_len, scan_bytes,
    verify_chain, verify_stored,
};
use h7_store::index::Index;
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, genesis_hash, hash_entry};
use h7_store::log::{LogOptions, LogStore, NewEntry, SyncedHead};
use h7_store::search::{SearchIndex, TantivySearch};

const HOUR: Duration = Duration::from_secs(3600);

fn addr(i: usize) -> Address {
    format!("h7://you/laptop/thread/{i}").parse().unwrap()
}

fn actor() -> Address {
    "h7://you/laptop/user/1".parse().unwrap()
}

fn opts() -> LogOptions {
    LogOptions {
        sync_window: HOUR,
        max_tail_bytes: 4 << 20,
        checkpoint_every: 256,
    }
}

fn ne(payload: &str) -> NewEntry {
    NewEntry::new(actor(), "user", payload.as_bytes().to_vec())
}

fn entry(seq: u64, prev: Hash) -> LogEntry {
    LogEntry {
        seq,
        prev_hash: prev,
        time_ms: 1,
        cause: None,
        actor: actor(),
        kind: "user".into(),
        taint: 0,
        payload: Bytes::from(vec![seq as u8; 3]),
    }
}

/// `n` entries chained from the genesis of `thread`.
fn chain(thread: &Address, n: u64) -> Vec<LogEntry> {
    let mut out = Vec::new();
    let mut prev = genesis_hash(thread);
    for seq in 1..=n {
        let e = entry(seq, prev);
        prev = hash_entry(&e);
        out.push(e);
    }
    out
}

fn frames_of(entries: &[LogEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries {
        out.extend_from_slice(&encode_frame(e).unwrap().0);
    }
    out
}

/// The code is the one asked for, and every code comes with a next step.
#[track_caller]
fn assert_code(e: &StoreError, code: &str) {
    assert_eq!(e.code(), code, "{e:?}");
    assert!(!e.next_step().is_empty(), "{code} has no next step");
    assert!(!e.to_string().is_empty(), "{code} has no message");
}

/// Writes a thread's log with `n` entries through the store, then drops it.
async fn written_log(dir: &Path, thread: &Address, n: usize) -> std::path::PathBuf {
    let s = LogStore::open(dir, opts()).unwrap();
    for i in 0..n {
        s.append(thread, ne(&format!("m{i}"))).await.unwrap();
    }
    s.flush(thread).await.unwrap();
    s.path_for(thread)
}

fn flip(path: &Path, at: u64) {
    let mut b = fs::read(path).unwrap();
    b[at as usize] ^= 0x55;
    fs::write(path, b).unwrap();
}

// h7/store_hash_mismatch

#[tokio::test]
async fn a_changed_frame_body_with_a_good_frame_after_it_is_a_hash_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(1);
    let path = written_log(dir.path(), &a, 2).await;
    // First byte of frame 1's body: after the header and the 8-byte frame header.
    flip(&path, header_len(&a.to_string()) + 8);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let e = s.head(&a).await.unwrap_err();
    assert_code(&e, "h7/store_hash_mismatch");
    assert!(matches!(e, StoreError::HashMismatch { seq: 1 }), "{e:?}");
    // A failed load is not cached: it fails the same way again.
    assert_code(&s.head(&a).await.unwrap_err(), "h7/store_hash_mismatch");
}

#[test]
fn a_frame_whose_prev_hash_does_not_chain_is_a_hash_mismatch() {
    let a = addr(1);
    let mut es = chain(&a, 3);
    // Entry #2 is well framed (its trailer matches its body) but points elsewhere.
    es[1].prev_hash = Hash([9; 32]);
    let data = frames_of(&es);
    let e = scan_bytes(Path::new("x.log"), &data, 0, ChainStart::genesis(&a), None).unwrap_err();
    assert_code(&e, "h7/store_hash_mismatch");
    assert!(matches!(e, StoreError::HashMismatch { seq: 2 }), "{e:?}");
}

// h7/store_bad_chain

#[test]
fn entries_with_a_wrong_seq_or_prev_hash_break_the_chain() {
    let a = addr(1);
    let g = ChainStart::genesis(&a);
    let good = chain(&a, 3);
    assert_eq!(verify_chain(g, &good).unwrap().seq, 3);

    let mut skipped = good.clone();
    skipped[1].seq = 3;
    let e = verify_chain(g, &skipped).unwrap_err();
    assert_code(&e, "h7/store_bad_chain");
    assert!(matches!(e, StoreError::BadChain { seq: 2 }), "{e:?}");

    let mut wrong_prev = good.clone();
    wrong_prev[2].prev_hash = Hash([1; 32]);
    let e = verify_chain(g, &wrong_prev).unwrap_err();
    assert_code(&e, "h7/store_bad_chain");
    assert!(matches!(e, StoreError::BadChain { seq: 3 }), "{e:?}");

    // A chain that starts from #1 but is given a later start.
    let e = verify_chain(
        ChainStart {
            seq: 5,
            hash: g.hash,
        },
        &good,
    )
    .unwrap_err();
    assert!(matches!(e, StoreError::BadChain { seq: 6 }), "{e:?}");

    // A start at u64::MAX has no next seq.
    let e = verify_chain(
        ChainStart {
            seq: u64::MAX,
            hash: g.hash,
        },
        &good,
    )
    .unwrap_err();
    assert_code(&e, "h7/store_bad_chain");
}

#[test]
fn stored_entries_whose_raw_bytes_lie_break_the_chain() {
    let a = addr(2);
    let g = ChainStart::genesis(&a);
    let es = chain(&a, 2);
    let stored: Vec<StoredEntry> = es
        .iter()
        .map(|e| {
            let raw = Bytes::from(e.encode_to_vec());
            StoredEntry {
                entry: e.clone(),
                hash: Hash::of(&raw),
                raw,
            }
        })
        .collect();
    assert_eq!(verify_stored(g, &stored).unwrap().seq, 2);

    // A hash that is not blake3 of the raw bytes.
    let mut bad_hash = stored.clone();
    bad_hash[0].hash = Hash([3; 32]);
    assert_code(
        &verify_stored(g, &bad_hash).unwrap_err(),
        "h7/store_bad_chain",
    );

    // A decoded entry that is not what the raw bytes decode to.
    let mut bad_entry = stored.clone();
    bad_entry[1].entry.kind = "forged".into();
    let e = verify_stored(g, &bad_entry).unwrap_err();
    assert!(matches!(e, StoreError::BadChain { seq: 2 }), "{e:?}");

    // Raw bytes that do not decode at all.
    let mut garbage = stored;
    garbage[0].raw = Bytes::from_static(&[0xff; 7]);
    garbage[0].hash = Hash::of(&garbage[0].raw);
    assert_code(
        &verify_stored(g, &garbage).unwrap_err(),
        "h7/store_bad_chain",
    );
}

// h7/store_corrupt

#[tokio::test]
async fn a_log_whose_magic_is_changed_is_corrupt_at_byte_zero() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(3);
    let path = written_log(dir.path(), &a, 2).await;
    flip(&path, 0);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let e = s.head(&a).await.unwrap_err();
    assert_code(&e, "h7/store_corrupt");
    assert!(matches!(e, StoreError::Corrupt { offset: 0, .. }), "{e:?}");
    // The rebuild path skips it and reports it instead of failing.
    assert!(s.disk_heads().unwrap().is_empty());
    assert_eq!(s.bad_logs(), 1);
    assert!(s.last_bad_log().unwrap().contains("h7/store_corrupt"));
}

#[tokio::test]
async fn a_flipped_frame_length_is_corrupt_at_that_frame() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(4);
    let path = written_log(dir.path(), &a, 2).await;
    let first = header_len(&a.to_string());
    flip(&path, first);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let e = s.head(&a).await.unwrap_err();
    assert_code(&e, "h7/store_corrupt");
    match e {
        StoreError::Corrupt { offset, path: p } => {
            assert_eq!(offset, first);
            assert_eq!(p, path);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_log_whose_header_names_another_thread_is_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (addr(5), addr(6));
    let path = written_log(dir.path(), &a, 1).await;
    let s = LogStore::open(dir.path(), opts()).unwrap();
    fs::copy(&path, s.path_for(&b)).unwrap();
    let e = s.head(&b).await.unwrap_err();
    assert_code(&e, "h7/store_corrupt");
    // The copy is named for `b` but its header says `a`: skipped on rebuild.
    let heads = s.disk_heads().unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].address, a);
    assert_eq!(s.bad_logs(), 1);
}

#[tokio::test]
async fn verify_finds_a_log_cut_below_its_durable_end() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(7);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    s.append(&a, ne("one")).await.unwrap();
    s.append(&a, ne("two")).await.unwrap();
    s.flush(&a).await.unwrap();
    let path = s.path_for(&a);
    let len = fs::metadata(&path).unwrap().len();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(len - 1)
        .unwrap();
    let e = s.verify(&a).await.unwrap_err();
    assert_code(&e, "h7/store_corrupt");
    assert!(
        matches!(e, StoreError::Corrupt { offset, .. } if offset == len - 1),
        "{e:?}"
    );
}

// h7/store_busy

#[tokio::test]
async fn a_full_tail_is_busy_with_the_sync_window_as_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let o = LogOptions {
        sync_window: Duration::from_secs(7),
        max_tail_bytes: 256,
        checkpoint_every: 256,
    };
    let s = LogStore::open(dir.path(), o).unwrap();
    let a = addr(8);
    // The first entry always fits, however large; the next does not.
    s.append(&a, NewEntry::new(actor(), "user", vec![1u8; 300]))
        .await
        .unwrap();
    let e = s.append(&a, ne("x")).await.unwrap_err();
    assert_code(&e, "h7/store_busy");
    assert!(
        matches!(e, StoreError::Busy { retry_after } if retry_after == Duration::from_secs(7)),
        "{e:?}"
    );
    // The refused entry took no seq.
    assert_eq!(s.head(&a).await.unwrap().0, 1);
    s.flush(&a).await.unwrap();
    assert_eq!(s.append(&a, ne("x")).await.unwrap().seq, 2);
}

// h7/store_too_large

#[tokio::test]
async fn an_entry_over_the_frame_limit_is_too_large_and_takes_no_seq() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(9);
    let e = s
        .append(&a, NewEntry::new(actor(), "user", vec![0u8; MAX_ENTRY]))
        .await
        .unwrap_err();
    assert_code(&e, "h7/store_too_large");
    match e {
        StoreError::TooLarge { size, max } => {
            assert_eq!(max, MAX_ENTRY);
            assert!(size > MAX_ENTRY, "{size}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(s.head(&a).await.unwrap(), (0, genesis_hash(&a)));
    assert_eq!(s.append(&a, ne("small")).await.unwrap().seq, 1);
}

#[test]
fn raw_bytes_over_the_frame_limit_and_a_huge_header_are_too_large() {
    let e = frame::frame_raw(&vec![0u8; MAX_ENTRY + 1]).unwrap_err();
    assert_code(&e, "h7/store_too_large");
    assert!(
        matches!(e, StoreError::TooLarge { size, max } if size == MAX_ENTRY + 1 && max == MAX_ENTRY)
    );
    let long = "a".repeat(usize::from(u16::MAX) + 1);
    let e = encode_header(&long).unwrap_err();
    assert_code(&e, "h7/store_too_large");
    assert!(matches!(e, StoreError::TooLarge { max, .. } if max == usize::from(u16::MAX)));
}

/// An address too long for the log header (over 65,535 bytes as text).
fn huge_address() -> Address {
    let seg = "x".repeat(128);
    let mut s = String::from("h7://you/laptop");
    while s.len() <= usize::from(u16::MAX) {
        s.push_str("/thread/");
        s.push_str(&seg);
    }
    s.parse().unwrap()
}

#[tokio::test]
async fn a_thread_whose_address_cannot_head_a_log_refuses_appends() {
    // Regression: append used to accept entries for such a thread, which no
    // sync could ever write (the header is TooLarge), so the tail stayed
    // dirty forever and every flush failed.
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = huge_address();
    let e = s.append(&a, ne("x")).await.unwrap_err();
    assert_code(&e, "h7/store_too_large");
    s.flush(&a).await.unwrap();
    s.flush_all().await.unwrap();
    assert_eq!(s.head(&a).await.unwrap().0, 0);
    assert!(!s.path_for(&a).exists());
}

// h7/store_locked

#[tokio::test]
async fn a_second_store_on_one_folder_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let _s = LogStore::open(dir.path(), opts()).unwrap();
    let e = LogStore::open(dir.path(), opts()).err().unwrap();
    assert_code(&e, "h7/store_locked");
    assert!(
        matches!(&e, StoreError::Locked { path } if path.as_path() == dir.path()),
        "{e:?}"
    );
}

// h7/store_blob_corrupt

#[test]
fn a_blob_changed_in_place_is_corrupt_on_read() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(
        dir.path(),
        &BlobSpace::Workspace("ws://o/n/w".parse().unwrap()),
    )
    .unwrap();
    let h = b.put(b"twelve bytes").unwrap();
    // Same length, so `put` would not notice; `get` does.
    fs::write(b.path_of(&h), b"TWELVE BYTES").unwrap();
    let e = b.get(&h).unwrap_err();
    assert_code(&e, "h7/store_blob_corrupt");
    assert!(matches!(&e, StoreError::BlobCorrupt { hash } if *hash == h.to_string()));
    // An empty file in its place is corrupt too.
    fs::write(b.path_of(&h), b"").unwrap();
    assert_code(&b.get(&h).unwrap_err(), "h7/store_blob_corrupt");
}

// h7/store_workspace_mismatch

#[test]
fn a_blob_folder_keyed_for_another_space_is_a_workspace_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let space = BlobSpace::Imported("/old/h7/home".into());
    let root = BlobStore::open(dir.path(), &space)
        .unwrap()
        .root()
        .to_path_buf();
    fs::write(root.join("WORKSPACE"), "ws://someone/else/w").unwrap();
    let e = BlobStore::open(dir.path(), &space).unwrap_err();
    assert_code(&e, "h7/store_workspace_mismatch");
    match e {
        StoreError::WorkspaceMismatch { path, found } => {
            assert_eq!(path, root);
            assert_eq!(found, "ws://someone/else/w");
        }
        other => panic!("{other:?}"),
    }
}

// h7/store_index

#[test]
fn a_second_open_of_one_index_and_a_garbage_file_are_index_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store").join("index.redb");
    let _ix = Index::open(&path).unwrap();
    let e = Index::open(&path).err().unwrap();
    assert_code(&e, "h7/store_index");

    let garbage = dir.path().join("garbage.redb");
    fs::write(&garbage, vec![0x5a; 4096]).unwrap();
    let e = Index::open(&garbage).err().unwrap();
    assert_code(&e, "h7/store_index");
}

// h7/store_search

#[test]
fn a_second_writer_and_a_garbage_meta_file_are_search_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("search");
    let s = TantivySearch::open(&path, 0).unwrap();
    s.commit().unwrap();
    let e = TantivySearch::open(&path, 0).err().unwrap();
    assert_code(&e, "h7/store_search");
    drop(s);

    let bad = dir.path().join("bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("meta.json"), "{ not json").unwrap();
    let e = TantivySearch::open(&bad, 0).err().unwrap();
    assert_code(&e, "h7/store_search");
}

// h7/store_task

#[test]
fn opening_a_log_store_outside_a_runtime_is_a_task_error() {
    let dir = tempfile::tempdir().unwrap();
    let e = LogStore::open(dir.path(), opts()).err().unwrap();
    assert_code(&e, "h7/store_task");
    // Nothing was created or locked.
    assert!(!dir.path().join("LOCK").exists());
}

#[tokio::test]
async fn a_sync_hook_that_panics_is_noted_as_a_task_error() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    s.set_sync_hook(Arc::new(|_: &[SyncedHead]| {
        panic!("hook failed on purpose")
    }));
    let a = addr(10);
    s.append(&a, ne("x")).await.unwrap();
    // The data is durable; only the hook failed.
    s.flush(&a).await.unwrap();
    assert_eq!(s.durable_head(&a).await.unwrap().0, 1);
    assert_eq!(s.sync_errors(), 1);
    let last = s.last_sync_error().unwrap();
    assert!(last.starts_with("h7/store_task: "), "{last}");
}

// h7/store_io

#[tokio::test]
async fn a_log_folder_that_is_a_file_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("logs");
    fs::write(&file, "not a folder").unwrap();
    let e = LogStore::open(&file, opts()).err().unwrap();
    assert_code(&e, "h7/store_io");
    assert!(matches!(e, StoreError::Io(_)));
}

#[tokio::test]
async fn a_log_path_that_is_a_folder_is_an_io_error_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let a = addr(11);
    fs::create_dir(s.path_for(&a)).unwrap();
    assert_code(&s.head(&a).await.unwrap_err(), "h7/store_io");
}

#[test]
fn blob_index_and_search_paths_that_cannot_be_made_are_io_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a-file");
    fs::write(&file, "x").unwrap();
    let space = BlobSpace::Workspace("ws://o/n/w".parse().unwrap());
    assert_code(&BlobStore::open(&file, &space).unwrap_err(), "h7/store_io");
    assert_code(
        &Index::open(&file.join("index.redb")).err().unwrap(),
        "h7/store_io",
    );
    assert_code(
        &TantivySearch::open(&file.join("search"), 0).err().unwrap(),
        "h7/store_io",
    );
    let b = BlobStore::open(&dir.path().join("blobs"), &space).unwrap();
    assert_code(
        &b.put_file(&dir.path().join("missing")).unwrap_err(),
        "h7/store_io",
    );
}

#[test]
fn a_blob_path_taken_by_a_folder_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let b = BlobStore::open(
        dir.path(),
        &BlobSpace::Workspace("ws://o/n/w".parse().unwrap()),
    )
    .unwrap();
    let h = Hash::of(b"taken");
    fs::create_dir_all(b.path_of(&h).join("inside")).unwrap();
    assert_code(&b.get(&h).unwrap_err(), "h7/store_io");
    assert_code(&b.put(b"taken").unwrap_err(), "h7/store_io");
    // The failed put left no temp file behind.
    assert!(fs::read_dir(b.root().join("tmp")).unwrap().next().is_none());
}

#[test]
fn a_workspace_key_that_cannot_be_read_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let space = BlobSpace::Workspace("ws://o/n/w".parse().unwrap());
    let root = BlobStore::open(dir.path(), &space)
        .unwrap()
        .root()
        .to_path_buf();
    fs::remove_file(root.join("WORKSPACE")).unwrap();
    fs::create_dir(root.join("WORKSPACE")).unwrap();
    assert_code(
        &BlobStore::open(dir.path(), &space).unwrap_err(),
        "h7/store_io",
    );
}

// Deferred: h7/store_seq_ahead is raised only by catch-up (PR #1121) and
// h7/store_not_empty only by import_thread (PR #1113); see the notes in the PR.
