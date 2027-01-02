//! Plan 9's thread system: thread actors, tiers and the hot set, the
//! limits keeper and placement, started on the binary's one kernel.
//! The binary hands it the kernel, the store, the limits and the engines
//! (decision 7).
//!
//! The keeper also runs Plan 9's process pool (Decision 14, spec 7.3) and
//! reports the `[limits.rate]` buckets. The pool is off unless
//! `[limits] process_pool` is above 0 (0.5 started no CLI before a thread
//! needed it, and a pre-started CLI may run the user's start hooks). When
//! on, it pre-starts a CLI only for a backend and folder where a thread
//! made a fresh start, one per folder, at most `process_pool` in all, each
//! stopped after 10 idle minutes, and all of them when the server stops.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_backend_contract::Reach;
use h7_backend_runtime::McpServer;
use h7_backend_runtime::helper::{CliHelpers, Helpers, NoHelpers};
use h7_errors::{Coded, H7Error};
use h7_identity::{KeyKind, KeyStore, Keyring, TrustedIssuers};
use h7_kernel::notice::NoticeSink;
use h7_kernel::store::{ActorStore, BoxFuture};
use h7_kernel::{Address, Body, ChainHead, Kernel, Letter};
use h7_plugins_host::host::{HostError, PluginHost};
use h7_plugins_host::probation::{Answered, DryRun};
use h7_services_api::pb::approvals::Rule;
use h7_services_api::pb::catalog::FollowRouteRequest;
use h7_services_api::pb::plugins::RunHookReply;
use h7_services_api::rt::{HookInfo, ServiceError};
use h7_services_host::follow::Follower;
use h7_services_host::{ThreadEvents, service_address};
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::Replicator;
use h7_store::store::Store;
use h7_threads::actor::ThreadDeps;
use h7_threads::approval::gate::{ApprovalHooks, NoHooks};
use h7_threads::approval::kept::ApprovalsConfig;
use h7_threads::approval::narrow::{ApprovalRules, RulesSource};
use h7_threads::approval::plugins::{GateHooks, PluginHooks};
use h7_threads::approve::WardenTools;
use h7_threads::budgets::LogBudgets;
use h7_threads::grants::{NodeGrants, root_limits};
use h7_threads::hooks::HookChains;
use h7_threads::host::{BackendHost, CliFactory, EngineFactory, McpSessions, ProgramFor};
use h7_threads::keeper::{KeeperConfig, SysinfoProbe};
use h7_threads::limits::{HelperQueue, rate_gate};
use h7_threads::logins::Logins;
use h7_threads::msg::ThreadKind;
use h7_threads::pool::{PoolConfig, ProcessPool};
use h7_threads::route::{Route, RouteFollower};
use h7_threads::seed;
use h7_threads::session::{ToolCheck, ToolRefusal};
use h7_threads::signals::{AppendHook, NotifyingStore};
use h7_threads::system::{
    Caller, KeeperSlot, ReplicatorHook, SystemConfig, SystemGrant, ThreadSystem,
};
use h7_warden::{Action, Classify, Paths, Vault};

use super::services::{ServicesSystem, Shared};
use super::{System, SystemCtx, Tee, unknown};
use crate::backend_switch::Switches;
use crate::boot::Booted;
use crate::error::ServerError;
use crate::mcp::core_tools::{CoreTools, Installs, WithCore};
use crate::mcp::{Endpoint, McpError, NodeGate, NodeTools};
use crate::node::{Core, Parts, PartsCtx};

/// How long the system's own calls (creates, placement) wait for a reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// `<home>/secrets.toml`: the vault the CLI backends read their secrets from.
pub const SECRETS_FILE: &str = "secrets.toml";

/// How much longer than `[approvals]`'s prompt timeout the MCP endpoint
/// waits for the gate's decision on a call.
const MCP_GATE_SLACK: Duration = Duration::from_secs(30);

/// What the prompt desk's own grant holds (`h7_gateway::grants`).
const PROMPT_REPLY: &str = "prompt:reply";

/// Thread letters (`ThreadMsg`) and placement calls (`PlacementMsg`), read
/// from local bodies only, and the thread service's calls to a thread's
/// address, which need their schema tool (`thread:send`, ...). Anything
/// else falls through as [`unknown()`].
pub struct ThreadClassify;

