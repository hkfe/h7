//! The limits keeper (spec 7.3, 10.1; Decisions 10, 11): one per server.
//! It keeps the hot set under [limits].hot_memory_mb, parks warm threads
//! beyond warm_threads, turns notices into Notice nodes, takes them back
//! once what they are about works again, and tells clients
//! the numbers through `limits.changed`.
//!
//! The keeper is a supervised task, not a kernel actor (Decision 17):
//! threads, the kernel and the replicator reach it through a
//! [`KeeperHandle`], and it folds what they sent on its next tick.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use h7_backend_runtime::rate::RateGate;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    Address, Body, ChainHead, Envelope, Grant, Kernel, Kind, LogEntry, SendError, verify_chain,
};
use h7_placement::{NodeAdvert, PlacementMsg, placement_address};
use h7_services_api::{pb, problem};
use h7_statetree::replicator::{NoticeSink as TreeNoticeSink, supervise};
use prost::Message;
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};

use crate::codes;
use crate::kinds::{limits, tree};
use crate::limits::{HelperQueue, LimitsSnapshot};
use crate::msg::ThreadMsg;
use crate::pool::ProcessPool;
use crate::signals::{TierEvent, TierSink};
use crate::tier::{TierAction, TierBook};

const MB: u64 = 1024 * 1024;

/// The shortest tick the keeper runs at (tokio's interval refuses zero).
const MIN_TICK: Duration = Duration::from_millis(1);

/// Entries of `limits/main` read at a time for its open notices.
const PAGE: usize = 512;

/// The least `hot_mb` move that is recorded on its own (see `limits_moved`).
const HOT_MB_STEP: u64 = 16;

#[derive(Clone, Debug)]
pub struct KeeperConfig {
    /// The hot set's memory budget ([limits] hot_memory_mb).
    pub budget_bytes: u64,
    /// Warm threads kept before the least recently active are parked.
    pub warm_max: usize,
    pub tick: Duration,
    /// What a hot thread without a process (an `api` agent) counts.
    pub api_bytes: u64,
    /// The same notice code for the same address is recorded once per window.
    pub notice_window: Duration,
    /// `limits.changed` is appended at most once per this.
    pub limits_every: Duration,
    pub advert_every: Duration,
    /// `h7/hot_over_budget` is raised at most once per this.
    pub over_budget_every: Duration,
    /// A tick slower than this raises `h7/keeper_lagging`.
    pub lag_after: Duration,
}

impl Default for KeeperConfig {
    fn default() -> KeeperConfig {
        KeeperConfig {
            budget_bytes: 2048 * MB,
            warm_max: 500,
            tick: Duration::from_secs(1),
            api_bytes: MB,
            notice_window: Duration::from_secs(30),
            limits_every: Duration::from_secs(1),
            advert_every: Duration::from_secs(10),
            over_budget_every: Duration::from_secs(60),
            lag_after: Duration::from_secs(5),
        }
    }
}

impl KeeperConfig {
    pub fn from_limits(l: &h7_config::Limits) -> KeeperConfig {
        KeeperConfig {
            budget_bytes: l.hot_memory_bytes(),
            warm_max: usize::try_from(l.warm_threads).unwrap_or(usize::MAX),
            ..KeeperConfig::default()
        }
    }
}

/// Measures the resident memory of backend processes.
pub trait MemoryProbe: Send + 'static {
    /// Bytes per live pid; a pid that is gone is left out.
    fn rss(&mut self, pids: &[u32]) -> HashMap<u32, u64>;
}

/// Process RSS through `sysinfo` (spec 7.3 "measured"). Only memory is
/// refreshed, and only for the pids asked about, so a probe stays short.
pub struct SysinfoProbe {
    sys: sysinfo::System,
}

impl SysinfoProbe {
    pub fn new() -> SysinfoProbe {
        SysinfoProbe {
            sys: sysinfo::System::new(),
        }
    }
}

impl Default for SysinfoProbe {
    fn default() -> SysinfoProbe {
        SysinfoProbe::new()
    }
}

