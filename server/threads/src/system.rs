//! Wiring for the server binary (spec 7.2 to 7.4, 14): the kernel with
//! the keeper as notice sink, the thread factory, the placement actor, the
//! limits keeper, and a caller for the server's own requests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::Limits;
use h7_kernel::gate::Gate;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, Ctx, Envelope, Factory, Grant, Kernel,
    KernelConfig, Kind, Letter, MsgId, Router, SendError,
};
use h7_placement::{
    PlaceRequest, PlacementError, PlacementFactory, PlacementMsg, PlacementReply,
    placement_address, placement_pattern,
};
use h7_statetree::replicator::{NoticeSink as TreeNoticeSink, Replicator};
use tokio::sync::oneshot;

use crate::ThreadError;
use crate::actor::{ThreadDeps, ThreadFactory, thread_pattern};
use crate::approval::kept::{ApprovalsConfig, KeptRules};
use crate::codes;
use crate::grants::{GRANT_DAYS, NodeGrants, RENEW_WITHIN_SECS};
use crate::keeper::{
    GrantSource, Keeper, KeeperActions, KeeperConfig, KeeperHandle, KeeperTask, KernelActions,
    MemoryProbe, limits_address,
};
use crate::msg::{CreateThread, ThreadMsg, ThreadReply};
use crate::signals::AppendHook;

/// Wrap the kernel's store in `NotifyingStore::new(store, Arc::new(ReplicatorHook(replicator)))`
/// so the replicator hears of every append, whoever wrote it.
pub struct ReplicatorHook(pub Replicator);

impl AppendHook for ReplicatorHook {
    fn appended(&self, thread: &Address) {
        self.0.appended(thread);
    }
}

/// The kernel's config from `[limits]`: the mailbox bound and the notice
/// sink (the keeper, through `ThreadSystem::start`).
pub fn kernel_config(
    store: Arc<dyn ActorStore>,
    gate: Arc<dyn Gate<Body>>,
    limits: &h7_config::Limits,
    notices: Arc<dyn NoticeSink>,
) -> KernelConfig {
    let mailbox = usize::try_from(limits.mailbox).unwrap_or(usize::MAX);
    KernelConfig::new(store, gate)
        .with_mailbox(mailbox)
        .with_notices(notices)
}

