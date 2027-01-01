//! The router (spec 4): delivers a letter to the local actor at its
//! address, as a Rust value, after the gate (spec 2.5) and within the
//! mailbox bound (spec 5). Busy answers come before the gate and a checked
//! letter is never handed back, so every letter passes the gate exactly
//! once (Plan 1B decision 4). Addresses no pattern matches have no route;
//! letters for other nodes go to the remote link (Task 12).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use h7_errors::codes;
use ractor::{ActorCell, ActorId, ActorRuntime, ActorStatus, MessagingErr};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::actor::{Ctx, Factory};
use crate::budget::{Budgets, RestartPolicy};
use crate::cell::{Cell, CellArgs, Cmd};
use crate::directory::{Directory, Slot, SlotRef};
use crate::error::{KernelError, SendError};
use crate::gate::Gate;
use crate::letter::{Body, Letter};
use crate::mailbox::{Admission, Incarnation, MAX_RETRY, MIN_RETRY};
use crate::notice::{Notice, NoticeSink};
use crate::remote::{LinkError, Remote};
use crate::runtime::{KernelConfig, SpanHook};
use crate::store::ActorStore;
use crate::{AddrPattern, Address};

/// A registered pattern, what wakes there, and how it restarts.
pub(crate) struct Route {
    pub(crate) pattern: AddrPattern,
    pub(crate) factory: Arc<dyn Factory>,
    pub(crate) policy: Arc<RestartPolicy>,
}

/// What a cell already charged before it stopped (decision 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Charged {
    /// Past the budget: charged, and announced as `h7/actor_cold`.
    GaveUp,
    /// A restart was charged, then its rebuild failed.
    Rebuild,
}

#[derive(Default)]
pub(crate) struct Counters {
    pub(crate) restarts: AtomicU64,
    pub(crate) failures: AtomicU64,
    /// Shared with every `Incarnation`.
    pub(crate) undelivered: Arc<AtomicU64>,
    pub(crate) parks: AtomicU64,
    pub(crate) evictions: AtomicU64,
    pub(crate) park_flush_failures: AtomicU64,
}

/// Everything the router, the cells and the supervisor share.
pub(crate) struct Shared {
    pub(crate) cap: usize,
    pub(crate) store: Arc<dyn ActorStore>,
    pub(crate) gate: Arc<dyn Gate<Body>>,
    pub(crate) notices: Arc<dyn NoticeSink>,
    pub(crate) budgets: Budgets,
    /// The policy of routes registered without one.
    pub(crate) policy: Arc<RestartPolicy>,
    pub(crate) span_hook: Option<SpanHook>,
    pub(crate) routes: RwLock<Vec<Route>>,
    pub(crate) dir: Directory,
    pub(crate) charged: DashMap<ActorId, Charged>,
    pub(crate) counters: Counters,
    /// The supervisor every cell is linked to; set once at start.
    pub(crate) sup: OnceLock<ActorCell>,
    /// The remote link, if the server installed one (Task 12).
    pub(crate) remote: Option<Remote>,
    /// Set first when the `Kernel` drops: `Router` clones outlive it, and
    /// their letters must get `Stopped`, not wake under a dead supervisor.
    pub(crate) stopped: AtomicBool,
}

impl Shared {
    pub(crate) fn new(cfg: KernelConfig) -> Shared {
        Shared {
            cap: cfg.mailbox.max(1),
            store: cfg.store,
            gate: cfg.gate,
            notices: cfg.notices,
            budgets: Budgets::new(),
            policy: Arc::new(cfg.policy),
            span_hook: cfg.span_hook,
            routes: RwLock::new(Vec::new()),
            dir: Directory::default(),
            charged: DashMap::new(),
            counters: Counters::default(),
            sup: OnceLock::new(),
            remote: cfg.remote.map(|(local, link)| Remote { local, link }),
            stopped: AtomicBool::new(false),
        }
    }