impl Classify<Body> for ThreadClassify {
    fn action(&self, env: &Letter) -> Action {
        if let Some(a) = h7_threads::msg::action_of(&env.payload) {
            return a;
        }
        if env.payload.get::<h7_placement::PlacementMsg>().is_some() {
            return Action::Call;
        }
        let gate = env.payload.get::<h7_threads::msg::GateTool>().is_some();
        if gate || env.payload.get::<h7_threads::msg::TellThread>().is_some() {
            // Only this node's MCP endpoint asks a thread's gate about a
            // plugin tool call, or writes a core tool's notice: anyone else
            // could open cards or write notices in a thread.
            let mcp = crate::mcp::caller_address(&env.to.node_address());
            let ok = ThreadKind::of(&env.to).is_some() && mcp.as_ref() == Some(&env.from);
            return if ok { Action::Call } else { unknown() };
        }
        thread_call(env).unwrap_or_else(unknown)
    }
}

/// The tool a thread service call needs, when `env` is one: the schema's
/// `requires.tool` of the `thread` service (thread.toml), with no paths.
/// `reply` is the prompt desk's answer to one of the thread's asks (no
/// method of the `thread` service): only from this node's gateway.
/// `init` only from this node's threads service (`threads.create`), and
/// `spawn_agent` not at all (the thread does not serve it yet): both stay
/// [`unknown()`] otherwise, so the Warden refuses them.
fn thread_call(env: &Letter) -> Option<Action> {
    use h7_services_api::pb::common::{Call, call::Target};
    use prost::Message;

    ThreadKind::of(&env.to)?;
    let call = match env.payload.as_wire() {
        Some(bytes) => Call::decode(bytes.as_ref()).ok()?,
        None => env.payload.get::<Call>()?.clone(),
    };
    let Some(Target::Method(method)) = call.target else {
        return None;
    };
    if method == "reply" {
        // Another caller, an agent above all, must not answer an ask.
        let node = env.to.node_address();
        let desk = env.from.kind() == Some("gateway") && env.from.parent() == Some(node);
        return desk.then(|| Action::Tool {
            name: PROMPT_REPLY.to_owned(),
            paths: Paths::None,
            web: false,
        });
    }
    let info = h7_services_api::registry::method("thread", &method)?;
    if info.requires.spawns {
        return None;
    }
    if method == "init" {
        let threads = service_address(&env.to.node_address(), "threads").ok()?;
        if env.from != threads {
            return None;
        }
    }
    Some(Action::Tool {
        name: info.requires.tool.to_owned(),
        paths: Paths::None,
        web: false,
    })
}

/// One engine per CLI backend this build ships. The only place outside
/// `backends/` that names an agent (spec 15, I4; decision 19). Builds the
/// factories only: no CLI starts until a thread needs one. With a `home`,
/// each start runs the program its `config.toml` names for the backend
/// ([`crate::programs`]), read again at each start.
pub fn engines(
    vault: Arc<Vault>,
    home: Option<&Path>,
) -> Result<Vec<Arc<dyn EngineFactory>>, ServerError> {
    let mut claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let mut codex = h7_backend_codex::CodexBackend::new()
        .map_err(|e| ServerError::start("the codex backend", e))?;
    let mut acp =
        h7_backend_acp::AcpBackend::new().map_err(|e| ServerError::start("the acp backend", e))?;
    // 0.5's built-in ACP agents, under the same ids.
    let mut gemini = h7_backend_acp::AcpBackend::gemini()
        .map_err(|e| ServerError::start("the gemini backend", e))?;
    let mut opencode = h7_backend_acp::AcpBackend::opencode()
        .map_err(|e| ServerError::start("the opencode backend", e))?;
    // What installed plugins add (plugin API v3 V2.8): model lists, whose
    // windows size a moved thread's seed, and the presets the person
    // agreed to run. Read once, at start.
    let offered = home
        .map(h7_plugins_host::backends::offered)
        .unwrap_or_default();
    // Every backend takes its lists, as the catalog lists them.
    with_models(
        &offered,
        &mut claude,
        h7_backend_claude::ClaudeBackend::add_models,
    );
    with_models(
        &offered,
        &mut codex,
        h7_backend_codex::CodexBackend::add_models,
    );
    for backend in [&mut acp, &mut gemini, &mut opencode] {
        with_models(&offered, backend, h7_backend_acp::AcpBackend::add_models);
    }
    let program_for: Option<ProgramFor> = home.map(|home| {
        let home = home.to_path_buf();
        Arc::new(move |id: &str| crate::programs::program_for(&home, id)) as ProgramFor
    });
    let factory = |backend: Arc<dyn h7_backend_runtime::CliBackend>| {
        let f = CliFactory::new(backend, vault.clone());
        let f = match &program_for {
            Some(p) => f.with_program_for(p.clone()),
            None => f,
        };
        Arc::new(f) as Arc<dyn EngineFactory>
    };
    let mut built = vec![
        factory(Arc::new(claude)),
        factory(Arc::new(codex)),
        factory(Arc::new(acp)),
        factory(Arc::new(gemini)),
        factory(Arc::new(opencode)),
    ];
    let ids: Vec<String> = (built.iter())
        .map(|f| f.manifest().backend.id.clone())
        .collect();
    let taken: Vec<&str> = ids.iter().map(String::as_str).collect();
    for (plugin, preset) in offered.presets_without(&taken) {
        match h7_backend_acp::AcpBackend::from_preset(preset.manifest.clone()) {
            Ok(mut backend) => {
                with_models(
                    &offered,
                    &mut backend,
                    h7_backend_acp::AcpBackend::add_models,
                );
                built.push(factory(Arc::new(backend)));
            }
            Err(e) => tracing::warn!(
                plugin = %plugin,
                backend = %preset.id(),
                error = %e,
                "a plugin's preset is not valid; it is left out"
            ),
        }
    }
    Ok(built)
}

