//! The store's error contract (spec 10.2): every code is unique, comes with
//! a next step and a message, keeps its cause, and is reached by causing the
//! real failure (never by building the variant by hand).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_store::blob::{BlobSpace, BlobStore};
use h7_store::frame::{ChainStart, MAX_ENTRY, encode_header, header_len, verify_chain};
use h7_store::index::Index;
use h7_store::kernel::{Address, Bytes, Hash, LogEntry, genesis_hash, hash_entry};
use h7_store::log::{Appended, LogOptions, LogStore, NewEntry, SyncHook, SyncedHead};
use h7_store::search::{NullSearch, TantivySearch};
use h7_store::store::Store;
use h7_store::{StoreConfig, StoreError};
use std::sync::Arc;
use tokio::runtime::Runtime;

/// Codes reached by a real failure in another test, kept out of the table.
/// `h7/store_locked`: the lock wait (2 s) runs on the wall clock, and
/// `tests/log.rs` `second_store_on_the_same_dir_is_refused` already pays it
/// and checks the path. `h7/store_not_empty`: `tests/import.rs`
/// `refuses_a_thread_that_has_entries` owns the import contract.
const REACHED_ELSEWHERE: [&str; 2] = ["h7/store_locked", "h7/store_not_empty"];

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
        checkpoint_every: 256,
    }
}

fn ne(payload: &str) -> NewEntry {
    NewEntry::new(actor(), "user", payload.as_bytes().to_vec())
}

fn space() -> BlobSpace {
    BlobSpace::Workspace("ws://o/n/w".parse().unwrap())
}

/// `n` entries chained from the genesis of `thread`.
fn chain(thread: &Address, n: u64) -> Vec<LogEntry> {
    let mut out = Vec::new();
    let mut prev = genesis_hash(thread);
    for seq in 1..=n {
        let e = LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 1,
            cause: None,
            actor: actor(),
            kind: "user".into(),
            taint: 0,
            payload: Bytes::from(vec![seq as u8; 3]),
        };
        prev = hash_entry(&e);
        out.push(e);
    }
    out
}

/// Writes `n` entries of `thread` through a store, flushes, drops the store.
fn written_log(rt: &Runtime, dir: &Path, thread: &Address, n: usize) -> PathBuf {
    rt.block_on(async {
        let s = LogStore::open(dir, opts()).unwrap();
        for i in 0..n {
            s.append(thread, ne(&format!("m{i}"))).await.unwrap();
        }
        s.flush(thread).await.unwrap();
        s.path_for(thread)
    })
}

fn flip(path: &Path, at: u64) {
    let mut b = fs::read(path).unwrap();
    b[at as usize] ^= 0x55;
    fs::write(path, b).unwrap();
}

/// The head of `thread` read by a fresh store on `dir`: the load error.
/// A failed load is not cached: a second read and an append fail the same
/// way, so a damaged thread never comes back as an empty one that appends
/// would restart at #1 over the damaged data.
fn load_error(rt: &Runtime, dir: &Path, thread: &Address) -> StoreError {
    rt.block_on(async {
        let s = LogStore::open(dir, opts()).unwrap();
        let first = s.head(thread).await.unwrap_err();
        let again = s.head(thread).await.unwrap_err();
        assert_eq!(again.code(), first.code(), "a second read of {thread}");
        let append = s.append(thread, ne("x")).await.unwrap_err();
        assert_eq!(append.code(), first.code(), "an append onto {thread}");
        first
    })
}

