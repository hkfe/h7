//! One fake H7 for a spec: a real kernel with the Warden as its gate, the
//! real plugin host running the plugin under test as a dev plugin (and
//! any other plugins the spec loads beside it, each with its own grant),
//! the real `svc/plugins`, the real `svc/schedule` on the spec's clock
//! ([`SpecJobs`]), and a fake actor at `svc/<key>` for every other schema
//! service. Time is tokio's paused clock, moved only by `Advance`.
//!
//! The fakes answer nothing themselves: each call waits in the inbox
//! until the harness runs the spec's stub for it, on the spec's thread.
//! Every harness step ends with a settle (see `harness`), which runs until the
//! plugin and the fakes are idle.
//!
//! The spec is the person's window too ([`Windows`]): commands, keys and
//! UI events carry its caller, the plugin's intents come to it, and the
//! spec answers asks as the prompt desk (contract spec 5).
//!
//! The gates are production's (contract spec 7.8): the plugin's grant is
//! the host's, from `catalog::uses`; its workspace calls find the spec's
//! workspaces ([`SpecWorkspaces`]) or none; and the spec answers its
//! consent questions ([`SpecAnswers`]), declining every scope it did not
//! give with `h:Consent`.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, mint};
use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Factory, Grant,
    Kernel, KernelConfig, Kind, Letter, LogEntry, MsgId, Presence, WorkspaceError, WorkspaceRef,
    entry_hash,
};
use h7_plugins_host::books::{Books, PluginNotices};
use h7_plugins_host::catalog::writes_in_workspace;
use h7_plugins_host::clock::{ClockGuard, PluginClock};
use h7_plugins_host::consent::{self, Scope};
use h7_plugins_host::dry::{self, DryGuard};
use h7_plugins_host::first_use::{self, FirstUse, FirstUseGuard};
use h7_plugins_host::grant::GRANT_LIFETIME;
use h7_plugins_host::host::{PluginHost, PluginHostConfig};
use h7_plugins_host::packages::Folder;
use h7_plugins_host::packages::keys::Keys;
use h7_plugins_host::pump::CONSENT_NEEDED;
use h7_plugins_host::schedule::{PluginJobs, ScheduleSink};
use h7_plugins_host::ui::{CALLER_GONE, IntentSink, UiSink};
use h7_plugins_host::workspaces::{WorkspaceFinder, folder_arg};
use h7_plugins_runtime::rt::{About, Budgets};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::schedule::FiredEvent;
use h7_services_api::registry;
use h7_services_api::rt::{self as srt, ServiceError};
use h7_services_host::subscribe::{SUBSCRIBE, Subscriptions};
use h7_services_host::{HostClassify, HostConfig, admit_call, admit_subscribe, now_ms, refused};
use h7_statetree::Value as Sv;
use h7_store::StoreConfig;
use h7_store::store::Store;
use h7_svc_schedule::{Clock, FakeClock, Owners, RUN_DEADLINE_MS, Schedule, Wait};
use h7_warden::{
    Action, AuditEntry, AuditSink, Classify, Decision, MemoryBudgets, Refusal, StaticWorkspaces,
    Warden, WardenConfig, WardenGate,
};
use prost::Message;
use tokio::sync::{Notify, oneshot};

use super::harness::Plugin;
use crate::systems::plugins::PLUGINS_CLASSIFY;
use crate::systems::{ChainClassify, unknown};

/// Settle rounds before the harness gives up on a plugin that never goes idle.
const MAX_ROUNDS: usize = 1000;
/// Yields per settle step: lets every ready task and due zero-delay timer run.
const YIELDS: usize = 16;

