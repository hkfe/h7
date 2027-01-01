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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{Notify, OnceCell};
use tokio::time::Instant;

use crate::atomic;
use crate::config::StoreConfig;
use crate::error::StoreError;
use crate::frame::{self, ChainStart, Checkpoint, StoredEntry};
use crate::kernel::{Address, Bytes, Hash, LogEntry, MsgId, genesis_hash};

/// How long `open` waits for a just-dropped store on the same directory.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// The longest a thread whose background sync keeps failing waits between
/// tries (the wait doubles from one sync window up to this).
const MAX_BACKOFF: Duration = Duration::from_secs(5);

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
    bad_logs: AtomicU64,
    last_bad_log: Mutex<Option<String>>,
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
    /// Serializes writers of this file (syncer, flush, write_new_log). The
    /// guard moves into the blocking write, so a cancelled `flush` cannot
    /// let a second writer in while the first is still writing.
    io: Arc<tokio::sync::Mutex<()>>,
    /// When the syncer may try this thread again after a failed sync.
    retry: Mutex<Backoff>,
}

/// Per-thread retry delay after failed background syncs.
#[derive(Default)]
pub(crate) struct Backoff {
    until: Option<Instant>,
    delay: Duration,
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

/// One unsynced entry. It holds the payload twice (decoded in `entry`,
/// encoded in `frame`) while `tail_bytes` counts only the frame, so a full
/// tail uses up to about 2x `max_tail_bytes` of memory.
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
pub(crate) struct View {
    pub path: PathBuf,
    pub idx: PathBuf,
    /// Where frames start (header length).
    pub first: u64,
    pub head: ChainStart,
    pub durable: ChainStart,
    pub durable_end: u64,
    /// Tail entries with seq > `after` (at most `max + 1` of them).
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

/// Whether a running server has the store of `home` open.
pub fn in_use(home: &Path) -> bool {
    let lock = crate::StoreConfig::new(home).logs_dir().join("LOCK");
    // Only opened to look: nothing is made in a home without a store.
    let file = File::options().write(true).open(lock);
    file.is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
}

fn lock_dir(dir: &Path) -> Result<File, StoreError> {
    let path = dir.join("LOCK");
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    // Wall-clock time: open blocks its thread while it waits, so a paused
    // tokio clock would never move.
    let until = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(TryLockError::WouldBlock) if std::time::Instant::now() < until => {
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

/// After a successful sync: the thread's next failure waits one window.
fn backoff_clear(t: &ThreadLog) {
    *lock(&t.retry) = Backoff::default();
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

/// Every log file in `dir` with its durable head (blocking), and the logs
/// that could not be read. One damaged log must not hide the others (a
/// rebuild of the thread index goes through here), so a file whose header,
/// name or frames are bad is skipped and reported, not fatal.
fn heads_on_disk(dir: &Path) -> Result<(Vec<SyncedHead>, Vec<String>), StoreError> {
    let mut out = Vec::new();
    let mut bad = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(e) => {
                bad.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        if path.extension().is_none_or(|e| e != "log") {
            continue;
        }
        match head_of_file(&path) {
            Ok(Some(head)) => out.push(head),
            Ok(None) => {}
            Err(e) => bad.push(format!("{}: {}: {e}", path.display(), e.code())),
        }
    }
    Ok((out, bad))
}

/// The durable head of one log file; `None` for an empty or torn-header
/// file. The header must name the thread whose file id is the file's name.
fn head_of_file(path: &Path) -> Result<Option<SyncedHead>, StoreError> {
    let corrupt = || StoreError::Corrupt {
        path: path.to_path_buf(),
        offset: 0,
    };
    let Some(header) = frame::read_header(path)? else {
        return Ok(None);
    };
    let address: Address = header.address.parse().map_err(|_| corrupt())?;
    let stem = path.file_stem().and_then(|s| s.to_str());
    if stem != Some(file_id(&address).to_string().as_str()) {
        return Err(corrupt());
    }
    let got = load_scan(path, &path.with_extension("idx"), &address)?;
    Ok((got.scan.head.seq > 0).then_some(SyncedHead {
        address,
        seq: got.scan.head.seq,
        hash: got.scan.head.hash,
    }))
}

impl LogStore {
    /// Opens (creating) the log directory. Needs a tokio runtime: it spawns
    /// the syncer, which stops when the last handle is dropped. Dropping
    /// without `flush_all` loses at most one window. Blocks the calling
    /// thread for up to 2 s while a just-dropped store releases the lock:
    /// call it at startup (or inside `spawn_blocking`). A dropped store's
    /// background writes run on blocking threads and hold the lock only
    /// until they end, so this works on a current-thread runtime too.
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
            bad_logs: AtomicU64::new(0),
            last_bad_log: Mutex::new(None),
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

    /// `TooLarge` when the thread's address is too long for a log header:
    /// no sync could ever write such a thread, so its tail would stay dirty.
    pub async fn append(&self, thread: &Address, e: NewEntry) -> Result<Appended, StoreError> {
        // Checked before `thread()`, so a refused address leaves no entry.
        let address_len = thread.to_string().len();
        if u16::try_from(address_len).is_err() {
            return Err(StoreError::TooLarge {
                size: address_len,
                max: usize::from(u16::MAX),
            });
        }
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
    pub(crate) async fn write_new_log(
        &self,
        thread: &Address,
        entries: Vec<LogEntry>,
    ) -> Result<Appended, StoreError> {
        let t = self.inner.thread(thread);
        let st = self.inner.load(&t).await?;
        let io = t.io.clone().lock_owned().await;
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
        let (inner, t2) = (self.inner.clone(), t.clone());
        // The write and the state update run to the end on a blocking thread,
        // holding `io`, even if this future is dropped.
        let raced = tokio::task::spawn_blocking(move || -> Result<bool, StoreError> {
            let _io = io;
            let (path, idx) = (&t2.path, &t2.idx);
            let mut syncs = 0;
            if std::fs::metadata(path).is_ok_and(|m| m.len() > 0) {
                // A torn first write: keep its bytes aside, like any torn tail.
                syncs += frame::write_frames(path, 0, &[])?;
            }
            atomic::write(path, &bytes)?;
            syncs += 1;
            if let Some(dir) = path.parent() {
                atomic::sync_dir(dir)?;
                syncs += u64::from(cfg!(unix));
            }
            inner.syncs.fetch_add(syncs, Ordering::Relaxed);
            let _ = std::fs::remove_file(idx);
            if frame::append_checkpoints(idx, &cps).is_err() {
                inner.idx_errors.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(st) = t2.state.get() {
                let mut s = lock(st);
                if s.head.seq != 0 {
                    // An append raced in: its tail will write the file anew.
                    drop(s);
                    let _ = std::fs::remove_file(path);
                    let _ = std::fs::remove_file(idx);
                    return Ok(true);
                }
                s.head = at;
                s.durable = at;
                s.durable_end = end;
            }
            Ok(false)
        })
        .await
        .map_err(StoreError::from_task)??;
        if raced {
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
    /// before any thread is loaded, to rebuild a missing thread index. A log
    /// that cannot be read is skipped and counted in [`Self::bad_logs`].
    pub fn disk_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        let (heads, bad) = heads_on_disk(&self.inner.dir)?;
        self.inner.note_bad_logs(bad);
        Ok(heads)
    }

    /// [`Self::disk_heads`] after flushing every loaded thread, on a blocking thread.
    pub async fn durable_heads(&self) -> Result<Vec<SyncedHead>, StoreError> {
        self.flush_all().await?;
        let dir = self.inner.dir.clone();
        let (heads, bad) = tokio::task::spawn_blocking(move || heads_on_disk(&dir))
            .await
            .map_err(StoreError::from_task)??;
        self.inner.note_bad_logs(bad);
        Ok(heads)
    }

    /// Forces the thread's tail to disk now.
    pub async fn flush(&self, thread: &Address) -> Result<(), StoreError> {
        let t = lock(&self.inner.threads).get(&file_id(thread)).cloned();
        let Some(t) = t else {
            return Ok(());
        };
        if let Some(head) = sync::sync_thread(&Arc::downgrade(&self.inner), &t).await? {
            self.inner.run_hook(vec![head]).await;
        }
        backoff_clear(&t);
        Ok(())
    }

    /// Forces every loaded thread's tail to disk (clean shutdown, tests).
    pub async fn flush_all(&self) -> Result<(), StoreError> {
        let all: Vec<_> = lock(&self.inner.threads)
            .values()
            .map(sync::Queued::of)
            .collect();
        let (heads, err) = sync::sync_many(&Arc::downgrade(&self.inner), all).await;
        self.inner.run_hook(heads).await;
        err.map_or(Ok(()), Err)
    }

    /// Scans and verifies the whole file (header included) and the tail
    /// (by raw bytes); returns the head.
    pub async fn verify(&self, thread: &Address) -> Result<(u64, Hash), StoreError> {
        let genesis = ChainStart::genesis(thread);
        let Some(view) = self.view(thread, 0, usize::MAX).await? else {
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
        max: usize,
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
                .take(max.saturating_add(1))
                .map(Pending::stored)
                .collect(),
            mark: s.tail.iter().find(|p| p.entry.seq == after).map(|p| p.hash),
        }))
    }

    /// Drops an idle thread's memory (call when its actor parks). False if
    /// it has a pending tail or is in use. A queued or running background
    /// sync does not count as a use, so `flush` then `evict` evicts.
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

    /// True while the thread is held in memory (not evicted, not yet loaded).
    pub fn is_loaded(&self, thread: &Address) -> bool {
        lock(&self.inner.threads).contains_key(&file_id(thread))
    }

    pub fn loaded_threads(&self) -> usize {
        lock(&self.inner.threads).len()
    }

    /// fsyncs done so far (data, torn-tail copies, directories, new logs;
    /// directory fsyncs happen on unix only).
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

    /// Sidecar reads and writes that failed, and sidecar records catch-up
    /// rejected (a cache: they only cost speed).
    pub fn idx_errors(&self) -> u64 {
        self.inner.idx_errors.load(Ordering::Relaxed)
    }

    /// Counts a sidecar that could not be read or held a rejected record.
    pub(crate) fn note_idx_error(&self) {
        self.inner.idx_errors.fetch_add(1, Ordering::Relaxed);
    }

    /// Background sync passes that failed. A failing thread is retried, the
    /// wait doubling from one sync window up to 5 s.
    pub fn sync_errors(&self) -> u64 {
        self.inner.sync_errors.load(Ordering::Relaxed)
    }

    /// The latest background sync error; cleared by the first pass after it
    /// that leaves no thread failing.
    pub fn last_sync_error(&self) -> Option<String> {
        lock(&self.inner.last_error).clone()
    }

    /// Log files [`Self::disk_heads`] skipped because they could not be read
    /// (bad header, a name that does not match the header, bad frames).
    pub fn bad_logs(&self) -> u64 {
        self.inner.bad_logs.load(Ordering::Relaxed)
    }

    /// The path and error of the latest log counted in [`Self::bad_logs`].
    pub fn last_bad_log(&self) -> Option<String> {
        lock(&self.inner.last_bad_log).clone()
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
                    io: Arc::new(tokio::sync::Mutex::new(())),
                    retry: Mutex::new(Backoff::default()),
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

    fn note_bad_logs(&self, bad: Vec<String>) {
        if let Some(last) = bad.last() {
            self.bad_logs.fetch_add(bad.len() as u64, Ordering::Relaxed);
            *lock(&self.last_bad_log) = Some(last.clone());
        }
    }

    /// After a failed background sync: wait one window, then twice as long
    /// after each further failure, up to `MAX_BACKOFF`.
    fn backoff_failed(&self, t: &ThreadLog) {
        let mut b = lock(&t.retry);
        b.delay = (b.delay * 2).clamp(
            self.opts.sync_window,
            MAX_BACKOFF.max(self.opts.sync_window),
        );
        b.until = Some(Instant::now() + b.delay);
    }

    /// Whether the syncer should leave `t` for a later pass.
    fn backing_off(&self, t: &ThreadLog, now: Instant) -> bool {
        lock(&t.retry).until.is_some_and(|u| u > now)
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
        let v = s.view(&a, 2, usize::MAX).await.unwrap().unwrap();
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
            s.view(&"h7://o/n/thread/2".parse().unwrap(), 0, usize::MAX)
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

    #[tokio::test]
    async fn a_new_log_moves_a_torn_first_write_aside() {
        let dir = tempfile::tempdir().unwrap();
        let o = LogOptions {
            sync_window: Duration::from_secs(3600),
            max_tail_bytes: 1 << 20,
            checkpoint_every: 256,
        };
        let s = LogStore::open(dir.path(), o).unwrap();
        let a: Address = "h7://o/n/thread/3".parse().unwrap();
        let torn = frame::encode_header(&a.to_string()).unwrap()[..5].to_vec();
        std::fs::write(s.path_for(&a), &torn).unwrap();
        let e1 = entry(1, genesis_hash(&a));
        let got = s.write_new_log(&a, vec![e1.clone()]).await.unwrap();
        assert_eq!(got.hash, hash_entry(&e1));
        assert_eq!(s.torn_tails(), 1);
        let mut aside = s.path_for(&a).into_os_string();
        aside.push(".torn-0");
        assert_eq!(std::fs::read(aside).unwrap(), torn);
        assert_eq!(s.verify(&a).await.unwrap(), (1, got.hash));
        // Torn copy, its folder entry and the cut file, then the new log and
        // its folder entry; folder fsyncs are unix-only.
        assert_eq!(s.syncs(), if cfg!(unix) { 5 } else { 3 });
    }
}