impl MemoryProbe for SysinfoProbe {
    fn rss(&mut self, pids: &[u32]) -> HashMap<u32, u64> {
        let wanted: Vec<sysinfo::Pid> = pids.iter().map(|p| sysinfo::Pid::from_u32(*p)).collect();
        self.sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&wanted),
            true,
            sysinfo::ProcessRefreshKind::nothing().with_memory(),
        );
        pids.iter()
            .filter_map(|p| {
                self.sys
                    .process(sysinfo::Pid::from_u32(*p))
                    .map(|proc_| (*p, proc_.memory()))
            })
            .collect()
    }
}

/// A notice that is not cleared yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenNotice {
    pub id: String,
    /// The address it is about.
    pub about: String,
}

/// A notice's words: whom it is about, then what happened.
fn message_of(about: &Address, detail: &str) -> String {
    format!("{about}: {detail}")
}

/// Writes a notice kept from windows to server.log at its severity's
/// level (error codes spec 6.3).
fn log_at(level: &str, code: &str, addr: &Address, detail: &str) {
    match level {
        "info" => tracing::info!(code, addr = %addr, "a notice for the log only: {detail}"),
        "warn" => tracing::warn!(code, addr = %addr, "a notice for the log only: {detail}"),
        _ => tracing::error!(code, addr = %addr, "a notice for the log only: {detail}"),
    }
}

/// Whom the words `message_of` made are about.
fn about(message: &str) -> &str {
    message.split_once(": ").map_or("", |(about, _)| about)
}

/// Folds one entry of `limits/main` into the open notices.
fn fold(open: &mut Vec<OpenNotice>, entry: &LogEntry) {
    match entry.kind.as_str() {
        tree::NOTICE => {
            if let Ok(n) = pb::tree::NoticeEvent::decode(entry.payload.as_ref()) {
                // A once key's id raised again is the same notice.
                if open.iter().all(|one| one.id != n.id) {
                    let about = about(&n.message).to_owned();
                    open.push(OpenNotice { id: n.id, about });
                }
            }
        }
        tree::NOTICE_CLEARED => {
            if let Ok(n) = pb::tree::NoticeClearedEvent::decode(entry.payload.as_ref()) {
                open.retain(|one| one.id != n.id);
            }
        }
        _ => {}
    }
}

/// What the keeper does to the world. Production uses [`KernelActions`];
/// tests record the calls.
pub trait KeeperActions: Send + Sync + 'static {
    /// Asks a hot thread to stop its backend session (it stays warm).
    fn cool(&self, thread: &Address);
    /// Parks a warm thread (cold); true when it was parked.
    fn park(&self, thread: &Address) -> BoxFuture<'static, bool>;
    /// Appends an entry to `limits/main`.
    fn record(
        &self,
        kind: &'static str,
        payload: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), StoreFault>>;
    /// The notices `limits/main` has open, from this run and those before.
    fn open_notices(&self) -> BoxFuture<'static, Result<Vec<OpenNotice>, StoreFault>>;
    /// Tells the placement actor about the home node.
    fn advertise(&self, advert: NodeAdvert);
}

/// Where a sender's grant comes from, asked again at every send. The
/// thread system's grant is renewed before it expires
/// (`system::SystemGrant`), so a sender that runs longer than
/// `grants::GRANT_DAYS` never sends with an expired token.
pub trait GrantSource: Send + Sync + 'static {
    fn grant(&self) -> Grant;
}

/// A fixed token, for tests and senders that live shorter than their grant.
impl GrantSource for Grant {
    fn grant(&self) -> Grant {
        self.clone()
    }
}

/// `h7://<owner>/<node>/limits/main`.
pub fn limits_address(home: &Address) -> Address {
    // "limits" and "main" are valid segments, so this cannot fail; fall
    // back to the node address rather than panic.
    let node = home.node_address();
    let addr = node.child("limits", "main");
    debug_assert!(addr.is_ok(), "limits/main is a valid child of {node}");
    addr.unwrap_or(node)
}

