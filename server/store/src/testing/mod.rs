//! Test support (cargo feature `testing`): the store's two boundaries as
//! traits, the fakes other crates test against, and the harnesses the
//! contract suites in `tests/contract_*.rs` run on.
//!
//! - [`ThreadLogs`]: the thread logs. Real: [`LogStore`](crate::log::LogStore).
//!   Fake: [`fake_log_store`] (in memory, hash-chained like the real one).
//! - [`Blobs`]: content-addressed blobs. Real:
//!   [`BlobStore`](crate::blob::BlobStore). Fake: [`fake_blob_store`].
//!
//! Every fake passes the same contract suite as the real type, so a crate
//! that uses a fake does not test the store's contract again.

mod blob;
mod log;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::error::StoreError;
use crate::kernel::{Address, Hash, LogEntry};
use crate::log::{Appended, NewEntry, SyncHook, SyncedHead};

pub use blob::{FakeBlobStore, FakeBlobs, RealBlobs, fake_blob_store};
pub use log::{FakeLogStore, FakeLogs, RealLogs, fake_log_store};

/// Hash-chained, append-only logs, one per thread (spec 6).
pub trait ThreadLogs: Clone + Send + Sync + 'static {
    /// Appends one entry in memory and returns its seq and hash. `Busy` when
    /// the thread's unflushed tail is full.
    fn append(
        &self,
        thread: &Address,
        e: NewEntry,
    ) -> impl Future<Output = Result<Appended, StoreError>> + Send;

    /// The newest entry: `(0, genesis_hash(thread))` for a thread with none.
    fn head(
        &self,
        thread: &Address,
    ) -> impl Future<Output = Result<(u64, Hash), StoreError>> + Send;

    /// The newest entry a crash right now would keep.
    fn durable_head(
        &self,
        thread: &Address,
    ) -> impl Future<Output = Result<(u64, Hash), StoreError>> + Send;

    /// Flushes every thread, then lists each thread that has durable
    /// entries with its durable head (in no particular order).
    fn durable_heads(&self) -> impl Future<Output = Result<Vec<SyncedHead>, StoreError>> + Send;

    /// Makes the thread's entries durable now.
    fn flush(&self, thread: &Address) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Makes every thread's entries durable now.
    fn flush_all(&self) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Checks the whole chain and returns the head.
    fn verify(
        &self,
        thread: &Address,
    ) -> impl Future<Output = Result<(u64, Hash), StoreError>> + Send;

    /// Called with the new durable heads each time entries become durable.
    fn set_sync_hook(&self, hook: SyncHook);
}

/// The blobs of one blob space.
pub trait Blobs: Send + Sync {
    /// Stores `bytes`; returns `Hash::of(bytes)`.
    fn put(&self, bytes: &[u8]) -> Result<Hash, StoreError>;
    /// Stores the contents of the file at `src`.
    fn put_file(&self, src: &Path) -> Result<Hash, StoreError>;
    /// The blob's bytes, or `None` if the space has no such blob.
    fn get(&self, hash: &Hash) -> Result<Option<Vec<u8>>, StoreError>;
    /// Whether the space has a blob for `hash`.
    fn has(&self, hash: &Hash) -> bool;
}

/// What the log contract suite needs from a store under test.
pub trait LogHarness: Sized {
    type Logs: ThreadLogs;
    /// A new, empty store. Nothing becomes durable on its own (no
    /// background sync inside a test).
    fn open() -> Result<Self, StoreError>;
    fn logs(&self) -> &Self::Logs;
    /// The store's tail cap: an append past it gets `Busy` until a flush.
    fn max_tail(&self) -> usize;
    /// The store's sync window: the wait a `Busy` asks for.
    fn sync_window(&self) -> Duration;
    /// A restart: the store is dropped without a flush and opened again on
    /// the same data. Every flushed entry must survive.
    fn reopen(self) -> Result<Self, StoreError>;
    /// The thread's durable entries, read from where the store keeps them.
    fn durable_entries(&self, thread: &Address) -> Result<Vec<LogEntry>, StoreError>;
}

/// What the blob contract suite needs from a store under test.
pub trait BlobHarness: Sized {
    type Blobs: Blobs;
    /// New, empty storage for blob spaces.
    fn new() -> Result<Self, StoreError>;
    /// Opens one space on this storage.
    fn open(&self, space: &crate::blob::BlobSpace) -> Result<Self::Blobs, StoreError>;
}

/// A fresh folder under the system temp dir, removed on drop.
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "h7-store-testing-{}-{nanos}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