/// Why the fake H7 could not start.
#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("the test runtime did not start")]
    Runtime(#[source] std::io::Error),
    #[error("the test home could not be made")]
    Home(#[source] std::io::Error),
    #[error("the test node key could not be made")]
    Identity(#[from] h7_identity::IdentityError),
    #[error("the test grant could not be minted")]
    Grant(#[from] h7_identity::GrantError),
    #[error("a test address is not valid")]
    Address(#[from] h7_kernel::AddressError),
    #[error("the test kernel did not start")]
    Kernel(#[from] h7_kernel::KernelError),
    #[error("the plugin host did not start")]
    Host(#[from] h7_plugins_host::host::HostError),
    #[error("the embedded plugin keys do not read")]
    Keys(#[source] std::io::Error),
    #[error("this H7's version does not parse")]
    Version(#[from] semver::Error),
    #[error("the test store did not open")]
    Store(#[from] h7_store::StoreError),
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The plugin's clock: Unix ms, moved only by the harness, and the due
/// times of the `Tasks` timers plugins armed.
pub(crate) struct TestClock {
    now: AtomicU64,
    due: Mutex<BTreeMap<u64, usize>>,
}

impl TestClock {
    pub(crate) fn new(now: u64) -> TestClock {
        TestClock {
            now: AtomicU64::new(now),
            due: Mutex::default(),
        }
    }

    pub(crate) fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    pub(crate) fn set(&self, now: u64) {
        self.now.store(now, Ordering::SeqCst);
        lock(&self.due).retain(|at, _| *at > now);
    }

    /// The first timer due after now and before `limit`.
    pub(crate) fn next_due(&self, limit: u64) -> Option<u64> {
        let now = self.now();
        lock(&self.due)
            .range(now.saturating_add(1)..limit)
            .next()
            .map(|(at, _)| *at)
    }
}

impl PluginClock for TestClock {
    fn now_ms(&self) -> f64 {
        self.now() as f64
    }

    fn armed(&self, after: Duration) {
        let ms = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
        *lock(&self.due)
            .entry(self.now().saturating_add(ms))
            .or_default() += 1;
    }
}

/// The plugin host as a spec's schedule service sees it (plugin API v3
/// 23.5): as in production, but each run waits in [`SpecJobs::take`] for
/// the harness, which starts it while `Advance` moves the clock, so a
/// lazy plugin's wake is awaited and a run's deadline is a step of time.
pub(crate) struct SpecJobs {
    inner: PluginJobs,
    pub clock: Arc<FakeClock>,
    queue: Mutex<Vec<(FiredEvent, oneshot::Sender<()>)>>,
    /// When each run started reaches its deadline.
    deadlines: Mutex<BTreeSet<u64>>,
}

impl SpecJobs {
    fn new(clock: Arc<FakeClock>) -> SpecJobs {
        SpecJobs {
            inner: PluginJobs::new(clock.clone()),
            clock,
            queue: Mutex::default(),
            deadlines: Mutex::default(),
        }
    }

    /// The runs the service fired since the last take, with where to say
    /// each ended.
    pub(crate) fn take(&self) -> Vec<(FiredEvent, oneshot::Sender<()>)> {
        std::mem::take(&mut *lock(&self.queue))
    }

    /// A run starts now: its deadline is a time `Advance` stops at.
    pub(crate) fn started(&self) {
        let at = self.clock.now_ms().saturating_add(RUN_DEADLINE_MS);
        lock(&self.deadlines).insert(at);
    }

    /// The first run deadline after `now`; the past ones are dropped.
    pub(crate) fn next_deadline(&self, now: u64) -> Option<u64> {
        let mut d = lock(&self.deadlines);
        d.retain(|at| *at > now);
        d.first().copied()
    }
}

impl Owners for SpecJobs {
    fn live(&self, plugin: &str) -> bool {
        self.inner.live(plugin)
    }

    fn declares(&self, plugin: &str, name: &str) -> bool {
        self.inner.declares(plugin, name)
    }

    fn dev(&self, plugin: &str) -> bool {
        self.inner.dev(plugin)
    }

    fn fire(&self, fired: FiredEvent) -> Wait {
        let (tx, rx) = oneshot::channel();
        lock(&self.queue).push((fired, tx));
        Box::pin(async move {
            let _ = rx.await;
        })
    }
}

/// An in-memory log per address, with real chain heads.
struct MemLog {
    clock: Arc<TestClock>,
    logs: Mutex<HashMap<Address, Vec<(LogEntry, ChainHead)>>>,
}

impl MemLog {
    fn entries(&self, addr: &Address) -> Vec<LogEntry> {
        lock(&self.logs)
            .get(addr)
            .map(|v| v.iter().map(|(e, _)| e.clone()).collect())
            .unwrap_or_default()
    }
}

impl ActorStore for MemLog {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        e: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let mut logs = lock(&self.logs);
            let log = logs.entry(addr.clone()).or_default();
            let prev = log
                .last()
                .map_or_else(|| ChainHead::genesis(addr), |(_, h)| *h);
            let entry = LogEntry {
                seq: prev.seq + 1,
                prev_hash: prev.hash,
                time_ms: self.clock.now(),
                cause: e.cause,
                actor: e.actor.clone(),
                kind: e.kind.clone(),
                taint: e.taint,
                payload: e.payload.clone(),
            };
            let head = ChainHead {
                seq: entry.seq,
                hash: entry_hash(&entry.encode_to_vec()),
            };
            log.push((entry, head));
            Ok(head)
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            Ok(lock(&self.logs)
                .get(addr)
                .and_then(|v| v.last().map(|(_, h)| *h))
                .unwrap_or_else(|| ChainHead::genesis(addr)))
        })
    }

    fn since<'a>(
        &'a self,
        addr: &'a Address,
        have: ChainHead,
        max: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move {
            let logs = lock(&self.logs);
            let after: Vec<Bytes> = logs
                .get(addr)
                .map(|v| {
                    v.iter()
                        .filter(|(e, _)| e.seq > have.seq)
                        .map(|(e, _)| Bytes::from(e.encode_to_vec()))
                        .collect()
                })
                .unwrap_or_default();
            let more = after.len() > max;
            Ok(Since::Entries {
                entries: after.into_iter().take(max).collect(),
                more,
            })
        })
    }

    fn flush<'a>(&'a self, _: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async { Ok(()) })
    }

    fn evict(&self, _: &Address) -> bool {
        true
    }
}

/// A call of the plugin's that H7 refused: the Warden, a fake service's
/// admission, or the host for want of consent.
#[derive(Clone, Debug)]
pub(crate) struct Refused {
    pub from: String,
    pub to: String,
    /// As the Warden's audit names it: `tool:git:read`.
    pub action: String,
    /// The tool it needed (`git:read`), or the action when it named none.
    pub tool: String,
    pub code: String,
}

impl Refused {
    fn new(from: String, to: String, tool: &str, code: &str) -> Refused {
        Refused {
            from,
            to,
            action: format!("tool:{tool}"),
            tool: tool.to_string(),
            code: code.to_string(),
        }
    }
}

/// The spec's answers to consent questions (`h:Consent`), by scope tool
/// (`exec:run`): true is yes. A scope not there is declined.
pub(crate) type SpecConsents = Arc<Mutex<BTreeMap<String, bool>>>;

/// Answers the plugin's consent questions for the person, from the
/// spec's [`SpecConsents`]. A scope the spec gave is a yes. Any other is
/// declined: the call is refused `h7/consent_needed` and kept as a
/// refusal. Nothing is recorded, so the next call asks again, and a
/// later `h:Consent(scope, true)` holds from then on.
struct SpecAnswers {
    node: Address,
    consents: SpecConsents,
    refused: Arc<Mutex<Vec<Refused>>>,
}

impl FirstUse for SpecAnswers {
    fn ask<'a>(
        &'a self,
        plugin: &'a str,
        scope: Scope,
    ) -> consent::BoxFuture<'a, first_use::Answer> {
        let tool = scope.tool();
        let yes = lock(&self.consents).get(&tool).copied().unwrap_or(false);
        if !yes {
            let at = |kind: &str, id: &str| {
                (self.node.child(kind, id))
                    .map(|a| a.to_string())
                    .unwrap_or_default()
            };
            lock(&self.refused).push(Refused::new(
                at("plugin", plugin),
                at("svc", scope.key),
                &tool,
                CONSENT_NEEDED,
            ));
        }
        Box::pin(async move {
            if yes {
                first_use::Answer::Yes
            } else {
                first_use::Answer::Unanswered
            }
        })
    }
}

/// One workspace of the spec's: its folder, its handle and whether the
/// plugin may change files there.
#[derive(Clone, Debug)]
pub(crate) struct SpecWorkspace {
    pub root: PathBuf,
    pub handle: WorkspaceRef,
    pub write: bool,
}

/// The spec's workspaces (`h:Workspace`), found as the server's workspace
/// book finds them: the deepest folder that holds the path. With none,
/// every workspace call is refused `h7/no_workspace`, as in production.
#[derive(Default)]
pub(crate) struct SpecWorkspaces(Mutex<Vec<SpecWorkspace>>);

impl SpecWorkspaces {
    /// Adds the workspace at `root`, or changes whether it is writable.
    pub(crate) fn set(&self, root: PathBuf, write: bool) -> Result<(), WorkspaceError> {
        let mut all = lock(&self.0);
        if let Some(w) = all.iter_mut().find(|w| w.root == root) {
            w.write = write;
            return Ok(());
        }
        let handle = format!("ws://you/spec/ws-{}", all.len() + 1).parse::<WorkspaceRef>()?;
        all.push(SpecWorkspace {
            root,
            handle,
            write,
        });
        Ok(())
    }

    /// The workspace that holds `path`, the deepest when they nest.
    fn holding(&self, path: &Path) -> Option<SpecWorkspace> {
        lock(&self.0)
            .iter()
            .filter(|w| path.starts_with(&w.root))
            .max_by_key(|w| w.root.components().count())
            .cloned()
    }
}

impl WorkspaceFinder for SpecWorkspaces {
    fn find(&self, path: &Path) -> Option<WorkspaceRef> {
        self.holding(path).map(|w| w.handle)
    }
}

/// Writes `<home>/plugins/<name>/settings.toml`.
fn save_settings(home: &Path, name: &str, settings: &toml::Table) -> std::io::Result<()> {
    let file = h7_plugins_host::settings::file_of(home, name);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(settings).map_err(std::io::Error::other)?;
    std::fs::write(file, text)
}

/// Keeps every refusal the Warden audits.
struct RefusalAudit(Arc<Mutex<Vec<Refused>>>);

impl AuditSink for RefusalAudit {
    fn record(&self, e: AuditEntry) {
        if let Decision::Refused { code } = e.decision {
            let tool = (e.action.strip_prefix("tool:"))
                .unwrap_or(&e.action)
                .to_string();
            lock(&self.0).push(Refused {
                from: e.from,
                to: e.to,
                action: e.action,
                tool,
                code: code.to_string(),
            });
        }
    }
}

/// The plugin's UI mounts and accents (spec 9.6), as the state tree's
/// ephemeral nodes would hold them.
#[derive(Default)]
struct TreeUi(Mutex<BTreeMap<(Address, String), Sv>>);

impl UiSink for TreeUi {
    fn set(&self, addr: &Address, props: Vec<(&'static str, Sv)>) {
        let mut nodes = lock(&self.0);
        for (prop, value) in props {
            nodes.insert((addr.clone(), prop.to_string()), value);
        }
    }

    fn remove(&self, addr: &Address) {
        lock(&self.0).retain(|(a, _), _| a != addr);
    }
}

/// The spec's window: its client address and caller token.
#[derive(Clone)]
pub(crate) struct Window {
    pub client: Address,
    pub token: String,
}

/// Where an intent went: the spec's window (its caller), every window,
/// or the person's most recently active window (no caller).
#[derive(Clone, Copy)]
pub(crate) enum To {
    Window,
    All,
    Default,
}

impl To {
    pub(crate) fn word(self) -> &'static str {
        match self {
            To::Window => "window",
            To::All => "all",
            To::Default => "default",
        }
    }
}

/// An intent the plugin sent, and where it went.
#[derive(Clone)]
pub(crate) struct Sent {
    pub intent: i::Intent,
    pub to: To,
}

#[derive(Default)]
struct WindowState {
    open: Option<Window>,
    /// Windows opened so far: names the next one.
    made: u64,
    sent: Vec<Sent>,
}

/// The person's windows, as the gateway would see them: at most one is
/// open. A window opens with the fake H7, and again on the first command,
/// key or UI event after `EndSession` closed the last one. It is the
/// plugin host's intent sink: what the plugin sends is kept in order,
/// and an intent to a closed window fails `h7/intent_caller_gone`.
pub(crate) struct Windows {
    node: Address,
    state: Mutex<WindowState>,
}

impl Windows {
    fn new(node: Address) -> Windows {
        Windows {
            node,
            state: Mutex::default(),
        }
    }

    /// The open window; one opens if none is.
    pub(crate) fn open(&self) -> Window {
        let mut st = lock(&self.state);
        if let Some(w) = &st.open {
            return w.clone();
        }
        st.made += 1;
        let n = st.made;
        let client = self
            .node
            .child("client", &format!("window-{n}"))
            .unwrap_or_else(|_| self.node.clone());
        let w = Window {
            client,
            token: format!("spec-token-{n}"),
        };
        st.open = Some(w.clone());
        w
    }

    /// The open window, if any.
    pub(crate) fn current(&self) -> Option<Window> {
        lock(&self.state).open.clone()
    }

    /// Closes the open window; None when none was open.
    pub(crate) fn end(&self) -> Option<Window> {
        lock(&self.state).open.take()
    }

    /// Keeps intents a reply carried: they go to the calling window.
    pub(crate) fn record(&self, intents: Vec<i::Intent>) {
        let mut st = lock(&self.state);
        for intent in intents {
            st.sent.push(Sent {
                intent,
                to: To::Window,
            });
        }
    }

    /// Every intent the plugin sent, oldest first.
    pub(crate) fn sent(&self) -> Vec<Sent> {
        lock(&self.state).sent.clone()
    }
}

impl IntentSink for Windows {
    fn deliver(&self, intent: i::Intent, target: i::Target) -> Result<(), ServiceError> {
        let mut st = lock(&self.state);
        let open = st.open.as_ref();
        let to = match (&target.caller, target.all) {
            (Some(token), _) if open.is_some_and(|w| w.token == *token) => To::Window,
            (None, true) if open.is_some() => To::All,
            (None, false) if open.is_some() => To::Default,
            _ => {
                return Err(ServiceError::new(
                    CALLER_GONE,
                    "the window that ran this has closed",
                    "run it again from an open window",
                ));
            }
        };
        st.sent.push(Sent { intent, to });
        Ok(())
    }
}

/// Keeps every notice the kernel and the plugin host raised.
#[derive(Default)]
struct NoticeLog(Mutex<Vec<Notice>>);

impl NoticeSink for NoticeLog {
    fn notice(&self, n: Notice) {
        lock(&self.0).push(n);
    }
}

/// Calls to the fake services, judged as `svc/<key>` calls are on a
/// server. Every other address is left to the next classifier.
struct FakeClassify {
    inner: HostClassify,
    keys: BTreeSet<&'static str>,
}

impl Classify<Body> for FakeClassify {
    fn action(&self, env: &Letter) -> Action {
        let fake = env
            .to
            .pairs()
            .find(|(kind, _)| *kind == "svc")
            .is_some_and(|(_, id)| self.keys.contains(id));
        if fake {
            self.inner.action(env)
        } else {
            unknown()
        }
    }
}

/// A call to a fake service, waiting for the spec's stub.
pub(crate) struct Incoming {
    pub key: String,
    pub method: String,
    pub svc: Address,
    pub from: Address,
    pub id: MsgId,
    pub args: Vec<u8>,
    pub stream: bool,
}

/// A call a fake service got, for `Calls`.
#[derive(Clone)]
pub(crate) struct Seen {
    pub key: String,
    pub method: String,
    pub from: Address,
    pub args: Vec<u8>,
}

/// What the fake services share with the harness.
pub(crate) struct Fakes {
    warden: Arc<Warden>,
    subs: Arc<Subscriptions>,
    refused: Arc<Mutex<Vec<Refused>>>,
    workspaces: Arc<SpecWorkspaces>,
    pub inbox: Mutex<VecDeque<Incoming>>,
    pub calls: Mutex<Vec<Seen>>,
    pub notify: Notify,
}

impl Fakes {
    /// A call that writes in a workspace the spec made read-only
    /// (`h:Workspace(path, "read")`), refused as a read-only grant is.
    fn read_only(&self, key: &str, method: &str, args: &[u8]) -> Option<ServiceError> {
        if !writes_in_workspace(key, method) {
            return None;
        }
        let folder = folder_arg(key, method, args)?;
        let ws = self.workspaces.holding(Path::new(&folder))?;
        if ws.write {
            return None;
        }
        let tool = registry::method(key, method)?.requires.tool;
        Some(refused(&Refusal::ReadOnly(tool.to_string())))
    }
}

struct FakeService {
    key: String,
    fakes: Arc<Fakes>,
}

impl FakeService {
    /// Refuses a call needing `tool` (`""` when it named no call).
    fn refuse(&self, ctx: &Ctx, letter: &Letter, stream: bool, tool: &str, e: ServiceError) {
        let tool = if tool.is_empty() {
            format!("{}:?", self.key)
        } else {
            tool.to_string()
        };
        lock(&self.fakes.refused).push(Refused::new(
            letter.from.to_string(),
            letter.to.to_string(),
            &tool,
            &e.code,
        ));
        let _ = if stream {
            ctx.follow(
                letter.from.clone(),
                Kind::StreamClose,
                letter.id,
                Body::wire(srt::stream_close(Some(e)).encode_to_vec()),
            )
        } else {
            ctx.reply(letter, Body::wire(srt::reply(Err(e)).encode_to_vec()))
        };
    }

    fn on_letter(&self, ctx: &Ctx, letter: Letter) {
        match letter.kind {
            Kind::Call | Kind::StreamOpen => {
                let stream = letter.kind == Kind::StreamOpen;
                let call = letter
                    .payload
                    .as_wire()
                    .and_then(|b| Call::decode(b.as_ref()).ok());
                let Some(Call {
                    target: Some(Target::Method(method)),
                    args,
                }) = call
                else {
                    let e = ServiceError::bad_request("not a schema call");
                    return self.refuse(ctx, &letter, stream, "", e);
                };
                let key = self.key.as_str();
                if stream && method == SUBSCRIBE && registry::method(key, &method).is_none() {
                    match admit_subscribe(&self.fakes.warden, &letter, key, &args, now_ms()) {
                        Ok(event) => {
                            self.fakes
                                .subs
                                .add(ctx.addr(), &event, letter.from.clone(), letter.id)
                        }
                        Err(e) => {
                            let tool = h7_services_host::subscribe::tool(key);
                            self.refuse(ctx, &letter, true, &tool, e);
                        }
                    }
                    return;
                }
                let tool = registry::method(key, &method).map_or("", |m| m.requires.tool);
                if let Err(e) =
                    admit_call(&self.fakes.warden, &letter, key, &method, stream, now_ms())
                {
                    return self.refuse(ctx, &letter, stream, tool, e);
                }
                if let Some(e) = self.fakes.read_only(key, &method, &args) {
                    return self.refuse(ctx, &letter, stream, tool, e);
                }
                lock(&self.fakes.calls).push(Seen {
                    key: self.key.clone(),
                    method: method.clone(),
                    from: letter.from.clone(),
                    args: args.clone(),
                });
                lock(&self.fakes.inbox).push_back(Incoming {
                    key: self.key.clone(),
                    method,
                    svc: ctx.addr().clone(),
                    from: letter.from.clone(),
                    id: letter.id,
                    args,
                    stream,
                });
                self.fakes.notify.notify_one();
            }
            Kind::Cancel => {
                if let Some(open) = letter.cause {
                    self.fakes.subs.remove_from(&letter.from, open);
                }
            }
            _ => {}
        }
    }
}

impl Behaviour for FakeService {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        self.on_letter(ctx, letter);
        Box::pin(async { Ok(()) })
    }
}