/// Every variant, built by hand, only for the code table. The match makes a
/// new variant a compile error here; whoever adds the arm must also add the
/// variant to `all` and give it a row (or list it above).
fn every_variant() -> Vec<StoreError> {
    let all = vec![
        StoreError::HashMismatch { seq: 1 },
        StoreError::SeqAhead { seq: 2, head: 1 },
        StoreError::BadChain { seq: 1 },
        StoreError::Corrupt {
            path: PathBuf::from("x"),
            offset: 0,
        },
        StoreError::Busy {
            retry_after: Duration::from_millis(50),
        },
        StoreError::TooLarge { size: 2, max: 1 },
        StoreError::Locked {
            path: PathBuf::from("x"),
        },
        StoreError::NotEmpty { thread: "t".into() },
        StoreError::BlobCorrupt { hash: "ab".into() },
        StoreError::WorkspaceMismatch {
            path: PathBuf::from("x"),
            found: "ws://o/n/other".into(),
        },
        StoreError::Index("i".into()),
        StoreError::Search("s".into()),
        StoreError::Task("t".into()),
        StoreError::Io(std::io::Error::other("io")),
    ];
    for e in &all {
        match e {
            StoreError::HashMismatch { .. }
            | StoreError::SeqAhead { .. }
            | StoreError::BadChain { .. }
            | StoreError::Corrupt { .. }
            | StoreError::Busy { .. }
            | StoreError::TooLarge { .. }
            | StoreError::Locked { .. }
            | StoreError::NotEmpty { .. }
            | StoreError::BlobCorrupt { .. }
            | StoreError::WorkspaceMismatch { .. }
            | StoreError::Index(_)
            | StoreError::Search(_)
            | StoreError::Task(_)
            | StoreError::Io(_) => {}
        }
    }
    all
}