/// The way a backend takes a model list (each backend's `add_models`).
type AddModels<B> = fn(
    &mut B,
    &h7_backend_contract::ModelList,
) -> Result<Vec<String>, h7_backend_contract::ManifestError>;

/// Adds the model lists plugins ship for `backend` to it, with `add`.
fn with_models<B: h7_backend_contract::Backend>(
    offered: &h7_plugins_host::backends::Offered,
    backend: &mut B,
    add: AddModels<B>,
) {
    let id = backend.id().to_owned();
    for (plugin, list) in offered.lists_for(&id) {
        if let Err(e) = add(backend, list) {
            h7_plugins_host::backends::not_added(plugin, &id, &e);
        }
    }
}

/// The process pool `[limits] process_pool` asks for: `None` when it is 0
/// (the default), else Plan 9's pool holding at most that many processes.
pub fn pool_config(limits: &h7_config::Limits) -> Option<PoolConfig> {
    let max_total = usize::try_from(limits.process_pool).unwrap_or(usize::MAX);
    (max_total > 0).then(|| PoolConfig {
        max_total,
        ..PoolConfig::default()
    })
}

/// The replicator and Plan 7's followers learn of every append, and
/// `svc/threads`'s subscribers of every thread entry (its `appended` event).
struct Hooks {
    replicator: ReplicatorHook,
    followers: Vec<Arc<Follower>>,
    events: Option<ThreadEvents>,
}

impl AppendHook for Hooks {
    fn appended(&self, thread: &Address) {
        self.replicator.appended(thread);
        for f in &self.followers {
            f.appended(thread);
        }
    }

    fn wants_entry(&self, log: &Address) -> bool {
        self.events.as_ref().is_some_and(|e| e.wants(log))
    }

    fn entry(&self, thread: &Address, from: ChainHead, at: ChainHead, kind: &str) {
        if let Some(events) = &self.events {
            events.appended(thread, from, at.seq, kind);
        }
    }
}

/// The helper CLIs a thread's overflow summary may come from (routes
/// spec 8.3), run in the H7 home with the vault's secrets: Claude Code's.
/// Codex gets one with Plugin API v3 V5.6; ACP agents have none.
pub fn summary_helpers(vault: Arc<Vault>, home: &Path) -> Result<Arc<dyn Helpers>, ServerError> {
    let claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let helpers = CliHelpers::new(vault, home.to_path_buf(), SUMMARY_HELPER_TIMEOUT)
        .with("claude", Arc::new(claude));
    Ok(Arc::new(helpers))
}

/// How long one helper call of an overflow summary may run.
pub const SUMMARY_HELPER_TIMEOUT: Duration = Duration::from_secs(180);

/// `<home>/secrets.toml` when it exists, else an empty vault.
pub fn vault(home: &Path) -> Result<Vault, ServerError> {
    let path = home.join(SECRETS_FILE);
    if !path.exists() {
        return Ok(Vault::new());
    }
    Vault::load(&path).map_err(|e| ServerError::start("secrets.toml", e))
}