struct FakeFactory {
    key: String,
    fakes: Arc<Fakes>,
}

impl Factory for FakeFactory {
    fn make(&self, _: &Address) -> Box<dyn Behaviour> {
        Box::new(FakeService {
            key: self.key.clone(),
            fakes: Arc::clone(&self.fakes),
        })
    }
}

type Waiters = Arc<Mutex<HashMap<MsgId, oneshot::Sender<Bytes>>>>;

/// The spec's own address: it hands each reply to whoever waits for it.
struct Driver(Waiters);

impl Behaviour for Driver {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        _: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        if letter.kind == Kind::Reply
            && let Some(cause) = letter.cause
            && let Some(tx) = lock(&self.0).remove(&cause)
        {
            let bytes = letter.payload.as_wire().cloned().unwrap_or_default();
            let _ = tx.send(bytes);
        }
        Box::pin(async { Ok(()) })
    }
}

struct DriverFactory(Waiters);

impl Factory for DriverFactory {
    fn make(&self, _: &Address) -> Box<dyn Behaviour> {
        Box::new(Driver(Arc::clone(&self.0)))
    }
}

/// The schedule service's key: it is real in a fake H7.
const SCHEDULE: &str = "schedule";

/// Every schema service key with calls or events, but the real ones.
fn fake_keys() -> BTreeSet<&'static str> {
    registry::METHODS
        .iter()
        .map(|m| m.service)
        .chain(registry::EVENTS.iter().map(|e| e.service))
        .filter(|k| !matches!(*k, "plugins" | "plugin"))
        .collect()
}

