//! Spike log store: one append-only, hash-chained file per thread.
//!
//! `append` only touches memory and returns the seq at once (0 syncs on the
//! send path). A background task writes and fsyncs each dirty thread's tail
//! at most once per sync window; `flush` forces it. Threads load lazily: the
//! first touch scans and verifies the thread's file, so opening a store with
//! 100k cold threads is O(1). `scan_heads` measures the eager variant.
//!
//! One writer per directory: `open` takes an exclusive lock on `<dir>/LOCK`
//! (held until the last handle and the syncer let go of the store).

mod segment;
mod sync;

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use spike_core::{Address, BoxFut, Hash, LogStore, pb};
use tokio::sync::{Notify, OnceCell};

/// A thread's unsynced tail never grows past this (one larger entry is
/// still accepted into an empty tail). An append that would pass it
/// returns `StoreError::Busy` at once and wakes the syncer: push back on a
/// slow disk, never block the send path on an fsync, never grow unbounded.
pub const MAX_TAIL_BYTES: usize = 4 << 20;

/// How long `open` waits for a just-dropped store on the same directory
/// (its syncer may be finishing a tick) before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(2);

const ZERO: Hash = [0; 32];

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("hash mismatch at #{seq}")]
    HashMismatch { seq: u64 },
    #[error("#{seq} is past head #{head}")]
    SeqAhead { seq: u64, head: u64 },
    #[error("corrupt log {path} at byte {offset}")]
    Corrupt { path: PathBuf, offset: u64 },
    /// The thread's unsynced tail is full; retry after at most `retry_after`.
    #[error("log busy, retry after {retry_after:?}")]
    Busy { retry_after: Duration },
}

/// A cheap, clonable handle to a log directory.
#[derive(Clone)]
pub struct FileStore {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    dir: PathBuf,
    window: Duration,
    /// Wakes the syncer before its next tick (an append hit Busy).
    wake: Arc<Notify>,
    /// Exclusive lock on `<dir>/LOCK`, released on drop.
    _lock: File,
    syncs: AtomicU64,
    torn: AtomicU64,
    /// Touched threads, keyed by file id (blake3 of the address string).
    threads: Mutex<HashMap<Hash, Arc<ThreadLog>>>,
    /// Threads with an unsynced tail, waiting for the syncer.
    dirty: Mutex<HashMap<Hash, Arc<ThreadLog>>>,
}

pub(crate) struct ThreadLog {
    id: Hash,
    path: PathBuf,
    /// Filled by the first touch (a verified scan of the file).
    state: OnceCell<Mutex<State>>,
    /// Serializes writers of this file (syncer vs explicit flush).
    io: tokio::sync::Mutex<()>,
}

struct State {
    head_seq: u64,
    head_hash: Hash,
    /// Entries `1..=durable_seq` are fsynced in the file's first `durable_bytes`.
    durable_seq: u64,
    durable_bytes: u64,
    /// Every entry after `durable_seq`, oldest first.
    tail: VecDeque<Pending>,
    tail_bytes: usize,
}

struct Pending {
    entry: pb::LogEntry,
    hash: Hash,
    frame: Vec<u8>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl FileStore {
    /// Opens (creating if needed) the log directory `dir`. Needs a tokio
    /// runtime: it spawns the background syncer, which stops when the last
    /// handle is dropped. Dropping without `flush` loses at most one window.
    /// Fails if another live `FileStore` (in any process) holds the directory.
    pub fn open(dir: &Path, sync_window: Duration) -> anyhow::Result<Self> {
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| anyhow::anyhow!("FileStore::open needs a tokio runtime"))?;
        anyhow::ensure!(!sync_window.is_zero(), "sync window must be > 0");
        std::fs::create_dir_all(dir)?;
        let lock = lock_dir(dir)?;
        let wake = Arc::new(Notify::new());
        let inner = Arc::new(Inner {
            dir: dir.to_path_buf(),
            window: sync_window,
            wake: wake.clone(),
            _lock: lock,
            syncs: AtomicU64::new(0),
            torn: AtomicU64::new(0),
            threads: Mutex::new(HashMap::new()),
            dirty: Mutex::new(HashMap::new()),
        });
        sync::spawn_syncer(&rt, Arc::downgrade(&inner), wake, sync_window);
        Ok(Self { inner })
    }

    /// Number of fsyncs done so far (file `sync_data` plus directory syncs).
    pub fn syncs(&self) -> u64 {
        self.inner.syncs.load(Ordering::Relaxed)
    }

    /// Number of torn tails (short final frames) found while loading threads.
    pub fn torn_tails(&self) -> u64 {
        self.inner.torn.load(Ordering::Relaxed)
    }

    /// `<dir>/<hex(blake3(address))>.log`.
    pub fn path_for(&self, thread: &Address) -> PathBuf {
        self.inner.path_of(&file_id(thread))
    }