/// One real failure: what causes it, the code it must carry and the fields
/// it must have. Each row gets its own empty temp dir.
struct Row {
    code: &'static str,
    failure: &'static str,
    cause: fn(&Runtime, &Path) -> StoreError,
    fields: fn(&StoreError, &Path) -> bool,
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            code: "h7/store_hash_mismatch",
            failure: "a changed frame body with a good frame after it",
            cause: |rt: &Runtime, dir: &Path| {
                let a = addr(1);
                let path = written_log(rt, dir, &a, 2);
                // First body byte of frame 1: past the header and the 8-byte frame header.
                flip(&path, header_len(&a.to_string()) + 8);
                load_error(rt, dir, &a)
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::HashMismatch { seq: 1 }),
        },
        Row {
            code: "h7/store_bad_chain",
            failure: "entries that skip a seq",
            cause: |_: &Runtime, _: &Path| {
                let a = addr(1);
                let mut es = chain(&a, 3);
                es[1].seq = 3;
                verify_chain(ChainStart::genesis(&a), &es).unwrap_err()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::BadChain { seq: 2 }),
        },
        Row {
            code: "h7/store_corrupt",
            failure: "a log whose magic is changed",
            cause: |rt: &Runtime, dir: &Path| {
                let a = addr(3);
                let path = written_log(rt, dir, &a, 2);
                flip(&path, 0);
                load_error(rt, dir, &a)
            },
            fields: |e: &StoreError, dir: &Path| matches!(e, StoreError::Corrupt { offset: 0, path } if path.starts_with(dir)),
        },
        Row {
            code: "h7/store_corrupt",
            failure: "a log whose header names another thread",
            cause: |rt: &Runtime, dir: &Path| {
                let (a, b) = (addr(5), addr(6));
                let path = written_log(rt, dir, &a, 1);
                rt.block_on(async {
                    let s = LogStore::open(dir, opts()).unwrap();
                    fs::copy(&path, s.path_for(&b)).unwrap();
                    s.head(&b).await.unwrap_err()
                })
            },
            fields: |e: &StoreError, dir: &Path| matches!(e, StoreError::Corrupt { path, .. } if path.starts_with(dir)),
        },
        Row {
            code: "h7/store_busy",
            failure: "an append onto a full tail",
            cause: |rt: &Runtime, dir: &Path| {
                rt.block_on(async {
                    let o = LogOptions {
                        sync_window: Duration::from_secs(7),
                        max_tail_bytes: 256,
                        checkpoint_every: 256,
                    };
                    let s = LogStore::open(dir, o).unwrap();
                    let a = addr(8);
                    // The first entry always fits, however large; the next does not.
                    s.append(&a, NewEntry::new(actor(), "user", vec![1u8; 300]))
                        .await
                        .unwrap();
                    s.append(&a, ne("x")).await.unwrap_err()
                })
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Busy { retry_after } if *retry_after == Duration::from_secs(7)),
        },
        Row {
            code: "h7/store_too_large",
            failure: "an entry over the frame limit",
            cause: |rt: &Runtime, dir: &Path| {
                rt.block_on(async {
                    let s = LogStore::open(dir, opts()).unwrap();
                    let a = addr(9);
                    let e = s
                        .append(&a, NewEntry::new(actor(), "user", vec![0u8; MAX_ENTRY]))
                        .await
                        .unwrap_err();
                    // A refused append takes no seq.
                    assert_eq!(s.head(&a).await.unwrap(), (0, genesis_hash(&a)));
                    assert_eq!(s.append(&a, ne("x")).await.unwrap().seq, 1);
                    e
                })
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::TooLarge { size, max } if *max == MAX_ENTRY && *size > MAX_ENTRY),
        },
        Row {
            code: "h7/store_too_large",
            failure: "an address too long for a log header",
            cause: |_: &Runtime, _: &Path| {
                encode_header(&"a".repeat(usize::from(u16::MAX) + 1)).unwrap_err()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::TooLarge { max, .. } if *max == usize::from(u16::MAX)),
        },
        Row {
            code: "h7/store_seq_ahead",
            failure: "a snapshot past the durable head",
            cause: |rt: &Runtime, dir: &Path| {
                rt.block_on(async {
                    let cfg = StoreConfig::new(dir).with_sync_window_ms(3_600_000);
                    let s = Store::open_with_search(cfg, Arc::new(NullSearch)).unwrap();
                    let a = addr(41);
                    let at = Appended {
                        seq: 1,
                        hash: genesis_hash(&a),
                    };
                    s.put_snapshot(&a, at, Vec::new()).await.unwrap_err()
                })
            },
            fields: |e: &StoreError, _: &Path| {
                matches!(e, StoreError::SeqAhead { seq: 1, head: 0 })
            },
        },
        Row {
            code: "h7/store_blob_corrupt",
            failure: "a blob changed in place to bytes of the same length",
            cause: |_: &Runtime, dir: &Path| {
                let b = BlobStore::open(dir, &space()).unwrap();
                let h = b.put(b"twelve bytes").unwrap();
                fs::write(b.path_of(&h), b"TWELVE BYTES").unwrap();
                b.get(&h).unwrap_err()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::BlobCorrupt { hash } if *hash == Hash::of(b"twelve bytes").to_string()),
        },
        Row {
            code: "h7/store_workspace_mismatch",
            failure: "a blob folder keyed for another space",
            cause: |_: &Runtime, dir: &Path| {
                let space = BlobSpace::Imported("/old/h7/home".into());
                let root = BlobStore::open(dir, &space).unwrap().root().to_path_buf();
                fs::write(root.join("WORKSPACE"), "ws://someone/else/w").unwrap();
                BlobStore::open(dir, &space).unwrap_err()
            },
            fields: |e: &StoreError, dir: &Path| {
                matches!(e, StoreError::WorkspaceMismatch { path, found }
                    if path.starts_with(dir) && found == "ws://someone/else/w")
            },
        },
        Row {
            code: "h7/store_index",
            failure: "an index file that is not a database",
            cause: |_: &Runtime, dir: &Path| {
                let path = dir.join("garbage.redb");
                fs::write(&path, vec![0x5a; 4096]).unwrap();
                Index::open(&path).err().unwrap()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Index(_)),
        },
        Row {
            code: "h7/store_search",
            failure: "a search folder whose meta.json is not json",
            cause: |_: &Runtime, dir: &Path| {
                fs::write(dir.join("meta.json"), "{ not json").unwrap();
                TantivySearch::open(dir, 0).err().unwrap()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Search(_)),
        },
        Row {
            code: "h7/store_task",
            failure: "a log store opened outside a runtime",
            cause: |_: &Runtime, dir: &Path| LogStore::open(dir, opts()).err().unwrap(),
            // Nothing was created or locked.
            fields: |e: &StoreError, dir: &Path| {
                matches!(e, StoreError::Task(_)) && !dir.join("LOCK").exists()
            },
        },
        Row {
            code: "h7/store_io",
            failure: "a log folder that is a file",
            cause: |rt: &Runtime, dir: &Path| {
                let file = dir.join("logs");
                fs::write(&file, "not a folder").unwrap();
                rt.block_on(async { LogStore::open(&file, opts()).err().unwrap() })
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Io(_)),
        },
        Row {
            code: "h7/store_io",
            failure: "a blob read from a missing source file",
            cause: |_: &Runtime, dir: &Path| {
                let b = BlobStore::open(&dir.join("blobs"), &space()).unwrap();
                b.put_file(&dir.join("missing")).unwrap_err()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Io(_)),
        },
        Row {
            code: "h7/store_io",
            failure: "an index path under a file",
            cause: |_: &Runtime, dir: &Path| {
                let file = dir.join("a-file");
                fs::write(&file, "x").unwrap();
                Index::open(&file.join("index.redb")).err().unwrap()
            },
            fields: |e: &StoreError, _: &Path| matches!(e, StoreError::Io(_)),
        },
    ]
}

