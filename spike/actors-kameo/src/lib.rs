//! The spike's thread actor runtime on kameo: one kameo actor per thread
//! address, held in a `DashMap` of slots.
//!
//! The thin H7 layer over kameo (spec 7.1) is: addresses (the slot map),
//! bounded mailboxes (kameo's native `mailbox::bounded`, so a full mailbox
//! answers busy and never grows), park and wake (a parked thread has no
//! slot; the next send or ensure spawns a fresh actor that rebuilds its
//! state from the log store), and the supervision policy (a panicking
//! thread actor restarts in place, keeping its mailbox, up to a budget;
//! past it the thread goes cold for a while and sends answer busy). The
//! handler catches its own panics rather than using kameo's `on_panic`;
//! see `handle` for the kameo bug that forces this.
//!
//! The restart history lives in the runtime, not in the actor, so a woken
//! incarnation inherits it: a poison thread cannot reset its budget by
//! dying and being woken again.
//!
//! Every entry point that can wake or park a thread (`send`, `ensure`,
//! `park`) needs a tokio runtime: kameo spawns the actor task with
//! `tokio::spawn`, and park drains in a spawned task.

use std::any::Any;
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use futures::FutureExt;
use kameo::Actor;
use kameo::actor::{ActorId, ActorRef, Spawn, WeakActorRef};
use kameo::error::{ActorStopReason, PanicError, SendError as KameoSendError};
use kameo::mailbox;
use kameo::message::{BoxMessage, Context, Message};
use spike_core::{Address, BoxFut, LogStore, Msg, Runtime, RuntimeConfig, SendError};

/// The `retry_after` a busy answer carries. A constant for the spike; it
/// could be derived from queue length times mean handle time.
pub const BUSY_RETRY: Duration = Duration::from_millis(10);

/// The `Msg::Event` kind that makes a thread actor panic. Only built with
/// the `test-hooks` feature, so no production path can crash an actor.
#[cfg(feature = "test-hooks")]
pub const PANIC_EVENT: &str = "panic";

/// How long `ensure` waits for an in-flight park of the same thread.
const PARK_WAIT: Duration = Duration::from_secs(5);

/// The supervision policy for thread actors.
#[derive(Clone, Copy, Debug)]
pub struct Supervision {
    /// A thread restarts in place at most this many times...
    pub restart_limit: usize,
    /// ...within this window (counted across incarnations)...
    pub restart_window: Duration,
    /// ...past which it stops and stays cold this long: sends answer
    /// busy with the remaining cooldown and `ensure` fails.
    pub cold_for: Duration,
}

impl Default for Supervision {
    fn default() -> Self {
        Self {
            restart_limit: 3,
            restart_window: Duration::from_secs(10),
            cold_for: Duration::from_secs(10),
        }
    }
}

/// The thread actor runtime on kameo.
pub struct KameoRuntime {
    inner: Arc<Inner>,
}

struct Inner {
    mailbox: usize,
    store: Arc<dyn LogStore>,
    sup: Supervision,
    slots: DashMap<Address, Slot>,
    /// Restart history per thread, outside the actor so a woken
    /// incarnation inherits it. Only threads that panicked have an entry.
    /// Lock order: a `slots` guard may be held while taking a `health`
    /// guard, never the other way round.
    health: DashMap<Address, Health>,
    /// Slots that hold an actor (`Live` or `Parking`).
    live: AtomicUsize,
    /// Accepted messages dropped because their actor stopped for good.
    undelivered: AtomicUsize,
}

#[derive(Default)]
struct Health {
    restarts: VecDeque<Instant>,
    cold_until: Option<Instant>,
}

enum Slot {
    Live(ActorRef<ThreadActor>),
    /// A park is draining this actor; sends answer busy until it is gone.
    Parking,
}

/// What one `try_send` into a live actor came to.
enum Told {
    Sent,
    Busy,
    /// The actor is not running any more; the message comes back.
    Dead(Msg),
    Gone,
}

fn tell(actor: &ActorRef<ThreadActor>, msg: Msg) -> Told {
    match actor.tell(msg).try_send() {
        Ok(()) => Told::Sent,
        Err(KameoSendError::MailboxFull(_) | KameoSendError::ActorRestarting(_)) => Told::Busy,
        Err(KameoSendError::ActorNotRunning(msg)) => Told::Dead(msg),
        Err(_) => Told::Gone,
    }
}