#[derive(Debug, thiserror::Error)]
pub enum SystemError {
    #[error(transparent)]
    Placement(#[from] PlacementError),
    #[error(transparent)]
    Thread(#[from] ThreadError),
    /// The gate or the receiver refused the letter, with its code.
    #[error("{message}")]
    Refused { code: &'static str, message: String },
    #[error("no reply from {to} in time")]
    NoReply { to: Address },
}

impl SystemError {
    pub fn code(&self) -> &'static str {
        match self {
            SystemError::Placement(e) => e.code(),
            SystemError::Thread(e) => e.code(),
            SystemError::Refused { code, .. } => code,
            SystemError::NoReply { .. } => codes::THREAD_NO_REPLY,
        }
    }

    fn bad_reply(addr: &Address, what: &'static str) -> SystemError {
        SystemError::Thread(ThreadError::BadMessage {
            addr: addr.clone(),
            what,
        })
    }
}

/// Joins system errors to `h7-errors` (spec 10.2, Plan 11a Task 10).
impl h7_errors::Coded for SystemError {
    fn code(&self) -> h7_errors::Code {
        codes::coded(SystemError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        Some(match self {
            SystemError::Placement(e) => e.next_step().to_owned(),
            SystemError::Thread(e) => e.next_step().into_owned(),
            SystemError::Refused { code, .. } => codes::next_step(code).to_owned(),
            SystemError::NoReply { .. } => codes::next_step(codes::THREAD_NO_REPLY).to_owned(),
        })
    }
}

/// Where the system's own calls come from: `h7://<owner>/<node>/system/threads`.
/// `system_grant` issues its token for this address and `ThreadSystem::start`
/// registers the caller here, so the two never drift apart.
pub fn caller_address(home: &Address) -> Result<Address, SystemError> {
    let node = home.node_address();
    node.child("system", "threads").map_err(|e| {
        SystemError::Thread(ThreadError::State {
            addr: node.clone(),
            source: ThreadError::source_of(e),
        })
    })
}

/// The token the system's caller sends with: a root grant from the node
/// key for `caller_address(home)` with `limits` (normally `root_limits`).
pub fn system_grant(
    grants: &NodeGrants,
    home: &Address,
    limits: &Limits,
) -> Result<Grant, SystemError> {
    let me = caller_address(home)?;
    let issued = grants.issue(&me, limits)?;
    Ok(Grant::Token(Bytes::from(issued.token.as_bytes().to_vec())))
}

const DAY_SECS: u64 = 86_400;

fn wall_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The system caller's grant (spec 8, Decision 5), renewed before it
/// expires: the system runs longer than one token lives. A token with
/// `RENEW_WITHIN_SECS` or less left is issued again for
/// `caller_address(home)`, with the same scope and `expires_at` moved to
/// `now + GRANT_DAYS` days. The keeper's letters use the same source.
pub struct SystemGrant {
    grants: Arc<NodeGrants>,
    holder: Address,
    limits: Limits,
    clock: fn() -> u64,
    current: Mutex<Option<(Grant, u64)>>,
}

impl SystemGrant {
    /// Issues the first token at once, so a bad key or limits fail here.
    pub fn new(
        grants: Arc<NodeGrants>,
        home: &Address,
        limits: Limits,
    ) -> Result<SystemGrant, SystemError> {
        let holder = caller_address(home)?;
        let source = SystemGrant {
            grants,
            holder,
            limits,
            clock: wall_secs,
            current: Mutex::new(None),
        };
        source.refresh()?;
        Ok(source)
    }

    /// The clock in seconds; give it the same clock as the `NodeGrants`.
    pub fn with_clock(mut self, now_secs: fn() -> u64) -> SystemGrant {
        self.clock = now_secs;
        *self
            .current
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self
    }

    /// The current token, issued again when it is near its expiry.
    pub fn refresh(&self) -> Result<Grant, SystemError> {
        let now = (self.clock)();
        let renew_by = now.saturating_add(RENEW_WITHIN_SECS);
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((grant, expires_at)) = current.as_ref()
            && *expires_at > renew_by
        {
            return Ok(grant.clone());
        }
        let mut limits = self.limits.clone();
        if limits.expires_at <= renew_by {
            limits.expires_at = now.saturating_add(GRANT_DAYS * DAY_SECS);
        }
        let issued = self.grants.issue(&self.holder, &limits)?;
        let grant = Grant::Token(Bytes::from(issued.token.as_bytes().to_vec()));
        *current = Some((grant.clone(), issued.verified.effective.expires_at));
        Ok(grant)
    }
}

impl GrantSource for SystemGrant {
    fn grant(&self) -> Grant {
        match self.refresh() {
            Ok(grant) => grant,
            Err(e) => {
                // The old token (or none) goes out, so the Warden refuses
                // with its own code and the caller sees the refusal.
                tracing::warn!(holder = %self.holder, error = %e, "the system grant was not renewed");
                self.current
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .map(|(grant, _)| grant.clone())
                    .unwrap_or(Grant::None)
            }
        }
    }
}

type Waiting = Arc<Mutex<HashMap<MsgId, oneshot::Sender<Body>>>>;

/// Calls from the server itself: replies come back to `me` and are matched
/// to the waiting call by their cause.
pub struct Caller {
    me: Address,
    router: Router,
    waiting: Waiting,
}

/// The caller's inbox. A parked inbox is rebuilt over the same `Waiting`,
/// so calls in flight survive a park.
struct CallerInbox(Waiting);

impl Behaviour for CallerInbox {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        let waiting = match (letter.kind, letter.cause) {
            (Kind::Reply, Some(cause)) => self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&cause),
            _ => None,
        };
        match waiting {
            // An error only means the call already gave up.
            Some(tx) => {
                let _ = tx.send(letter.payload);
            }
            None => tracing::debug!(
                from = %letter.from,
                kind = ?letter.kind,
                "letter to the system caller dropped: no call waits for it"
            ),
        }
        Box::pin(async { Ok(()) })
    }
}

impl Caller {
    pub fn register(kernel: &Kernel, me: Address) -> Caller {
        let waiting: Waiting = Arc::default();
        let inbox = waiting.clone();
        let factory: Arc<dyn Factory> = Arc::new(move |_a: &Address| -> Box<dyn Behaviour> {
            Box::new(CallerInbox(inbox.clone()))
        });
        kernel.register(AddrPattern::exact(&me), factory);
        Caller {
            me,
            router: kernel.router(),
            waiting,
        }
    }