    /// Eagerly scans and verifies every log file in the directory (the
    /// startup cost lazy loading avoids); returns the number of threads.
    pub fn scan_heads(&self) -> anyhow::Result<usize> {
        let mut n = 0;
        for item in std::fs::read_dir(&self.inner.dir)? {
            let path = item?.path();
            if path.extension().is_some_and(|e| e == "log") {
                segment::scan_file(&path, None, None)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Writes and fsyncs every loaded thread's tail (tests, clean shutdown).
    pub async fn flush_all(&self) -> anyhow::Result<()> {
        let all: Vec<_> = lock(&self.inner.threads).values().cloned().collect();
        sync::sync_many(&self.inner, all).await
    }

    /// Drops the thread's in-memory state if nothing is pending and no one
    /// else holds it (call when its actor parks). Returns whether it did.
    /// The next touch reloads it from the file.
    pub fn evict(&self, thread: &Address) -> bool {
        let id = file_id(thread);
        let mut threads = lock(&self.inner.threads);
        let Some(t) = threads.get(&id) else {
            return false;
        };
        if !t.state.get().is_none_or(|st| lock(st).tail.is_empty()) {
            return false;
        }
        // Lock order: threads, then dirty. With an empty tail a dirty entry
        // is stale (already flushed). Idle means only the maps hold it: no
        // append, sync or read is in flight, and under the map lock no one
        // can take a new clone.
        let mut dirty = lock(&self.inner.dirty);
        let held = 1 + usize::from(dirty.contains_key(&id));
        if Arc::strong_count(t) != held {
            return false;
        }
        dirty.remove(&id);
        threads.remove(&id);
        true
    }

    /// Number of threads currently held in memory.
    pub fn loaded_threads(&self) -> usize {
        lock(&self.inner.threads).len()
    }
}

/// Takes the exclusive lock on `<dir>/LOCK`, waiting up to `LOCK_WAIT`.
fn lock_dir(dir: &Path) -> anyhow::Result<File> {
    let path = dir.join("LOCK");
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    let until = Instant::now() + LOCK_WAIT;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                anyhow::bail!("{} is in use by another FileStore", dir.display())
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

fn file_id(thread: &Address) -> Hash {
    blake3::hash(thread.to_string().as_bytes()).into()
}

impl Inner {
    fn path_of(&self, id: &Hash) -> PathBuf {
        let mut name = String::with_capacity(68);
        for b in id {
            let _ = write!(name, "{b:02x}");
        }
        name.push_str(".log");
        self.dir.join(name)
    }

    /// The thread's log, created in the map if new.
    fn thread(&self, addr: &Address) -> Arc<ThreadLog> {
        let id = file_id(addr);
        let mut threads = lock(&self.threads);
        threads
            .entry(id)
            .or_insert_with(|| {
                Arc::new(ThreadLog {
                    id,
                    path: self.path_of(&id),
                    state: OnceCell::new(),
                    io: tokio::sync::Mutex::new(()),
                })
            })
            .clone()
    }

    /// The thread's log if it was touched or has a file; `None` for a
    /// thread that never existed (so reads of it cost no memory).
    fn existing(&self, addr: &Address) -> Option<Arc<ThreadLog>> {
        let id = file_id(addr);
        if let Some(t) = lock(&self.threads).get(&id) {
            return Some(t.clone());
        }
        if self.path_of(&id).exists() {
            Some(self.thread(addr))
        } else {
            None
        }
    }

    /// Loads (once) the thread's state by scanning its file. A failed load
    /// is not cached: every later call scans and fails again.
    async fn load<'a>(&self, t: &'a ThreadLog) -> anyhow::Result<&'a Mutex<State>> {
        t.state
            .get_or_try_init(|| async {
                let path = t.path.clone();
                let scan =
                    tokio::task::spawn_blocking(move || segment::scan_file(&path, None, None))
                        .await??;
                if scan.torn {
                    self.torn.fetch_add(1, Ordering::Relaxed);
                }
                Ok::<_, anyhow::Error>(Mutex::new(State {
                    head_seq: scan.head_seq,
                    head_hash: scan.head_hash,
                    durable_seq: scan.head_seq,
                    durable_bytes: scan.bytes,
                    tail: VecDeque::new(),
                    tail_bytes: 0,
                }))
            })
            .await
    }

    async fn append(
        self: &Arc<Self>,
        t: Arc<ThreadLog>,
        kind: String,
        cause: Vec<u8>,
        payload: Vec<u8>,
    ) -> anyhow::Result<u64> {
        let st = self.load(&t).await?;
        let seq = {
            let mut s = lock(st);
            let entry = pb::LogEntry {
                seq: s.head_seq + 1,
                prev_hash: s.head_hash.to_vec(),
                time_ms: now_ms(),
                cause,
                actor: String::new(),
                kind,
                taint: 0,
                payload,
            };
            let (frame, hash) = segment::encode_frame(&entry);
            anyhow::ensure!(
                frame.len() <= segment::MAX_ENTRY,
                "entry too large: {} bytes",
                frame.len()
            );
            if !s.tail.is_empty() && s.tail_bytes + frame.len() > MAX_TAIL_BYTES {
                drop(s);
                self.wake.notify_one();
                return Err(StoreError::Busy {
                    retry_after: self.window,
                }
                .into());
            }
            s.head_seq = entry.seq;
            s.head_hash = hash;
            s.tail_bytes += frame.len();
            s.tail.push_back(Pending { entry, hash, frame });
            s.head_seq
        };
        lock(&self.dirty).insert(t.id, t);
        Ok(seq)
    }

    async fn since(
        &self,
        t: Option<Arc<ThreadLog>>,
        seq: u64,
        hash: Hash,
    ) -> anyhow::Result<Vec<pb::LogEntry>> {
        let Some(t) = t else {
            return check_empty(seq, hash);
        };
        let st = self.load(&t).await?;
        // Only the tail entries the caller is missing, plus the hash of #seq
        // if it is in the tail.
        let (head_seq, durable_seq, durable_bytes, tail, tail_mark) = {
            let s = lock(st);
            let tail: Vec<pb::LogEntry> = s
                .tail
                .iter()
                .filter(|p| p.entry.seq > seq)
                .map(|p| p.entry.clone())
                .collect();
            let mark = s.tail.iter().find(|p| p.entry.seq == seq).map(|p| p.hash);
            (s.head_seq, s.durable_seq, s.durable_bytes, tail, mark)
        };
        if seq > head_seq {
            return Err(StoreError::SeqAhead {
                seq,
                head: head_seq,
            }
            .into());
        }
        // Read and verify the whole durable prefix, so tampering anywhere
        // in the file errors (no offset index in the spike); keep only the
        // entries after `seq`.
        let scan = if durable_bytes > 0 {
            let path = t.path.clone();
            tokio::task::spawn_blocking(move || {
                segment::scan_file(&path, Some(durable_bytes), Some(seq))
            })
            .await??
        } else {
            segment::Scan {
                mark: (seq == 0).then_some(ZERO),
                ..Default::default()
            }
        };
        if scan.head_seq != durable_seq {
            return Err(StoreError::Corrupt {
                path: t.path.clone(),
                offset: durable_bytes,
            }
            .into());
        }
        let at = scan.mark.or(tail_mark);
        if at != Some(hash) {
            return Err(StoreError::HashMismatch { seq }.into());
        }
        let mut out: Vec<pb::LogEntry> = scan.entries.into_iter().map(|(e, _)| e).collect();
        out.extend(tail);
        Ok(out)
    }

    async fn head(&self, t: Option<Arc<ThreadLog>>) -> anyhow::Result<(u64, Hash)> {
        let Some(t) = t else {
            return Ok((0, ZERO));
        };
        let s = lock(self.load(&t).await?);
        Ok((s.head_seq, s.head_hash))
    }
}

/// `since` on a thread with no entries at all.
fn check_empty(seq: u64, hash: Hash) -> anyhow::Result<Vec<pb::LogEntry>> {
    if seq > 0 {
        return Err(StoreError::SeqAhead { seq, head: 0 }.into());
    }
    if hash != ZERO {
        return Err(StoreError::HashMismatch { seq: 0 }.into());
    }
    Ok(Vec::new())
}

impl LogStore for FileStore {
    fn append(
        &self,
        thread: &Address,
        kind: &str,
        cause: &[u8],
        payload: Vec<u8>,
    ) -> BoxFut<'_, anyhow::Result<u64>> {
        let t = self.inner.thread(thread);
        let (kind, cause) = (kind.to_string(), cause.to_vec());
        Box::pin(async move { self.inner.append(t, kind, cause, payload).await })
    }

    fn since(
        &self,
        thread: &Address,
        seq: u64,
        hash: Hash,
    ) -> BoxFut<'_, anyhow::Result<Vec<pb::LogEntry>>> {
        let t = self.inner.existing(thread);
        Box::pin(async move { self.inner.since(t, seq, hash).await })
    }

    fn head(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<(u64, Hash)>> {
        let t = self.inner.existing(thread);
        Box::pin(async move { self.inner.head(t).await })
    }

    fn flush(&self, thread: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        let t = lock(&self.inner.threads).get(&file_id(thread)).cloned();
        Box::pin(async move {
            match t {
                Some(t) => sync::sync_thread(&self.inner, &t).await,
                None => Ok(()),
            }
        })
    }
}
