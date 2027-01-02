//! Kernel doubles for the plugin actor tests (Plan 10 Task 14): a memory
//! store, two gates (allow all, and a tool check like the Warden's), a
//! notice sink, and stand-ins for Plan 7's service actors.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_identity::{KeyKind, Keypair, TrustedIssuers, verify};
use h7_kernel::budget::RestartPolicy;
use h7_kernel::gate::Gate;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture, NewEntry, Since, StoreFault};
use h7_kernel::{
    ActorFault, AddrPattern, Address, Behaviour, Body, ChainHead, Ctx, Envelope, Factory, Grant,
    Kernel, KernelConfig, Kind, Letter, MsgId, WorkspaceRef,
};
use h7_plugins_host::actor::{Origin, PluginFactory, PluginSpec, Shared};
use h7_plugins_host::books::{Books, PluginNotices};
use h7_plugins_host::workspaces::{Consents, WorkspaceFinder};
use h7_plugins_runtime::rt::{About, Budgets, Pool};
use h7_services_api::pb::common::{Call, Event, call::Target, event};
use h7_services_api::{registry, rt};
use prost::Message;

/// One stored entry: (actor, kind, taint, payload).
pub type Stored = (Address, String, u32, Vec<u8>);

/// What each test kernel stored.
#[derive(Default)]
pub struct MemStore {
    pub entries: Mutex<Vec<Stored>>,
}

impl MemStore {
    pub fn kinds(&self, addr: &Address) -> Vec<String> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, ..)| a == addr)
            .map(|(_, k, ..)| k.clone())
            .collect()
    }

    pub fn last(&self, addr: &Address, kind: &str) -> Option<Vec<u8>> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(a, k, ..)| a == addr && k == kind)
            .map(|(.., p)| p.clone())
    }

    pub fn taints(&self, addr: &Address) -> Vec<u32> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .filter(|(a, ..)| a == addr)
            .map(|(_, _, t, _)| *t)
            .collect()
    }
}

impl ActorStore for MemStore {
    fn append<'a>(
        &'a self,
        addr: &'a Address,
        e: &'a NewEntry,
    ) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move {
            let mut v = self.entries.lock().unwrap();
            v.push((addr.clone(), e.kind.clone(), e.taint, e.payload.to_vec()));
            let mut head = ChainHead::genesis(addr);
            head.seq = v.iter().filter(|(a, ..)| a == addr).count() as u64;
            Ok(head)
        })
    }

    fn head<'a>(&'a self, addr: &'a Address) -> BoxFuture<'a, Result<ChainHead, StoreFault>> {
        Box::pin(async move { Ok(ChainHead::genesis(addr)) })
    }

    fn since<'a>(
        &'a self,
        _: &'a Address,
        _: ChainHead,
        _: usize,
    ) -> BoxFuture<'a, Result<Since, StoreFault>> {
        Box::pin(async move {
            Err(StoreFault::failed(
                "h7/internal",
                std::io::Error::other("not in tests"),
            ))
        })
    }

    fn flush<'a>(&'a self, _: &'a Address) -> BoxFuture<'a, Result<(), StoreFault>> {
        Box::pin(async { Ok(()) })
    }

    fn evict(&self, _: &Address) -> bool {
        true
    }
}

pub struct AllowAll;