/// A grant minted by `key`: every tool, at I0, for `lifetime`.
fn all_tools(key: &Keypair, owner: &str, lifetime: Duration) -> Result<Grant, NodeError> {
    let limits = Limits {
        owner: owner.to_string(),
        tools: Tools::All,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: now_ms() / 1000 + lifetime.as_secs(),
    };
    let token = mint(key, &limits)?;
    Ok(Grant::Token(Bytes::from(token.into_bytes())))
}

static NODES: AtomicU64 = AtomicU64::new(1);

/// The parts of a running fake H7. Dropped inside its runtime.
pub(crate) struct Parts {
    pub kernel: Arc<Kernel>,
    pub host: PluginHost,
    pub fakes: Arc<Fakes>,
    /// The thread logs typed thread events read (`h:Emit(thread, ..)`).
    pub threads: Arc<h7_plugins_host::events::MemThreads>,
    pub subs: Arc<Subscriptions>,
    pub node: Address,
    /// The plugin under test.
    pub plugin: Address,
    /// Every plugin it runs: the plugin under test first.
    pub plugins: Vec<Address>,
    pub driver: Address,
    /// Where the spec answers asks from, as the prompt desk.
    pub desk: Address,
    pub windows: Arc<Windows>,
    /// The real schedule service, on [`SpecJobs::clock`].
    pub schedule: Arc<Schedule>,
    pub jobs: Arc<SpecJobs>,
    grant: Grant,
    waiters: Waiters,
    log: Arc<MemLog>,
    activity: Arc<AtomicU64>,
    refused: Arc<Mutex<Vec<Refused>>>,
    notices: Arc<NoticeLog>,
    ui: Arc<TreeUi>,
    /// The plugin under test's dry run, when the spec asked for one.
    pub dry: Option<DryGuard>,
    /// How many of the dry run's refusals are in `refused`.
    dry_refused: Mutex<usize>,
    _clock: ClockGuard,
    _answers: FirstUseGuard,
    _home: tempfile::TempDir,
}

