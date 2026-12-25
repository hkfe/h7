//! One append-only, hash-chained log file per thread (spec 6), promoted from
//! the spike store (PR #997).
//!
//! `append` touches only memory and returns at once: 0 syncs on the send
//! path. A background syncer writes and fsyncs each dirty thread at most
//! once per sync window; `flush` forces one thread (before a tool runs, at
//! turn end). Threads load lazily from their last confirmed checkpoint, so
//! opening a home with many cold threads reads no log, and a wake reads only
//! the end of one file (Task 11 measures both on the devbox). One writer per
//! directory (`<dir>/LOCK`). Each file starts with a header naming its
//! thread, so the thread index can be rebuilt from the files.

mod sync;

use std::collections::{HashMap, VecDeque};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{Notify, OnceCell};

use crate::atomic;
use crate::config::StoreConfig;
use crate::error::StoreError;
use crate::frame::{self, ChainStart, Checkpoint, StoredEntry};
use crate::kernel::{Address, Bytes, Hash, LogEntry, MsgId, genesis_hash};

/// How long `open` waits for a just-dropped store on the same directory.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// What a caller appends; the store stamps `seq`, `prev_hash` and `time_ms`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEntry {
    pub actor: Address,
    pub kind: String,
    pub cause: Option<MsgId>,
    pub taint: u32,
    pub payload: Bytes,
}

impl NewEntry {
    pub fn new(actor: Address, kind: impl Into<String>, payload: impl Into<Bytes>) -> Self {
        Self {
            actor,
            kind: kind.into(),
            cause: None,
            taint: 0,
            payload: payload.into(),
        }
    }

    pub fn caused_by(mut self, cause: MsgId) -> Self {
        self.cause = Some(cause);
        self
    }

    pub fn with_taint(mut self, taint: u32) -> Self {
        self.taint = taint;
        self
    }
}

/// Where an append landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appended {
    pub seq: u64,
    pub hash: Hash,
}

/// A thread's new durable head, given to the sync hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncedHead {
    pub address: Address,
    pub seq: u64,
    pub hash: Hash,
}

pub type SyncHook = Arc<dyn Fn(&[SyncedHead]) + Send + Sync>;

#[derive(Clone, Copy, Debug)]
pub struct LogOptions {
    pub sync_window: Duration,
    pub max_tail_bytes: usize,
    pub checkpoint_every: u64,
}

impl From<&StoreConfig> for LogOptions {
    fn from(c: &StoreConfig) -> Self {
        Self {
            sync_window: c.sync_window,
            max_tail_bytes: c.max_tail_bytes,
            checkpoint_every: c.checkpoint_every,
        }
    }
}

/// A cheap, clonable handle to a log directory.
#[derive(Clone)]
pub struct LogStore {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    dir: PathBuf,
    opts: LogOptions,
    wake: Arc<Notify>,
    _lock: File,
    syncs: AtomicU64,
    torn: AtomicU64,
    checkpoint_loads: AtomicU64,
    idx_errors: AtomicU64,
    sync_errors: AtomicU64,
    last_error: Mutex<Option<String>>,
    hook: Mutex<Option<SyncHook>>,
    /// Touched threads, by file id (blake3 of the address string).
    threads: Mutex<HashMap<Hash, Arc<ThreadLog>>>,
    /// Threads with an unsynced tail.
    dirty: Mutex<HashMap<Hash, Arc<ThreadLog>>>,
}

pub(crate) struct ThreadLog {
    id: Hash,
    address: Address,
    path: PathBuf,
    idx: PathBuf,
    /// Where frames start: the header length.
    first: u64,
    state: OnceCell<Mutex<State>>,
    /// Serializes writers of this file (syncer, flush, write_new_log).
    io: tokio::sync::Mutex<()>,
}

pub(crate) struct State {
    head: ChainStart,
    /// Entries up to `durable` are fsynced in the first `durable_end` bytes
    /// (0 = no file yet: the next write starts with the header).
    durable: ChainStart,
    durable_end: u64,
    tail: VecDeque<Pending>,
    tail_bytes: usize,
}

pub(crate) struct Pending {
    entry: LogEntry,
    hash: Hash,
    frame: Bytes,
}

impl Pending {
    fn stored(&self) -> StoredEntry {
        StoredEntry {
            entry: self.entry.clone(),
            hash: self.hash,
            raw: frame::body_of(&self.frame),
        }
    }
}