impl Gate<Body> for AllowAll {
    fn admit(
        &self,
        env: Envelope<Body>,
        _: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<Body>, (&'static str, String)> {
        Ok(env)
    }
}

/// The Warden's tool check for calls and stream opens: a grant that
/// verifies under the node key, has not expired, and holds the tool
/// Plan 5's registry names for the method. Clients are let through (the
/// tests' callers have no grant), and `subscribe` too (Plan 7 names its tool).
pub struct ToolGate {
    pub trusted: TrustedIssuers,
}

impl Gate<Body> for ToolGate {
    fn admit(
        &self,
        env: Envelope<Body>,
        _: Option<(u64, [u8; 32])>,
    ) -> Result<Envelope<Body>, (&'static str, String)> {
        if !matches!(env.kind, Kind::Call | Kind::StreamOpen) || env.from.kind() == Some("client") {
            return Ok(env);
        }
        let Body::Wire(bytes) = &env.payload else {
            return Err(("h7/denied", "not a wire call".into()));
        };
        let Ok(Call {
            target: Some(Target::Method(method)),
            ..
        }) = Call::decode(bytes.as_ref())
        else {
            return Err(("h7/denied", "not a call".into()));
        };
        if method == "subscribe" {
            return Ok(env);
        }
        // A thread serves the thread schema at its own address (G4).
        let service = match env.to.kind() {
            Some(kind @ ("plugin" | "thread")) => kind.to_string(),
            _ => env.to.id().unwrap_or_default().to_string(),
        };
        let tool = registry::method(&service, &method)
            .map(|m| m.requires.tool)
            .ok_or(("h7/denied", format!("no {service}.{method}")))?;
        let Grant::Token(token) = &env.grant else {
            return Err(("h7/denied", "no grant".into()));
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let v = verify(token, &self.trusted, now).map_err(|e| ("h7/denied", e.to_string()))?;
        if !v.effective.tools.allows(tool) {
            return Err(("h7/denied", format!("the grant lacks {tool}")));
        }
        Ok(env)
    }
}

/// Every notice the kernel and the host raised, after `PluginNotices`, and
/// every address that recovered.
#[derive(Default)]
pub struct Notices(pub Mutex<Vec<Notice>>, pub Mutex<Vec<Address>>);

impl NoticeSink for Notices {
    fn notice(&self, n: Notice) {
        self.0.lock().unwrap().push(n)
    }

