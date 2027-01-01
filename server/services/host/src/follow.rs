//! Feeds a derived index from thread logs (Plan 7 decision 8). Positions
//! are saved in redb only after the sink's `done`, so a crash re-feeds
//! entries instead of losing them; a fork resets that thread.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_kernel::{Address, Hash, genesis_hash};
use h7_services_api::rt::BoxFuture;
use h7_store::catchup::CatchUp;
use h7_store::error::StoreError;
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use tokio::sync::Notify;

#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{message}")]
    Sink { code: &'static str, message: String },
    #[error("a follower task failed: {0}")]
    Task(String),
}

impl FollowError {
    pub fn code(&self) -> &'static str {
        match self {
            FollowError::Store(e) => e.code().as_str(),
            FollowError::Sink { code, .. } => code,
            FollowError::Task(_) => h7_errors::codes::INTERNAL.as_str(),
        }
    }
}

/// Where a follower feeds entries. `entries` must be idempotent: a crash,
/// or a failed round, feeds entries again from the last saved position.
pub trait FollowSink: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn entries<'a>(
        &'a self,
        thread: &'a Address,
        entries: &'a [StoredEntry],
    ) -> BoxFuture<'a, Result<(), FollowError>>;
    fn reset<'a>(&'a self, thread: &'a Address) -> BoxFuture<'a, Result<(), FollowError>>;
    fn done<'a>(&'a self) -> BoxFuture<'a, Result<(), FollowError>>;
}

const PAGE: usize = 256;

pub struct Follower {
    node: Address,
    store: Arc<Store>,
    sink: Arc<dyn FollowSink>,
    dirty: Mutex<BTreeSet<Address>>,
    wake: Notify,
    /// Held for a whole `step` and a whole `reset`, so a reset never has
    /// its position saved over by a round that read the thread before it.
    round: tokio::sync::Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Follower {
    pub fn new(node: Address, store: Arc<Store>, sink: Arc<dyn FollowSink>) -> Arc<Follower> {
        Arc::new(Follower {
            node,
            store,
            sink,
            dirty: Mutex::new(BTreeSet::new()),
            wake: Notify::new(),
            round: tokio::sync::Mutex::new(()),
        })
    }

    /// Cheap: marks the thread dirty and wakes the follower.
    pub fn appended(&self, thread: &Address) {
        lock(&self.dirty).insert(thread.clone());
        self.wake.notify_one();
    }

    fn key(&self, thread: &Address) -> String {
        format!("{}/pos/{thread}", self.sink.name())
    }

    pub fn position(&self, thread: &Address) -> Result<(u64, Hash), FollowError> {
        match self.store.index().state(&self.key(thread))? {
            Some(bytes) if bytes.len() == 40 => {
                let mut seq = [0u8; 8];
                seq.copy_from_slice(&bytes[..8]);
                let hash =
                    Hash::from_slice(&bytes[8..]).map_err(|e| FollowError::Task(e.to_string()))?;
                Ok((u64::from_be_bytes(seq), hash))
            }
            _ => Ok((0, genesis_hash(thread))),
        }
    }

    async fn save(&self, thread: &Address, seq: u64, hash: Hash) -> Result<(), FollowError> {
        let store = Arc::clone(&self.store);
        let key = self.key(thread);
        let mut bytes = seq.to_be_bytes().to_vec();
        bytes.extend_from_slice(hash.as_bytes());
        tokio::task::spawn_blocking(move || store.index().put_state(&key, &bytes))
            .await
            .map_err(|e| FollowError::Task(e.to_string()))??;
        Ok(())
    }

    /// Marks every thread of this node whose index head differs from its position.
    pub fn mark_all(&self) -> Result<usize, FollowError> {
        let rows = self
            .store
            .index()
            .threads_under(&format!("{}/thread/", self.node), usize::MAX)?;
        let mut marked = 0;
        for row in rows {
            let Ok(thread) = row.address.parse::<Address>() else {
                continue;
            };
            if self.position(&thread)?.0 != row.head_seq {
                lock(&self.dirty).insert(thread);
                marked += 1;
            }
        }
        if marked > 0 {
            self.wake.notify_one();
        }
        Ok(marked)
    }

    /// Forgets a thread's derived data and feeds it again from its start.
    pub async fn reset(&self, thread: &Address) -> Result<(), FollowError> {
        let _round = self.round.lock().await;
        self.sink.reset(thread).await?;
        self.save(thread, 0, genesis_hash(thread)).await?;
        self.appended(thread);
        Ok(())
    }

    /// One round over the dirty threads; returns how many entries were fed.
    pub async fn step(&self) -> Result<usize, FollowError> {
        let _round = self.round.lock().await;
        let dirty: Vec<Address> = std::mem::take(&mut *lock(&self.dirty))
            .into_iter()
            .collect();
        let mut fed = 0;
        let mut moved = Vec::new();
        for thread in &dirty {
            match self.catch_one(thread).await {
                Ok(Some((n, seq, hash))) => {
                    fed += n;
                    moved.push((thread.clone(), seq, hash));
                }
                Ok(None) => {}
                Err(e) => {
                    // Threads fed before this one were not saved either:
                    // put them all back, so they are fed again next round.
                    lock(&self.dirty).extend(dirty.iter().cloned());
                    return Err(e);
                }
            }
        }
        if !moved.is_empty() {
            if let Err(e) = self.sink.done().await {
                lock(&self.dirty).extend(dirty.iter().cloned());
                return Err(e);
            }
            for (thread, seq, hash) in moved {
                self.save(&thread, seq, hash).await?;
            }
        }
        Ok(fed)
    }

    async fn catch_one(&self, thread: &Address) -> Result<Option<(usize, u64, Hash)>, FollowError> {
        let (mut seq, mut hash) = self.position(thread)?;
        let start = (seq, hash);
        let mut fed = 0;
        let mut reset = false;
        loop {
            match self.store.logs().catch_up(thread, seq, hash, PAGE).await? {
                CatchUp::Entries { entries, more } => {
                    if let Some(last) = entries.last() {
                        self.sink.entries(thread, &entries).await?;
                        fed += entries.len();
                        seq = last.entry.seq;
                        hash = last.hash;
                    }
                    if !more || entries.is_empty() {
                        break;
                    }
                }
                CatchUp::Fork { .. } | CatchUp::Ahead { .. } if !reset => {
                    reset = true;
                    self.sink.reset(thread).await?;
                    seq = 0;
                    hash = genesis_hash(thread);
                }
                CatchUp::Fork { .. } | CatchUp::Ahead { .. } => {
                    return Err(FollowError::Task(format!(
                        "{thread} forked twice in one round"
                    )));
                }
            }
        }
        Ok(if (seq, hash) == start && !reset {
            None
        } else {
            Some((fed, seq, hash))
        })
    }

    /// Runs rounds when woken (and every 2 s), backing off after failures.
    pub fn spawn(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut backoff = Duration::from_millis(100);
            loop {
                tokio::select! {
                    () = self.wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                match self.step().await {
                    Ok(_) => backoff = Duration::from_millis(100),
                    Err(e) => {
                        tracing::warn!(
                            code = e.code(),
                            sink = self.sink.name(),
                            "a log follower failed: {e}"
                        );
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    }
                }
            }
        })
    }
}