/// A coded error keeps its own code and next step.
fn coded(e: impl Coded) -> ServerError {
    ServerError::Coded(H7Error::from(e))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The grants the threads mint and check: the node key, and every node
/// key in the keyring as a trusted issuer (as the Warden's own).
fn node_grants(core: &Core) -> Result<NodeGrants, ServerError> {
    // A second copy of the node key (`Keypair` is not `Clone`); `Core::open` made it.
    let key = KeyStore::open(&core.home)
        .load_or_create(KeyKind::Node, &core.name.node)
        .map_err(coded)?;
    let ring = Keyring::open(&core.home).map_err(coded)?;
    let mut issuers = TrustedIssuers::new();
    for known in ring.of_kind(KeyKind::Node) {
        issuers.trust(known.key);
    }
    Ok(NodeGrants::new(key, issuers))
}

/// Tells the catalog which route a thread runs or waits for
/// (`catalog.follow_route`, routes spec 6.5), and the windows its turns
/// ran with. The thread does not wait: `catalog.select` holds the
/// catalog's write lock while it waits for the thread, so the writes run
/// on their own task. One task takes them in the order they were sent, so
/// a newer route never loses to an older one.
/// It reads the catalog for a seed's limits on the thread's own task:
/// those reads take no lock.
struct CatalogFollower {
    tx: tokio::sync::mpsc::UnboundedSender<Followed>,
    services: Weak<ServicesSystem>,
}

/// What a thread told the catalog.
enum Followed {
    Route(FollowRouteRequest),
    /// A turn on `route` ran with a window of `window` tokens.
    Window {
        route: Route,
        window: u64,
    },
    /// `child` was forked from `thread`.
    Forked {
        thread: String,
        child: String,
    },
}

impl CatalogFollower {
    /// Starts the task that writes for every thread. It ends with the
    /// last thread that holds the follower.
    fn start(services: Weak<ServicesSystem>) -> CatalogFollower {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Followed>();
        let reads = services.clone();
        tokio::spawn(async move {
            while let Some(followed) = rx.recv().await {
                let Some(catalog) = services.upgrade().and_then(|s| s.catalog()) else {
                    continue;
                };
                match followed {
                    Followed::Route(req) => {
                        if let Err(e) = catalog.follow(req).await {
                            tracing::warn!(code = %e.code, "the catalog did not follow a thread's route: {}", e.message);
                        }
                    }
                    Followed::Window { route, window } => {
                        let done = catalog
                            .window_reported(&route.backend, route.model.as_deref(), window)
                            .await;
                        if let Err(e) = done {
                            tracing::warn!(code = %e.code, "the catalog did not take a model's window: {}", e.message);
                        }
                    }
                    Followed::Forked { thread, child } => {
                        if let Err(e) = catalog.forked(&child, &thread).await {
                            tracing::warn!(code = %e.code, "a fork did not take its thread's settings: {}", e.message);
                        }
                    }
                }
            }
        });
        CatalogFollower {
            tx,
            services: reads,
        }
    }
}

impl RouteFollower for CatalogFollower {
    fn follow(
        &self,
        thread: &Address,
        route: &Route,
        mode: Option<String>,
        effort: Option<String>,
    ) {
        let req = FollowRouteRequest {
            thread: thread.to_string(),
            route: Some(route.to_pb()),
            mode,
            effort,
        };
        // Closed only when the server stops.
        let _ = self.tx.send(Followed::Route(req));
    }

    fn window(&self, _: &Address, route: &Route, window: u64) {
        let _ = self.tx.send(Followed::Window {
            route: route.clone(),
            window,
        });
    }

    fn forked(&self, thread: &Address, child: &Address) {
        let _ = self.tx.send(Followed::Forked {
            thread: thread.to_string(),
            child: child.to_string(),
        });
    }

    fn catalog(&self) -> BoxFuture<'_, seed::Catalog> {
        Box::pin(async move {
            let Some(catalog) = self.services.upgrade().and_then(|s| s.catalog()) else {
                return seed::Catalog::default();
            };
            let providers = match catalog.providers().await {
                Ok(providers) => providers,
                Err(e) => {
                    tracing::warn!(code = %e.code, "a seed goes without the catalog's windows: {}", e.message);
                    Vec::new()
                }
            };
            seed::Catalog {
                providers,
                fill: catalog.seed_fill().await.ok(),
            }
        })
    }
}