/// One fake H7 and the runtime it runs on.
pub(crate) struct Node {
    rt: Option<tokio::runtime::Runtime>,
    /// Held by a blocking task: while it runs, tokio's paused clock never
    /// moves on its own (a plugin's VM works on another thread, and the
    /// clock must not jump while it does).
    inhibit: Option<std::sync::mpsc::Sender<()>>,
    pub parts: Option<Parts>,
    pub clock: Arc<TestClock>,
    pub name: String,
}

impl Drop for Node {
    fn drop(&mut self) {
        let parts = self.parts.take();
        if let Some(rt) = self.rt.take() {
            {
                let _in = rt.enter();
                if let Some(parts) = &parts {
                    parts.close();
                }
                drop(parts);
            }
            self.inhibit = None;
            rt.shutdown_timeout(Duration::from_secs(10));
        }
    }
}

/// The spec's side of the production gates: its workspaces and its
/// answers to consent questions, shared with the running fake H7.
pub(crate) struct Gates {
    pub workspaces: Arc<SpecWorkspaces>,
    pub consents: SpecConsents,
    /// Runs the plugin under test dry (plugin API v3 16.6).
    pub dry: bool,
}

/// A reply the spec waits for, or why it never came.
pub(crate) enum Answer {
    Ok(Vec<u8>),
    Failed(ServiceError),
}

