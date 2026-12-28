//! The spike's actor runtime on ractor: one actor per thread address.
//!
//! ractor's mailbox is unbounded, so the bound lives here: an admission
//! counter per thread address counts messages accepted and not yet
//! finished (including the one being handled). A parked incarnation hands
//! its counter to the next one, so the bound holds across a park. A send
//! past `mailbox` answers `Busy` and the queue never grows past it.
//!
//! Supervision has two layers. A panic while handling a message is caught
//! in place: the actor rebuilds its state from the store and goes on with
//! the next queued message, so nothing queued is lost (ractor's own crash
//! path drops the whole mailbox). Anything that still kills an actor
//! reaches a ractor supervisor, which forgets it; the next send wakes a
//! fresh one.
//!
//! Everything here must run inside a tokio runtime: actors are tasks.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use futures::FutureExt;
use ractor::{
    Actor, ActorId, ActorProcessingErr, ActorRef, ActorRuntime, MessagingErr, SupervisionEvent,
};
use spike_core::{Address, BoxFut, LogStore, Msg, Runtime, RuntimeConfig, SendError};
use tokio::sync::oneshot;

/// How long a caller should wait before retrying a busy thread. A constant
/// in the spike; later it can follow handle time times queue depth.
pub const RETRY_HINT: Duration = Duration::from_millis(5);

/// An `Event` of this kind panics before it is appended (test hook).
pub const PANIC_KIND: &str = "panic";

/// The runtime's bookkeeping, for tests and the bench.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeStats {
    /// Live (or starting) actors.
    pub slots: usize,
    /// Parked actors still draining.
    pub preds: usize,
    /// Actors the supervisor still knows about.
    pub by_id: usize,
    /// Panics caught in place plus actors that died.
    pub restarts: u64,
}

pub struct RactorRuntime {
    shared: Arc<Shared>,
    sup: ActorRef<SupMsg>,
}

struct Shared {
    cap: usize,
    store: Arc<dyn LogStore>,
    slots: DashMap<Address, Slot>,
    preds: DashMap<Address, Pred>,
    by_id: DashMap<ActorId, Address>,
    restarts: AtomicU64,
}

/// One live incarnation of a thread actor.
struct Slot {
    actor: ActorRef<Cmd>,
    depth: Arc<AtomicUsize>,
    /// Resolves once this incarnation is linked and running (or has died).
    started: oneshot::Receiver<()>,
    /// Resolves once this incarnation has fully stopped.
    done: oneshot::Receiver<()>,
}

/// A parked incarnation the next one must wait for.
struct Pred {
    id: ActorId,
    done: oneshot::Receiver<()>,
    /// Still counts the parked incarnation's queue; the next one inherits it.
    depth: Arc<AtomicUsize>,
}

/// The ractor message: an H7 message plus its admission ticket.
struct Cmd {
    msg: Msg,
    admit: Admit,
}

/// Holds one unit of an actor's admission count until dropped.
struct Admit(Arc<AtomicUsize>);

impl Drop for Admit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl RactorRuntime {
    /// Must be called inside a tokio runtime (it spawns the supervisor).
    ///
    /// # Panics
    ///
    /// If ractor cannot spawn the supervisor, which only happens outside a
    /// tokio runtime.
    pub fn new(cfg: RuntimeConfig) -> Self {
        let shared = Arc::new(Shared {
            cap: cfg.mailbox.max(1),
            store: cfg.store,
            slots: DashMap::new(),
            preds: DashMap::new(),
            by_id: DashMap::new(),
            restarts: AtomicU64::new(0),
        });
        let (sup, _join) = ActorRuntime::spawn_instant(None, Supervisor, shared.clone())
            .expect("spawn the thread supervisor");
        RactorRuntime { shared, sup }
    }

    pub fn stats(&self) -> RuntimeStats {
        RuntimeStats {
            slots: self.shared.slots.len(),
            preds: self.shared.preds.len(),
            by_id: self.shared.by_id.len(),
            restarts: self.shared.restarts.load(Ordering::Relaxed),
        }
    }

    /// The actor and admission counter for `addr`, spawning one if none is live.
    fn slot(&self, addr: &Address) -> Result<(ActorRef<Cmd>, Arc<AtomicUsize>), SendError> {
        if let Some(slot) = self.shared.slots.get(addr) {
            return Ok((slot.actor.clone(), slot.depth.clone()));
        }
        match self.shared.slots.entry(addr.clone()) {
            Entry::Occupied(e) => Ok((e.get().actor.clone(), e.get().depth.clone())),
            Entry::Vacant(e) => {
                let slot = self.spawn(addr)?;
                let out = (slot.actor.clone(), slot.depth.clone());
                e.insert(slot);
                Ok(out)
            }
        }
    }