pub struct ThreadsSystem {
    limits: h7_config::Limits,
    isolation: h7_config::Isolation,
    budgets: Arc<LogBudgets>,
    /// The node's helper queue (the `backends` service runs helper calls
    /// through it); the keeper reports who waits.
    helpers: Arc<HelperQueue>,
    slot: Arc<KeeperSlot>,
    services: Option<Arc<ServicesSystem>>,
    system: Mutex<Option<ThreadSystem>>,
    /// The process pool, once `start` made it; `stop` stops what it holds.
    pool: Mutex<Option<Arc<ProcessPool>>>,
    /// `Booted::engines`: backends in place of the build's (tests).
    engines: Option<Vec<Arc<dyn EngineFactory>>>,
    /// The plugin host, once the plugins system started it: the gate runs
    /// plugins' `tool.check` through it, and threads `turn.on_stop`.
    chains: Arc<PluginChains>,
    /// `[hooks] max_continues`.
    max_continues: u32,
    /// The MCP endpoint that serves the threads' plugin tools (plugin
    /// API v3 14.1), once `start` made it. The backend host opens a
    /// session on it for each backend session.
    mcp: Arc<McpSlot>,
}

impl ThreadsSystem {
    /// Reads `[limits]`, `[isolation]` and `[hooks]`; opens nothing.
    /// `shared` holds the budgets and helper queue the services use too.
    pub fn new(
        booted: &Booted,
        services: Option<Arc<ServicesSystem>>,
        shared: Shared,
    ) -> ThreadsSystem {
        ThreadsSystem {
            limits: booted.config.limits().clone(),
            isolation: *booted.config.isolation(),
            budgets: shared.budgets,
            helpers: shared.helpers,
            slot: KeeperSlot::new(),
            services,
            system: Mutex::new(None),
            pool: Mutex::new(None),
            engines: booted.engines.clone(),
            chains: Arc::default(),
            max_continues: booted.config.hooks().max_continues,
            mcp: Arc::default(),
        }
    }

    /// Runs hook chains through `chains`, which the plugins system fills
    /// when its host starts.
    pub fn with_chains(mut self, chains: Arc<PluginChains>) -> ThreadsSystem {
        self.chains = chains;
        self
    }

    fn system(&self) -> std::sync::MutexGuard<'_, Option<ThreadSystem>> {
        self.system.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The MCP endpoint, once started: the backend host opens a session
    /// on it for each backend session.
    pub fn mcp(&self) -> Option<Arc<Endpoint>> {
        self.mcp.get()
    }
}

/// The MCP endpoint as the backend host sees it: empty until `start` made
/// it and after `stop`, when a start gets no plugin tools.
#[derive(Default)]
pub struct McpSlot(Mutex<Option<Arc<Endpoint>>>);

impl McpSlot {
    /// The endpoint, when one is running.
    pub fn get(&self) -> Option<Arc<Endpoint>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Puts `endpoint` in the slot; the one it held before.
    pub fn set(&self, endpoint: Option<Arc<Endpoint>>) -> Option<Arc<Endpoint>> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *held, endpoint)
    }
}

impl McpSessions for McpSlot {
    fn open(&self, thread: &Address, reach: Reach) -> Option<McpServer> {
        match self.get()?.open(thread, reach) {
            Ok(session) => Some(McpServer {
                url: session.url,
                token: session.token,
            }),
            Err(e) => {
                tracing::warn!(
                    code = %e.code(),
                    thread = %thread,
                    "no MCP session for the agent, so it gets no plugin tools: {e}"
                );
                None
            }
        }
    }

    fn close(&self, token: &str) {
        if let Some(endpoint) = self.get() {
            endpoint.close(token);
        }
    }
}

/// The MCP endpoint, calling `svc/tools` and the threads' gates from
/// `system/mcp` with a grant of `tools:read` and `tools:invoke`, and
/// serving H7's core tools for `core.home`. `wait` bounds a gate's
/// decision.
async fn start_mcp(
    core: &Core,
    kernel: &Kernel,
    wait: Duration,
    chains: Arc<PluginChains>,
) -> Result<Endpoint, McpError> {
    let me = crate::mcp::caller_address(&core.node).ok_or(McpError::NoAddress)?;
    let at = service_address(&core.node, "tools").map_err(|_| McpError::NoAddress)?;
    let grant = super::services::service_grant(core, &["tools:read", "tools:invoke"])?;
    let owner = me.to_string();
    let caller = Arc::new(Caller::register(kernel, me));
    let node_tools = Arc::new(NodeTools {
        caller: caller.clone(),
        at,
        grant: grant.clone(),
    });
    // H7's agent tools, served beside the plugin tools (plugin API v3 17.5).
    let installs = Arc::new(ServerInstalls {
        chains,
        caller: caller.clone(),
        grant: grant.clone(),
    });
    let tools = Arc::new(WithCore {
        core: CoreTools::new(&core.home, owner).with_installs(installs),
        inner: node_tools,
    });
    let gate = Arc::new(NodeGate {
        caller,
        grant,
        wait,
    });
    Endpoint::start(tools, gate).await
}