/// The production actions: letters through the kernel's router, parks
/// through the kernel, records through the store the replicator follows.
///
/// Letters go as calls, not events: the Warden admits an event only as a
/// follow-up of an open stream (Plan 4's kind rules), so keeper events
/// would be refused. Nobody waits for the replies; the thread system
/// registers a sink at `limits/main` that drops them, which also closes
/// each call in the Warden's table of open calls.
pub struct KernelActions {
    kernel: Arc<Kernel>,
    store: Arc<dyn ActorStore>,
    me: Address,
    placement: Address,
    grant: Arc<dyn GrantSource>,
}

impl KernelActions {
    /// The caller must register an inbox at `limits_address(&home)` on
    /// `kernel` (`ThreadSystem::start` does): the replies to the keeper's
    /// calls go there, and without it each one is a `NoRoute` warning.
    /// `grant` is asked at every send, so a renewing source keeps the
    /// keeper's letters admitted past the first token's expiry.
    pub fn new(
        kernel: Arc<Kernel>,
        store: Arc<dyn ActorStore>,
        home: Address,
        grant: Arc<dyn GrantSource>,
    ) -> KernelActions {
        KernelActions {
            kernel,
            store,
            me: limits_address(&home),
            placement: placement_address(&home),
            grant,
        }
    }

    /// Sends a call letter (see the type's doc). With `retry`, a full mailbox does not drop
    /// it: a lost `Cool` would leave the thread marked cooling in the tier
    /// book until its next tier event, so the letter is sent again on its
    /// own task, waiting out the busy mailbox, and the tick goes on.
    /// Without `retry` (adverts) a busy letter is dropped: the next one
    /// replaces it, and resends would pile up and land stale, out of order.
    fn send(&self, to: &Address, body: Body, retry: bool) {
        let env = Envelope::new(Kind::Call, self.me.clone(), to.clone(), body)
            .with_grant(self.grant.grant());
        match self.kernel.router().send(env) {
            Ok(()) => {}
            Err(SendError::Busy { .. }) if !retry => {
                tracing::debug!(to = %to, "keeper letter dropped: busy; the next one replaces it")
            }
            Err(SendError::Busy { letter, .. }) => match tokio::runtime::Handle::try_current() {
                Ok(rt) => {
                    let router = self.kernel.router();
                    let to = to.clone();
                    rt.spawn(async move {
                        if let Err(e) = router.send_waiting(*letter).await {
                            tracing::warn!(to = %to, error = %e, "keeper letter not delivered");
                        }
                    });
                }
                Err(_) => {
                    tracing::warn!(to = %to, "keeper letter not delivered: busy and no runtime to wait on")
                }
            },
            Err(e) => tracing::warn!(to = %to, error = %e, "keeper letter not delivered"),
        }
    }
}

impl KeeperActions for KernelActions {
    fn cool(&self, thread: &Address) {
        self.send(thread, Body::local(ThreadMsg::Cool), true);
    }

    fn park(&self, thread: &Address) -> BoxFuture<'static, bool> {
        let kernel = self.kernel.clone();
        let thread = thread.clone();
        Box::pin(async move {
            match kernel.park(&thread).await {
                Ok(_) => true,
                Err(e) => {
                    tracing::warn!(thread = %thread, error = %e, "park failed; the thread stays warm");
                    false
                }
            }
        })
    }

    fn record(
        &self,
        kind: &'static str,
        payload: Vec<u8>,
    ) -> BoxFuture<'static, Result<(), StoreFault>> {
        let store = self.store.clone();
        let me = self.me.clone();
        Box::pin(async move {
            let entry = NewEntry::new(me.clone(), kind, payload);
            store.append(&me, &entry).await.map(|_| ())
        })
    }

    fn open_notices(&self) -> BoxFuture<'static, Result<Vec<OpenNotice>, StoreFault>> {
        let store = self.store.clone();
        let me = self.me.clone();
        Box::pin(async move {
            let mut open = Vec::new();
            let mut at = ChainHead::genesis(&me);
            loop {
                let Since::Entries { entries, more } = store.since(&me, at, PAGE).await? else {
                    return Ok(open);
                };
                for entry in entries.iter().filter_map(|e| LogEntry::decode(e).ok()) {
                    fold(&mut open, &entry);
                }
                match verify_chain(at, &entries) {
                    Ok(head) if more => at = head,
                    _ => return Ok(open),
                }
            }
        })
    }

    fn advertise(&self, advert: NodeAdvert) {
        let placement = self.placement.clone();
        self.send(
            &placement,
            Body::local(PlacementMsg::Advertise(advert)),
            false,
        );
    }
}