impl State {
    fn push(&mut self, entry: LogEntry, hash: Hash, frame: Bytes) -> Appended {
        self.head = ChainStart {
            seq: entry.seq,
            hash,
        };
        self.tail_bytes += frame.len();
        self.tail.push_back(Pending { entry, hash, frame });
        Appended {
            seq: self.head.seq,
            hash,
        }
    }
}

/// A read view of one thread for catch-up and snapshots.
#[allow(dead_code)] // `idx`, `first`, `head` and `mark` are read by catch-up (Task 8)
pub(crate) struct View {
    pub path: PathBuf,
    pub idx: PathBuf,
    /// Where frames start (header length).
    pub first: u64,
    pub head: ChainStart,
    pub durable: ChainStart,
    pub durable_end: u64,
    /// Tail entries with seq > `after`.
    pub tail: Vec<StoredEntry>,
    /// Hash of entry #`after` when it is in the tail.
    pub mark: Option<Hash>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn file_id(thread: &Address) -> Hash {
    Hash::of(thread.to_string().as_bytes())
}

fn lock_dir(dir: &Path) -> Result<File, StoreError> {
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
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(StoreError::Locked {
                    path: dir.to_path_buf(),
                });
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// What loading a thread found.
#[derive(Default)]
struct Loaded {
    scan: frame::Scan,
    from_checkpoint: bool,
    idx_error: bool,
    torn_header: bool,
}

/// Scans a thread's log from its newest checkpoint that a following frame
/// confirms, else from the first frame. A sidecar that contradicts the log
/// is deleted. No file, or only a torn first write, is an empty thread.
fn load_scan(path: &Path, idx: &Path, thread: &Address) -> Result<Loaded, StoreError> {
    let genesis = ChainStart::genesis(thread);
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e.into()),
    };
    let mut out = Loaded {
        scan: frame::Scan {
            head: genesis,
            ..frame::Scan::default()
        },
        ..Loaded::default()
    };
    let Some(header) = frame::read_header(path)? else {
        out.torn_header = len > 0;
        return Ok(out);
    };
    if header.address != thread.to_string() {
        return Err(StoreError::Corrupt {
            path: path.to_path_buf(),
            offset: 0,
        });
    }
    let cps = frame::read_checkpoints(idx).unwrap_or_else(|_| {
        out.idx_error = true;
        Vec::new()
    });
    let mut max_end = len;
    while let Some(cp) =
        frame::best_checkpoint(&cps, u64::MAX, max_end).filter(|cp| cp.end > header.len)
    {
        match frame::scan_file(path, cp.end, None, cp.start(), None, usize::MAX) {
            Ok(scan) if scan.head.seq > cp.seq => {
                out.scan = scan;
                out.from_checkpoint = true;
                return Ok(out);
            }
            // Nothing after it confirms the record: try an older one.
            Ok(_) => max_end = cp.end - 1,
            Err(_) => {
                let _ = std::fs::remove_file(idx);
                break;
            }
        }
    }
    out.scan = frame::scan_file(path, header.len, None, genesis, None, usize::MAX)?;
    Ok(out)
}

/// Every log file in `dir` with its durable head (blocking).
fn heads_on_disk(dir: &Path) -> Result<Vec<SyncedHead>, StoreError> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "log") {
            continue;
        }
        let Some(header) = frame::read_header(&path)? else {
            continue;
        };
        let address: Address = header.address.parse().map_err(|_| StoreError::Corrupt {
            path: path.clone(),
            offset: 0,
        })?;
        let got = load_scan(&path, &path.with_extension("idx"), &address)?;
        if got.scan.head.seq > 0 {
            out.push(SyncedHead {
                address,
                seq: got.scan.head.seq,
                hash: got.scan.head.hash,
            });
        }
    }
    Ok(out)
}