    pub fn address(&self) -> &Address {
        &self.me
    }

    /// Sends `body` as a call and waits for its reply. A busy mailbox is
    /// waited out (spec 10.1); a refusal keeps its code; no route, a stopped
    /// kernel or no reply within `timeout` is `NoReply`. One deadline
    /// covers the whole call: waiting out a busy mailbox counts too.
    pub async fn call(
        &self,
        to: &Address,
        body: Body,
        grant: Grant,
        timeout: Duration,
    ) -> Result<Body, SystemError> {
        let env = Envelope::new(Kind::Call, self.me.clone(), to.clone(), body).with_grant(grant);
        let id = env.id;
        let (tx, rx) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let no_reply = || SystemError::NoReply { to: to.clone() };
        let call = async {
            self.router.send_waiting(env).await.map_err(|e| match e {
                SendError::Refused { code, message } => SystemError::Refused { code, message },
                _ => no_reply(),
            })?;
            rx.await.map_err(|_| no_reply())
        };
        let outcome = tokio::time::timeout(timeout, call)
            .await
            .unwrap_or_else(|_| Err(no_reply()));
        if outcome.is_err() {
            self.forget(&id);
        }
        outcome
    }

    fn forget(&self, id: &MsgId) {
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
    }
}

/// `limits/main`'s inbox: the keeper's letters are calls (so the Warden
/// admits them), and their replies land here and are dropped. Delivering
/// them closes each call in the Warden's table of open calls. A call to
/// `limits/main` gets a coded refusal, so its sender does not wait out
/// its whole timeout.
struct LimitsInbox(Address);

impl Behaviour for LimitsInbox {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        match letter.kind {
            Kind::Reply => {}
            Kind::Call => {
                let e = ThreadError::BadMessage {
                    addr: self.0.clone(),
                    what: "limits/main takes no letters",
                };
                if let Err(err) = ctx.reply(&letter, Body::local(ThreadReply::failed(&e))) {
                    tracing::warn!(addr = %self.0, error = %err, "reply not delivered");
                }
            }
            _ => {
                tracing::debug!(from = %letter.from, kind = ?letter.kind, "letter to limits/main dropped")
            }
        }
        Box::pin(async { Ok(()) })
    }
}

/// The kernel needs its notice sink before the keeper (whose actions need
/// the kernel) exists: this forwards once the keeper is up. The server
/// binary puts it in its notice chain before its kernel starts, and
/// [`ThreadSystem::start_on`] fills it.
#[derive(Default)]
pub struct KeeperSlot(OnceLock<KeeperHandle>);

impl KeeperSlot {
    pub fn new() -> Arc<KeeperSlot> {
        Arc::new(KeeperSlot::default())
    }

    /// The first fill wins; a second is ignored.
    pub(crate) fn fill(&self, handle: KeeperHandle) {
        let _ = self.0.set(handle);
    }
}

impl NoticeSink for KeeperSlot {
    fn notice(&self, notice: Notice) {
        match self.0.get() {
            Some(k) => NoticeSink::notice(k, notice),
            None => tracing::warn!(
                code = notice.code,
                addr = %notice.addr,
                detail = %notice.detail,
                "notice before the keeper started"
            ),
        }
    }

    fn recovered(&self, addr: &Address) {
        if let Some(k) = self.0.get() {
            k.recovered(addr);
        }
    }
}