    fn recovered(&self, addr: &Address) {
        self.1.lock().unwrap().push(addr.clone());
    }
}

/// Polls `f` every 10 ms for up to 5 s.
pub async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..500 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/plugins")
        .join(name)
}

pub fn addr(name: &str) -> Address {
    format!("h7://you/laptop/plugin/{name}").parse().unwrap()
}

pub fn node() -> Address {
    "h7://you/laptop".parse().unwrap()
}

pub struct Fx {
    pub kernel: Arc<Kernel>,
    pub store: Arc<MemStore>,
    pub notices: Arc<Notices>,
    pub shared: Arc<Shared>,
    /// Every reply [`PROBE`] got: (cause, `pb::common::Reply` bytes).
    pub replies: Replies,
    /// Every UI mount and accent write (spec 9.6).
    pub ui: Arc<h7_plugins_host::testing::FakeUiSink>,
}

/// A client stand-in that reads plugin state through `plugin.invoke`.
pub const PROBE: &str = "h7://you/laptop/client/probe";

pub type Replies = Arc<Mutex<Vec<(Option<MsgId>, Vec<u8>)>>>;

pub enum Check {
    AllowAll,
    Tools,
}

/// A kernel with the plugin route registered and `names` loaded from the fixtures.
pub fn start(names: &[&str]) -> Fx {
    start_with(
        names,
        Check::AllowAll,
        h7_plugins_host::grant::GRANT_LIFETIME,
    )
}

pub fn start_with(names: &[&str], check: Check, grant_lifetime: Duration) -> Fx {
    start_opts(
        names,
        check,
        grant_lifetime,
        Arc::new(h7_plugins_host::workspaces::NoWorkspaces),
        false,
    )
}

/// One workspace, `ws://you/laptop/proj`, at the folder `.0` (G6).
pub struct OneWorkspace(pub PathBuf);

impl WorkspaceFinder for OneWorkspace {
    fn find(&self, path: &Path) -> Option<WorkspaceRef> {
        path.starts_with(&self.0)
            .then(|| "ws://you/laptop/proj".parse().unwrap())
    }
}

/// `start` with the node's workspaces and, with `write`, the person's
/// consent to every scope; without it, what a dev plugin may do.
pub fn start_opts(
    names: &[&str],
    check: Check,
    grant_lifetime: Duration,
    workspaces: Arc<dyn WorkspaceFinder>,
    write: bool,
) -> Fx {
    let consents = if write {
        Consents::all()
    } else {
        Consents::dev()
    };
    start_asking(
        names,
        check,
        grant_lifetime,
        workspaces,
        consents,
        Arc::new(h7_plugins_host::first_use::NoFirstUse),
    )
}

/// `start_opts` with what the person agreed to (and whether they may be
/// asked for the rest), and who asks them on first use.
pub fn start_asking(
    names: &[&str],
    check: Check,
    grant_lifetime: Duration,
    workspaces: Arc<dyn WorkspaceFinder>,
    consents: Consents,
    first_use: Arc<dyn h7_plugins_host::first_use::FirstUse>,
) -> Fx {
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    let gate: Arc<dyn Gate<Body>> = match check {
        Check::AllowAll => Arc::new(AllowAll),
        Check::Tools => {
            let mut trusted = TrustedIssuers::new();
            trusted.trust(key.public());
            Arc::new(ToolGate { trusted })
        }
    };
    let store = Arc::new(MemStore::default());
    let notices = Arc::new(Notices::default());
    let books = Books::default();
    let plugin_notices = PluginNotices::new(notices.clone(), books.clone());
    let kernel = Arc::new(
        Kernel::start(KernelConfig::new(store.clone(), gate).with_notices(plugin_notices.clone()))
            .unwrap(),
    );
    plugin_notices.attach(&kernel);
    let mut specs = BTreeMap::new();
    for n in names {
        let dir = fixture(n);
        let manifest = h7_plugins_host::manifest::parse_dir(&dir).unwrap();
        specs.insert(
            n.to_string(),
            PluginSpec {
                name: n.to_string(),
                dir,
                manifest,
                origin: Origin::Dev,
                tier: "unverified",
                consents: consents.clone(),
            },
        );
    }
    let about = About {
        version: "0.6.0".into(),
        channel: "dev".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        home: "/tmp/h7".into(),
    };
    let ui = h7_plugins_host::testing::fake_ui_sink();
    let shared = Arc::new(Shared {
        owner: "you".into(),
        key,
        // Two workers: a new VM goes to the emptier one, so a probe VM
        // shows whether a plugin's VM is still on the pool (`vm_freed`).
        pool: Arc::new(Pool::new(2)),
        budgets: Budgets::default(),
        plugin_agents: 3,
        specs: Arc::new(RwLock::new(specs)),
        books,
        appended: Arc::new(|_| {}),
        life: Arc::new(|_, _, _| {}),
        about,
        grant_lifetime,
        workspaces,
        ui: ui.clone(),
        secrets_file: None,
        settings: Arc::default(),
        first_use,
        intents: Arc::default(),
        notices: plugin_notices.clone(),
        hooks: Arc::default(),
        coverage: Arc::new(h7_plugins_runtime::hooks::NoCoverage),
        tools: Arc::default(),
        health: Arc::default(),
        jobs: Arc::default(),
        context: Arc::default(),
        threads: Default::default(),
    });
    kernel.register_with(
        AddrPattern::parse("h7://you/laptop/plugin/*", &node()).unwrap(),
        Arc::new(PluginFactory {
            shared: shared.clone(),
        }),
        RestartPolicy::plugin(),
    );
    let replies = replies(&kernel, PROBE);
    Fx {
        kernel,
        store,
        notices,
        shared,
        replies,
        ui,
    }
}

type Handler = Arc<dyn Fn(&Ctx, Letter) + Send + Sync>;

/// A behaviour made fresh by the kernel each time from a shared closure.
struct Stand(Handler);

impl Behaviour for Stand {
    fn start<'a>(&'a mut self, _: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async { Ok(()) })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        (self.0)(ctx, letter);
        Box::pin(async { Ok(()) })
    }
}

struct StandFactory(Handler);

impl Factory for StandFactory {
    fn make(&self, _: &Address) -> Box<dyn Behaviour> {
        Box::new(Stand(Arc::clone(&self.0)))
    }
}