impl Told {
    fn into_result(self) -> Result<(), SendError> {
        match self {
            Told::Sent => Ok(()),
            Told::Busy => Err(SendError::Busy(BUSY_RETRY)),
            Told::Dead(_) | Told::Gone => Err(SendError::Gone),
        }
    }
}

/// What `get_or_wake` found.
enum Woke {
    Actor(ActorRef<ThreadActor>),
    /// A park of this thread is still draining.
    Parking,
    /// The thread is cold for this much longer.
    Cold(Duration),
}

impl Inner {
    /// Spawns a fresh thread actor. Sync: kameo runs `on_start` in the
    /// actor's task while messages already queue in its mailbox.
    fn spawn(self: &Arc<Self>, addr: &Address) -> ActorRef<ThreadActor> {
        ThreadActor::spawn_with_mailbox(
            Args {
                addr: addr.clone(),
                store: self.store.clone(),
                inner: Arc::downgrade(self),
            },
            mailbox::bounded(self.mailbox),
        )
    }

    /// Spawns a fresh thread actor for a send, plus a watcher: kameo does
    /// not run `on_stop` when `on_start` fails, so the watcher frees the
    /// slot and says so (the queued messages are lost with the mailbox).
    fn wake_for_send(self: &Arc<Self>, addr: &Address) -> ActorRef<ThreadActor> {
        let actor = self.spawn(addr);
        let watch = actor.clone();
        let inner = Arc::downgrade(self);
        let addr = addr.clone();
        tokio::spawn(async move {
            if let Err(err) = watch.wait_for_startup_result().await {
                eprintln!("E-ACTOR-START {addr}: {err}; queued messages lost");
                if let Some(inner) = inner.upgrade() {
                    inner.forget(&addr, watch.id());
                }
            }
        });
        actor
    }

    /// The remaining cooldown while `addr` is cold; clears an expired one.
    fn cold(&self, addr: &Address) -> Option<Duration> {
        let now = Instant::now();
        let until = self.health.get(addr).and_then(|h| h.cold_until)?;
        let left = until.saturating_duration_since(now);
        if left.is_zero() {
            self.health
                .remove_if(addr, |_, h| h.cold_until.is_some_and(|u| u <= now));
            return None;
        }
        Some(left)
    }

    /// Records a panic of `addr`; `true` when it is past its budget (the
    /// thread then goes cold).
    fn record_panic(&self, addr: &Address) -> bool {
        let now = Instant::now();
        let window = self.sup.restart_window;
        let mut health = self.health.entry(addr.clone()).or_default();
        health
            .restarts
            .retain(|at| now.duration_since(*at) < window);
        health.restarts.push_back(now);
        if health.restarts.len() > self.sup.restart_limit {
            health.restarts.clear();
            health.cold_until = Some(now + self.sup.cold_for);
            return true;
        }
        false
    }

    /// Drops `addr`'s restart history once nothing in it counts any more.
    fn prune_health(&self, addr: &Address) {
        let now = Instant::now();
        let window = self.sup.restart_window;
        self.health.remove_if(addr, |_, h| {
            h.cold_until.is_none_or(|u| u <= now)
                && h.restarts
                    .iter()
                    .all(|at| now.duration_since(*at) >= window)
        });
    }

    /// The live actor at `addr`, waking one if the slot is empty or holds
    /// a stopped actor.
    fn get_or_wake(self: &Arc<Self>, addr: &Address) -> Woke {
        // Fast path under the shard's read lock.
        if let Some(slot) = self.slots.get(addr) {
            match &*slot {
                Slot::Live(actor) if actor.is_alive() => return Woke::Actor(actor.clone()),
                Slot::Parking => return Woke::Parking,
                Slot::Live(_) => {}
            }
        }
        match self.slots.entry(addr.clone()) {
            Entry::Occupied(mut slot) => match slot.get() {
                Slot::Live(actor) if actor.is_alive() => Woke::Actor(actor.clone()),
                Slot::Parking => Woke::Parking,
                // Stopped past its budget, on_stop not run yet: replace it
                // in place (the live count stays) unless the thread is cold.
                Slot::Live(_) => {
                    if let Some(left) = self.cold(addr) {
                        return Woke::Cold(left);
                    }
                    let actor = self.spawn(addr);
                    slot.insert(Slot::Live(actor.clone()));
                    Woke::Actor(actor)
                }
            },
            Entry::Vacant(slot) => {
                if let Some(left) = self.cold(addr) {
                    return Woke::Cold(left);
                }
                // Count before the slot is visible, so a racing park can
                // never decrement first.
                self.live.fetch_add(1, Ordering::Relaxed);
                let actor = self.spawn(addr);
                slot.insert(Slot::Live(actor.clone()));
                Woke::Actor(actor)
            }
        }
    }