enum KeeperIn {
    Tier(TierEvent),
    /// `next: None` is looked up in the error registry when the notice is
    /// recorded (replicator notices carry only a code).
    Notice {
        code: &'static str,
        addr: Address,
        detail: String,
        next: Option<&'static str>,
        /// A once key's id (error codes spec 11.2); None makes a fresh one.
        id: Option<String>,
    },
    /// The address works again.
    Recovered(Address),
}

/// What threads, the kernel and the replicator hold to reach the keeper.
/// Sending never blocks; the keeper folds everything on its next tick.
///
/// The queue is unbounded on purpose: a lost tier event (`Parked`,
/// `Heated`) would leave the tier book wrong for good. Notice storms are
/// bounded in effect by the per-tick drain and the notice window.
#[derive(Clone)]
pub struct KeeperHandle {
    tx: mpsc::UnboundedSender<KeeperIn>,
    home: Address,
}

impl TierSink for KeeperHandle {
    fn tier(&self, event: TierEvent) {
        if self.tx.send(KeeperIn::Tier(event)).is_err() {
            tracing::debug!("the limits keeper has ended; tier event dropped");
        }
    }
}

impl NoticeSink for KeeperHandle {
    fn notice(&self, n: Notice) {
        let msg = KeeperIn::Notice {
            code: n.code,
            addr: n.addr,
            detail: n.detail,
            next: Some(n.next),
            id: n.id,
        };
        if self.tx.send(msg).is_err() {
            tracing::warn!(
                code = n.code,
                "the limits keeper has ended; notice not recorded"
            );
        }
    }

    fn recovered(&self, addr: &Address) {
        if self.tx.send(KeeperIn::Recovered(addr.clone())).is_err() {
            tracing::debug!("the limits keeper has ended; its notices stay");
        }
    }
}

impl TreeNoticeSink for KeeperHandle {
    fn notice(&self, code: &'static str, message: String) {
        let msg = KeeperIn::Notice {
            code,
            addr: self.home.clone(),
            detail: message,
            next: None,
            id: None,
        };
        if self.tx.send(msg).is_err() {
            tracing::warn!(code, "the limits keeper has ended; notice not recorded");
        }
    }
}

/// The error registry, built once (the next step of replicator notices).
fn registry() -> &'static h7_errors::Registry {
    static REGISTRY: OnceLock<h7_errors::Registry> = OnceLock::new();
    REGISTRY.get_or_init(h7_errors::Registry::builtin)
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// True when `new` is worth a `limits.changed` over `old`. Any count
/// counts; `hot_mb`, measured from process RSS that moves a little every
/// second, only once it has moved by `max(16 MB, 5% of the budget)` since
/// the last record, so a steady hot set does not append an entry a second.
fn limits_moved(old: Option<&LimitsSnapshot>, new: &LimitsSnapshot) -> bool {
    let Some(old) = old else { return true };
    let step = (new.budget_mb / 20).max(HOT_MB_STEP);
    old.hot != new.hot
        || old.warm != new.warm
        || old.parked != new.parked
        || old.budget_mb != new.budget_mb
        || old.rate != new.rate
        || old.spawns_waiting != new.spawns_waiting
        || old.helpers_waiting != new.helpers_waiting
        || old.hot_mb.abs_diff(new.hot_mb) >= step
}

/// True when `every` has passed since `last` (or nothing happened yet).
fn due(last: Option<u64>, now_ms: u64, every: Duration) -> bool {
    last.is_none_or(|at| now_ms.saturating_sub(at) >= millis(every))
}