    /// True once the kernel has stopped (or its supervisor is going away).
    pub(crate) fn is_stopped(&self) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return true;
        }
        self.sup.get().is_some_and(|sup| {
            matches!(
                sup.get_status(),
                ActorStatus::Draining | ActorStatus::Stopping | ActorStatus::Stopped
            )
        })
    }

    pub(crate) fn notify(&self, n: Notice) {
        self.notices.notice(n);
    }

    pub(crate) fn add_route(
        &self,
        pattern: AddrPattern,
        factory: Arc<dyn Factory>,
        policy: Arc<RestartPolicy>,
    ) {
        self.routes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Route {
                pattern,
                factory,
                policy,
            });
    }

    pub(crate) fn remove_route(&self, pattern: &AddrPattern) -> bool {
        let mut routes = self.routes.write().unwrap_or_else(PoisonError::into_inner);
        match routes.iter().position(|r| r.pattern == *pattern) {
            Some(i) => {
                routes.remove(i);
                true
            }
            None => false,
        }
    }

    /// The first route whose pattern matches `addr`.
    pub(crate) fn route_for(
        &self,
        addr: &Address,
    ) -> Option<(Arc<dyn Factory>, Arc<RestartPolicy>)> {
        self.routes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|r| r.pattern.matches(addr))
            .map(|r| (Arc::clone(&r.factory), Arc::clone(&r.policy)))
    }

    /// The restart policy for `addr`: its route's, else the kernel default.
    #[allow(dead_code)] // Task 8 charges escapes under the route's policy
    pub(crate) fn policy_for(&self, addr: &Address) -> Arc<RestartPolicy> {
        self.route_for(addr)
            .map_or_else(|| Arc::clone(&self.policy), |(_, policy)| policy)
    }

    /// The live slot of `addr`, waking a new incarnation if there is none.
    /// Trusted callers only (`Kernel::ensure`, and the router after the gate).
    pub(crate) fn slot(self: &Arc<Self>, addr: &Address) -> Result<SlotRef, KernelError> {
        if let Some(slot) = self.dir.slots.get(addr) {
            return Ok(SlotRef::of(&slot));
        }
        match self.dir.slots.entry(addr.clone()) {
            Entry::Occupied(e) => Ok(SlotRef::of(e.get())),
            Entry::Vacant(e) => {
                if let Some(hold) = self.budgets.cold(addr, Instant::now()) {
                    return Err(KernelError::Cold {
                        addr: addr.clone(),
                        retry_after: hold.left(),
                    });
                }
                let (factory, policy) = self
                    .route_for(addr)
                    .ok_or_else(|| KernelError::NoRoute { to: addr.clone() })?;
                let slot = self.spawn(addr, factory, policy)?;
                let out = SlotRef::of(&slot);
                e.insert(slot);
                Ok(out)
            }
        }
    }

    /// Spawns an incarnation without waiting for it; letters queue meanwhile.
    /// Called with the address's slot entry locked.
    fn spawn(
        self: &Arc<Self>,
        addr: &Address,
        factory: Arc<dyn Factory>,
        policy: Arc<RestartPolicy>,
    ) -> Result<Slot, KernelError> {
        if self.is_stopped() {
            return Err(KernelError::Stopped);
        }
        let sup = self.sup.get().cloned().ok_or(KernelError::Stopped)?;
        let (prev, admission) = match self.dir.preds.remove(addr) {
            Some((_, pred)) => (Some(pred.done), pred.admission),
            None => (None, Arc::new(Admission::new(self.cap))),
        };
        let inc = Arc::new(Incarnation::new(
            addr.clone(),
            Arc::clone(&self.notices),
            Arc::clone(&self.counters.undelivered),
        ));
        let (done_tx, done) = oneshot::channel();
        let (started_tx, started) = oneshot::channel();
        let args = CellArgs {
            ctx: Ctx::new(
                addr.clone(),
                Router {
                    shared: Arc::clone(self),
                },
            ),
            factory,
            policy,
            admission: Arc::clone(&admission),
            inc: Arc::clone(&inc),
            prev,
            started: started_tx,
            done: done_tx,
        };
        let (actor, _join) = ActorRuntime::spawn_linked_instant(None, Cell, args, sup)?;
        self.dir.by_id.insert(actor.get_id(), addr.clone());
        Ok(Slot {
            actor,
            admission,
            inc,
            started: Some(started),
            done: Some(done),
        })
    }
}

/// What a route tap does once the router knows how a letter it saw went:
/// delivered, or the error the sender gets.
pub type RouteSeen = Box<dyn FnOnce(Result<(), &SendError>) + Send>;

/// A tap on the router, for `h7 debug` (contract spec 8.5): it sees each
/// letter before it goes and returns what to do with its outcome, or
/// `None` to let it pass unseen. It runs on the sender's task, so it must
/// be quick.
pub type RouteTap = Arc<dyn Fn(&Letter) -> Option<RouteSeen> + Send + Sync>;