impl System for ThreadsSystem {
    fn name(&self) -> &'static str {
        "threads"
    }

    /// Budgets that survive a restart (Plan 9 decision 6): the Warden and
    /// the thread actors share one `LogBudgets`.
    fn parts(&self, _at: &PartsCtx<'_>, parts: &mut Parts) -> Result<(), ServerError> {
        parts.budgets = self.budgets.clone();
        Ok(())
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        Some(Arc::new(ThreadClassify))
    }

    fn derivers(&self, d: &mut Derivers) {
        for deriver in h7_threads::derive::derivers(Arc::new(h7_threads::facts::SchemaFacts)) {
            d.add(deriver);
        }
    }

    /// Every `parts` runs before any `wrap_store` (decision 8), so the
    /// services' followers exist here.
    fn wrap_store(
        &self,
        core: &Core,
        store: Arc<dyn ActorStore>,
        replicator: &Replicator,
    ) -> Arc<dyn ActorStore> {
        let followers = self
            .services
            .as_ref()
            .map(|s| s.followers())
            .unwrap_or_default();
        let events = self.services.as_ref().and_then(|s| {
            ThreadEvents::new(&core.node, &s.subs())
                .inspect_err(|e| tracing::warn!(error = %e, "no threads.appended events"))
                .ok()
        });
        let hooks = Hooks {
            replicator: ReplicatorHook(replicator.clone()),
            followers,
            events,
        };
        Arc::new(NotifyingStore::new(store, Arc::new(hooks)))
    }

    /// The keeper's slot goes into the chain before the kernel starts;
    /// `start_on` fills it.
    fn wrap_notices(&self, _core: &Core, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        Arc::new(Tee(self.slot.clone(), next))
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let core = ctx.core;
            let grants = Arc::new(node_grants(core)?);
            let mut host = BackendHost::new(
                ctx.store.clone(),
                Arc::new(h7_backend_services::SchemaCodec::new()),
            );
            let logins = Logins::open(&core.home, std::env::vars_os());
            logins.watch();
            host = host.with_logins(logins);
            // Only the backends `config.toml` turns on (Claude Code always).
            let switches = Switches::read(&core.home);
            // A summary the outgoing session cannot write comes from its
            // helper CLI (routes spec 8.3). Fake engines run no real CLI.
            let (built, helper_clis) = match &self.engines {
                Some(fakes) => (fakes.clone(), Arc::new(NoHelpers) as Arc<dyn Helpers>),
                None => {
                    let secrets = Arc::new(vault(&core.home)?);
                    let clis = summary_helpers(secrets.clone(), &core.home)?;
                    (engines(secrets, Some(&core.home))?, clis)
                }
            };
            for engine in built {
                let id = engine.manifest().backend.id.clone();
                if switches.enabled(&id) {
                    host = host.with_backend(engine);
                } else {
                    // A start on it says how to turn it on (as in 0.5).
                    let why = Switches::off_reason(&id);
                    host = host.with_off_backend(id, why);
                }
            }
            // After every backend: the pool's starter holds those added so far.
            let pool = pool_config(&self.limits)
                .map(|cfg| Arc::new(ProcessPool::new(cfg, host.prestarter())));
            if let Some(pool) = &pool {
                host = host.with_pool(pool.clone());
            }
            host = host.with_mcp(self.mcp.clone());
            let rate = Arc::new(rate_gate(self.limits.rate()).map_err(coded)?);
            let backends = host.backends();
            let helpers = self.helpers.clone();
            let deps = ThreadDeps::new(
                core.store.clone(),
                &core.home,
                grants.clone(),
                Arc::new(host),
            )
            .with_facts(Arc::new(h7_threads::facts::SchemaFacts))
            .with_budgets(self.budgets.clone())
            .with_helpers(helper_clis)
            .with_isolation(self.isolation)
            .with_tools(Arc::new(AgentEdits {
                inner: WardenTools::new(core.warden.clone()),
                chains: self.chains.clone(),
            }))
            .with_shield(super::logins::shield(&core.home));
            let deps = match &self.services {
                Some(s) => deps.with_follower(Arc::new(CatalogFollower::start(Arc::downgrade(s)))),
                None => deps,
            };
            // The session file trial (routes spec 7.8): only with
            // `claude_session_file = true`, and never over fake engines.
            let deps = if self.engines.is_none() && crate::session_files::enabled(&core.home) {
                tracing::info!("the Claude session file trial is on");
                deps.with_session_files(Arc::new(crate::session_files::ClaudeFiles))
            } else {
                deps
            };
            // G8: the gate applies the approvals service's deny and ask
            // rules with the accepted team pack rules of the thread's repo
            // (plugin API v3 17.7), then plugins' `tool.check` (8.6).
            let rules: Arc<dyn ApprovalHooks> = match service_address(&core.node, "approvals") {
                Ok(log) => Arc::new(ApprovalRules::new(Arc::new(ServiceRules {
                    store: core.store.clone(),
                    log,
                    home: core.home.clone(),
                }))),
                Err(e) => {
                    tracing::warn!(error = %e, "the gate reads no approvals rules");
                    Arc::new(NoHooks)
                }
            };
            let plugins = Arc::new(PluginHooks::new(self.chains.clone()));
            let deps = deps
                .with_hooks(Arc::new(GateHooks::new(rules, plugins)))
                .with_chains(self.chains.clone())
                .with_max_continues(self.max_continues);
            // The system's own grant (creates, keeper letters, placement
            // calls): a root grant for `system/threads`, renewed before it
            // expires.
            let wide =
                root_limits(&core.name.owner, None, &self.isolation, now_secs()).map_err(coded)?;
            let grant = SystemGrant::new(grants, &core.node, wide).map_err(coded)?;
            let approvals = ApprovalsConfig::load(&core.home).map_err(coded)?;
            let gate_wait = approvals.prompt_timeout + MCP_GATE_SLACK;
            let cfg = SystemConfig {
                home: core.node.clone(),
                limits: self.limits.clone(),
                keeper: KeeperConfig::from_limits(&self.limits),
                grant: Arc::new(grant),
                call_timeout: CALL_TIMEOUT,
                approvals,
            };
            let system = ThreadSystem::start_on(
                ctx.kernel.clone(),
                self.slot.clone(),
                cfg,
                ctx.store.clone(),
                deps,
                Box::new(SysinfoProbe::new()),
                ctx.replicator.notices(),
                |k| {
                    let k = k
                        .with_backends(backends)
                        .with_helpers(helpers)
                        .with_rate(rate);
                    match pool.clone() {
                        Some(pool) => k.with_pool(pool),
                        None => k,
                    }
                },
            )
            .map_err(coded)?;
            *self.system() = Some(system);
            *self.pool.lock().unwrap_or_else(PoisonError::into_inner) = pool;
            // Without it agent CLIs get no plugin tools; the rest runs.
            let mcp = match start_mcp(core, ctx.kernel, gate_wait, self.chains.clone()).await {
                Ok(mcp) => Some(Arc::new(mcp)),
                Err(e) => {
                    tracing::warn!(
                        code = %e.code(),
                        "the MCP endpoint did not start, so agents get no plugin tools: {e}"
                    );
                    None
                }
            };
            self.mcp.set(mcp);
            Ok(())
        })
    }

    /// Stops the keeper and waits for it, then the pool's pre-started
    /// CLIs, then drops the system's `Arc<Kernel>` before the binary drops
    /// its own (decision 8's reverse order).
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            // No more tool calls come in while the threads stop.
            drop(self.mcp.set(None));
            let system = self.system().take();
            if let Some(system) = system {
                system.shutdown().await;
            }
            let pool = self
                .pool
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(pool) = pool {
                pool.shutdown().await;
            }
        })
    }
}

