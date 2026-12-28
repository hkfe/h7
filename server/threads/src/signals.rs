//! Signals between thread actors and the limits keeper, and the append
//! hook that tells the replicator a log grew (Plan 8: call
//! `Replicator::appended` after every append).

use std::sync::Arc;

use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{Address, ChainHead};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TierEvent {
    /// The actor started (warm: in memory, no backend process).
    Woke { thread: Address, user_facing: bool },
    /// A backend session started; `pid` is its process, if any.
    Heated {
        thread: Address,
        user_facing: bool,
        pid: Option<u32>,
    },
    /// Someone used the thread (a message, a turn end).
    Active { thread: Address },
    /// A turn opened (`busy`) or closed: the keeper never cools a busy thread.
    Busy { thread: Address, busy: bool },
    /// The session stopped; the actor stays (warm).
    Cooled { thread: Address },
    /// The keeper parked it (cold).
    Parked { thread: Address },
    /// Spawns this thread queued over its concurrency cap.
    SpawnsWaiting { thread: Address, waiting: usize },
}

pub trait TierSink: Send + Sync + 'static {
    fn tier(&self, event: TierEvent);
}

pub struct NullTier;

impl TierSink for NullTier {
    fn tier(&self, _event: TierEvent) {}
}

pub trait AppendHook: Send + Sync + 'static {
    fn appended(&self, thread: &Address);

    /// Whether [`entry`](Self::entry) is wanted for an append to `log` now.
    /// When it is, the store reads the log's head before appending (an
    /// in-memory read). The default wants none.
    fn wants_entry(&self, _log: &Address) -> bool {
        false
    }

    /// The entry an append wrote, when [`wants_entry`](Self::wants_entry)
    /// said so: `at` is its position, `kind` its kind, and `from` a position
    /// before it on the same log, so reading the log after `from` reaches
    /// it. `from` is the head just before the append: `at.seq - 1`, unless
    /// another append to the log raced in, and the log's start if the head
    /// could not be read. Called right after [`appended`](Self::appended);
    /// it must not wait, the append path runs it.
    fn entry(&self, _thread: &Address, _from: ChainHead, _at: ChainHead, _kind: &str) {}
}

/// An `ActorStore` that calls `hook` after every successful append. The
/// server binary gives the kernel this store, so the thread actor's own
/// appends and the backend recorder's (they share the store) both reach
/// the replicator.
pub struct NotifyingStore {
    inner: Arc<dyn ActorStore>,
    hook: Arc<dyn AppendHook>,
}

impl NotifyingStore {
    pub fn new(inner: Arc<dyn ActorStore>, hook: Arc<dyn AppendHook>) -> NotifyingStore {
        NotifyingStore { inner, hook }
    }
}

impl ActorStore for NotifyingStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        entry: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let from = if self.hook.wants_entry(addr) {
                Some(
                    self.inner
                        .head(addr)
                        .await
                        .unwrap_or_else(|_| ChainHead::genesis(addr)),
                )
            } else {
                None
            };
            let head = self.inner.append(addr, entry).await?;
            self.hook.appended(addr);
            if let Some(from) = from {
                self.hook.entry(addr, from, head, &entry.kind);
            }
            Ok(head)
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        self.inner.head(addr)
    }

    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        self.inner.since(addr, have, max)
    }

    fn flush<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        self.inner.flush(addr)
    }

    fn evict(&self, addr: &Address) -> bool {
        self.inner.evict(addr)
    }
}
