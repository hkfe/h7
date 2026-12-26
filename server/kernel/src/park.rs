//! Park (spec 7.3, spike report 6.3 items 4 and 7): stop an address's
//! incarnation after its queue drains, then flush and evict its log so a
//! parked address costs only its file on disk. The next letter wakes it
//! (lazy wake, cell.rs).
//!
//! The slot moves to the parking list in one step: the parking entry is
//! inserted while the slot's map entry is still locked (lock order: slots,
//! then preds), and only then is the slot removed. A letter that races the
//! park therefore sees the slot or the parking entry, never neither; it
//! starts a new incarnation that waits for this one to stop (and inherits
//! its admission count). DashMap's `OccupiedEntry::remove` releases the
//! lock as it returns, so inserting the parking entry after it would leave
//! a window for a second, concurrent incarnation.
//!
//! The drain runs on its own task: a caller that drops the `park` future (a
//! timeout, a lost select) still drains the old incarnation; otherwise the
//! next one would wait for it forever (both spike runtimes had this bug).
//!
//! ractor's `drain_and_wait` returns once the actor is stopped, but its
//! state (the behaviour, its timers) is handed to the supervisor and drops
//! only when the supervisor handles that event. So the parking entry does
//! not hold the incarnation's own `done`: it holds a relay that fires after
//! the drain task has seen `done`, flushed and evicted. A successor waits
//! on the relay, so it never runs beside the old state, and its store reads
//! never race the eviction.
//!
//! The relay is held through the flush, so a successor that wakes while the
//! store syncs waits for that flush (and its busy retries) before its
//! `pre_start` returns: a stalled store stalls the woken address, bounded by
//! the admission count it inherits.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use dashmap::mapref::entry::Entry;
use ractor::ActorId;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::Address;
use crate::directory::Pred;
use crate::error::KernelError;
use crate::notice::Notice;
use crate::router::Shared;
use crate::runtime::Kernel;
use crate::store::StoreFault;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parked {
    /// Nothing was running at the address.
    NotLive,
    /// Drained and stopped. `evicted`: the store dropped the log from memory
    /// (false when a new incarnation had already started before the flush,
    /// or the flush failed). A successor that starts during the flush waits
    /// for the eviction, so `evicted` can be true while the address is live.
    Parked { evicted: bool },
}

/// Flush attempts when the store answers busy (its unsynced tail is full).
const FLUSH_TRIES: u32 = 3;
/// Longest wait between busy flush attempts, whatever the store asks for.
const FLUSH_RETRY_CAP: Duration = Duration::from_secs(1);

/// Ends a park however the drain task ends (done, panic, runtime shutdown):
/// drops the parking entry, then fires the relay a successor waits on, so
/// the address never stays wedged in `Parking`.
struct Draining {
    shared: Arc<Shared>,
    addr: Address,
    id: ActorId,
    /// Dropped after the entry is gone (fields drop after `drop` runs).
    _relay: oneshot::Sender<()>,
}

impl Drop for Draining {
    fn drop(&mut self) {
        let id = self.id;
        self.shared
            .dir
            .preds
            .remove_if(&self.addr, |_, p| p.id == id);
    }
}

impl Kernel {
    /// Drains the live incarnation (queued letters finish first), flushes and
    /// evicts its log, prunes its restart history. Cancel-safe: the drain runs
    /// on its own task, so dropping this future never wedges the address.
    pub async fn park(&self, addr: &Address) -> Result<Parked, KernelError> {
        let shared = Arc::clone(&self.router.shared);
        let taken = match shared.dir.slots.entry(addr.clone()) {
            Entry::Occupied(mut e) => {
                let slot = e.get_mut();
                let id = slot.actor.get_id();
                // Only park takes these, and it removes the slot in the same
                // step, so a live slot always still has both.
                match (slot.started.take(), slot.done.take()) {
                    (Some(started), Some(done)) => {
                        let (relay, relay_rx) = oneshot::channel();
                        let admission = Arc::clone(&slot.admission);
                        let actor = slot.actor.clone();
                        shared.dir.preds.insert(
                            addr.clone(),
                            Pred {
                                id,
                                done: relay_rx,
                                admission,
                            },
                        );
                        e.remove();
                        Some((id, actor, started, done, relay))
                    }
                    _ => None,
                }
            }
            Entry::Vacant(_) => None,
        };
        let Some((id, actor, started, done, relay)) = taken else {
            return Ok(Parked::NotLive);
        };
        let guard = Draining {
            shared,
            addr: addr.clone(),
            id,
            _relay: relay,
        };
        let drain = tokio::spawn(async move {
            let shared = &guard.shared;
            let target = &guard.addr;
            // ractor refuses to link (so to start) an actor that began
            // draining during pre_start, and drops its queue: wait until it
            // runs. An Err means it already died.
            let _ = started.await;
            // Handles everything already queued, then stops. Later letters
            // are handed back to the router, which starts a successor that
            // waits on the relay. An Err means it had already stopped.
            let _ = actor.drain_and_wait(None).await;
            // The old state (behaviour, timers) has dropped.
            let _ = done.await;
            shared.counters.parks.fetch_add(1, Ordering::Relaxed);
            // A successor removes our entry when it spawns.
            let alone = shared.dir.preds.get(target).is_some_and(|p| p.id == id);
            let evicted = alone && flush_and_evict(shared, target, id).await;
            if evicted {
                shared.counters.evictions.fetch_add(1, Ordering::Relaxed);
            }
            shared.budgets.prune(target, Instant::now());
            drop(guard);
            Parked::Parked { evicted }
        });
        drain.await.map_err(|source| KernelError::Park {
            addr: addr.clone(),
            source,
        })
    }
}

/// Flushes the log (retrying busy answers while no successor has started),
/// then evicts it. Every way of not evicting is counted, noticed or logged.
async fn flush_and_evict(shared: &Shared, target: &Address, id: ActorId) -> bool {
    let mut tries = 0;
    loop {
        tries += 1;
        match shared.store.flush(target).await {
            Ok(()) => {
                if shared.store.evict(target) {
                    return true;
                }
                tracing::warn!(addr = %target, "park flushed the log but the store kept it in memory");
                return false;
            }
            Err(StoreFault::Busy { retry_after }) if tries < FLUSH_TRIES => {
                tokio::time::sleep(retry_after.min(FLUSH_RETRY_CAP)).await;
                // A successor removes our entry when it spawns: the log is in
                // use again, so there is nothing left to evict.
                if !shared.dir.preds.get(target).is_some_and(|p| p.id == id) {
                    return false;
                }
            }
            Err(fault) => {
                shared
                    .counters
                    .park_flush_failures
                    .fetch_add(1, Ordering::Relaxed);
                match &fault {
                    StoreFault::Failed { code, .. } => shared.notify(Notice::new(
                        code,
                        target.clone(),
                        format!("park could not flush the log: {fault}"),
                        "the actor stays parked; its log stays in memory until the store syncs it",
                    )),
                    StoreFault::Busy { .. } => tracing::warn!(
                        addr = %target,
                        tries,
                        "park gave up flushing a busy store; the log stays in memory until the next park"
                    ),
                }
                return false;
            }
        }
    }
}
