//! [`ThreadLogs`] for the real [`LogStore`], the in-memory fake, and their
//! harnesses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{LogHarness, TempDir, ThreadLogs};
use crate::config::StoreConfig;
use crate::error::StoreError;
use crate::frame::{self, ChainStart};
use crate::kernel::{Address, Hash, LogEntry, genesis_hash};
use crate::log::{Appended, LogOptions, LogStore, NewEntry, SyncHook, SyncedHead};

impl ThreadLogs for LogStore {
    async fn append(&self, thread: &Address, e: NewEntry) -> Result<Appended, StoreError> {
        LogStore::append(self, thread, e).await
    }

    async fn head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        LogStore::head(self, thread).await
    }

    async fn durable_head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        LogStore::durable_head(self, thread).await
    }

    async fn durable_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        LogStore::durable_heads(self).await
    }

    async fn flush(&self, thread: &Address) -> Result<(), StoreError> {
        LogStore::flush(self, thread).await
    }

    async fn flush_all(&self) -> Result<(), StoreError> {
        LogStore::flush_all(self).await
    }

    async fn verify(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        LogStore::verify(self, thread).await
    }

    fn set_sync_hook(&self, hook: SyncHook) {
        LogStore::set_sync_hook(self, hook);
    }
}

/// An in-memory [`ThreadLogs`]: entries are stamped and hash-chained
/// exactly like the real store's, `flush` marks them durable, and
/// [`FakeLogStore::reopen`] keeps only durable entries. Clones share state.
#[derive(Clone)]
pub struct FakeLogStore {
    inner: Arc<FakeInner>,
}

struct FakeInner {
    max_tail_bytes: usize,
    retry_after: Duration,
    threads: Mutex<HashMap<Address, FakeThread>>,
    hook: Mutex<Option<SyncHook>>,
}

#[derive(Clone, Default)]
struct FakeThread {
    /// Every entry with its hash and frame length.
    entries: Vec<(LogEntry, Hash, usize)>,
    /// How many of `entries` are durable.
    durable: usize,
}

impl FakeThread {
    fn at(&self, thread: &Address, n: usize) -> (u64, Hash) {
        match n.checked_sub(1).and_then(|i| self.entries.get(i)) {
            Some((e, h, _)) => (e.seq, *h),
            None => (0, genesis_hash(thread)),
        }
    }

    fn head(&self, thread: &Address) -> (u64, Hash) {
        self.at(thread, self.entries.len())
    }

    fn durable_head(&self, thread: &Address) -> (u64, Hash) {
        self.at(thread, self.durable)
    }

    fn tail_bytes(&self) -> usize {
        self.entries[self.durable..].iter().map(|(_, _, n)| n).sum()
    }

    /// Marks every entry durable; the new durable head if there was a tail.
    fn flush(&mut self, thread: &Address) -> Option<SyncedHead> {
        if self.durable == self.entries.len() {
            return None;
        }
        self.durable = self.entries.len();
        let (seq, hash) = self.head(thread);
        Some(SyncedHead {
            address: thread.clone(),
            seq,
            hash,
        })
    }
}

/// A fake log store with the real store's defaults (4 MiB tail cap, `Busy`
/// asks for one default sync window).
pub fn fake_log_store() -> FakeLogStore {
    FakeLogStore::with_options(LogOptions::from(&StoreConfig::new("")))
}

impl FakeLogStore {
    /// A fake with the tail cap of `opts`; `Busy` asks for one `sync_window`.
    pub fn with_options(opts: LogOptions) -> Self {
        Self {
            inner: Arc::new(FakeInner {
                max_tail_bytes: opts.max_tail_bytes,
                retry_after: opts.sync_window,
                threads: Mutex::new(HashMap::new()),
                hook: Mutex::new(None),
            }),
        }
    }

    /// A restart: a new store holding only the durable entries (no hook).
    pub fn reopen(&self) -> Self {
        let threads = lock(&self.inner.threads)
            .iter()
            .map(|(a, t)| {
                let mut t = t.clone();
                t.entries.truncate(t.durable);
                (a.clone(), t)
            })
            .collect();
        Self {
            inner: Arc::new(FakeInner {
                max_tail_bytes: self.inner.max_tail_bytes,
                retry_after: self.inner.retry_after,
                threads: Mutex::new(threads),
                hook: Mutex::new(None),
            }),
        }
    }

    /// Every entry of the thread, durable or not.
    pub fn entries(&self, thread: &Address) -> Vec<LogEntry> {
        self.collect(thread, false)
    }

    /// The thread's durable entries.
    pub fn durable_entries(&self, thread: &Address) -> Vec<LogEntry> {
        self.collect(thread, true)
    }

    fn collect(&self, thread: &Address, durable_only: bool) -> Vec<LogEntry> {
        lock(&self.inner.threads)
            .get(thread)
            .map_or_else(Vec::new, |t| {
                let n = if durable_only {
                    t.durable
                } else {
                    t.entries.len()
                };
                t.entries[..n].iter().map(|(e, _, _)| e.clone()).collect()
            })
    }

    fn run_hook(&self, heads: Vec<SyncedHead>) {
        if heads.is_empty() {
            return;
        }
        let hook = lock(&self.inner.hook).clone();
        if let Some(hook) = hook {
            hook(&heads);
        }
    }

    fn flush_every_thread(&self) -> Vec<SyncedHead> {
        lock(&self.inner.threads)
            .iter_mut()
            .filter_map(|(a, t)| t.flush(a))
            .collect()
    }
}

