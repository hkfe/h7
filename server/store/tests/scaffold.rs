#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h7_store::kernel::{Address, Bytes, Hash, LogEntry, entry_hash, genesis_hash, hash_entry};
use h7_store::{StoreConfig, StoreError};

#[test]
fn config_defaults_and_layout() {
    let c = StoreConfig::new("/h");
    assert_eq!(c.sync_window, Duration::from_millis(50));
    assert_eq!(c.snapshot_every, 1000);
    assert_eq!(c.checkpoint_every, 256);
    assert_eq!(c.max_tail_bytes, 4 << 20);
    assert_eq!(c.search_heap_bytes, 32_000_000);
    let h = Path::new("/h");
    assert_eq!(c.store_dir(), h.join("store"));
    assert_eq!(c.logs_dir(), h.join("store").join("logs"));
    assert_eq!(c.index_path(), h.join("store").join("index.redb"));
    assert_eq!(c.search_dir(), h.join("store").join("search"));
    assert_eq!(c.blobs_dir(), h.join("blobs"));
    assert_eq!(c.with_sync_window_ms(10).sync_window, Duration::from_millis(10));
}

#[test]
fn errors_have_unique_codes_and_next_steps() {
    let all = [
        StoreError::HashMismatch { seq: 1 },
        StoreError::SeqAhead { seq: 2, head: 1 },
        StoreError::BadChain { seq: 1 },
        StoreError::Corrupt { path: PathBuf::from("x"), offset: 0 },
        StoreError::Busy { retry_after: Duration::from_millis(50) },
        StoreError::TooLarge { size: 2, max: 1 },
        StoreError::Locked { path: PathBuf::from("x") },
        StoreError::NotEmpty { thread: "t".into() },
        StoreError::BlobCorrupt { hash: "ab".into() },
        StoreError::WorkspaceMismatch { path: PathBuf::from("x"), found: "ws://o/n/other".into() },
        StoreError::Index("i".into()),
        StoreError::Search("s".into()),
        StoreError::Task("t".into()),
        StoreError::Io(std::io::Error::other("io")),
    ];
    let mut codes = HashSet::new();
    for e in &all {
        assert!(e.code().starts_with("h7/store_"), "{e}");
        assert!(!e.next_step().is_empty(), "{e}");
        assert!(!e.to_string().is_empty());
        codes.insert(e.code());
    }
    assert_eq!(codes.len(), all.len());
    // The cause chain is kept for miette (spec 10.2), not flattened to a string.
    let e = StoreError::from_index(std::io::Error::other("disk"));
    assert_eq!(std::error::Error::source(&e).unwrap().to_string(), "disk");
}

#[test]
fn kernel_log_entry_has_the_frozen_fields() {
    let thread: Address = "h7://you/laptop/thread/1".parse().unwrap();
    let e = LogEntry {
        seq: 1,
        prev_hash: genesis_hash(&thread),
        time_ms: 2,
        cause: None,
        actor: thread.clone(),
        kind: "user".into(),
        taint: 0,
        payload: Bytes::from_static(&[4]),
    };
    assert_eq!((e.seq, e.time_ms, e.taint), (1, 2, 0));
    assert_eq!(hash_entry(&e), Hash::of(&e.encode_to_vec()));
    assert_eq!(entry_hash(b"x"), Hash::of(b"x"));
    assert_ne!(genesis_hash(&thread), Hash::ZERO);
}

#[test]
fn store_depends_on_no_h7_crate_but_the_kernel() {
    let toml = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let h7: Vec<&str> = toml
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("h7-"))
        .filter_map(|l| l.split([' ', '=']).next())
        .collect();
    assert_eq!(h7, ["h7-kernel"]);
}