static TAP_ON: AtomicBool = AtomicBool::new(false);
static TAP: RwLock<Option<RouteTap>> = RwLock::new(None);

/// Sets (or, with `None`, clears) the tap every router in this process
/// shows its letters to. One per process: the server's debug service sets
/// it while a tap asks for plugin traffic. Off, it costs one atomic load a
/// letter.
pub fn set_route_tap(tap: Option<RouteTap>) {
    let on = tap.is_some();
    *TAP.write().unwrap_or_else(PoisonError::into_inner) = tap;
    TAP_ON.store(on, Ordering::Release);
}

/// Whether a route tap is set.
pub fn route_tap_on() -> bool {
    TAP_ON.load(Ordering::Acquire)
}

/// Shows `letter` to the tap, if one is set.
fn tap_seen(letter: &Letter) -> Option<RouteSeen> {
    if !route_tap_on() {
        return None;
    }
    let tap = TAP.read().unwrap_or_else(PoisonError::into_inner).clone()?;
    tap(letter)
}

/// Sends letters by address. Cheap to clone.
#[derive(Clone)]
pub struct Router {
    pub(crate) shared: Arc<Shared>,
}

impl Router {
    /// Delivers a letter from a local sender.
    pub fn send(&self, letter: Letter) -> Result<(), SendError> {
        let seen = tap_seen(&letter);
        let sent = self.deliver(letter, None);
        if let Some(seen) = seen {
            seen(sent.as_ref().map(|_| ()));
        }
        sent
    }

    /// Delivers a letter that came over link `link` from node key `peer`
    /// (Plan 3 calls this after its own dedupe). This is the Warden pass:
    /// the caller must not check the envelope itself as well.
    pub fn send_remote(&self, letter: Letter, link: u64, peer: [u8; 32]) -> Result<(), SendError> {
        let seen = tap_seen(&letter);
        let sent = self.deliver(letter, Some((link, peer)));
        if let Some(seen) = seen {
            seen(sent.as_ref().map(|_| ()));
        }
        sent
    }

    /// The gate (spec 2.5). A refusal drops the letter.
    pub(crate) fn check(
        &self,
        letter: Letter,
        remote: Option<(u64, [u8; 32])>,
    ) -> Result<Letter, SendError> {
        self.shared
            .gate
            .admit(letter, remote)
            .map_err(|(code, message)| SendError::Refused { code, message })
    }

    /// A letter for another node: no forwarding of remote input (0.6.0),
    /// then the link's busy probe (busy hands the letter back unchecked),
    /// then the gate (this node's Warden opens the call, so the reply that
    /// comes back through `send_remote` matches it), then the link, which
    /// takes the checked letter for good (decision 4).
    fn deliver_remote(
        &self,
        letter: Letter,
        origin: Option<(u64, [u8; 32])>,
        link: &Remote,
    ) -> Result<(), SendError> {
        if origin.is_some() {
            return Err(SendError::NoRoute { to: letter.to });
        }
        if let Some(retry_after) = link.link.busy(&letter.to) {
            return Err(SendError::Busy {
                retry_after: retry_after.clamp(MIN_RETRY, MAX_RETRY),
                letter: Box::new(letter),
            });
        }
        let letter = self.check(letter, None)?;
        link.link.send(letter).map_err(|err| {
            // The link took the checked letter and dropped it (decision 4).
            self.shared
                .counters
                .undelivered
                .fetch_add(1, Ordering::Relaxed);
            match err {
                LinkError::NoRoute { to } => SendError::NoRoute { to },
                LinkError::Refused { code, message } => SendError::Refused { code, message },
                LinkError::Stopped => SendError::Stopped,
            }
        })
    }