impl ThreadLogs for FakeLogStore {
    async fn append(&self, thread: &Address, e: NewEntry) -> Result<Appended, StoreError> {
        // Like the real store: an address too long for a log header is
        // refused before the thread exists, so it leaves nothing behind.
        let address_len = thread.to_string().len();
        if u16::try_from(address_len).is_err() {
            return Err(StoreError::TooLarge {
                size: address_len,
                max: usize::from(u16::MAX),
            });
        }
        let mut threads = lock(&self.inner.threads);
        let t = threads.entry(thread.clone()).or_default();
        let (seq, prev_hash) = t.head(thread);
        let entry = LogEntry {
            seq: seq + 1,
            prev_hash,
            time_ms: now_ms(),
            cause: e.cause,
            actor: e.actor,
            kind: e.kind,
            taint: e.taint,
            payload: e.payload,
        };
        let (bytes, hash) = frame::encode_frame(&entry)?;
        let tail = t.tail_bytes();
        if tail > 0 && tail + bytes.len() > self.inner.max_tail_bytes {
            return Err(StoreError::Busy {
                retry_after: self.inner.retry_after,
            });
        }
        t.entries.push((entry, hash, bytes.len()));
        Ok(Appended { seq: seq + 1, hash })
    }

    async fn head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        Ok(lock(&self.inner.threads)
            .get(thread)
            .map_or_else(|| (0, genesis_hash(thread)), |t| t.head(thread)))
    }

    async fn durable_head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        Ok(lock(&self.inner.threads)
            .get(thread)
            .map_or_else(|| (0, genesis_hash(thread)), |t| t.durable_head(thread)))
    }

    async fn durable_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        let flushed = self.flush_every_thread();
        self.run_hook(flushed);
        Ok(lock(&self.inner.threads)
            .iter()
            .filter(|(_, t)| t.durable > 0)
            .map(|(a, t)| {
                let (seq, hash) = t.durable_head(a);
                SyncedHead {
                    address: a.clone(),
                    seq,
                    hash,
                }
            })
            .collect())
    }

    async fn flush(&self, thread: &Address) -> Result<(), StoreError> {
        let head = lock(&self.inner.threads)
            .get_mut(thread)
            .and_then(|t| t.flush(thread));
        self.run_hook(head.into_iter().collect());
        Ok(())
    }

    async fn flush_all(&self) -> Result<(), StoreError> {
        let heads = self.flush_every_thread();
        self.run_hook(heads);
        Ok(())
    }

    async fn verify(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        let threads = lock(&self.inner.threads);
        let mut at = ChainStart::genesis(thread);
        for (e, h, _) in threads.get(thread).map_or(&[][..], |t| &t.entries[..]) {
            if e.seq != at.seq + 1 || e.prev_hash != at.hash {
                return Err(StoreError::BadChain { seq: at.seq + 1 });
            }
            let (_, hash) = frame::encode_frame(e)?;
            if hash != *h {
                return Err(StoreError::HashMismatch { seq: e.seq });
            }
            at = ChainStart { seq: e.seq, hash };
        }
        Ok((at.seq, at.hash))
    }

    fn set_sync_hook(&self, hook: SyncHook) {
        *lock(&self.inner.hook) = Some(hook);
    }
}

/// The real [`LogStore`] on a temp dir, for the contract suite: the
/// default options, but a sync window of an hour, so only `flush` makes
/// entries durable.
pub struct RealLogs {
    // Field order matters: the store (and its LOCK file) goes before the dir.
    store: LogStore,
    dir: TempDir,
}

impl RealLogs {
    fn options() -> LogOptions {
        LogOptions {
            sync_window: Duration::from_secs(3600),
            ..LogOptions::from(&StoreConfig::new(""))
        }
    }
}

impl LogHarness for RealLogs {
    type Logs = LogStore;

    fn open() -> Result<Self, StoreError> {
        let dir = TempDir::new()?;
        let store = LogStore::open(dir.path(), Self::options())?;
        Ok(Self { store, dir })
    }

    fn logs(&self) -> &LogStore {
        &self.store
    }

    fn max_tail(&self) -> usize {
        Self::options().max_tail_bytes
    }

    fn sync_window(&self) -> Duration {
        Self::options().sync_window
    }

    fn reopen(self) -> Result<Self, StoreError> {
        let Self { store, dir } = self;
        drop(store);
        let store = LogStore::open(dir.path(), Self::options())?;
        Ok(Self { store, dir })
    }

    fn durable_entries(&self, thread: &Address) -> Result<Vec<LogEntry>, StoreError> {
        let path = self.store.path_for(thread);
        let Some(header) = frame::read_header(&path)? else {
            return Ok(Vec::new());
        };
        let scan = frame::scan_file(
            &path,
            header.len,
            None,
            ChainStart::genesis(thread),
            Some(0),
            usize::MAX,
        )?;
        Ok(scan.entries.into_iter().map(|s| s.entry).collect())
    }
}

/// [`fake_log_store`] as a harness for the contract suite.
pub struct FakeLogs(FakeLogStore);

impl LogHarness for FakeLogs {
    type Logs = FakeLogStore;

    fn open() -> Result<Self, StoreError> {
        Ok(Self(fake_log_store()))
    }

    fn logs(&self) -> &FakeLogStore {
        &self.0
    }

    fn max_tail(&self) -> usize {
        self.0.inner.max_tail_bytes
    }

    fn sync_window(&self) -> Duration {
        self.0.inner.retry_after
    }

    fn reopen(self) -> Result<Self, StoreError> {
        Ok(Self(self.0.reopen()))
    }

    fn durable_entries(&self, thread: &Address) -> Result<Vec<LogEntry>, StoreError> {
        Ok(self.0.durable_entries(thread))
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