impl Node {
    /// Starts a fake H7 running `plugins` (the plugin under test first),
    /// its clock at `now` (Unix ms), `settings` saved in the settings file
    /// of the plugin under test, and the spec's workspaces and consents as
    /// its gates.
    pub(crate) fn start(
        plugins: &[&Plugin],
        now: u64,
        settings: &toml::Table,
        gates: Gates,
    ) -> Result<Node, NodeError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .map_err(NodeError::Runtime)?;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        rt.spawn_blocking(move || {
            let _ = rx.recv();
        });
        let clock = Arc::new(TestClock::new(now));
        let name = plugins.first().map(|p| p.name.clone()).unwrap_or_default();
        let mut node = Node {
            rt: None,
            inhibit: Some(tx),
            parts: None,
            clock: Arc::clone(&clock),
            name,
        };
        let parts = rt.block_on(Self::boot(plugins, clock, settings, gates));
        node.rt = Some(rt);
        node.parts = Some(parts?);
        Ok(node)
    }

    async fn boot(
        plugins: &[&Plugin],
        clock: Arc<TestClock>,
        settings: &toml::Table,
        gates: Gates,
    ) -> Result<Parts, NodeError> {
        let home = tempfile::tempdir().map_err(NodeError::Home)?;
        let n = NODES.fetch_add(1, Ordering::Relaxed);
        let node = Address::new("you", &format!("test-{n}"))?;
        let name = plugins.first().map_or("", |p| p.name.as_str());
        let plugin = node.child("plugin", name)?;
        let addresses = plugins
            .iter()
            .map(|p| node.child("plugin", &p.name))
            .collect::<Result<Vec<_>, _>>()?;
        let driver = node.child("client", "spec")?;
        // The prompt desk lives under the node's gateway.
        let desk = node.child("gateway", "desk")?;
        let key = Arc::new(Keypair::generate(KeyKind::Node)?);
        let mut issuers = TrustedIssuers::new();
        issuers.trust(key.public());
        let keyring = Keyring::open(home.path())?;
        let refused: Arc<Mutex<Vec<Refused>>> = Arc::default();
        let warden = Arc::new(Warden::new(
            issuers,
            keyring,
            Arc::new(StaticWorkspaces::new()),
            Arc::new(MemoryBudgets::new()),
            Arc::new(RefusalAudit(Arc::clone(&refused))),
            WardenConfig::default(),
        ));
        let fakes_classify: Arc<dyn Classify<Body>> = Arc::new(FakeClassify {
            inner: HostClassify::new(),
            keys: fake_keys(),
        });
        let classify = ChainClassify::new(vec![fakes_classify, Arc::new(PLUGINS_CLASSIFY)]);
        let gate = WardenGate::new(Arc::clone(&warden), Arc::new(classify));
        let log = Arc::new(MemLog {
            clock: Arc::clone(&clock),
            logs: Mutex::default(),
        });
        let notices = Arc::new(NoticeLog::default());
        let books = Books::default();
        let sink: Arc<dyn NoticeSink> = notices.clone();
        let plugin_notices = PluginNotices::new(sink, books.clone());
        let activity = Arc::new(AtomicU64::new(0));
        let hook = {
            let (activity, driver, desk) = (Arc::clone(&activity), driver.clone(), desk.clone());
            Arc::new(move |l: &Letter| {
                let spec = |a: &Address| *a == driver || *a == desk;
                if !spec(&l.from) && !spec(&l.to) {
                    activity.fetch_add(1, Ordering::SeqCst);
                }
                tracing::Span::none()
            })
        };
        let cfg = KernelConfig::new(log.clone(), Arc::new(gate))
            .with_notices(plugin_notices.clone())
            .with_span_hook(hook);
        let kernel = Arc::new(Kernel::start(cfg)?);
        plugin_notices.attach(&kernel);
        let subs = Arc::new(Subscriptions::default());
        subs.attach(kernel.router());
        let fakes = Arc::new(Fakes {
            warden: Arc::clone(&warden),
            subs: Arc::clone(&subs),
            refused: Arc::clone(&refused),
            workspaces: Arc::clone(&gates.workspaces),
            inbox: Mutex::default(),
            calls: Mutex::default(),
            notify: Notify::new(),
        });
        // The schedule is real (plugin API v3 23.5): its store lives in
        // the test home, its clock moves with the spec's.
        let store = Arc::new(Store::open(StoreConfig::new(home.path().join("store")))?);
        let jobs = Arc::new(SpecJobs::new(FakeClock::new(clock.now())));
        let schedule = Arc::new(Schedule::new(store, &node, jobs.clock.clone())?);
        let svc_cfg = HostConfig {
            subs: Arc::clone(&subs),
            ..HostConfig::new(Arc::clone(&warden), all_tools(&key, "you", GRANT_LIFETIME)?)
        };
        h7_services_host::register(&kernel, &node, schedule.clone(), Arc::new(svc_cfg))?;
        for k in fake_keys().into_iter().filter(|k| *k != SCHEDULE) {
            let at = node.child("svc", k)?;
            kernel.register(
                AddrPattern::exact(&at),
                Arc::new(FakeFactory {
                    key: k.to_string(),
                    fakes: Arc::clone(&fakes),
                }),
            );
        }
        let waiters: Waiters = Arc::default();
        for at in [&driver, &desk] {
            kernel.register(
                AddrPattern::exact(at),
                Arc::new(DriverFactory(Arc::clone(&waiters))),
            );
        }
        let plugin_clock: Arc<dyn PluginClock> = clock.clone();
        let guard = h7_plugins_host::clock::install(&node, plugin_clock);
        let answers = first_use::install(
            &node,
            Arc::new(SpecAnswers {
                node: node.clone(),
                consents: gates.consents,
                refused: Arc::clone(&refused),
            }),
        );
        // Begun before the host starts: the plugin reads it at boot.
        let dry = gates.dry.then(|| dry::begin(&plugin));
        let registry = home.path().join("registry");
        std::fs::create_dir_all(home.path().join("plugins")).map_err(NodeError::Home)?;
        if !settings.is_empty() {
            save_settings(home.path(), name, settings).map_err(NodeError::Home)?;
        }
        std::fs::create_dir_all(&registry).map_err(NodeError::Home)?;
        let version = env!("CARGO_PKG_VERSION");
        let ui = Arc::new(TreeUi::default());
        let cfg = PluginHostConfig {
            home: home.path().to_path_buf(),
            dev: plugins.iter().map(|p| p.dir.clone()).collect(),
            node: node.clone(),
            owner: "you".into(),
            key: Arc::clone(&key),
            plugin_agents: 3,
            workers: 1,
            budgets: Budgets::default(),
            books,
            notices: plugin_notices,
            appended: Arc::new(|_| {}),
            source: Arc::new(Folder::new(&registry)),
            keys: Keys::embedded().map_err(|e| NodeError::Keys(std::io::Error::other(e)))?,
            h7: semver::Version::parse(version)?,
            about: About {
                version: version.to_string(),
                channel: crate::systems::plugins::channel(version).to_string(),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                home: home.path().display().to_string(),
            },
            grant: all_tools(&key, "you", GRANT_LIFETIME)?,
            subs: Arc::clone(&subs),
            policy: RestartPolicy::plugin(),
            grant_lifetime: GRANT_LIFETIME,
            ui: ui.clone(),
            // The spec's workspaces: with none, workspace calls are refused.
            workspaces: gates.workspaces,
            // A spec has no threads: Hooks:Coverage finds none.
            coverage: Arc::new(h7_plugins_runtime::hooks::NoCoverage),
        };
        let host = PluginHost::start(&kernel, cfg).await?;
        // The threads `h:Emit(thread, kind, body)` writes to.
        let threads = Arc::new(h7_plugins_host::events::MemThreads::default());
        host.set_threads(threads.clone());
        let windows = Arc::new(Windows::new(node.clone()));
        windows.open();
        host.set_intent_sink(windows.clone());
        jobs.inner.set(Some(&host));
        host.jobs()
            .set_sink(Some(Arc::new(ScheduleSink(Arc::downgrade(&schedule)))));
        schedule.attach(jobs.clone());
        // Folded now, so no step waits on the first read of the logs.
        if let Err(e) = schedule.load().await {
            tracing::warn!("the test schedule did not load: {e}");
        }
        let grant = all_tools(&key, "you", GRANT_LIFETIME)?;
        Ok(Parts {
            kernel,
            host,
            fakes,
            threads,
            subs,
            node,
            plugin,
            plugins: addresses,
            driver,
            desk,
            windows,
            schedule,
            jobs,
            grant,
            waiters,
            log,
            activity,
            refused,
            notices,
            ui,
            dry,
            dry_refused: Mutex::default(),
            _clock: guard,
            _answers: answers,
            _home: home,
        })
    }

    pub(crate) fn rt(&self) -> Option<&tokio::runtime::Runtime> {
        self.rt.as_ref()
    }
}