    /// Spawns an incarnation without waiting for it to start; messages
    /// queue meanwhile. Called with the address's slot entry locked.
    fn spawn(&self, addr: &Address) -> Result<Slot, SendError> {
        let (prev, depth) = match self.shared.preds.remove(addr) {
            Some((_, p)) => (Some(p.done), p.depth),
            None => (None, Arc::new(AtomicUsize::new(0))),
        };
        let (done_tx, done) = oneshot::channel();
        let (started_tx, started) = oneshot::channel();
        let args = ThreadArgs {
            addr: addr.clone(),
            shared: self.shared.clone(),
            prev,
            started: started_tx,
            done: done_tx,
        };
        let (actor, _join) =
            ActorRuntime::spawn_linked_instant(None, ThreadActor, args, self.sup.get_cell())
                .map_err(|err| {
                    tracing::warn!(code = "h7/actor_spawn_failed", thread = %addr, %err);
                    SendError::Gone
                })?;
        self.shared.by_id.insert(actor.get_id(), addr.clone());
        Ok(Slot {
            actor,
            depth,
            started,
            done,
        })
    }
}

impl Shared {
    /// Drops the slot for `addr` if it is still incarnation `id`.
    fn forget(&self, addr: &Address, id: ActorId) {
        self.slots
            .remove_if(addr, |_, slot| slot.actor.get_id() == id);
        self.by_id.remove(&id);
    }
}

impl Drop for RactorRuntime {
    fn drop(&mut self) {
        self.sup.stop_children(None);
        self.sup.stop(None);
    }
}

impl Runtime for RactorRuntime {
    fn ensure(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        let (tx, rx) = oneshot::channel();
        let sent = self.send(addr, Msg::Ping(tx));
        let addr = addr.clone();
        Box::pin(async move {
            match sent {
                Ok(()) => rx
                    .await
                    .map_err(|_| anyhow::anyhow!("h7/actor_start_failed: {addr}")),
                // A full mailbox means the actor is already live.
                Err(SendError::Busy(_)) => Ok(()),
                Err(SendError::Gone) => Err(anyhow::anyhow!("h7/actor_gone: {addr}")),
            }
        })
    }

    fn send(&self, addr: &Address, msg: Msg) -> Result<(), SendError> {
        let mut msg = msg;
        // A second try covers an actor that began draining (park) or died
        // between the lookup and the send: ractor hands the message back.
        for _ in 0..2 {
            let (actor, depth) = self.slot(addr)?;
            if depth.fetch_add(1, Ordering::AcqRel) >= self.shared.cap {
                depth.fetch_sub(1, Ordering::AcqRel);
                return Err(SendError::Busy(RETRY_HINT));
            }
            match actor.send_message(Cmd {
                msg,
                admit: Admit(depth),
            }) {
                Ok(()) => return Ok(()),
                Err(MessagingErr::SendErr(cmd)) => {
                    msg = cmd.msg;
                    self.shared.forget(addr, actor.get_id());
                }
                Err(_) => return Err(SendError::Gone),
            }
        }
        Err(SendError::Gone)
    }

    fn park(&self, addr: &Address) -> BoxFut<'_, anyhow::Result<()>> {
        // Take the slot and leave its `done` for the next incarnation in one
        // step, so a send racing the park waits for this one to stop.
        let taken = match self.shared.slots.entry(addr.clone()) {
            Entry::Occupied(e) => {
                let slot = e.remove();
                let id = slot.actor.get_id();
                self.shared.preds.insert(
                    addr.clone(),
                    Pred {
                        id,
                        done: slot.done,
                        depth: slot.depth,
                    },
                );
                Some((id, slot.actor, slot.started))
            }
            Entry::Vacant(_) => None,
        };
        let Some((id, actor, started)) = taken else {
            return Box::pin(async { Ok(()) });
        };
        // The drain runs on its own task, so a caller that drops the
        // returned future (a timeout, a lost select) still drains the old
        // incarnation; otherwise the next one would wait for it forever.
        let shared = self.shared.clone();
        let addr = addr.clone();
        let drain = tokio::spawn(async move {
            // ractor refuses to link (so to start) an actor that began
            // draining during pre_start, and drops its queue: wait until it
            // runs. An Err means it already died.
            let _ = started.await;
            // Handles everything already queued, then stops. An Err means it
            // had already stopped.
            let _ = actor.drain_and_wait(None).await;
            shared.preds.remove_if(&addr, |_, p| p.id == id);
            shared.by_id.remove(&id);
        });
        Box::pin(async move {
            drain
                .await
                .map_err(|err| anyhow::anyhow!("h7/park_failed: {err}"))
        })
    }

    fn live(&self) -> usize {
        self.shared.slots.len()
    }
}

struct ThreadActor;

struct ThreadArgs {
    addr: Address,
    shared: Arc<Shared>,
    prev: Option<oneshot::Receiver<()>>,
    started: oneshot::Sender<()>,
    done: oneshot::Sender<()>,
}

struct ThreadState {
    addr: Address,
    shared: Arc<Shared>,
    /// The thread's head seq, loaded from the store on first use.
    seq: Option<u64>,
    /// Fired once the actor is linked and running.
    started: Option<oneshot::Sender<()>>,
    /// Dropped when this incarnation stops, which wakes the next one.
    done: Option<oneshot::Sender<()>>,
}