pub struct SystemConfig {
    pub home: Address,
    pub limits: h7_config::Limits,
    pub keeper: KeeperConfig,
    /// The system's own grant for creates, keeper letters and placement
    /// calls, asked at every send (`SystemGrant` renews it; a fixed
    /// `system_grant` token also works for short runs). A `Create` without
    /// a verified grant is refused.
    pub grant: Arc<dyn GrantSource>,
    pub call_timeout: Duration,
    /// `[approvals]` (Decision 16): config rules and the prompt timeout.
    pub approvals: ApprovalsConfig,
}

pub struct ThreadSystem {
    kernel: Arc<Kernel>,
    home: Address,
    keeper: KeeperHandle,
    caller: Caller,
    grant: Arc<dyn GrantSource>,
    timeout: Duration,
    /// `None` only after `shutdown` took it.
    keeper_task: Option<KeeperTask>,
}

impl ThreadSystem {
    /// Starts its own kernel (the keeper as its notice sink), then
    /// [`ThreadSystem::start_on`] it. Must run inside a tokio runtime.
    pub fn start(
        cfg: SystemConfig,
        store: Arc<dyn ActorStore>,
        gate: Arc<dyn Gate<Body>>,
        deps: ThreadDeps,
        probe: Box<dyn MemoryProbe>,
        tree_notices: Arc<dyn TreeNoticeSink>,
        tune: impl FnOnce(Keeper) -> Keeper,
    ) -> Result<ThreadSystem, SystemError> {
        let home = cfg.home.node_address();
        caller_address(&home)?;
        let slot = KeeperSlot::new();
        let kernel = Kernel::start(kernel_config(
            store.clone(),
            gate,
            &cfg.limits,
            slot.clone(),
        ))
        .map_err(|e| ThreadError::State {
            addr: home.clone(),
            source: ThreadError::source_of(e),
        })?;
        ThreadSystem::start_on(
            Arc::new(kernel),
            slot,
            cfg,
            store,
            deps,
            probe,
            tree_notices,
            tune,
        )
    }

    /// Everything `start` does after the kernel starts, on a kernel it is
    /// given (the server binary's one kernel, Plan 11b decision 16):
    /// registers the thread factory, the placement actor, the caller and
    /// the `limits/main` inbox, applies `[approvals]`, fills `slot` with the
    /// keeper and spawns it. `slot` must be the kernel's notice sink (or in
    /// its chain). Must run inside a tokio runtime.
    #[allow(clippy::too_many_arguments)]
    pub fn start_on(
        kernel: Arc<Kernel>,
        slot: Arc<KeeperSlot>,
        cfg: SystemConfig,
        store: Arc<dyn ActorStore>,
        deps: ThreadDeps,
        probe: Box<dyn MemoryProbe>,
        tree_notices: Arc<dyn TreeNoticeSink>,
        tune: impl FnOnce(Keeper) -> Keeper,
    ) -> Result<ThreadSystem, SystemError> {
        let home = cfg.home.node_address();
        let me = caller_address(&home)?;

        let actions: Arc<dyn KeeperActions> = Arc::new(KernelActions::new(
            kernel.clone(),
            store,
            home.clone(),
            cfg.grant.clone(),
        ));
        let (keeper, handle) = Keeper::new(cfg.keeper.clone(), home.clone(), probe, actions);
        let keeper = tune(keeper);
        slot.fill(handle.clone());
        let limits_inbox: Arc<dyn Factory> =
            Arc::new(|a: &Address| -> Box<dyn Behaviour> { Box::new(LimitsInbox(a.clone())) });
        kernel.register(AddrPattern::exact(&limits_address(&home)), limits_inbox);

        // [approvals]: each bad spec, and a rules file that cannot be read,
        // is a coded notice (it shows in limits/main as tree.notice).
        let (kept, bad) = KeptRules::from_config(&cfg.approvals.allow);
        let rule_notice = |detail: String| {
            Notice::new(
                codes::RULE_INVALID,
                home.clone(),
                detail,
                codes::next_step(codes::RULE_INVALID),
            )
        };
        for e in bad {
            NoticeSink::notice(&handle, rule_notice(e.to_string()));
        }
        if let Some(why) = deps.rules.error() {
            NoticeSink::notice(&handle, rule_notice(why));
        }
        let deps = deps
            .with_kept(kept)
            .with_prompt_timeout(cfg.approvals.prompt_timeout)
            .with_tiers(Arc::new(handle.clone()))
            .with_notices(Arc::new(handle.clone()));

        // Every route exists before the keeper's first advert and park.
        let threads: Arc<dyn Factory> = Arc::new(ThreadFactory::new(Arc::new(deps)));
        kernel.register(thread_pattern(&home), threads);
        let placement: Arc<dyn Factory> = Arc::new(PlacementFactory::new(home.clone()));
        kernel.register(placement_pattern(&home), placement);
        let caller = Caller::register(&kernel, me);

        let keeper_task = keeper.spawn(tree_notices);
        Ok(ThreadSystem {
            kernel,
            home,
            keeper: handle,
            caller,
            grant: cfg.grant,
            timeout: cfg.call_timeout,
            keeper_task: Some(keeper_task),
        })
    }