impl Parts {
    /// Unregisters the plugin host's routes: they hold the host, and the
    /// host holds its VM workers, so the host can drop with the node.
    fn close(&self) {
        if let Ok(p) = AddrPattern::parse("plugin/*", &self.node) {
            self.kernel.unregister(&p);
        }
        if let Ok(svc) = self.node.child("svc", "plugins") {
            self.kernel.unregister(&AddrPattern::exact(&svc));
        }
    }

    /// Letters delivered so far, but the spec's own.
    pub(crate) fn activity(&self) -> u64 {
        self.activity.load(Ordering::SeqCst)
    }

    /// Whether the plugin at `plugin` is running.
    pub(crate) fn live(&self, plugin: &Address) -> bool {
        matches!(self.kernel.presence(plugin), Presence::Live)
    }

    /// Sends `method` to the plugin under test from the spec's address.
    pub(crate) fn send_plugin(
        &self,
        method: &str,
        args: Vec<u8>,
    ) -> Result<oneshot::Receiver<Bytes>, h7_kernel::error::SendError> {
        self.send_from(&self.driver, &self.plugin, method, args)
    }

    /// Sends `method` to the plugin under test from `from`: the spec's
    /// address or the desk's.
    pub(crate) fn send_plugin_from(
        &self,
        from: &Address,
        method: &str,
        args: Vec<u8>,
    ) -> Result<oneshot::Receiver<Bytes>, h7_kernel::error::SendError> {
        self.send_from(from, &self.plugin, method, args)
    }