/// Stands in for Plan 7's service actor at `at`: records each call's
/// `pb::common::Call` bytes and answers `reply_ok`.
pub fn record(kernel: &Kernel, at: &str, reply_ok: Vec<u8>) -> Arc<Mutex<Vec<Vec<u8>>>> {
    let seen: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let log = seen.clone();
    let f: Handler = Arc::new(move |ctx, letter| {
        if letter.kind != Kind::Call {
            return;
        }
        if let Body::Wire(b) = &letter.payload {
            log.lock().unwrap().push(b.to_vec());
        }
        let _ = ctx.reply(
            &letter,
            Body::wire(rt::reply(Ok(reply_ok.clone())).encode_to_vec()),
        );
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
    seen
}

/// Like [`record`], keeping each call's cause instead of its bytes.
pub fn record_causes(
    kernel: &Kernel,
    at: &str,
    reply_ok: Vec<u8>,
) -> Arc<Mutex<Vec<Option<MsgId>>>> {
    let seen: Arc<Mutex<Vec<Option<MsgId>>>> = Arc::default();
    let log = seen.clone();
    let f: Handler = Arc::new(move |ctx, letter| {
        if letter.kind != Kind::Call {
            return;
        }
        log.lock().unwrap().push(letter.cause);
        let _ = ctx.reply(
            &letter,
            Body::wire(rt::reply(Ok(reply_ok.clone())).encode_to_vec()),
        );
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
    seen
}

/// Each call a stand-in got, with the grant it came under.
pub type Seen = Arc<Mutex<Vec<(Vec<u8>, Grant)>>>;

/// Like [`record`], keeping each call's grant too.
pub fn record_grants(kernel: &Kernel, at: &str, reply_ok: Vec<u8>) -> Seen {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let f: Handler = Arc::new(move |ctx, letter| {
        if letter.kind != Kind::Call {
            return;
        }
        if let Body::Wire(b) = &letter.payload {
            log.lock().unwrap().push((b.to_vec(), letter.grant.clone()));
        }
        let _ = ctx.reply(
            &letter,
            Body::wire(rt::reply(Ok(reply_ok.clone())).encode_to_vec()),
        );
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
    seen
}

/// The limits a grant carries, verified under the node key.
pub fn limits_of(fx: &Fx, grant: &Grant) -> h7_identity::Limits {
    let Grant::Token(token) = grant else {
        panic!("no grant")
    };
    let mut trusted = TrustedIssuers::new();
    trusted.trust(fx.shared.key.public());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    verify(token, &trusted, now).unwrap().effective
}

/// Stands in for a service that publishes `event`: answers a subscription
/// to it (decision 10) with one `Kind::Event` caused by the open.
pub fn publish(kernel: &Kernel, at: &str, event: &'static str, body: Vec<u8>) {
    let f: Handler = Arc::new(move |ctx, letter| {
        let Body::Wire(b) = &letter.payload else {
            return;
        };
        let Ok(call) = Call::decode(b.as_ref()) else {
            return;
        };
        if letter.kind == Kind::StreamOpen
            && call.target == Some(Target::Method("subscribe".into()))
            && call.args == event.as_bytes()
        {
            let ev = Event {
                name: Some(event::Name::Event(event.into())),
                body: body.clone(),
            };
            let _ = ctx.follow(
                letter.from.clone(),
                Kind::Event,
                letter.id,
                Body::wire(ev.encode_to_vec()),
            );
        }
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
}

/// Stands in for a service that gives up on its first subscriber of
/// `event` (one `StreamClose` with `h7/svc_busy`, as a subscriber that fell
/// behind gets) and answers the next subscription with one `Kind::Event`.
pub fn busy_then_publish(kernel: &Kernel, at: &str, event: &'static str, body: Vec<u8>) {
    let opens = Arc::new(Mutex::new(0u32));
    let f: Handler = Arc::new(move |ctx, letter| {
        let Body::Wire(b) = &letter.payload else {
            return;
        };
        let Ok(call) = Call::decode(b.as_ref()) else {
            return;
        };
        if letter.kind != Kind::StreamOpen
            || call.target != Some(Target::Method("subscribe".into()))
            || call.args != event.as_bytes()
        {
            return;
        }
        let first = {
            let mut n = opens.lock().unwrap();
            *n += 1;
            *n == 1
        };
        let (kind, payload) = if first {
            let busy = rt::ServiceError::new("h7/svc_busy", "fell behind", "subscribe again");
            (
                Kind::StreamClose,
                rt::stream_close(Some(busy)).encode_to_vec(),
            )
        } else {
            let ev = Event {
                name: Some(event::Name::Event(event.into())),
                body: body.clone(),
            };
            (Kind::Event, ev.encode_to_vec())
        };
        let _ = ctx.follow(letter.from.clone(), kind, letter.id, Body::wire(payload));
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
}

/// A stand-in at `at` that keeps every reply it gets, by cause.
pub fn replies(kernel: &Kernel, at: &str) -> Replies {
    let seen: Replies = Arc::default();
    let log = seen.clone();
    let f: Handler = Arc::new(move |_, letter| {
        if letter.kind != Kind::Reply {
            return;
        }
        if let Body::Wire(b) = &letter.payload {
            log.lock().unwrap().push((letter.cause, b.to_vec()));
        }
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
    seen
}

/// The calls a stand-in service holds without answering.
pub type Held = Arc<Mutex<Vec<(Address, MsgId)>>>;

/// A stand-in at `at` that keeps each call in `held` and answers none;
/// any other letter makes it reply `reply_ok` to every held call, from
/// its own address. Two of them sharing `held` let a test forge a reply
/// from the wrong address.
pub fn hold_calls(kernel: &Kernel, at: &str, held: Held, reply_ok: Vec<u8>) {
    let f: Handler = Arc::new(move |ctx, letter| {
        if letter.kind == Kind::Call {
            held.lock().unwrap().push((letter.from.clone(), letter.id));
            return;
        }
        for (from, id) in held.lock().unwrap().iter() {
            let body = Body::wire(rt::reply(Ok(reply_ok.clone())).encode_to_vec());
            let reply = Envelope::new(Kind::Reply, ctx.addr().clone(), from.clone(), body);
            let _ = ctx.send_letter(reply.caused_by(*id));
        }
    });
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
}

/// A stand-in at `at` that records the kind of every letter it gets and
/// answers none.
pub fn kinds_seen(kernel: &Kernel, at: &str) -> Arc<Mutex<Vec<Kind>>> {
    let seen: Arc<Mutex<Vec<Kind>>> = Arc::default();
    let log = seen.clone();
    let f: Handler = Arc::new(move |_, letter| log.lock().unwrap().push(letter.kind));
    let at: Address = at.parse().unwrap();
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
    seen
}

/// Whether the pool holds no plugin VM: a probe VM then lands on worker 0
/// (the first of the emptiest), and on worker 1 while worker 0 has one.
pub async fn vm_freed(pool: &Arc<Pool>) -> bool {
    let pool = Arc::clone(pool);
    tokio::task::spawn_blocking(move || {
        let config = h7_plugins_runtime::rt::VmConfig::new(Budgets::default());
        let probe = pool.spawn("probe", config).unwrap();
        let worker = probe.worker();
        pool.remove(&probe);
        worker == 0
    })
    .await
    .unwrap()
}

// Plan 10 Task 16: the plugin host over the fixtures.

/// A host and what the tests read: the kernel, the store and the notices.
pub struct Host {
    pub kernel: Arc<Kernel>,
    pub host: h7_plugins_host::host::PluginHost,
    pub store: Arc<MemStore>,
    pub notices: Arc<Notices>,
    /// The plugins' fault books, the host's own.
    pub books: Books,
    /// H7's home: a plugin's saved settings are
    /// `<home>/plugins/<name>/settings.toml`.
    pub home: PathBuf,
    /// The node's event bus; [`CONFIG`] answers subscriptions on it.
    pub subs: Arc<h7_services_host::subscribe::Subscriptions>,
    /// The host's Folder registry: a test writes its revocation feed.
    pub registry: crate::registry::Registry,
    _dirs: Vec<tempfile::TempDir>,
}

/// The config service's address. [`start_host`] stands a service there
/// that keeps every subscription on [`Host::subs`], so a test publishes
/// `plugin_settings_saved` as the config service would.
pub const CONFIG: &str = "h7://you/laptop/svc/config";
/// The stand-in threads service: `svc/plugins` follows its `appended`
/// while a lazy plugin has a `folder:` or `file:` trigger.
pub const THREADS: &str = "h7://you/laptop/svc/threads";

/// Registers a service at `at` that only takes `subscribe` opens.
fn register_subscribable(
    kernel: &Kernel,
    subs: &Arc<h7_services_host::subscribe::Subscriptions>,
    at: Address,
) {
    let (keep, svc) = (subs.clone(), at.clone());
    let f: Handler = Arc::new(move |_, letter| {
        let Body::Wire(b) = &letter.payload else {
            return;
        };
        if letter.kind != Kind::StreamOpen {
            return;
        }
        if let Ok(call) = Call::decode(b.as_ref())
            && call.target == Some(Target::Method("subscribe".into()))
        {
            let event = String::from_utf8_lossy(&call.args).into_owned();
            keep.add(&svc, &event, letter.from.clone(), letter.id);
        }
    });
    kernel.register(AddrPattern::exact(&at), Arc::new(StandFactory(f)));
}

/// A short hold list for tests (review I4): real time, 400 ms holds,
/// which the kernel clamps to `MIN_HOLD` (1 s).
pub fn quick_policy() -> RestartPolicy {
    RestartPolicy {
        holds: vec![Duration::from_millis(400), Duration::from_millis(400)],
        ..RestartPolicy::plugin()
    }
}

/// A host over the fixture folders as dev plugins, an empty home, and a
/// Folder registry that has `later 1.0.0` (Task 15's test registry).
pub async fn start_host(dev: &[&str], policy: RestartPolicy) -> Host {
    start_host_in(tempfile::tempdir().unwrap(), dev, policy).await
}

/// [`start_host`] over `home`, which a test may fill first.
pub async fn start_host_in(home: tempfile::TempDir, dev: &[&str], policy: RestartPolicy) -> Host {
    start_host_ui(home, dev, policy, Arc::new(h7_plugins_host::ui::NoUi)).await
}

/// [`start_host_in`] with the plugins' UI mounts going to `ui`.
pub async fn start_host_ui(
    home: tempfile::TempDir,
    dev: &[&str],
    policy: RestartPolicy,
    ui: Arc<dyn h7_plugins_host::ui::UiSink>,
) -> Host {
    let dev = dev.iter().map(|d| fixture(d)).collect();
    start_host_dirs_ui(home, dev, policy, ui).await
}

/// [`start_host_in`] with dev folders anywhere (a test's own copies).
pub async fn start_host_dirs(
    home: tempfile::TempDir,
    dev: Vec<PathBuf>,
    policy: RestartPolicy,
) -> Host {
    start_host_dirs_ui(home, dev, policy, Arc::new(h7_plugins_host::ui::NoUi)).await
}

/// [`start_host_dirs`] with the plugins' UI mounts going to `ui`.
pub async fn start_host_dirs_ui(
    home: tempfile::TempDir,
    dev: Vec<PathBuf>,
    policy: RestartPolicy,
    ui: Arc<dyn h7_plugins_host::ui::UiSink>,
) -> Host {
    let reg = tempfile::tempdir().unwrap();
    let later = std::fs::read_to_string(fixture("later").join("plugin.toml")).unwrap();
    // One key for every test host, so a feed one host kept verifies on the
    // next host over the same home.
    let registry = crate::registry::Registry::seeded(reg.path(), [42; 32]).add(
        "later",
        "1.0.0",
        &[],
        &[("plugin.toml", later), ("src/init.luau", String::new())],
    );
    start_host_full(home, dev, policy, ui, reg, registry).await
}

/// A host over `home` and `registry`, whose folder is `reg`, with no dev
/// folders: a test installs and updates plugins through it.
pub async fn start_host_reg(
    home: tempfile::TempDir,
    reg: tempfile::TempDir,
    registry: crate::registry::Registry,
    policy: RestartPolicy,
) -> Host {
    let ui = Arc::new(h7_plugins_host::ui::NoUi);
    start_host_full(home, Vec::new(), policy, ui, reg, registry).await
}

async fn start_host_full(
    home: tempfile::TempDir,
    dev: Vec<PathBuf>,
    policy: RestartPolicy,
    ui: Arc<dyn h7_plugins_host::ui::UiSink>,
    reg: tempfile::TempDir,
    registry: crate::registry::Registry,
) -> Host {
    use h7_plugins_host::host::{PluginHost, PluginHostConfig};
    use h7_plugins_host::packages::Folder;
    use h7_services_host::subscribe::Subscriptions;

    let keys = registry.write();
    let key = Arc::new(Keypair::generate(KeyKind::Node).unwrap());
    let store = Arc::new(MemStore::default());
    let notices = Arc::new(Notices::default());
    let books = Books::default();
    let plugin_notices = PluginNotices::new(notices.clone(), books.clone());
    let kernel = Arc::new(
        Kernel::start(
            KernelConfig::new(store.clone(), Arc::new(AllowAll))
                .with_notices(plugin_notices.clone()),
        )
        .unwrap(),
    );
    plugin_notices.attach(&kernel);
    let subs = Arc::new(Subscriptions::default());
    subs.attach(kernel.router());
    // A stand-in config and threads service: each takes subscriptions,
    // so a test publishes their events with `subs.publish`.
    for at in [CONFIG, THREADS] {
        register_subscribable(&kernel, &subs, at.parse().unwrap());
    }
    let cfg = PluginHostConfig {
        home: home.path().to_path_buf(),
        dev,
        node: node(),
        owner: "you".into(),
        key,
        plugin_agents: 3,
        workers: 1,
        budgets: Budgets::default(),
        books: books.clone(),
        notices: plugin_notices,
        appended: Arc::new(|_| {}),
        source: Arc::new(Folder::new(reg.path())),
        keys,
        h7: semver::Version::new(0, 6, 0),
        about: About {
            version: "0.6.0".into(),
            channel: "dev".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            home: "/tmp/h7".into(),
        },
        grant: Grant::None,
        subs: subs.clone(),
        policy,
        grant_lifetime: h7_plugins_host::grant::GRANT_LIFETIME,
        workspaces: Arc::new(h7_plugins_host::workspaces::NoWorkspaces),
        ui,
        coverage: Arc::new(h7_plugins_runtime::hooks::NoCoverage),
    };
    let host = PluginHost::start(&kernel, cfg).await.unwrap();
    Host {
        kernel,
        host,
        store,
        notices,
        books,
        home: home.path().to_path_buf(),
        subs,
        registry,
        _dirs: vec![home, reg],
    }
}

/// Sends `call` from a fresh client/test-<n> (one route per call, so
/// calls never share a waiter) and returns a handle to its reply.
pub fn call_later(
    kernel: &Kernel,
    to: &str,
    call: Call,
) -> tokio::task::JoinHandle<h7_services_api::pb::common::Reply> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static N: AtomicUsize = AtomicUsize::new(0);
    let me = format!(
        "h7://you/laptop/client/test-{}",
        N.fetch_add(1, Ordering::SeqCst)
    );
    call_from_later(kernel, &me, to, call)
}

/// Sends `call` from `me` (a route is registered there: use each address
/// once per kernel) and returns a handle to its reply.
pub fn call_from_later(
    kernel: &Kernel,
    me: &str,
    to: &str,
    call: Call,
) -> tokio::task::JoinHandle<h7_services_api::pb::common::Reply> {
    use h7_services_api::pb::common::Reply;

    let me: Address = me.parse().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let slot = Arc::new(Mutex::new(Some(tx)));
    let f: Handler = Arc::new(move |_, letter| {
        if letter.kind != Kind::Reply {
            return;
        }
        let Body::Wire(b) = &letter.payload else {
            return;
        };
        if let Ok(r) = Reply::decode(b.as_ref())
            && let Some(tx) = slot.lock().unwrap().take()
        {
            let _ = tx.send(r);
        }
    });
    kernel.register(AddrPattern::exact(&me), Arc::new(StandFactory(f)));
    let letter = Envelope::new(
        Kind::Call,
        me,
        to.parse().unwrap(),
        Body::wire(call.encode_to_vec()),
    );
    kernel.router().send(letter).unwrap();
    tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .expect("a reply")
            .expect("the client stayed")
    })
}

pub async fn call(kernel: &Kernel, to: &str, call: Call) -> h7_services_api::pb::common::Reply {
    call_later(kernel, to, call).await.unwrap()
}

pub async fn call_from(
    kernel: &Kernel,
    me: &str,
    to: &str,
    call: Call,
) -> h7_services_api::pb::common::Reply {
    call_from_later(kernel, me, to, call).await.unwrap()
}