type StoreErrors = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub struct Keeper {
    cfg: KeeperConfig,
    home: Address,
    book: TierBook,
    rx: mpsc::UnboundedReceiver<KeeperIn>,
    probe: Box<dyn MemoryProbe>,
    actions: Arc<dyn KeeperActions>,
    rate: Option<Arc<RateGate>>,
    helpers: Option<Arc<HelperQueue>>,
    pool: Option<Arc<ProcessPool>>,
    backends: Vec<String>,
    store_errors: Option<StoreErrors>,
    seen: HashMap<(&'static str, String), u64>,
    notices: u64,
    /// The open notices; none until they were read from the log, when the
    /// first address recovers.
    open: Option<Vec<OpenNotice>>,
    recorded: Option<LimitsSnapshot>,
    recorded_ms: Option<u64>,
    advert_ms: Option<u64>,
    over_ms: Option<u64>,
    /// The monotonic clock's anchor (wall ms, instant), taken on the first
    /// run and kept across restarts, so the timestamps above stay on one
    /// clock even when the wall clock moved back before a restart.
    clock: Option<(u64, Instant)>,
}

impl Keeper {
    /// The keeper and the first handle. The keeper holds no sender itself,
    /// so it can tell when every handle is gone.
    pub fn new(
        cfg: KeeperConfig,
        home: Address,
        probe: Box<dyn MemoryProbe>,
        actions: Arc<dyn KeeperActions>,
    ) -> (Keeper, KeeperHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = KeeperHandle {
            tx,
            home: home.clone(),
        };
        let keeper = Keeper {
            cfg,
            home,
            book: TierBook::new(),
            rx,
            probe,
            actions,
            rate: None,
            helpers: None,
            pool: None,
            backends: Vec::new(),
            store_errors: None,
            seen: HashMap::new(),
            notices: 0,
            open: None,
            recorded: None,
            recorded_ms: None,
            advert_ms: None,
            over_ms: None,
            clock: None,
        };
        (keeper, handle)
    }

    pub fn with_rate(mut self, rate: Arc<RateGate>) -> Self {
        self.rate = Some(rate);
        self
    }

    pub fn with_helpers(mut self, helpers: Arc<HelperQueue>) -> Self {
        self.helpers = Some(helpers);
        self
    }

    pub fn with_pool(mut self, pool: Arc<ProcessPool>) -> Self {
        self.pool = Some(pool);
        self
    }

    /// The backends this node runs (sent in the node advert).
    pub fn with_backends(mut self, backends: Vec<String>) -> Self {
        self.backends = backends;
        self
    }

    /// The store's last sync error, checked every tick (`h7/store_trouble`).
    pub fn with_store_errors(
        mut self,
        f: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.store_errors = Some(Arc::new(f));
        self
    }

    /// The numbers as the tier book has them now.
    pub fn snapshot(&self) -> LimitsSnapshot {
        let c = self.book.counts();
        LimitsSnapshot {
            hot: c.hot,
            warm: c.warm,
            parked: c.parked,
            hot_mb: c.hot_bytes / MB,
            budget_mb: self.cfg.budget_bytes / MB,
            rate: self.rate.as_ref().map_or_else(Vec::new, |g| {
                g.waiting_all()
                    .into_iter()
                    .map(|(k, n)| {
                        (
                            format!("{}/{}", k.account, k.model),
                            u32::try_from(n).unwrap_or(u32::MAX),
                        )
                    })
                    .collect()
            }),
            spawns_waiting: c.spawns_waiting,
            helpers_waiting: self
                .helpers
                .as_ref()
                .map_or(0, |h| u32::try_from(h.waiting()).unwrap_or(u32::MAX)),
        }
    }

    /// Records a `tree.notice`, once per code and address per window. A
    /// notice with a once key's `id` updates the open one with that id.
    async fn notice(
        &mut self,
        now_ms: u64,
        code: &'static str,
        addr: &Address,
        detail: String,
        next: Option<&'static str>,
        id: Option<String>,
    ) {
        let key = (code, addr.to_string());
        let window = millis(self.cfg.notice_window);
        if self
            .seen
            .get(&key)
            .is_some_and(|at| now_ms.saturating_sub(*at) < window)
        {
            return;
        }
        self.seen
            .retain(|_, at| now_ms.saturating_sub(*at) < window);
        self.seen.insert(key, now_ms);
        self.notices += 1;
        let next = next.unwrap_or_else(|| registry().by_text(code).map_or("", |s| s.next));
        let raised = message_of(addr, &detail);
        let envelope = problem::notice_problem(code, &raised, next, None, problem::FROM_SERVER);
        // A `log` code never becomes a notice (error codes spec 6.6).
        if problem::log_only(&envelope) {
            return log_at(problem::level_of(envelope.severity), code, addr, &detail);
        }
        tracing::warn!(code, addr = %addr, detail = %detail, "notice");
        let ev = pb::tree::NoticeEvent {
            id: id.unwrap_or_else(|| format!("n{}-{}", now_ms, self.notices)),
            level: problem::level_of(envelope.severity).into(),
            code: problem::legacy_code(&envelope.code).into(),
            // The shown text, with the address `about` reads back.
            message: if envelope.message == raised {
                raised
            } else {
                message_of(addr, &envelope.message)
            },
            next: next.into(),
            problem: Some(envelope),
        };
        let (id, about) = (ev.id.clone(), addr.to_string());
        if let Err(e) = self.actions.record(tree::NOTICE, ev.encode_to_vec()).await {
            tracing::warn!(code, error = %e, "notice not recorded");
        } else if let Some(open) = &mut self.open
            && open.iter().all(|one| one.id != id)
        {
            open.push(OpenNotice { id, about });
        }
    }

    /// Clears the notices about `addr`, those of earlier runs too. The next
    /// one about it is news, however soon it comes.
    async fn recovered(&mut self, addr: &Address) {
        let about = addr.to_string();
        self.seen.retain(|(_, of), _| *of != about);
        if self.open.is_none() {
            match self.actions.open_notices().await {
                Ok(open) => self.open = Some(open),
                Err(e) => return tracing::warn!(error = %e, "the open notices were not read"),
            }
        }
        let open = self.open.take().unwrap_or_default();
        let (over, mut kept): (Vec<_>, Vec<_>) = open.into_iter().partition(|n| n.about == about);
        for n in over {
            let ev = pb::tree::NoticeClearedEvent { id: n.id.clone() };
            let cleared = (self.actions).record(tree::NOTICE_CLEARED, ev.encode_to_vec());
            if let Err(e) = cleared.await {
                tracing::warn!(id = %n.id, error = %e, "notice not cleared");
                kept.push(n);
            }
        }
        self.open = Some(kept);
    }

    /// A notice the keeper raises about the home node.
    async fn own_notice(&mut self, now_ms: u64, code: &'static str, detail: String) {
        let home = self.home.clone();
        let next = Some(codes::next_step(code));
        self.notice(now_ms, code, &home, detail, next, None).await;
    }

    /// One pass: fold what the handles sent, measure, cool and park, raise
    /// notices, record the limits and advertise the node.
    pub async fn tick(&mut self, now_ms: u64) {
        // Only what was queued when the tick began, so producers faster
        // than the keeper cannot hold one tick forever.
        for _ in 0..self.rx.len() {
            let Ok(msg) = self.rx.try_recv() else { break };
            match msg {
                KeeperIn::Tier(ev) => self.book.apply(&ev, now_ms),
                KeeperIn::Notice {
                    code,
                    addr,
                    detail,
                    next,
                    id,
                } => self.notice(now_ms, code, &addr, detail, next, id).await,
                KeeperIn::Recovered(addr) => self.recovered(&addr).await,
            }
        }

        let hot = self.book.hot();
        let pids: Vec<u32> = hot.iter().filter_map(|(_, pid)| *pid).collect();
        let rss = self.probe.rss(&pids);
        for (thread, pid) in &hot {
            let bytes = pid
                .and_then(|p| rss.get(&p).copied())
                .unwrap_or(self.cfg.api_bytes);
            self.book.set_memory(thread, bytes);
        }
        // What was measured, before any cool lands.
        let measured = self.snapshot();

        let plan = self.book.plan(self.cfg.budget_bytes, self.cfg.warm_max);
        for action in plan.actions {
            match action {
                TierAction::Cool(t) => self.actions.cool(&t),
                TierAction::Park(t) => {
                    let parked = self.actions.park(&t).await;
                    if parked {
                        self.book.apply(&TierEvent::Parked { thread: t }, now_ms);
                    } else {
                        // Back to warm; `Woke` clears `parking`.
                        let user_facing = self.book.get(&t).is_some_and(|e| e.user_facing);
                        self.book.apply(
                            &TierEvent::Woke {
                                thread: t,
                                user_facing,
                            },
                            now_ms,
                        );
                    }
                }
            }
        }
        if plan.over_budget && due(self.over_ms, now_ms, self.cfg.over_budget_every) {
            self.over_ms = Some(now_ms);
            let detail = format!(
                "hot sessions use {} MB of {} MB and none can cool now",
                measured.hot_mb, measured.budget_mb
            );
            self.own_notice(now_ms, codes::HOT_OVER_BUDGET, detail)
                .await;
        }

        let store_error = self.store_errors.as_ref().and_then(|f| f());
        if let Some(err) = store_error {
            self.own_notice(now_ms, codes::STORE_TROUBLE, err).await;
        }

        let snapshot = LimitsSnapshot {
            hot_mb: measured.hot_mb,
            ..self.snapshot()
        };
        if limits_moved(self.recorded.as_ref(), &snapshot)
            && due(self.recorded_ms, now_ms, self.cfg.limits_every)
        {
            let payload = snapshot.to_event(now_ms).encode_to_vec();
            match self.actions.record(limits::CHANGED, payload).await {
                Ok(()) => {
                    self.recorded = Some(snapshot.clone());
                    self.recorded_ms = Some(now_ms);
                }
                // Not remembered, so the next tick tries again.
                Err(e) => tracing::warn!(error = %e, "limits not recorded"),
            }
        }

        if due(self.advert_ms, now_ms, self.cfg.advert_every) {
            self.advert_ms = Some(now_ms);
            self.actions.advertise(NodeAdvert {
                node: self.home.node_address(),
                backends: self.backends.clone(),
                hot: snapshot.hot,
                warm: snapshot.warm,
                hot_mb: snapshot.hot_mb,
                budget_mb: snapshot.budget_mb,
                at_ms: now_ms,
            });
        }

        // Last: a refill awaits slow CLI starts, which must not hold up the
        // limits record or the advert above.
        if let Some(pool) = self.pool.clone() {
            for e in pool.refill().await {
                self.own_notice(now_ms, e.code(), e.to_string()).await;
            }
            pool.sweep(Instant::now()).await;
        }
    }

    async fn run(&mut self, mut stop: watch::Receiver<bool>) {
        let mut every = tokio::time::interval(self.cfg.tick.max(MIN_TICK));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // A monotonic clock anchored at the wall clock: a wall clock that
        // jumps back cannot stall the adverts, limits and notice windows.
        let (base_ms, started) = self.anchor();
        let now = move || base_ms.saturating_add(millis(started.elapsed()));
        loop {
            if *stop.borrow() {
                return;
            }
            // Only a real signal stops the loop. A dropped `KeeperTask`
            // closes the channel, which turns `changed` into an error: that
            // disables the branch, and the keeper runs on until every handle
            // is gone.
            tokio::select! {
                _ = every.tick() => {}
                Ok(()) = stop.changed() => continue,
            }
            if self.rx.is_closed() && self.rx.is_empty() {
                return;
            }
            let began = Instant::now();
            self.tick(now()).await;
            let took = began.elapsed();
            if took > self.cfg.lag_after {
                let detail = format!("a keeper tick took {} ms", took.as_millis());
                self.own_notice(now(), codes::KEEPER_LAGGING, detail).await;
            }
        }
    }

    /// The clock anchor, taken once and reused by every later run.
    fn anchor(&mut self) -> (u64, Instant) {
        *self
            .clock
            .get_or_insert_with(|| (wall_ms(), Instant::now()))
    }

    /// Runs the keeper on its own task, restarted when it panics
    /// (`h7/keeper_restarted`). It ends once every handle is dropped, or at
    /// once when `KeeperTask::stop` is called; dropping the `KeeperTask`
    /// does not stop it. Aborting the handle
    /// `supervise` returns would not do: the work runs on an inner
    /// `tokio::spawn`, which an abort of the outer task only detaches.
    pub fn spawn(self, notices: Arc<dyn TreeNoticeSink>) -> KeeperTask {
        let keeper = Arc::new(AsyncMutex::new(self));
        let (stop, stopped) = watch::channel(false);
        let join = supervise("keeper", codes::KEEPER_RESTARTED, notices, move || {
            let keeper = keeper.clone();
            let stopped = stopped.clone();
            async move { keeper.lock().await.run(stopped).await }
        });
        KeeperTask { stop, join }
    }
}

/// The running keeper. `stop` ends its loop (the inner run sees the
/// signal at its next await, and a restart after a panic returns at once)
/// and waits for the supervisor to finish. Dropping it leaves the keeper
/// running until every handle is gone.
#[must_use = "keep the KeeperTask to stop or join the keeper"]
pub struct KeeperTask {
    stop: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl KeeperTask {
    /// Tells the keeper to stop without waiting for it (for `Drop`, where
    /// nothing can be awaited). `stop` is the waiting variant.
    pub fn signal(&self) {
        // An error only means the loop already ended and dropped its receiver.
        let _ = self.stop.send(true);
    }

    pub async fn stop(self) {
        // An error only means the loop already ended and dropped its receiver.
        let _ = self.stop.send(true);
        if let Err(e) = self.join.await {
            tracing::warn!(error = %e, "the keeper's supervisor ended badly");
        }
    }

    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    /// Waits for the keeper to end on its own (every handle dropped).
    pub async fn join(self) {
        if let Err(e) = self.join.await {
            tracing::warn!(error = %e, "the keeper's supervisor ended badly");
        }
    }
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, millis)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct NoProbe;
    impl MemoryProbe for NoProbe {
        fn rss(&mut self, _pids: &[u32]) -> HashMap<u32, u64> {
            HashMap::new()
        }
    }

    struct NoActions;
    impl KeeperActions for NoActions {
        fn cool(&self, _thread: &Address) {}
        fn park(&self, _thread: &Address) -> BoxFuture<'static, bool> {
            Box::pin(async { false })
        }
        fn record(
            &self,
            _kind: &'static str,
            _payload: Vec<u8>,
        ) -> BoxFuture<'static, Result<(), StoreFault>> {
            Box::pin(async { Ok(()) })
        }
        fn open_notices(&self) -> BoxFuture<'static, Result<Vec<OpenNotice>, StoreFault>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn advertise(&self, _advert: NodeAdvert) {}
    }

    #[test]
    fn a_restart_keeps_the_first_runs_clock() {
        let (mut k, _h) = Keeper::new(
            KeeperConfig::default(),
            "h7://you/laptop".parse().unwrap(),
            Box::new(NoProbe),
            Arc::new(NoActions),
        );
        let first = k.anchor();
        let second = k.anchor();
        assert_eq!(first, second, "a later run reuses the anchor");
        // A wall clock that went back before the restart does not move it.
        let old = Instant::now();
        k.clock = Some((5_000, old));
        assert_eq!(k.anchor(), (5_000, old));
    }

    fn snap(hot_mb: u64) -> LimitsSnapshot {
        LimitsSnapshot {
            hot: 1,
            hot_mb,
            budget_mb: 200,
            ..LimitsSnapshot::default()
        }
    }

    #[test]
    fn hot_mb_jitter_is_not_a_change() {
        assert!(limits_moved(None, &snap(100)));
        assert!(!limits_moved(Some(&snap(100)), &snap(115)));
        assert!(limits_moved(Some(&snap(100)), &snap(116)));
        assert!(limits_moved(Some(&snap(100)), &snap(84)));
        let big = |hot_mb| LimitsSnapshot {
            budget_mb: 8_000,
            ..snap(hot_mb)
        };
        assert!(!limits_moved(Some(&big(1_000)), &big(1_399)), "5% of 8 GB");
        assert!(limits_moved(Some(&big(1_000)), &big(1_400)));
        let counted = LimitsSnapshot {
            warm: 1,
            ..snap(101)
        };
        assert!(
            limits_moved(Some(&snap(100)), &counted),
            "a count always counts"
        );
    }
}