    /// Removes `addr`'s slot if it still holds the actor `id`.
    fn forget(&self, addr: &Address, id: ActorId) {
        let removed = self.slots.remove_if(
            addr,
            |_, slot| matches!(slot, Slot::Live(a) if a.id() == id),
        );
        if removed.is_some() {
            self.live.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The slow send path: takes the entry lock, so two senders to a cold
    /// thread cannot both spawn it.
    fn send_slow(self: &Arc<Self>, addr: &Address, msg: Msg) -> Result<(), SendError> {
        match self.slots.entry(addr.clone()) {
            Entry::Vacant(slot) => {
                if let Some(left) = self.cold(addr) {
                    return Err(SendError::Busy(left));
                }
                self.live.fetch_add(1, Ordering::Relaxed);
                let actor = self.wake_for_send(addr);
                let told = tell(&actor, msg);
                slot.insert(Slot::Live(actor));
                told.into_result()
            }
            Entry::Occupied(mut slot) => {
                let Slot::Live(actor) = slot.get() else {
                    return Err(SendError::Busy(BUSY_RETRY));
                };
                match tell(actor, msg) {
                    // A stale slot: on_start failed, or the actor stopped
                    // past its restart budget and on_stop has not run yet.
                    // Replace it in place (the live count stays) and resend
                    // once, unless the thread is cold.
                    Told::Dead(msg) => {
                        if let Some(left) = self.cold(addr) {
                            return Err(SendError::Busy(left));
                        }
                        let actor = self.wake_for_send(addr);
                        let told = tell(&actor, msg);
                        slot.insert(Slot::Live(actor));
                        told.into_result()
                    }
                    told => told.into_result(),
                }
            }
        }
    }
}

impl KameoRuntime {
    /// Builds the runtime with the default supervision policy. Waking
    /// threads needs a tokio runtime; building it does not.
    pub fn new(cfg: RuntimeConfig) -> Self {
        Self::with_supervision(cfg, Supervision::default())
    }

    /// Builds the runtime with an explicit supervision policy. A mailbox
    /// capacity of 0 is raised to 1 (kameo cannot build an empty bounded
    /// mailbox) with a coded notice.
    pub fn with_supervision(cfg: RuntimeConfig, sup: Supervision) -> Self {
        if cfg.mailbox == 0 {
            eprintln!("E-ACTOR-CONFIG mailbox capacity 0 raised to 1");
        }
        Self {
            inner: Arc::new(Inner {
                mailbox: cfg.mailbox.max(1),
                store: cfg.store,
                sup,
                slots: DashMap::new(),
                health: DashMap::new(),
                live: AtomicUsize::new(0),
                undelivered: AtomicUsize::new(0),
            }),
        }
    }

    /// Accepted messages dropped, with an `E-ACTOR-UNDELIVERED` notice,
    /// because their thread stopped for good before handling them.
    pub fn undelivered(&self) -> usize {
        self.inner.undelivered.load(Ordering::Relaxed)
    }
}

impl Runtime for KameoRuntime {
    fn ensure(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        let addr = addr.clone();
        Box::pin(async move {
            let deadline = Instant::now() + PARK_WAIT;
            let actor = loop {
                match self.inner.get_or_wake(&addr) {
                    Woke::Actor(actor) => break actor,
                    Woke::Cold(left) => anyhow::bail!("E-ACTOR-COLD {addr}: cold for {left:?}"),
                    Woke::Parking => {}
                }
                anyhow::ensure!(
                    Instant::now() < deadline,
                    "E-ACTOR-PARK-STUCK {addr}: park did not finish in {PARK_WAIT:?}"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            if let Err(err) = actor.wait_for_startup_result().await {
                self.inner.forget(&addr, actor.id());
                anyhow::bail!("E-ACTOR-START {addr}: {err}");
            }
            Ok(())
        })
    }

    fn send(&self, addr: &Address, msg: Msg) -> Result<(), SendError> {
        // Fast path: a live actor under the shard's read lock, no clone.
        let msg = match self.inner.slots.get(addr) {
            Some(slot) => match &*slot {
                Slot::Live(actor) => match tell(actor, msg) {
                    Told::Dead(msg) => msg,
                    told => return told.into_result(),
                },
                Slot::Parking => return Err(SendError::Busy(BUSY_RETRY)),
            },
            None => msg,
        };
        self.inner.send_slow(addr, msg)
    }

    fn park(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        let addr = addr.clone();
        Box::pin(async move {
            let actor = {
                let Some(mut slot) = self.inner.slots.get_mut(&addr) else {
                    return Ok(());
                };
                match std::mem::replace(&mut *slot, Slot::Parking) {
                    Slot::Live(actor) => actor,
                    // Another park is already draining it.
                    Slot::Parking => return Ok(()),
                }
            };
            // The drain and the slot removal run in their own task, spawned
            // in the same poll as the swap above: if the caller drops this
            // future (a timeout, a select), the park still completes and
            // the slot never stays `Parking`.
            let inner = self.inner.clone();
            let drain_addr = addr.clone();
            let drain = tokio::spawn(async move {
                // Queued messages finish first. Ignore "not running": the
                // actor may have stopped on its own.
                let _ = actor.stop_gracefully().await;
                actor.wait_for_shutdown().await;
                drop(actor);
                let removed = inner
                    .slots
                    .remove_if(&drain_addr, |_, slot| matches!(slot, Slot::Parking));
                if removed.is_some() {
                    inner.live.fetch_sub(1, Ordering::Relaxed);
                }
                inner.prune_health(&drain_addr);
            });
            drain
                .await
                .map_err(|err| anyhow::anyhow!("E-ACTOR-PARK {addr}: drain task failed: {err}"))
        })
    }

    fn live(&self) -> usize {
        self.inner.live.load(Ordering::Relaxed)
    }
}

/// A thread actor's startup error. `Clone` because kameo hands the startup
/// result to every waiter.
#[derive(Clone, Debug, thiserror::Error)]
#[error("{0}")]
pub struct ActorError(String);

struct Args {
    addr: Address,
    store: Arc<dyn LogStore>,
    inner: Weak<Inner>,
}

/// One thread. Its only state is the seq of its log head, always derivable
/// from the store, so a restart in place loses nothing.
struct ThreadActor {
    id: ActorId,
    addr: Address,
    seq: u64,
    store: Arc<dyn LogStore>,
    inner: Weak<Inner>,
    /// Past its restart budget: every further message is a dead letter.
    dead: bool,
    /// Dead letters this incarnation dropped (counted and announced).
    dropped: usize,
}

impl ThreadActor {
    /// Appends to the log; `None` (with a coded notice) on a store error.
    async fn append(&mut self, kind: &str, payload: Vec<u8>) -> Option<u64> {
        match self.store.append(&self.addr, kind, &[], payload).await {
            Ok(seq) => {
                if seq != self.seq + 1 {
                    // Something else appended to this thread's log. The
                    // store is the truth: resync rather than crash.
                    eprintln!(
                        "E-ACTOR-SEQ {} expected seq {} got {seq}; resynced",
                        self.addr,
                        self.seq + 1
                    );
                }
                self.seq = seq;
                Some(seq)
            }
            Err(err) => {
                eprintln!("E-ACTOR-STORE {} {err:#}", self.addr);
                None
            }
        }
    }

    async fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Send { text, reply } => {
                if let Some(seq) = self.append("send", text.into_bytes()).await
                    && let Some(reply) = reply
                {
                    let _ = reply.send(seq);
                }
            }
            Msg::Event { kind, payload } => {
                #[cfg(feature = "test-hooks")]
                if kind == PANIC_EVENT {
                    panic!("test panic");
                }
                self.append(&kind, payload).await;
            }
            Msg::Ping(tx) => {
                let _ = tx.send(());
            }
        }
    }

    /// Restart in place after a caught panic: rebuild state from the store
    /// and keep the mailbox, so only the message that panicked is lost (its
    /// reply drops). Past the budget the thread dies and goes cold.
    async fn recover(&mut self, panic: Box<dyn Any + Send>) {
        let what = panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic".to_owned());
        // No runtime left means nobody can send here any more: die.
        let past_budget = self
            .inner
            .upgrade()
            .is_none_or(|inner| inner.record_panic(&self.addr));
        if past_budget {
            eprintln!("E-ACTOR-GIVE-UP {} {what}; cold", self.addr);
            self.die();
            return;
        }
        match self.store.head(&self.addr).await {
            Ok((seq, _)) => {
                self.seq = seq;
                eprintln!("E-ACTOR-RESTART {} {what}", self.addr);
            }
            Err(store_err) => {
                eprintln!(
                    "E-ACTOR-GIVE-UP {} {what}; rebuild: {store_err:#}",
                    self.addr
                );
                self.die();
            }
        }
    }

    /// Stops taking work. The slot goes first, so no new tell can reach
    /// this actor (the fast path tells under the shard read lock, `forget`
    /// takes the write lock) and later sends see a vacant, cold thread.
    /// Whatever is already queued drains through `handle` as counted dead
    /// letters; once the last sender is gone kameo stops the actor.
    fn die(&mut self) {
        self.dead = true;
        if let Some(inner) = self.inner.upgrade() {
            inner.forget(&self.addr, self.id);
        }
    }

    /// Counts one dead letter; dropping the message drops its reply.
    fn dead_letter(&mut self, n: usize) {
        self.dropped += n;
        if let Some(inner) = self.inner.upgrade() {
            inner.undelivered.fetch_add(n, Ordering::Relaxed);
        }
    }
}

impl Actor for ThreadActor {
    type Args = Args;
    type Error = ActorError;

    async fn on_start(args: Args, actor_ref: ActorRef<Self>) -> Result<Self, ActorError> {
        let (seq, _) = args
            .store
            .head(&args.addr)
            .await
            .map_err(|err| ActorError(format!("{err:#}")))?;
        Ok(ThreadActor {
            id: actor_ref.id(),
            addr: args.addr,
            seq,
            store: args.store,
            inner: args.inner,
            dead: false,
            dropped: 0,
        })
    }

    /// Only reached by a panic outside `handle` (which catches its own):
    /// stop for good, loudly.
    async fn on_panic(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        err: PanicError,
    ) -> Result<ControlFlow<ActorStopReason>, ActorError> {
        eprintln!("E-ACTOR-GIVE-UP {} {err}", self.addr);
        self.die();
        Ok(ControlFlow::Break(ActorStopReason::Panicked(err)))
    }

    /// The dead letters of a terminal stop kameo initiates (a kill, an
    /// uncaught panic): counted, never dropped silently.
    async fn on_undelivered(
        &mut self,
        _reason: ActorStopReason,
        undelivered: Vec<BoxMessage<Self>>,
    ) -> Result<(), ActorError> {
        self.dead_letter(undelivered.len());
        Ok(())
    }

    /// Frees the slot when the actor stops on its own, and announces any
    /// dead letters. A park has already swapped the slot to `Parking`, so
    /// the forget does nothing then.
    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), ActorError> {
        if self.dropped > 0 {
            eprintln!("E-ACTOR-UNDELIVERED {} n={}", self.addr, self.dropped);
        }
        if let Some(inner) = self.inner.upgrade() {
            inner.forget(&self.addr, self.id);
        }
        Ok(())
    }
}

impl Message<Msg> for ThreadActor {
    type Reply = ();

    /// Panics are caught here, not left to kameo's `on_panic`: kameo 0.22.2
    /// replays the messages that arrived before `on_start` finished with
    /// `?`, so a panic among them silently drops the rest of that buffer
    /// (`ActorBehaviour::handle_startup_finished`). A send that wakes a
    /// cold thread always lands in that buffer.
    async fn handle(&mut self, msg: Msg, _ctx: &mut Context<Self, Self::Reply>) {
        if self.dead {
            drop(msg);
            self.dead_letter(1);
            return;
        }
        if let Err(panic) = AssertUnwindSafe(self.handle_msg(msg)).catch_unwind().await {
            self.recover(panic).await;
        }
    }
}