impl ThreadState {
    /// The head seq, rebuilding it from the store if needed.
    async fn load(&mut self) -> Option<u64> {
        if let Some(seq) = self.seq {
            return Some(seq);
        }
        match self.shared.store.head(&self.addr).await {
            Ok((seq, _)) => {
                self.seq = Some(seq);
                Some(seq)
            }
            Err(err) => {
                tracing::warn!(code = "h7/store_error", thread = %self.addr, %err);
                None
            }
        }
    }

    async fn append(&mut self, kind: &str, payload: Vec<u8>) -> Option<u64> {
        self.load().await?;
        match self
            .shared
            .store
            .append(&self.addr, kind, &[], payload)
            .await
        {
            Ok(seq) => {
                self.seq = Some(seq);
                Some(seq)
            }
            Err(err) => {
                tracing::warn!(code = "h7/store_error", thread = %self.addr, %err);
                None
            }
        }
    }

    /// Handles one message. A store error drops the reply, so the caller
    /// sees a closed channel; the actor stays up.
    async fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Send { text, reply } => {
                if let (Some(seq), Some(reply)) =
                    (self.append("send", text.into_bytes()).await, reply)
                {
                    let _ = reply.send(seq);
                }
            }
            Msg::Event { kind, payload } => {
                if kind == PANIC_KIND {
                    panic!("panic event for {}", self.addr);
                }
                self.append(&kind, payload).await;
            }
            Msg::Ping(tx) => {
                if self.load().await.is_some() {
                    let _ = tx.send(());
                }
            }
        }
    }
}

impl Actor for ThreadActor {
    type Msg = Cmd;
    type State = ThreadState;
    type Arguments = ThreadArgs;

    async fn pre_start(
        &self,
        _myself: ActorRef<Cmd>,
        args: ThreadArgs,
    ) -> Result<ThreadState, ActorProcessingErr> {
        // Never two incarnations of one thread at once: wait for the parked one.
        if let Some(prev) = args.prev {
            let _ = prev.await;
        }
        Ok(ThreadState {
            addr: args.addr,
            shared: args.shared,
            seq: None,
            started: Some(args.started),
            done: Some(args.done),
        })
    }

    async fn post_start(
        &self,
        _myself: ActorRef<Cmd>,
        state: &mut ThreadState,
    ) -> Result<(), ActorProcessingErr> {
        if let Some(started) = state.started.take() {
            let _ = started.send(());
        }
        Ok(())
    }

    async fn handle(
        &self,
        _myself: ActorRef<Cmd>,
        cmd: Cmd,
        state: &mut ThreadState,
    ) -> Result<(), ActorProcessingErr> {
        // `_admit` (not `_`) lives until the message is finished.
        let Cmd { msg, admit: _admit } = cmd;
        if let Err(panic) = AssertUnwindSafe(state.apply(msg)).catch_unwind().await {
            state.shared.restarts.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                code = "h7/actor_restarted",
                thread = %state.addr,
                panic = panic_text(panic.as_ref()),
            );
            // Restart in place: forget the state, rebuild it from the store.
            // A panic here too must not kill the actor (ractor would drop
            // its queue): leave the seq unloaded for the next message.
            state.seq = None;
            if let Err(panic) = AssertUnwindSafe(state.load()).catch_unwind().await {
                tracing::warn!(
                    code = "h7/actor_restart_failed",
                    thread = %state.addr,
                    panic = panic_text(panic.as_ref()),
                );
                state.seq = None;
            }
        }
        Ok(())
    }

    async fn post_stop(
        &self,
        _myself: ActorRef<Cmd>,
        state: &mut ThreadState,
    ) -> Result<(), ActorProcessingErr> {
        state.done.take();
        Ok(())
    }
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = panic.downcast_ref::<&str>() {
        s
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s
    } else {
        "unknown panic"
    }
}

/// Never receives messages; it only hears from its children.
enum SupMsg {}

/// Links every thread actor. Never stops on a child exit (ractor's default
/// would); a dead child is forgotten and the next send wakes a new one.
struct Supervisor;

impl Actor for Supervisor {
    type Msg = SupMsg;
    type State = Arc<Shared>;
    type Arguments = Arc<Shared>;

    async fn pre_start(
        &self,
        _myself: ActorRef<SupMsg>,
        shared: Arc<Shared>,
    ) -> Result<Arc<Shared>, ActorProcessingErr> {
        Ok(shared)
    }

    async fn handle_supervisor_evt(
        &self,
        _myself: ActorRef<SupMsg>,
        evt: SupervisionEvent,
        shared: &mut Arc<Shared>,
    ) -> Result<(), ActorProcessingErr> {
        match evt {
            SupervisionEvent::ActorFailed(cell, err) => {
                let id = cell.get_id();
                shared.restarts.fetch_add(1, Ordering::Relaxed);
                if let Some((_, addr)) = shared.by_id.remove(&id) {
                    tracing::warn!(code = "h7/actor_failed", thread = %addr, %err);
                    shared.forget(&addr, id);
                }
            }
            SupervisionEvent::ActorTerminated(cell, _, _) => {
                shared.by_id.remove(&cell.get_id());
            }
            _ => {}
        }
        Ok(())
    }
}
