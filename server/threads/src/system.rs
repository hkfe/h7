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
use crate::grants::NodeGrants;
use crate::keeper::{
    Keeper, KeeperActions, KeeperConfig, KeeperHandle, KeeperTask, KernelActions, MemoryProbe,
    limits_address,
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
        let step = match self {
            SystemError::Placement(e) => e.next_step(),
            SystemError::Thread(e) => e.next_step(),
            SystemError::Refused { code, .. } => codes::next_step(code),
            SystemError::NoReply { .. } => codes::next_step(codes::THREAD_NO_REPLY),
        };
        Some(step.to_string())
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
    /// kernel or no reply within `timeout` is `NoReply`.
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
        if let Err(e) = self.router.send_waiting(env).await {
            self.forget(&id);
            return Err(match e {
                SendError::Refused { code, message } => SystemError::Refused { code, message },
                _ => SystemError::NoReply { to: to.clone() },
            });
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(body)) => Ok(body),
            _ => {
                self.forget(&id);
                Err(SystemError::NoReply { to: to.clone() })
            }
        }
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
/// them closes each call in the Warden's table of open calls.
struct DropReplies;

impl Behaviour for DropReplies {
    fn start<'a>(&'a mut self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        if letter.kind != Kind::Reply {
            tracing::debug!(from = %letter.from, kind = ?letter.kind, "letter to limits/main dropped");
        }
        Box::pin(async { Ok(()) })
    }
}

/// The kernel needs its notice sink before the keeper (whose actions need
/// the kernel) exists: this forwards once the keeper is up.
#[derive(Default)]
struct LateNotices(OnceLock<KeeperHandle>);

impl NoticeSink for LateNotices {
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
}

pub struct SystemConfig {
    pub home: Address,
    pub limits: h7_config::Limits,
    pub keeper: KeeperConfig,
    /// The system's own grant for creates, keeper letters and placement
    /// calls (`system_grant`); a `Create` without a verified grant is refused.
    pub grant: Grant,
    pub call_timeout: Duration,
    /// `[approvals]` (Decision 16): config rules and the prompt timeout.
    pub approvals: ApprovalsConfig,
}

pub struct ThreadSystem {
    kernel: Arc<Kernel>,
    home: Address,
    keeper: KeeperHandle,
    caller: Caller,
    grant: Grant,
    timeout: Duration,
    keeper_task: KeeperTask,
}

impl ThreadSystem {
    /// Starts the kernel, registers the thread factory, the placement actor,
    /// the caller and the `limits/main` inbox, applies `[approvals]`, and
    /// spawns the keeper. Must run inside a tokio runtime.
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
        let me = caller_address(&home)?;
        let late = Arc::new(LateNotices::default());
        let kernel = Kernel::start(kernel_config(
            store.clone(),
            gate,
            &cfg.limits,
            late.clone(),
        ))
        .map_err(|e| ThreadError::State {
            addr: home.clone(),
            source: ThreadError::source_of(e),
        })?;
        let kernel = Arc::new(kernel);

        let actions: Arc<dyn KeeperActions> = Arc::new(KernelActions::new(
            kernel.clone(),
            store,
            home.clone(),
            cfg.grant.clone(),
        ));
        let (keeper, handle) = Keeper::new(cfg.keeper.clone(), home.clone(), probe, actions);
        let keeper = tune(keeper);
        // Set once, here: the cell is new.
        let _ = late.0.set(handle.clone());
        let limits_inbox: Arc<dyn Factory> =
            Arc::new(|_a: &Address| -> Box<dyn Behaviour> { Box::new(DropReplies) });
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
            keeper_task,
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
            .call(&to, Body::local(msg), self.grant.clone(), self.timeout)
            .await?;
        body.take::<PlacementReply>()
            .map_err(|_| SystemError::bad_reply(&to, "not a placement reply"))
    }

    /// Places the thread (home unless `node` names another node; another
    /// node is `h7/placement_remote` in 0.6.0), then creates it at
    /// `<node>/thread/<id>`.
    pub async fn create(
        &self,
        node: Option<String>,
        id: &str,
        msg: CreateThread,
    ) -> Result<Address, SystemError> {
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
            .call(thread, Body::local(msg), self.grant.clone(), self.timeout)
            .await?;
        body.take::<ThreadReply>()
            .map_err(|_| SystemError::bad_reply(thread, "not a thread reply"))
    }

    /// Stops the keeper and waits for it (aborting `supervise`'s handle
    /// would only detach its inner task). The kernel stops when the last
    /// `Arc<Kernel>` drops; the keeper's actions hold one, so the keeper
    /// goes first.
    pub async fn shutdown(self) {
        self.keeper_task.stop().await;
    }
}