impl LogStore {
    /// Opens (creating) the log directory. Needs a tokio runtime: it spawns
    /// the syncer, which stops when the last handle is dropped. Dropping
    /// without `flush_all` loses at most one window. Blocks the calling
    /// thread for up to 2 s while a just-dropped store releases the lock:
    /// call it at startup (or inside `spawn_blocking`).
    pub fn open(dir: &Path, opts: LogOptions) -> Result<Self, StoreError> {
        let rt = tokio::runtime::Handle::try_current().map_err(StoreError::from_task)?;
        let opts = LogOptions {
            sync_window: opts.sync_window.max(Duration::from_millis(1)),
            ..opts
        };
        std::fs::create_dir_all(dir)?;
        let lock = lock_dir(dir)?;
        atomic::remove_temps(dir, |name| name.ends_with(".log"));
        let wake = Arc::new(Notify::new());
        let inner = Arc::new(Inner {
            dir: dir.to_path_buf(),
            opts,
            wake: wake.clone(),
            _lock: lock,
            syncs: AtomicU64::new(0),
            torn: AtomicU64::new(0),
            checkpoint_loads: AtomicU64::new(0),
            idx_errors: AtomicU64::new(0),
            sync_errors: AtomicU64::new(0),
            last_error: Mutex::new(None),
            hook: Mutex::new(None),
            threads: Mutex::new(HashMap::new()),
            dirty: Mutex::new(HashMap::new()),
        });
        sync::spawn_syncer(&rt, Arc::downgrade(&inner), wake, opts.sync_window);
        Ok(Self { inner })
    }

    pub fn set_sync_hook(&self, hook: SyncHook) {
        *lock(&self.inner.hook) = Some(hook);
    }

    pub async fn append(&self, thread: &Address, e: NewEntry) -> Result<Appended, StoreError> {
        let t = self.inner.thread(thread);
        let st = self.inner.load(&t).await?;
        let out = {
            let mut s = lock(st);
            let entry = LogEntry {
                seq: s.head.seq + 1,
                prev_hash: s.head.hash,
                time_ms: now_ms(),
                cause: e.cause,
                actor: e.actor,
                kind: e.kind,
                taint: e.taint,
                payload: e.payload,
            };
            let (frame, hash) = frame::encode_frame(&entry)?;
            self.inner.check_room(&s, frame.len())?;
            s.push(entry, hash, Bytes::from(frame))
        };
        self.inner.mark_dirty(t);
        Ok(out)
    }

