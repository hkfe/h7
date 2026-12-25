//! The store facade: one per server. Opens the logs (taking the home lock),
//! the redb index (rebuilding thread rows from the logs when it is new), the
//! search index and per-workspace blob stores; keeps the index's thread
//! heads current from the logs' sync hook; and names the two points where a
//! thread must be durable. It holds no policy of its own.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::blob::{BlobSpace, BlobStore};
use crate::config::StoreConfig;
use crate::error::StoreError;
use crate::index::{Index, Snapshot, ThreadRow};
use crate::kernel::Address;
use crate::log::{Appended, LogOptions, LogStore, SyncedHead};
use crate::search::{SearchIndex, TantivySearch};

/// Snapshots kept per thread.
const KEEP_SNAPSHOTS: usize = 2;

/// The store: thread logs (the source of truth), the redb index and the
/// search index derived from them, and the blob stores.
pub struct Store {
    cfg: StoreConfig,
    logs: LogStore,
    index: Arc<Index>,
    search: Arc<dyn SearchIndex>,
    blobs: Mutex<HashMap<String, Arc<BlobStore>>>,
    index_errors: Arc<AtomicU64>,
    last_index_error: Arc<Mutex<Option<String>>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn row(address: &Address, seq: u64, hash: crate::kernel::Hash, at: u64) -> ThreadRow {
    ThreadRow {
        address: address.to_string(),
        head_seq: seq,
        head_hash: hash,
        updated_ms: at,
    }
}

fn rows(heads: &[SyncedHead]) -> Vec<ThreadRow> {
    let at = now_ms();
    heads
        .iter()
        .map(|h| row(&h.address, h.seq, h.hash, at))
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    /// Opens (creating) the store under `cfg.home`. Needs a tokio runtime
    /// (the logs spawn their syncer) and blocks: it may wait up to 2 s for
    /// the home lock, opens tantivy and, when the index is new, reads every
    /// log header. Call it at startup or in `spawn_blocking`. A second
    /// server on the same home gets `Locked` before anything else opens.
    pub fn open(cfg: StoreConfig) -> Result<Self, StoreError> {
        // Logs first: their lock makes a second server fail before it
        // touches redb or tantivy (which would fail with their own lock error).
        let logs = LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg))?;
        let search = Arc::new(TantivySearch::open(
            &cfg.search_dir(),
            cfg.search_heap_bytes,
        )?);
        Self::assemble(cfg, logs, search)
    }

    /// [`Self::open`] with another search index (tests, `NullSearch`).
    pub fn open_with_search(
        cfg: StoreConfig,
        search: Arc<dyn SearchIndex>,
    ) -> Result<Self, StoreError> {
        let logs = LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg))?;
        Self::assemble(cfg, logs, search)
    }

    fn assemble(
        cfg: StoreConfig,
        logs: LogStore,
        search: Arc<dyn SearchIndex>,
    ) -> Result<Self, StoreError> {
        std::fs::create_dir_all(cfg.blobs_dir())?;
        let index = Arc::new(Index::open(&cfg.index_path())?);
        if index.was_created() {
            // New file or no heads yet (see `Index::was_created`). No thread
            // is loaded yet, so the files hold every head.
            index.set_heads(&rows(&logs.disk_heads()?))?;
        }
        let index_errors = Arc::new(AtomicU64::new(0));
        let last_index_error = Arc::new(Mutex::new(None));
        // The hook holds the index and the counters, never the logs (no cycle:
        // dropping the store drops the last `Arc<Index>`).
        let (ix, errors, last) = (
            index.clone(),
            index_errors.clone(),
            last_index_error.clone(),
        );
        logs.set_sync_hook(Arc::new(move |heads: &[SyncedHead]| {
            if let Err(e) = ix.set_heads(&rows(heads)) {
                note_error(&errors, &last, &e);
            }
        }));
        Ok(Self {
            cfg,
            logs,
            index,
            search,
            blobs: Mutex::new(HashMap::new()),
            index_errors,
            last_index_error,
        })
    }

    pub fn config(&self) -> &StoreConfig {
        &self.cfg
    }

    pub fn logs(&self) -> &LogStore {
        &self.logs
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    pub fn search(&self) -> &dyn SearchIndex {
        self.search.as_ref()
    }

    /// The blob store of a workspace (every revision shares it) or of
    /// imported data; one per space per process.
    pub fn blobs(&self, space: &BlobSpace) -> Result<Arc<BlobStore>, StoreError> {
        let key = space.key_text();
        let mut map = lock(&self.blobs);
        if let Some(b) = map.get(&key) {
            return Ok(b.clone());
        }
        let b = Arc::new(BlobStore::open(&self.cfg.blobs_dir(), space)?);
        map.insert(key, b.clone());
        Ok(b)
    }

    /// The thread is durable, and its index row current, before a tool runs.
    pub async fn before_tool(&self, thread: &Address) -> Result<(), StoreError> {
        self.flush_point(thread).await
    }

    /// The thread is durable, and its index row current, when a turn ends.
    pub async fn end_turn(&self, thread: &Address) -> Result<(), StoreError> {
        self.flush_point(thread).await
    }

    /// `LogStore::flush`, then makes sure the index row is current. A flush
    /// that finds the tail already written by the background syncer (whose
    /// hook may not have run yet) runs no hook, so the row is checked and,
    /// only in that case, written here. An index failure is counted like the
    /// hook's (the thread is durable either way). No policy: the thread
    /// system decides when to call this.
    async fn flush_point(&self, thread: &Address) -> Result<(), StoreError> {
        self.logs.flush(thread).await?;
        let (seq, hash) = self.logs.durable_head(thread).await?;
        if seq == 0 {
            return Ok(());
        }
        let index = self.index.clone();
        let r = row(thread, seq, hash, now_ms());
        let res = tokio::task::spawn_blocking(move || {
            let current = index
                .thread(&r.address)?
                .is_some_and(|known| known.head_seq >= r.head_seq);
            if current {
                Ok(())
            } else {
                index.set_heads(&[r])
            }
        })
        .await
        .map_err(StoreError::from_task)?;
        if let Err(e) = res {
            note_error(&self.index_errors, &self.last_index_error, &e);
        }
        Ok(())
    }

    /// A convenience read for the thread system (which owns the policy):
    /// true once `head_seq` is `snapshot_every` past the latest snapshot.
    pub fn snapshot_due(&self, thread: &Address, head_seq: u64) -> Result<bool, StoreError> {
        let last = self.latest_snapshot(thread)?.map_or(0, |s| s.seq);
        Ok(head_seq.saturating_sub(last) >= self.cfg.snapshot_every.max(1))
    }

    /// Flushes the thread, then stores the snapshot: it is never ahead of
    /// the durable log. A seq past the durable head is `SeqAhead`; at the
    /// head, a wrong hash is `HashMismatch`. Below the head the hash is not
    /// checked here: a wrong one makes `catch_up` return `Fork` at wake, and
    /// the wake protocol then drops the snapshot. Keeps the two newest.
    pub async fn put_snapshot(
        &self,
        thread: &Address,
        at: Appended,
        state: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.logs.flush(thread).await?;
        let (head, head_hash) = self.logs.durable_head(thread).await?;
        if at.seq > head {
            return Err(StoreError::SeqAhead { seq: at.seq, head });
        }
        if at.seq == head && at.hash != head_hash {
            return Err(StoreError::HashMismatch { seq: at.seq });
        }
        let index = self.index.clone();
        let address = thread.to_string();
        let snap = Snapshot {
            seq: at.seq,
            hash: at.hash,
            state,
        };
        tokio::task::spawn_blocking(move || index.put_snapshot(&address, &snap, KEEP_SNAPSHOTS))
            .await
            .map_err(StoreError::from_task)?
    }

    pub fn latest_snapshot(&self, thread: &Address) -> Result<Option<Snapshot>, StoreError> {
        self.index.latest_snapshot(&thread.to_string())
    }

    /// Flushes every thread, then refills the thread rows from the log
    /// files; returns how many threads. Heads never move backwards, so a
    /// rebuild never undoes a newer row.
    pub async fn rebuild_index(&self) -> Result<usize, StoreError> {
        let heads = self.logs.durable_heads().await?;
        let n = heads.len();
        let index = self.index.clone();
        tokio::task::spawn_blocking(move || index.set_heads(&rows(&heads)))
            .await
            .map_err(StoreError::from_task)??;
        Ok(n)
    }

    /// Index writes from the sync hook that failed (the logs are unaffected).
    pub fn index_errors(&self) -> u64 {
        self.index_errors.load(Ordering::Relaxed)
    }

    /// The last of those failures, `code: message`.
    pub fn last_index_error(&self) -> Option<String> {
        lock(&self.last_index_error).clone()
    }

    /// Clean shutdown: every thread durable, search committed.
    pub async fn close(&self) -> Result<(), StoreError> {
        self.logs.flush_all().await?;
        self.search.commit()
    }
}

fn note_error(errors: &AtomicU64, last: &Mutex<Option<String>>, e: &StoreError) {
    errors.fetch_add(1, Ordering::Relaxed);
    *lock(last) = Some(format!("{}: {e}", e.code()));
}
