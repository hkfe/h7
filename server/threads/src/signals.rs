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

    /// The entry the append wrote: its `seq` and `kind`. Called right after
    /// [`appended`](Self::appended) for the same append; the default
    /// ignores it. It must not wait: the append path runs it.
    fn entry(&self, _thread: &Address, _seq: u64, _kind: &str) {}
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
            let head = self.inner.append(addr, entry).await?;
            self.hook.appended(addr);
            self.hook.entry(addr, head.seq, &entry.kind);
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