    /// Sends `method` to the plugin at `to` from `from`.
    pub(crate) fn send_from(
        &self,
        from: &Address,
        to: &Address,
        method: &str,
        args: Vec<u8>,
    ) -> Result<oneshot::Receiver<Bytes>, h7_kernel::error::SendError> {
        let call = Call {
            target: Some(Target::Method(method.to_string())),
            args,
        };
        let letter = Envelope::new(
            Kind::Call,
            from.clone(),
            to.clone(),
            Body::wire(call.encode_to_vec()),
        )
        .with_grant(self.grant.clone());
        let (tx, rx) = oneshot::channel();
        lock(&self.waiters).insert(letter.id, tx);
        let id = letter.id;
        if let Err(e) = self.kernel.router().send(letter) {
            lock(&self.waiters).remove(&id);
            return Err(e);
        }
        Ok(rx)
    }

    /// Answers a fake service's call, from the service's address.
    pub(crate) fn answer(&self, inc: &Incoming, result: Result<Vec<Vec<u8>>, ServiceError>) {
        let send = |kind: Kind, body: Vec<u8>| {
            let letter = Envelope::new(kind, inc.svc.clone(), inc.from.clone(), Body::wire(body))
                .caused_by(inc.id);
            let _ = self.kernel.router().send(letter);
        };
        match (inc.stream, result) {
            (false, Ok(mut items)) => {
                let bytes = items.pop().unwrap_or_default();
                send(Kind::Reply, srt::reply(Ok(bytes)).encode_to_vec());
            }
            (false, Err(e)) => send(Kind::Reply, srt::reply(Err(e)).encode_to_vec()),
            (true, Ok(items)) => {
                for item in items {
                    send(Kind::StreamChunk, srt::reply(Ok(item)).encode_to_vec());
                }
                send(Kind::StreamClose, srt::stream_close(None).encode_to_vec());
            }
            (true, Err(e)) => send(
                Kind::StreamClose,
                srt::stream_close(Some(e)).encode_to_vec(),
            ),
        }
    }

    /// The plugin's UI nodes, as the state tree would hold them.
    pub(crate) fn ui_nodes(&self) -> Vec<((Address, String), Sv)> {
        lock(&self.ui.0)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Saves `settings` as the plugin's settings file, as `catalog.set` does.
    pub(crate) fn save_settings(&self, name: &str, settings: &toml::Table) -> std::io::Result<()> {
        save_settings(self._home.path(), name, settings)
    }

    /// The plugin's own log, oldest first.
    pub(crate) fn plugin_log(&self) -> Vec<LogEntry> {
        self.log.entries(&self.plugin)
    }

    /// Refusals of letters the plugins sent: the plugin under test's and
    /// those of the others it loaded. A dry run's own refusals (a held
    /// call its grant does not hold) join them as they are read.
    pub(crate) fn refused(&self) -> Vec<Refused> {
        if let Some(dry) = &self.dry {
            let all = dry.refused();
            let mut seen = lock(&self.dry_refused);
            for r in all.iter().skip(*seen) {
                let key = r.tool.split_once(':').map_or(r.tool.as_str(), |(k, _)| k);
                let to = (self.node.child("svc", key))
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                lock(&self.refused).push(Refused::new(
                    self.plugin.to_string(),
                    to,
                    &r.tool,
                    &r.code,
                ));
            }
            *seen = all.len();
        }
        let ours: BTreeSet<String> = self.plugins.iter().map(ToString::to_string).collect();
        lock(&self.refused)
            .iter()
            .filter(|r| ours.contains(&r.from))
            .cloned()
            .collect()
    }

    pub(crate) fn notices(&self) -> Vec<Notice> {
        lock(&self.notices.0).clone()
    }
}

/// A reply's result.
pub(crate) fn answer_of(bytes: &[u8]) -> Answer {
    match Reply::decode(bytes).ok().and_then(|r| r.result) {
        Some(reply::Result::Ok(ok)) => Answer::Ok(ok),
        Some(reply::Result::Error(e)) => Answer::Failed(e.into()),
        None => Answer::Failed(ServiceError::bad_request("an empty reply")),
    }
}

pub(crate) const fn max_rounds() -> usize {
    MAX_ROUNDS
}

pub(crate) const fn yields() -> usize {
    YIELDS
}