/// The plugin host as the thread actors see it (plugin API v3 8.3). The
/// plugins system starts after the threads system: it fills this when its
/// host starts and empties it when the host stops or fails to start.
/// [`PluginChains::starting`] makes one that waits for the host, so no
/// guard is missed while the server starts (8.1); the default has no host.
pub struct PluginChains(tokio::sync::watch::Sender<Chains>);

/// Where the plugin host is.
#[derive(Clone)]
enum Chains {
    /// Not started yet: whether a plugin holds a point is not known.
    Starting,
    Running(PluginHost),
    /// Stopped, failed to start, or there is none.
    Off,
}

impl Default for PluginChains {
    fn default() -> PluginChains {
        PluginChains(tokio::sync::watch::Sender::new(Chains::Off))
    }
}

impl PluginChains {
    /// Chains whose host has not started yet.
    pub fn starting() -> PluginChains {
        PluginChains(tokio::sync::watch::Sender::new(Chains::Starting))
    }

    pub fn set(&self, host: Option<PluginHost>) {
        self.0
            .send_replace(host.map_or(Chains::Off, Chains::Running));
    }

    pub(crate) fn host(&self) -> Option<PluginHost> {
        match &*self.0.borrow() {
            Chains::Running(host) => Some(host.clone()),
            _ => None,
        }
    }
}