    /// Writes the whole log of a thread that has no entries, atomically (temp
    /// file, fsync, rename, folder fsync). `entries` must chain from #1. A
    /// failure leaves no log, so the caller can run it again. The whole log
    /// is built in memory first. The caller must not append to the thread
    /// meanwhile; if an append raced in, the file is removed and `NotEmpty`
    /// returned.
    #[allow(dead_code)] // used by import (Task 9)
    pub(crate) async fn write_new_log(
        &self,
        thread: &Address,
        entries: Vec<LogEntry>,
    ) -> Result<Appended, StoreError> {
        let t = self.inner.thread(thread);
        let st = self.inner.load(&t).await?;
        let _io = t.io.lock().await;
        let not_empty = || StoreError::NotEmpty {
            thread: thread.to_string(),
        };
        if lock(st).head.seq != 0 {
            return Err(not_empty());
        }
        if entries.is_empty() {
            return Ok(Appended {
                seq: 0,
                hash: genesis_hash(thread),
            });
        }
        let every = self.inner.opts.checkpoint_every.max(1);
        let mut bytes = frame::encode_header(&t.address.to_string())?;
        let mut cps = Vec::new();
        let mut at = ChainStart::genesis(thread);
        for e in &entries {
            if e.seq != at.seq + 1 || e.prev_hash != at.hash {
                return Err(StoreError::BadChain { seq: at.seq + 1 });
            }
            let (f, h) = frame::encode_frame(e)?;
            bytes.extend_from_slice(&f);
            at = ChainStart {
                seq: e.seq,
                hash: h,
            };
            if e.seq.is_multiple_of(every) {
                cps.push(Checkpoint {
                    seq: e.seq,
                    end: bytes.len() as u64,
                    hash: h,
                });
            }
        }
        let end = bytes.len() as u64;
        let (path, idx) = (t.path.clone(), t.idx.clone());
        let idx_ok = tokio::task::spawn_blocking(move || -> Result<bool, StoreError> {
            if std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
                // A torn first write: keep its bytes aside, like any torn tail.
                frame::write_frames(&path, 0, &[])?;
            }
            atomic::write(&path, &bytes)?;
            if let Some(dir) = path.parent() {
                atomic::sync_dir(dir)?;
            }
            let _ = std::fs::remove_file(&idx);
            Ok(frame::append_checkpoints(&idx, &cps).is_ok())
        })
        .await
        .map_err(StoreError::from_task)??;
        self.inner.syncs.fetch_add(1, Ordering::Relaxed);
        if !idx_ok {
            self.inner.idx_errors.fetch_add(1, Ordering::Relaxed);
        }
        let raced = {
            let mut s = lock(st);
            if s.head.seq != 0 {
                true
            } else {
                s.head = at;
                s.durable = at;
                s.durable_end = end;
                false
            }
        };
        if raced {
            let _ = std::fs::remove_file(&t.path);
            let _ = std::fs::remove_file(&t.idx);
            return Err(not_empty());
        }
        self.inner
            .run_hook(vec![SyncedHead {
                address: t.address.clone(),
                seq: at.seq,
                hash: at.hash,
            }])
            .await;
        Ok(Appended {
            seq: at.seq,
            hash: at.hash,
        })
    }

    pub async fn head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        let Some(t) = self.inner.existing(thread) else {
            return Ok((0, genesis_hash(thread)));
        };
        let s = lock(self.inner.load(&t).await?);
        Ok((s.head.seq, s.head.hash))
    }

    /// The head a crash right now would keep.
    pub async fn durable_head(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        let Some(t) = self.inner.existing(thread) else {
            return Ok((0, genesis_hash(thread)));
        };
        let s = lock(self.inner.load(&t).await?);
        Ok((s.durable.seq, s.durable.hash))
    }

    /// Every thread with a log file and its durable head, read from the files
    /// (headers name the threads; each log is read from its last checkpoint).
    /// Blocking, and it does not see unsynced tails: Task 10 calls it at open,
    /// before any thread is loaded, to rebuild a missing thread index.
    pub fn disk_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        heads_on_disk(&self.inner.dir)
    }

    /// [`Self::disk_heads`] after flushing every loaded thread, on a blocking thread.
    pub async fn durable_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        self.flush_all().await?;
        let dir = self.inner.dir.clone();
        tokio::task::spawn_blocking(move || heads_on_disk(&dir))
            .await
            .map_err(StoreError::from_task)?
    }

    /// Forces the thread's tail to disk now.
    pub async fn flush(&self, thread: &Address) -> Result<(), StoreError> {
        let t = lock(&self.inner.threads).get(&file_id(thread)).cloned();
        let Some(t) = t else {
            return Ok(());
        };
        if let Some(head) = sync::sync_thread(&self.inner, &t).await? {
            self.inner.run_hook(vec![head]).await;
        }
        Ok(())
    }

    /// Forces every loaded thread's tail to disk (clean shutdown, tests).
    pub async fn flush_all(&self) -> Result<(), StoreError> {
        let all: Vec<_> = lock(&self.inner.threads).values().cloned().collect();
        let (heads, err) = sync::sync_many(&self.inner, all).await;
        self.inner.run_hook(heads).await;
        err.map_or(Ok(()), Err)
    }

    /// Scans and verifies the whole file (header included) and the tail
    /// (by raw bytes); returns the head.
    pub async fn verify(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        let genesis = ChainStart::genesis(thread);
        let Some(view) = self.view(thread, 0).await? else {
            return Ok((0, genesis.hash));
        };
        let (path, first, end, address) = (
            view.path.clone(),
            view.first,
            view.durable_end,
            thread.to_string(),
        );
        let scan = if end == 0 {
            frame::Scan {
                head: genesis,
                ..frame::Scan::default()
            }
        } else {
            tokio::task::spawn_blocking(move || {
                match frame::read_header(&path)? {
                    Some(h) if h.address == address && h.len == first => {}
                    _ => {
                        return Err(StoreError::Corrupt {
                            path: path.clone(),
                            offset: 0,
                        });
                    }
                }
                frame::scan_file(&path, first, Some(end), genesis, None, usize::MAX)
            })
            .await
            .map_err(StoreError::from_task)??
        };
        if scan.head != view.durable || scan.end != end {
            return Err(StoreError::Corrupt {
                path: view.path,
                offset: scan.end,
            });
        }
        let head = frame::verify_stored(view.durable, &view.tail)?;
        Ok((head.seq, head.hash))
    }

    pub(crate) async fn view(
        &self,
        thread: &Address,
        after: u64,
    ) -> Result<Option<View>, StoreError> {
        let Some(t) = self.inner.existing(thread) else {
            return Ok(None);
        };
        let s = lock(self.inner.load(&t).await?);
        Ok(Some(View {
            path: t.path.clone(),
            idx: t.idx.clone(),
            first: t.first,
            head: s.head,
            durable: s.durable,
            durable_end: s.durable_end,
            tail: s
                .tail
                .iter()
                .filter(|p| p.entry.seq > after)
                .map(Pending::stored)
                .collect(),
            mark: s.tail.iter().find(|p| p.entry.seq == after).map(|p| p.hash),
        }))
    }

    /// Drops an idle thread's memory (call when its actor parks). False if
    /// it has a pending tail or is in use.
    pub fn evict(&self, thread: &Address) -> bool {
        let id = file_id(thread);
        let mut threads = lock(&self.inner.threads);
        let Some(t) = threads.get(&id) else {
            return false;
        };
        if !t.state.get().is_none_or(|st| lock(st).tail.is_empty()) {
            return false;
        }
        // Lock order: threads, then dirty.
        let mut dirty = lock(&self.inner.dirty);
        let held = 1 + usize::from(dirty.contains_key(&id));
        if Arc::strong_count(t) != held {
            return false;
        }
        dirty.remove(&id);
        threads.remove(&id);
        true
    }

    pub fn loaded_threads(&self) -> usize {
        lock(&self.inner.threads).len()
    }

    /// fsyncs done so far (data, torn-tail copies, directories, new logs).
    pub fn syncs(&self) -> u64 {
        self.inner.syncs.load(Ordering::Relaxed)
    }

    pub fn torn_tails(&self) -> u64 {
        self.inner.torn.load(Ordering::Relaxed)
    }

    /// Loads that started at a checkpoint instead of the first frame.
    pub fn checkpoint_loads(&self) -> u64 {
        self.inner.checkpoint_loads.load(Ordering::Relaxed)
    }

    /// Sidecar reads and writes that failed (a cache: they only cost speed).
    pub fn idx_errors(&self) -> u64 {
        self.inner.idx_errors.load(Ordering::Relaxed)
    }

    /// Background sync passes that failed (each is retried next tick).
    pub fn sync_errors(&self) -> u64 {
        self.inner.sync_errors.load(Ordering::Relaxed)
    }

    pub fn last_sync_error(&self) -> Option<String> {
        lock(&self.inner.last_error).clone()
    }

    /// `<dir>/<hex(blake3(address))>.log`.
    pub fn path_for(&self, thread: &Address) -> PathBuf {
        self.inner.path_of(&file_id(thread), "log")
    }
}