#[test]
fn every_error_code_is_reached_by_a_real_failure() {
    // The codes themselves: unique, in the store's namespace, each with a
    // next step and a message.
    let all = every_variant();
    let mut codes = BTreeSet::new();
    for e in &all {
        assert!(e.code().as_str().starts_with("h7/store_"), "{e}");
        assert!(!e.next_step().is_empty(), "{} has no next step", e.code());
        assert!(!e.to_string().is_empty(), "{} has no message", e.code());
        codes.insert(e.code().as_str());
    }
    assert_eq!(codes.len(), all.len(), "two variants share a code");
    // The cause chain is kept for miette (spec 10.2), not flattened to a string.
    let e = StoreError::from_index(std::io::Error::other("disk"));
    assert_eq!(std::error::Error::source(&e).unwrap().to_string(), "disk");

    // Each code is reached by a real failure, with the fields it promises.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut reached = BTreeSet::new();
    for row in rows() {
        let dir = tempfile::tempdir().unwrap();
        let e = (row.cause)(&rt, dir.path());
        assert_eq!(e.code(), row.code, "{}: {e:?}", row.failure);
        assert!(!e.next_step().is_empty(), "{}: no next step", row.failure);
        assert!(!e.to_string().is_empty(), "{}: no message", row.failure);
        assert!(
            (row.fields)(&e, dir.path()),
            "{}: unexpected fields in {e:?}",
            row.failure
        );
        reached.insert(row.code);
    }
    for code in REACHED_ELSEWHERE {
        assert!(
            !reached.contains(code),
            "{code} has a row now: take it out of its list"
        );
        reached.insert(code);
    }
    assert_eq!(
        reached, codes,
        "a code is neither reached here nor listed as reached elsewhere"
    );
}

fn panicking_hook(_: &[SyncedHead]) {
    panic!("hook bug")
}

/// A sync hook that panics is the caller's bug, not the store's: the flush
/// still succeeds, the entry is durable, and the panic is reported as an
/// `h7/store_task` sync error.
#[tokio::test]
async fn a_panicking_sync_hook_leaves_the_flush_ok_and_counts_a_task_error() {
    let dir = tempfile::tempdir().unwrap();
    let a = addr(40);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    let hook: SyncHook = Arc::new(panicking_hook);
    s.set_sync_hook(hook);
    let appended = s.append(&a, ne("kept")).await.unwrap();
    s.flush(&a).await.unwrap();
    assert_eq!(s.durable_head(&a).await.unwrap(), (1, appended.hash));
    assert_eq!(s.sync_errors(), 1);
    let last = s.last_sync_error().unwrap();
    assert!(last.starts_with("h7/store_task"), "{last}");
    drop(s);
    let s = LogStore::open(dir.path(), opts()).unwrap();
    assert_eq!(s.head(&a).await.unwrap(), (1, appended.hash));
}