impl HookChains for PluginChains {
    fn held(&self, point: &str) -> usize {
        self.host().map_or(0, |h| h.hooks().held(point))
    }

    fn fail(&self, point: &str) -> Option<String> {
        self.host().and_then(|h| h.hooks().fail(point))
    }

    fn starting(&self) -> bool {
        matches!(*self.0.borrow(), Chains::Starting)
    }

    fn started(&self) -> BoxFuture<'static, ()> {
        let mut rx = self.0.subscribe();
        Box::pin(async move {
            // The sender lives as long as the chains; a closed channel
            // means nobody will start the host.
            let _ = rx.wait_for(|c| !matches!(c, Chains::Starting)).await;
        })
    }

    fn run(
        &self,
        point: &'static HookInfo,
        input: Vec<u8>,
        deadline: Duration,
    ) -> BoxFuture<'static, Result<RunHookReply, ServiceError>> {
        let host = self.host();
        Box::pin(async move {
            match host {
                Some(host) => host.run_hook(point.name, input, deadline).await,
                None => Err(ServiceError::new(
                    h7_errors::codes::UNAVAILABLE.as_str(),
                    "the plugin host is not running",
                    "check server.log for why the plugins did not start",
                )),
            }
        })
    }
}

/// The Warden's check of each agent tool call. Before the backend decides
/// on a call, and again when the thread sees the call, the plugin host is
/// told what it may change: an agent-written plugin it may edit waits for
/// a new install request (plugin API v3 17.5). A call nobody asks about
/// is still seen as a tool call, on every backend.
struct AgentEdits {
    inner: WardenTools,
    chains: Arc<PluginChains>,
}

impl ToolCheck for AgentEdits {
    fn check_tool(
        &self,
        thread: &Address,
        grant: Option<&h7_threads::grants::IssuedGrant>,
        tool: &str,
        input: &serde_json::Value,
        now_ms: u64,
    ) -> Result<(), ToolRefusal> {
        self.inner.check_tool(thread, grant, tool, input, now_ms)
    }

    fn will_run(&self, _thread: &Address, tool: &str, input: &serde_json::Value) {
        if let Some(host) = self.chains.host() {
            host.agent_wrote(tool, input);
        }
    }
}

/// `h7.plugin_request_install` through the running plugin host, and its
/// notice through the thread, from `system/mcp`.
struct ServerInstalls {
    chains: Arc<PluginChains>,
    caller: Arc<Caller>,
    grant: h7_kernel::Grant,
}

impl Installs for ServerInstalls {
    fn kept(&self, name: &str) -> bool {
        self.chains.host().is_some_and(|h| h.agent_kept(name))
    }

    fn request<'a>(
        &'a self,
        name: &'a str,
        dry: Option<DryRun>,
    ) -> BoxFuture<'a, Option<Result<Answered, HostError>>> {
        Box::pin(async move {
            let host = self.chains.host()?;
            Some(host.request_install(name, dry).await)
        })
    }

    fn tell<'a>(&'a self, thread: &'a Address, text: String) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let body = Body::local(h7_threads::msg::TellThread { text });
            let wait = Duration::from_secs(30);
            if let Err(e) = self
                .caller
                .call(thread, body, self.grant.clone(), wait)
                .await
            {
                tracing::warn!(thread = %thread, error = %e, "an install's notice was not written");
            }
        })
    }
}

/// The approvals service's rules, read from its log for the gate (G8),
/// and the team pack rules the person accepted for the folder's repo
/// (plugin API v3 17.7): deny and ask only, tried with the others.
struct ServiceRules {
    store: Arc<Store>,
    log: Address,
    home: PathBuf,
}

impl RulesSource for ServiceRules {
    fn rules_for(&self, folder: &Path) -> BoxFuture<'static, Option<Vec<Rule>>> {
        let (store, log, folder) = (self.store.clone(), self.log.clone(), folder.to_path_buf());
        let home = self.home.clone();
        Box::pin(async move {
            let mut rules = h7_svc_approvals::rules_in(&store, &log, &folder)
                .await
                .inspect_err(|e| {
                    tracing::warn!(code = %e.code, "the approvals rules could not be read: asking")
                })
                .ok()?;
            // Rules that could not be read ask, as the service's do.
            let pack = tokio::task::spawn_blocking(move || {
                h7_plugins_host::packs::rules_for(&home, &folder)
            })
            .await
            .ok()?;
            rules.extend(pack);
            Some(rules)
        })
    }
}