    pub fn kernel(&self) -> &Arc<Kernel> {
        &self.kernel
    }

    pub fn keeper(&self) -> &KeeperHandle {
        &self.keeper
    }

    pub async fn placement(&self, msg: PlacementMsg) -> Result<PlacementReply, SystemError> {
        let to = placement_address(&self.home);
        let body = self
            .caller
            .call(&to, Body::local(msg), self.grant.grant(), self.timeout)
            .await?;
        body.take::<PlacementReply>()
            .map_err(|_| SystemError::bad_reply(&to, "not a placement reply"))
    }

    /// Places the thread (home unless `node` names another node; another
    /// node is `h7/placement_remote` in 0.6.0), then creates it at
    /// `<node>/thread/<id>`, on the default account of its backend. A bad
    /// `id` or the id of an account is refused before any letter.
    pub async fn create(
        &self,
        node: Option<String>,
        id: &str,
        msg: CreateThread,
    ) -> Result<Address, SystemError> {
        if self.home.child("thread", id).is_err() {
            return Err(SystemError::bad_reply(&self.home, "not a valid thread id"));
        }
        // Which account a thread is on is the user's choice, in one call.
        if msg.backend.contains('.') {
            let what = "a new thread names a backend, not an account";
            return Err(SystemError::bad_reply(&self.home, what));
        }
        let req = PlaceRequest {
            node,
            backend: msg.backend.clone(),
        };
        let node = match self.placement(PlacementMsg::Place(req)).await? {
            PlacementReply::Placed(placed) => placed?.local()?,
            PlacementReply::Failed { code, message } => {
                return Err(SystemError::Refused { code, message });
            }
            _ => {
                return Err(SystemError::bad_reply(
                    &placement_address(&self.home),
                    "not a placement answer",
                ));
            }
        };
        let thread = node
            .child("thread", id)
            .map_err(|_| SystemError::bad_reply(&node, "not a valid thread id"))?;
        match self.call(&thread, ThreadMsg::Create(msg)).await? {
            ThreadReply::Created { thread } => Ok(thread),
            ThreadReply::Failed { code, message } => Err(SystemError::Refused { code, message }),
            _ => Err(SystemError::bad_reply(&thread, "not a create reply")),
        }
    }

    pub async fn call(&self, thread: &Address, msg: ThreadMsg) -> Result<ThreadReply, SystemError> {
        let body = self
            .caller
            .call(thread, Body::local(msg), self.grant.grant(), self.timeout)
            .await?;
        body.take::<ThreadReply>()
            .map_err(|_| SystemError::bad_reply(thread, "not a thread reply"))
    }

    /// Stops the keeper and waits for it (aborting `supervise`'s handle
    /// would only detach its inner task). The kernel stops when the last
    /// `Arc<Kernel>` drops; the keeper's actions hold one, so the keeper
    /// goes first.
    pub async fn shutdown(mut self) {
        if let Some(task) = self.keeper_task.take() {
            task.stop().await;
        }
    }
}

/// Dropped without `shutdown` (an error path, a panic): the keeper is told
/// to stop, so it lets go of the kernel. Without this, the kernel and the
/// keeper hold each other and run for the rest of the process.
impl Drop for ThreadSystem {
    fn drop(&mut self) {
        if let Some(task) = &self.keeper_task {
            task.signal();
        }
    }
}