    fn deliver(&self, letter: Letter, remote: Option<(u64, [u8; 32])>) -> Result<(), SendError> {
        let shared = &self.shared;
        if shared.is_stopped() {
            return Err(SendError::Stopped);
        }
        if let Some(link) = &shared.remote
            && link.is_remote(&letter.to)
        {
            return self.deliver_remote(letter, remote, link);
        }
        let mut letter = letter;
        let mut checked = false;
        // A second try covers an incarnation that stopped (park, failure)
        // between the lookup and the send: ractor hands the letter back.
        for _ in 0..2 {
            let live = shared
                .dir
                .slots
                .get(&letter.to)
                .map(|slot| SlotRef::of(&slot));
            let slot = match live {
                Some(slot) => slot,
                None => {
                    // Nothing live: busy and no-route answers first, then
                    // the gate; only an admitted letter wakes an incarnation.
                    if let Some(hold) = shared.budgets.cold(&letter.to, Instant::now()) {
                        return Err(self.held(letter, hold.left(), checked));
                    }
                    if shared.route_for(&letter.to).is_none() {
                        let to = letter.to.clone();
                        return Err(self.lost(letter, checked, SendError::NoRoute { to }));
                    }
                    // A parking incarnation's full queue passes to the next
                    // one: answer busy now rather than wake it over the bound.
                    if !checked && let Some(retry_after) = shared.dir.parking_busy(&letter.to) {
                        return Err(SendError::Busy {
                            retry_after,
                            letter: Box::new(letter),
                        });
                    }
                    if !checked {
                        letter = self.check(letter, remote)?;
                        checked = true;
                    }
                    // Senders that race here while nothing is live all pass
                    // the gate and are admitted over the bound (a checked
                    // letter is never handed back), so a burst at wake time
                    // can exceed `mailbox` by the number of racing senders.
                    match shared.slot(&letter.to) {
                        Ok(slot) => slot,
                        Err(KernelError::Cold { retry_after, .. }) => {
                            return Err(self.held(letter, retry_after, checked));
                        }
                        Err(KernelError::NoRoute { to }) => {
                            return Err(self.lost(letter, checked, SendError::NoRoute { to }));
                        }
                        Err(KernelError::Stopped) => {
                            return Err(self.lost(letter, checked, SendError::Stopped));
                        }
                        Err(err) => {
                            tracing::warn!(%err, to = %letter.to, "the kernel could not wake an actor");
                            return Err(self.lost(letter, checked, SendError::Stopped));
                        }
                    }
                }
            };
            let ticket = if checked {
                // Never hand a checked letter back (decision 4).
                slot.admission.admit_over(&slot.inc)
            } else {
                match slot.admission.admit(&slot.inc) {
                    Some(ticket) => ticket,
                    None => {
                        let retry_after = slot.admission.retry_after();
                        return Err(SendError::Busy {
                            retry_after,
                            letter: Box::new(letter),
                        });
                    }
                }
            };
            if !checked {
                letter = match self.check(letter, remote) {
                    Ok(letter) => letter,
                    Err(err) => {
                        ticket.release();
                        return Err(err);
                    }
                };
                checked = true;
            }
            match slot.actor.send_message(Cmd::Letter { letter, ticket }) {
                Ok(()) => return Ok(()),
                Err(MessagingErr::SendErr(Cmd::Letter {
                    letter: back,
                    ticket,
                })) => {
                    ticket.release();
                    letter = back;
                    shared.dir.forget(&letter.to, slot.actor.get_id());
                }
                // The ticket went down with the letter: dropped pending, it
                // is counted lost.
                Err(_) => return Err(SendError::Stopped),
            }
        }
        // Checked, and two incarnations in a row stopped under it.
        Err(self.lost(letter, checked, SendError::Stopped))
    }

    /// A checked letter that cannot be delivered is dropped and counted
    /// (decision 4); an unchecked one was never accepted, so it is not.
    fn lost(&self, letter: Letter, checked: bool, err: SendError) -> SendError {
        if checked {
            self.shared
                .counters
                .undelivered
                .fetch_add(1, Ordering::Relaxed);
        }
        drop(letter);
        err
    }

    /// A held address. An unchecked letter comes back busy (`MAX_RETRY`
    /// when held until revived); a checked one is never handed back, so it
    /// is dropped and counted (decision 4).
    fn held(&self, letter: Letter, retry_after: Option<Duration>, checked: bool) -> SendError {
        if !checked {
            let retry_after = retry_after.unwrap_or(MAX_RETRY);
            return SendError::Busy {
                retry_after,
                letter: Box::new(letter),
            };
        }
        self.shared
            .counters
            .undelivered
            .fetch_add(1, Ordering::Relaxed);
        SendError::Refused {
            code: codes::ACTOR_COLD.as_str(),
            message: format!(
                "{} went on hold while this letter was being delivered",
                letter.to
            ),
        }
    }
}