impl Inner {
    /// `<dir>/<64 hex>.<ext>` (`Hash` displays as lowercase hex).
    fn path_of(&self, id: &Hash, ext: &str) -> PathBuf {
        self.dir.join(format!("{id}.{ext}"))
    }

    fn thread(&self, addr: &Address) -> Arc<ThreadLog> {
        let id = file_id(addr);
        lock(&self.threads)
            .entry(id)
            .or_insert_with(|| {
                Arc::new(ThreadLog {
                    id,
                    address: addr.clone(),
                    path: self.path_of(&id, "log"),
                    idx: self.path_of(&id, "idx"),
                    first: frame::header_len(&addr.to_string()),
                    state: OnceCell::new(),
                    io: tokio::sync::Mutex::new(()),
                })
            })
            .clone()
    }

    /// The thread if touched or on disk; `None` costs no memory.
    fn existing(&self, addr: &Address) -> Option<Arc<ThreadLog>> {
        let id = file_id(addr);
        if let Some(t) = lock(&self.threads).get(&id) {
            return Some(t.clone());
        }
        self.path_of(&id, "log").exists().then(|| self.thread(addr))
    }

    /// Loads (once) the thread's state. A failed load is not cached.
    async fn load<'a>(&self, t: &'a ThreadLog) -> Result<&'a Mutex<State>, StoreError> {
        t.state
            .get_or_try_init(|| async {
                let (path, idx, address) = (t.path.clone(), t.idx.clone(), t.address.clone());
                let got = tokio::task::spawn_blocking(move || load_scan(&path, &idx, &address))
                    .await
                    .map_err(StoreError::from_task)??;
                if got.scan.torn || got.torn_header {
                    self.torn.fetch_add(1, Ordering::Relaxed);
                }
                if got.from_checkpoint {
                    self.checkpoint_loads.fetch_add(1, Ordering::Relaxed);
                }
                if got.idx_error {
                    self.idx_errors.fetch_add(1, Ordering::Relaxed);
                }
                Ok::<_, StoreError>(Mutex::new(State {
                    head: got.scan.head,
                    durable: got.scan.head,
                    durable_end: got.scan.end,
                    tail: VecDeque::new(),
                    tail_bytes: 0,
                }))
            })
            .await
    }

    fn check_room(&self, s: &State, add: usize) -> Result<(), StoreError> {
        if !s.tail.is_empty() && s.tail_bytes + add > self.opts.max_tail_bytes {
            self.wake.notify_one();
            return Err(StoreError::Busy {
                retry_after: self.opts.sync_window,
            });
        }
        Ok(())
    }

    fn mark_dirty(&self, t: Arc<ThreadLog>) {
        lock(&self.dirty).insert(t.id, t);
    }

    fn note_error(&self, e: &StoreError) {
        self.sync_errors.fetch_add(1, Ordering::Relaxed);
        *lock(&self.last_error) = Some(format!("{}: {e}", e.code()));
    }

    /// Gives new durable heads to the hook, on a blocking thread.
    pub(crate) async fn run_hook(&self, heads: Vec<SyncedHead>) {
        if heads.is_empty() {
            return;
        }
        let Some(hook) = lock(&self.hook).clone() else {
            return;
        };
        if let Err(e) = tokio::task::spawn_blocking(move || hook(&heads)).await {
            self.note_error(&StoreError::from_task(format!("sync hook: {e}")));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::kernel::hash_entry;

    fn entry(seq: u64, prev: Hash) -> LogEntry {
        LogEntry {
            seq,
            prev_hash: prev,
            time_ms: 5,
            cause: None,
            actor: "h7://o/n/user/1".parse().unwrap(),
            kind: "k".into(),
            taint: 0,
            payload: Bytes::from(vec![seq as u8]),
        }
    }

    #[tokio::test]
    async fn a_new_log_is_written_whole_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let o = LogOptions {
            sync_window: Duration::from_secs(3600),
            max_tail_bytes: 1 << 20,
            checkpoint_every: 2,
        };
        let s = LogStore::open(dir.path(), o).unwrap();
        let a: Address = "h7://o/n/thread/1".parse().unwrap();
        let g = genesis_hash(&a);
        assert!(matches!(
            s.write_new_log(&a, vec![entry(2, g)]).await,
            Err(StoreError::BadChain { seq: 1 })
        ));
        assert!(matches!(
            s.write_new_log(&a, vec![entry(1, Hash([0; 32]))]).await,
            Err(StoreError::BadChain { seq: 1 })
        ));
        assert!(!s.path_for(&a).exists());
        assert_eq!(
            s.write_new_log(&a, vec![]).await.unwrap(),
            Appended { seq: 0, hash: g }
        );
        let e1 = entry(1, g);
        let e2 = entry(2, hash_entry(&e1));
        let e3 = entry(3, hash_entry(&e2));
        let got = s
            .write_new_log(&a, vec![e1.clone(), e2, e3.clone()])
            .await
            .unwrap();
        assert_eq!(
            got,
            Appended {
                seq: 3,
                hash: hash_entry(&e3)
            }
        );
        assert!(matches!(
            s.write_new_log(&a, vec![e1]).await,
            Err(StoreError::NotEmpty { .. })
        ));
        assert_eq!(s.durable_head(&a).await.unwrap(), (3, hash_entry(&e3)));
        assert_eq!(
            s.append(&a, NewEntry::new(a.clone(), "k", Bytes::new()))
                .await
                .unwrap()
                .seq,
            4
        );
        let v = s.view(&a, 2).await.unwrap().unwrap();
        assert_eq!(v.tail.iter().map(|e| e.entry.seq).collect::<Vec<_>>(), [4]);
        assert_eq!(v.tail[0].hash, Hash::of(&v.tail[0].raw));
        assert_eq!(v.mark, None, "#2 is in the file, not the tail");
        assert_eq!(
            (v.head.seq, v.durable.seq, v.first),
            (4, 3, frame::header_len(&a.to_string()))
        );
        assert_eq!(frame::read_checkpoints(&v.idx).unwrap().len(), 1, "#2");
        s.flush(&a).await.unwrap();
        assert_eq!(s.verify(&a).await.unwrap().0, 4);
        assert!(
            s.view(&"h7://o/n/thread/2".parse().unwrap(), 0)
                .await
                .unwrap()
                .is_none()
        );
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    }
}
