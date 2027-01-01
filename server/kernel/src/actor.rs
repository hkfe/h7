//! The actor contract (spec 7.1). A system registers a `Factory` for an
//! address pattern; the kernel wakes a `Behaviour` from it on the first
//! letter, rebuilds it with `start` after a failure, and drops it on park.
//! The kernel never looks inside a behaviour (spec 3).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};

use ractor::ActorRef;
use tokio::task::AbortHandle;

use crate::cell::Cmd;
use crate::error::{ActorFault, SendError};
use crate::letter::{Body, Letter};
use crate::mailbox::{Admission, Incarnation};
use crate::router::Router;
use crate::store::{ActorStore, BoxFuture, NewEntry, StoreFault};
use crate::{Address, ChainHead, Envelope, Grant, Kind, MsgId};

/// What runs at an address.
pub trait Behaviour: Send + 'static {
    /// Rebuilds the state from the store (and sets the grant with
    /// `Ctx::set_grant`). Called once per incarnation before its first
    /// letter, and again after every restart in place.
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>>;
    /// Handles one letter. A panic or an `Err` restarts the behaviour in
    /// place (the letter is lost, the queue is kept).
    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>>;
}

/// Makes a fresh behaviour for an address.
pub trait Factory: Send + Sync + 'static {
    fn make(&self, addr: &Address) -> Box<dyn Behaviour>;
}

impl<F> Factory for F
where
    F: Fn(&Address) -> Box<dyn Behaviour> + Send + Sync + 'static,
{
    fn make(&self, addr: &Address) -> Box<dyn Behaviour> {
        self(addr)
    }
}

/// What a behaviour may use: its address, its grant, the store, and sends
/// that always say who sent them (no raw router: Plan 1B decision 17).
#[derive(Clone)]
pub struct Ctx {
    addr: Address,
    router: Router,
    /// The grant this incarnation's calls and stream opens carry.
    grant: Arc<RwLock<Grant>>,
    /// The letter being handled (the cause of its replies and follow-ups).
    current: Option<MsgId>,
    /// The request the letter being handled is part of (`Letter::trace`):
    /// the cause of the calls it leads to and of the entries it appends.
    trace: Option<MsgId>,
    /// The incarnation's own timers (Task 7).
    pub(crate) scope: Arc<Scope>,
}

impl Ctx {
    pub(crate) fn new(addr: Address, router: Router) -> Ctx {
        Ctx {
            addr,
            router,
            grant: Arc::new(RwLock::new(Grant::None)),
            current: None,
            trace: None,
            scope: Arc::new(Scope::new()),
        }
    }

    /// The cell sets it around each `handle`, with the letter's trace.
    pub(crate) fn set_current(&mut self, id: Option<MsgId>, trace: Option<MsgId>) {
        self.current = id;
        self.trace = trace;
    }

    pub fn addr(&self) -> &Address {
        &self.addr
    }

    pub(crate) fn router(&self) -> &Router {
        &self.router
    }

    pub fn store(&self) -> &dyn ActorStore {
        self.router.shared.store.as_ref()
    }

    /// The grant this actor's `call` and `stream_open` letters carry (the
    /// Warden's full check, Plan 4 decision 7). Set it in `start`.
    pub fn set_grant(&self, grant: Grant) {
        *self.grant.write().unwrap_or_else(PoisonError::into_inner) = grant;
    }

    pub fn grant(&self) -> Grant {
        self.grant
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The id of the letter being handled, if any.
    pub fn current(&self) -> Option<MsgId> {
        self.current
    }

    /// The request the letter being handled is part of, if any (contract
    /// spec 8.5). Log entries it leads to use it as their cause.
    pub fn trace(&self) -> Option<MsgId> {
        self.trace
    }

    /// A letter from this actor: `call` and `stream_open` carry the grant
    /// and the trace of the letter being handled, so one id follows a
    /// request through every hop (spec 10.3). Other kinds are caused by the
    /// letter being handled. Override the cause with `.caused_by(..)` (or
    /// use `follow`).
    pub fn letter(&self, to: Address, kind: Kind, body: Body) -> Letter {
        let granted = matches!(kind, Kind::Call | Kind::StreamOpen);
        let mut letter = Envelope::new(kind, self.addr.clone(), to, body);
        if granted {
            letter = letter.with_grant(self.grant());
        }
        let cause = if granted { self.trace } else { self.current };
        if let Some(cause) = cause {
            letter = letter.caused_by(cause);
        }
        letter
    }

    /// Sends `letter(to, kind, body)` (actor to actor by address).
    pub fn send(&self, to: Address, kind: Kind, body: Body) -> Result<MsgId, SendError> {
        self.send_letter(self.letter(to, kind, body))
    }

    /// Sends a prepared letter; its `from` is always this actor.
    pub fn send_letter(&self, mut letter: Letter) -> Result<MsgId, SendError> {
        letter.from = self.addr.clone();
        let id = letter.id;
        self.router.send(letter)?;
        Ok(id)
    }

    /// Replies to `to`'s sender, caused by `to` (the Warden matches it to the call).
    pub fn reply(&self, to: &Letter, body: Body) -> Result<MsgId, SendError> {
        self.send_letter(
            Envelope::new(Kind::Reply, self.addr.clone(), to.from.clone(), body).caused_by(to.id),
        )
    }

    /// An `event`, `stream_chunk`, `stream_close` or `cancel` under `cause`
    /// (the open `stream_open` or `call` the Warden checks it against).
    pub fn follow(
        &self,
        to: Address,
        kind: Kind,
        cause: MsgId,
        body: Body,
    ) -> Result<MsgId, SendError> {
        self.send_letter(self.letter(to, kind, body).caused_by(cause))
    }

    /// Appends to this actor's log. A busy store is waited out, never
    /// surfaced (spec 10.1 "waiting replaces refusing"; Plan 2's contract).
    pub async fn append(&self, entry: &NewEntry) -> Result<ChainHead, StoreFault> {
        loop {
            match self.store().append(&self.addr, entry).await {
                Err(StoreFault::Busy { retry_after }) => tokio::time::sleep(retry_after).await,
                other => return other,
            }
        }
    }
}

/// The incarnation's own timers (Task 7, decision 12): cancelled when it
/// restarts in place, parks or stops.
pub(crate) struct Scope {
    timers: Mutex<Vec<AbortHandle>>,
    /// Bumped by every `cancel_all`: a timer set before it belongs to an
    /// earlier behaviour (its panic report must not restart the next one).
    generation: AtomicU64,
    /// Set once in `pre_start`; incarnation timers post to it.
    pub(crate) own: OnceLock<Own>,
}

/// Where an incarnation timer posts: the incarnation's own mailbox.
pub(crate) struct Own {
    pub(crate) actor: ActorRef<Cmd>,
    pub(crate) admission: Arc<Admission>,
    /// Weak: a timer must not keep a stopped incarnation's accounting alive.
    pub(crate) inc: Weak<Incarnation>,
}

impl Scope {
    pub(crate) fn new() -> Scope {
        Scope {
            timers: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            own: OnceLock::new(),
        }
    }

    pub(crate) fn keep(&self, timer: AbortHandle) {
        let mut timers = self.timers.lock().unwrap_or_else(PoisonError::into_inner);
        timers.retain(|t| !t.is_finished());
        timers.push(timer);
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn cancel_all(&self) {
        let mut timers = self.timers.lock().unwrap_or_else(PoisonError::into_inner);
        self.generation.fetch_add(1, Ordering::SeqCst);
        for timer in timers.drain(..) {
            timer.abort();
        }
    }
}
