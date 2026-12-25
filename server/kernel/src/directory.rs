//! The directory (spec 4): address to live incarnation, or to the
//! incarnation still parking. An address in neither map is parked (the
//! spec 7.3 cold tier): its next letter wakes it. Every entry is local in
//! 0.6.0; remote entries and forwarding are parked work (Plan 1B
//! decision 19: forwarding will be a third map consulted before a wake).

use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use ractor::{ActorId, ActorRef};
use tokio::sync::oneshot;

use crate::Address;
use crate::cell::Cmd;
use crate::mailbox::{Admission, Incarnation};

/// One live incarnation.
pub(crate) struct Slot {
    pub(crate) actor: ActorRef<Cmd>,
    pub(crate) admission: Arc<Admission>,
    pub(crate) inc: Arc<Incarnation>,
    /// Resolves once the incarnation runs (or died).
    pub(crate) started: Option<oneshot::Receiver<()>>,
    /// Resolves once it has fully stopped.
    pub(crate) done: Option<oneshot::Receiver<()>>,
}

/// A parking incarnation the next one must wait for.
pub(crate) struct Pred {
    pub(crate) id: ActorId,
    /// Fires once the parking incarnation's state has dropped and park has
    /// flushed and evicted its log (park.rs): the next one waits for it.
    pub(crate) done: oneshot::Receiver<()>,
    /// Still counts the parking incarnation's queue; the next one inherits it.
    pub(crate) admission: Arc<Admission>,
}

/// What a sender needs from a slot.
#[derive(Clone)]
pub(crate) struct SlotRef {
    pub(crate) actor: ActorRef<Cmd>,
    pub(crate) admission: Arc<Admission>,
    pub(crate) inc: Arc<Incarnation>,
}

impl SlotRef {
    pub(crate) fn of(slot: &Slot) -> SlotRef {
        SlotRef {
            actor: slot.actor.clone(),
            admission: Arc::clone(&slot.admission),
            inc: Arc::clone(&slot.inc),
        }
    }
}

/// Lock order: a `slots` guard may be held while taking `preds`, `by_id`
/// or the budgets, never the other way round.
#[derive(Default)]
pub(crate) struct Directory {
    pub(crate) slots: DashMap<Address, Slot>,
    pub(crate) preds: DashMap<Address, Pred>,
    /// Every incarnation the supervisor may still hear about.
    pub(crate) by_id: DashMap<ActorId, Address>,
}

impl Directory {
    /// Drops `addr`'s slot if it still holds incarnation `id`.
    pub(crate) fn forget(&self, addr: &Address, id: ActorId) {
        self.slots
            .remove_if(addr, |_, slot| slot.actor.get_id() == id);
    }

    /// `Some(retry_after)` when `addr` is parking with a full mailbox: a
    /// new incarnation would inherit that count, so an unchecked letter is
    /// busy before the gate (decision 4) and wakes nothing.
    pub(crate) fn parking_busy(&self, addr: &Address) -> Option<Duration> {
        let pred = self.preds.get(addr)?;
        let admission = &pred.admission;
        (admission.depth() >= admission.cap()).then(|| admission.retry_after())
    }
}
