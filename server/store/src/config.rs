//! Store settings and where everything lives under `H7_HOME`.
//! `sync_window` comes from `[limits] sync_window_ms` (Plan 11 wires it).

use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct StoreConfig {
    /// `H7_HOME` (default `~/.h7`).
    pub home: PathBuf,
    /// Durability window: each dirty thread is synced at most this long after an append.
    pub sync_window: Duration,
    /// A snapshot is due every this many entries.
    pub snapshot_every: u64,
    /// A checkpoint record is written every this many entries.
    pub checkpoint_every: u64,
    /// A thread's unsynced tail never grows past this; appends get `Busy` (the caller waits `retry_after` and retries).
    pub max_tail_bytes: usize,
    /// tantivy writer memory (at least 15 MB).
    pub search_heap_bytes: usize,
}

impl StoreConfig {
    pub const DEFAULT_SYNC_WINDOW: Duration = Duration::from_millis(50);

    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            home: home.into(),
            sync_window: Self::DEFAULT_SYNC_WINDOW,
            snapshot_every: 1000,
            checkpoint_every: 256,
            max_tail_bytes: 4 << 20,
            search_heap_bytes: 32_000_000,
        }
    }

    pub fn with_sync_window_ms(mut self, ms: u64) -> Self {
        self.sync_window = Duration::from_millis(ms);
        self
    }

    pub fn store_dir(&self) -> PathBuf {
        self.home.join("store")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.store_dir().join("logs")
    }

    pub fn index_path(&self) -> PathBuf {
        self.store_dir().join("index.redb")
    }

    pub fn search_dir(&self) -> PathBuf {
        self.store_dir().join("search")
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.home.join("blobs")
    }
}
