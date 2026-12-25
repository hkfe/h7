//! The spike's thread actor runtime on kameo: one kameo actor per thread
//! address, held in a `DashMap` of slots.
//!
//! The thin H7 layer over kameo (spec 7.1) is: addresses (the slot map),
//! bounded mailboxes (kameo's native `mailbox::bounded`, so a full mailbox
//! answers busy and never grows), park and wake (a parked thread has no
//! slot; the next send or ensure spawns a fresh actor that rebuilds its
//! state from the log store), and the supervision policy (a panicking
//! thread actor restarts in place, keeping its mailbox, up to a budget).
//!
//! Every entry point that can wake a thread (`send`, `ensure`) needs a
//! tokio runtime: kameo spawns the actor task with `tokio::spawn`.

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use kameo::Actor;
use kameo::actor::{ActorId, ActorRef, Spawn, WeakActorRef};
use kameo::error::{ActorStopReason, PanicError, SendError as KameoSendError};
use kameo::mailbox;
use kameo::message::{Context, Message};
use spike_core::{Address, BoxFut, LogStore, Msg, Runtime, RuntimeConfig, SendError};

/// The `retry_after` a busy answer carries. A constant for the spike; it
/// could be derived from queue length times mean handle time.
pub const BUSY_RETRY: Duration = Duration::from_millis(10);

/// The `Msg::Event` kind that makes a thread actor panic (test hook).
pub const PANIC_EVENT: &str = "panic";

/// A thread actor restarts in place at most this many times...
const RESTART_LIMIT: usize = 3;
/// ...within this window; past it, the actor stops and goes cold.
const RESTART_WINDOW: Duration = Duration::from_secs(10);

/// How long `ensure` waits for an in-flight park of the same thread.
const PARK_WAIT: Duration = Duration::from_secs(5);

/// The thread actor runtime on kameo.
pub struct KameoRuntime {
    inner: Arc<Inner>,
}

struct Inner {
    mailbox: usize,
    store: Arc<dyn LogStore>,
    slots: DashMap<Address, Slot>,
    /// Slots that hold an actor (`Live` or `Parking`).
    live: AtomicUsize,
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
            mailbox::bounded(self.mailbox.max(1)),
        )
    }

    /// The live actor at `addr`, waking one if the slot is empty; `None`
    /// while a park of `addr` is still draining.
    fn get_or_wake(self: &Arc<Self>, addr: &Address) -> Option<ActorRef<ThreadActor>> {
        match self.slots.entry(addr.clone()) {
            Entry::Occupied(slot) => match slot.get() {
                Slot::Live(actor) => Some(actor.clone()),
                Slot::Parking => None,
            },
            Entry::Vacant(slot) => {
                let actor = self.spawn(addr);
                slot.insert(Slot::Live(actor.clone()));
                self.live.fetch_add(1, Ordering::Relaxed);
                Some(actor)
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
                let actor = self.spawn(addr);
                let told = tell(&actor, msg);
                slot.insert(Slot::Live(actor));
                self.live.fetch_add(1, Ordering::Relaxed);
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
                    // once.
                    Told::Dead(msg) => {
                        let actor = self.spawn(addr);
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
    /// Builds the runtime. Waking threads needs a tokio runtime; building
    /// it does not.
    pub fn new(cfg: RuntimeConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                mailbox: cfg.mailbox,
                store: cfg.store,
                slots: DashMap::new(),
                live: AtomicUsize::new(0),
            }),
        }
    }
}

impl Runtime for KameoRuntime {
    fn ensure(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        let addr = addr.clone();
        Box::pin(async move {
            let deadline = Instant::now() + PARK_WAIT;
            let actor = loop {
                if let Some(actor) = self.inner.get_or_wake(&addr) {
                    break actor;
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
            // Queued messages finish first. Ignore "not running": the actor
            // may have stopped on its own.
            let _ = actor.stop_gracefully().await;
            actor.wait_for_shutdown().await;
            drop(actor);
            let removed = self
                .inner
                .slots
                .remove_if(&addr, |_, slot| matches!(slot, Slot::Parking));
            if removed.is_some() {
                self.inner.live.fetch_sub(1, Ordering::Relaxed);
            }
            Ok(())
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
    restarts: VecDeque<Instant>,
}

impl ThreadActor {
    /// Appends to the log; `None` (with a coded notice) on a store error.
    async fn append(&mut self, kind: &str, payload: Vec<u8>) -> Option<u64> {
        match self.store.append(&self.addr, kind, &[], payload).await {
            Ok(seq) => {
                debug_assert_eq!(seq, self.seq + 1, "rebuilt seq out of step");
                self.seq = seq;
                Some(seq)
            }
            Err(err) => {
                eprintln!("E-ACTOR-STORE {} {err:#}", self.addr);
                None
            }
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
            restarts: VecDeque::new(),
        })
    }

    /// Restart in place: rebuild state from the store and keep the mailbox,
    /// so only the message that panicked is lost (its reply drops).
    async fn on_panic(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        err: PanicError,
    ) -> Result<ControlFlow<ActorStopReason>, ActorError> {
        let now = Instant::now();
        self.restarts
            .retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        self.restarts.push_back(now);
        let what = err
            .with_str(str::to_owned)
            .unwrap_or_else(|| err.to_string());
        if self.restarts.len() > RESTART_LIMIT {
            eprintln!("E-ACTOR-GIVE-UP {} {what}", self.addr);
            return Ok(ControlFlow::Break(ActorStopReason::Panicked(err)));
        }
        match self.store.head(&self.addr).await {
            Ok((seq, _)) => self.seq = seq,
            Err(store_err) => {
                eprintln!(
                    "E-ACTOR-GIVE-UP {} {what}; rebuild: {store_err:#}",
                    self.addr
                );
                return Ok(ControlFlow::Break(ActorStopReason::Panicked(err)));
            }
        }
        eprintln!("E-ACTOR-RESTART {} {what}", self.addr);
        Ok(ControlFlow::Continue(()))
    }

    /// Frees the slot when the actor stops on its own (past its restart
    /// budget). A park has already swapped the slot to `Parking`, so this
    /// does nothing then.
    async fn on_stop(
        &mut self,
        _actor_ref: WeakActorRef<Self>,
        _reason: ActorStopReason,
    ) -> Result<(), ActorError> {
        if let Some(inner) = self.inner.upgrade() {
            inner.forget(&self.addr, self.id);
        }
        Ok(())
    }
}

impl Message<Msg> for ThreadActor {
    type Reply = ();

    async fn handle(&mut self, msg: Msg, _ctx: &mut Context<Self, Self::Reply>) {
        match msg {
            Msg::Send { text, reply } => {
                if let Some(seq) = self.append("send", text.into_bytes()).await
                    && let Some(reply) = reply
                {
                    let _ = reply.send(seq);
                }
            }
            Msg::Event { kind, payload } => {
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
}
