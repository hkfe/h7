//! `h7-server serve`: wires every part in order and serves until Ctrl-C.
//!
//! Start order (decision 8): node core (store and lock first), state tree,
//! classifier chain and wrappers, one kernel, gateway, the `client/**` route,
//! systems, and the wire listeners last. Stop runs in reverse, and a failed
//! start runs the same stop, so it leaves no task, listener or lock behind.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use h7_gateway::GatewayConfig;
use h7_gateway::admit::LiveAdmission;
use h7_gateway::gateway::{Gateway, GatewayDeps};
use h7_gateway::grants::{ClientGrants, client_limits, gateway_limits};
use h7_gateway::kinds::{TreeKinds, node_types};
use h7_gateway::remotes::RemoteServices;
use h7_identity::Tools;
use h7_kernel::notice::{NoticeSink, TracingNotices};
use h7_kernel::store::ActorStore;
use h7_kernel::{AddrPattern, Address, Kernel};
use h7_statetree::checkpoint::{Checkpointer, open, spawn_checkpointer};
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_store::store::Store;
use h7_svc_catalog::Catalog;
use h7_threads::host::EngineFactory;
use h7_threads::logins::Logins;
use h7_wire::transport::pipe::PipeTransport;
use h7_wire::{AdmitFn, NodeConfig, Peer, PeerKind, WireNode};
use tokio::task::JoinHandle;

use crate::boot::{Booted, boot, resolve_home};
use crate::clients::{ClientForward, RouterLink, ToClients, ToGateway, system_clock};
use crate::error::ServerError;
use crate::import05;
use crate::node::Core;
use crate::stop::StopSwitch;
use crate::systems::debug::DebugHub;
use crate::systems::{self, ChainClassify, System, SystemCtx};

pub mod ws;

/// The loopback WebSocket port a default `serve` listens on.
pub const WS_PORT: u16 = 7457;
const CHECKPOINT_EVERY: Duration = Duration::from_secs(30);
/// How long `serve` lets the reply to a `stop` call go out before it
/// closes the links.
const STOP_REPLY_GRACE: Duration = Duration::from_millis(200);

/// The pipe endpoint (named so it never meets a 0.5 server's) and loopback WebSocket.
///
/// On Windows the pipe name is `h7-06-` plus 12 hex of blake3 of the
/// lowercased home path, so clients must compute it from the same home
/// path the server was given (`--home` or `H7_HOME`, as written).
pub fn default_endpoints(home: &Path) -> Vec<String> {
    let pipe = if cfg!(windows) {
        let hash = blake3::hash(home.to_string_lossy().to_lowercase().as_bytes());
        format!("pipe:h7-06-{}", &hash.to_hex()[..12])
    } else {
        format!("pipe:{}", home.join("run").join("h7.sock").display())
    };
    vec![pipe, format!("ws:127.0.0.1:{WS_PORT}")]
}

/// What the kernel is built from and hands the systems.
struct Spine {
    kernel: Arc<Kernel>,
    replicator: Replicator,
    replicator_task: JoinHandle<()>,
    checkpointer: Checkpointer,
    notices: Arc<dyn NoticeSink>,
    store: Arc<dyn ActorStore>,
}

/// The state tree, the classifier chain, the wrappers and the one kernel.
async fn spine(
    core: &Core,
    systems: &[Arc<dyn System>],
    mailbox: usize,
) -> Result<Spine, ServerError> {
    // The state tree first: a system's store wrapper feeds it from every append.
    let mut derivers = Derivers::new();
    derivers.add(Arc::new(TreeKinds));
    for s in systems {
        s.derivers(&mut derivers);
    }
    let types = node_types().map_err(|e| ServerError::start("the state tree", e))?;
    let (replicator, restored) = open(
        &*core.store,
        types,
        derivers,
        Arc::new(core.store.logs().clone()),
        ReplicatorConfig::default(),
    )
    .map_err(|e| ServerError::start("the state tree", e))?;
    if let Some(why) = &restored.started_empty {
        tracing::info!(why = %why, "the state tree starts empty and catches up from the logs");
    }
    let replicator_task = replicator.spawn();
    let checkpointer = spawn_checkpointer(core.store.clone(), replicator.clone(), CHECKPOINT_EVERY);

    // The kernel: the Warden as its gate, the systems' classifiers (asked
    // once the core is open), then the notice and store wrappers.
    let classify = ChainClassify::new(systems.iter().filter_map(|s| s.classify(core)).collect());
    let mut notices: Arc<dyn NoticeSink> = Arc::new(TracingNotices);
    for s in systems {
        notices = s.wrap_notices(core, notices);
    }
    let mut cfg = core.kernel_config(Arc::new(classify), notices.clone(), mailbox);
    for s in systems {
        cfg.store = s.wrap_store(core, cfg.store, &replicator);
    }
    let store = cfg.store.clone();
    let kernel = match Kernel::start(cfg) {
        Ok(k) => Arc::new(k),
        Err(e) => {
            // The pump and the checkpointer hold the logs: end both, so the
            // store can close and its lock is freed.
            if let Err(c) = checkpointer.shutdown().await {
                tracing::warn!("the last checkpoint failed: {c}");
            }
            replicator_task.abort();
            let _ = replicator_task.await;
            return Err(ServerError::start("the kernel", e));
        }
    };
    Ok(Spine {
        kernel,
        replicator,
        replicator_task,
        checkpointer,
        notices,
        store,
    })
}

/// Runs the 0.5 import of every backup no run has finished (spec 13),
/// logging each run's result; the caller raises their notices once the
/// notice sinks run. A failure is in a report, never an error: the server
/// starts with what was imported.
async fn import_pending(core: &Core, booted: &Booted) -> Vec<import05::Report> {
    let now = import05::now_ms();
    let limits = match h7_threads::grants::root_limits(
        &core.name.owner,
        None,
        booted.config.isolation(),
        now / 1000,
    ) {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(
                code = import05::codes::PARTIAL,
                "the 0.5 import did not run: {e}"
            );
            return Vec::new();
        }
    };
    let claude = import05::claude_dir();
    let target = import05::Target {
        home: &core.home,
        store: &core.store,
        node: &core.node,
        limits: &limits,
        claude_dir: claude.as_deref(),
        now_ms: now,
    };
    let reports = match import05::run_pending(&target).await {
        Ok(r) => r,
        Err(e) => {
            let report = import05::Report {
                failed: vec![import05::Failed {
                    item: "the home folder's 0.5 backups".into(),
                    code: import05::codes::PARTIAL.into(),
                    why: e.to_string(),
                }],
                ..import05::Report::default()
            };
            vec![report]
        }
    };
    for r in &reports {
        let n = r.notice(&core.node);
        if r.failed.is_empty() {
            tracing::info!(code = n.code, "{}", n.detail);
        } else {
            tracing::warn!(code = n.code, "{}", n.detail);
        }
    }
    reports
}

/// A running server. [`Server::stop`] ends it and frees the home.
pub struct Server {
    pub node: Address,
    /// The endpoints it listens on, as bound (the real port for port 0).
    pub endpoints: Vec<String>,
    kernel: Arc<Kernel>,
    wire: Option<WireNode>,
    gateway: Option<Gateway>,
    clients: Option<(Arc<ToClients>, Arc<ToGateway>)>,
    clients_pattern: Option<AddrPattern>,
    systems: Vec<Arc<dyn System>>,
    /// How many systems' `start` returned Ok (only those are stopped).
    started: usize,
    checkpointer: Checkpointer,
    replicator_task: JoinHandle<()>,
    desk_task: Option<JoinHandle<()>>,
    store: Arc<Store>,
    /// The catalog service, for [`Server::offer_providers`].
    catalog: Option<Arc<Catalog>>,
    /// `home`: where the provider probes run.
    home: PathBuf,
    /// The provider probes still running; aborted by `stop`.
    probes: Vec<JoinHandle<()>>,
    /// `h7 debug`'s tap: the wire tells it what each client link does.
    debug: Arc<DebugHub>,
    /// Flipped by the commands service's `stop` call.
    stop_switch: StopSwitch,
}

impl Server {
    /// Starts everything in order. On a failure it stops what it started
    /// before it returns the error, so the home's lock is free again.
    pub async fn start(booted: Booted, listen: Vec<String>) -> Result<Server, ServerError> {
        Server::start_with(booted, listen, false).await
    }

    /// [`Server::start`]; `public` lets a `ws:` endpoint bind a
    /// non-loopback address (`serve --public`).
    pub async fn start_with(
        booted: Booted,
        listen: Vec<String>,
        public: bool,
    ) -> Result<Server, ServerError> {
        let (systems, services, debug) = systems::with_services(&booted);
        let stop_switch = booted.stop.clone();
        // The store and its lock first; systems' parts see the open store (decision 8).
        let core = Core::open(&booted, |at, parts| {
            systems.iter().try_for_each(|s| s.parts(at, parts))
        })?;
        let mailbox = usize::try_from(booted.config.limits().mailbox).unwrap_or(usize::MAX);
        // The 0.5 import writes its logs before the state tree and the
        // kernel open, so both fold them like any other log.
        let imported = import_pending(&core, &booted).await;
        let spine = match spine(&core, &systems, mailbox).await {
            Ok(s) => s,
            Err(e) => {
                if let Err(c) = core.store.close().await {
                    tracing::warn!(code = %c.code(), "the store did not close cleanly: {c}");
                }
                return Err(e);
            }
        };
        let mut server = Server {
            node: core.node.clone(),
            endpoints: Vec::new(),
            kernel: spine.kernel.clone(),
            wire: None,
            gateway: None,
            clients: None,
            clients_pattern: None,
            systems,
            started: 0,
            checkpointer: spine.checkpointer,
            replicator_task: spine.replicator_task,
            desk_task: None,
            store: core.store.clone(),
            catalog: services.catalog(),
            home: core.home.clone(),
            probes: Vec::new(),
            debug,
            stop_switch,
        };
        drop(services);
        let ctx = SystemCtx {
            core: &core,
            kernel: &spine.kernel,
            replicator: &spine.replicator,
            config: &booted.config,
            notices: spine.notices.clone(),
            store: spine.store.clone(),
        };
        let linked = server.link(&ctx, listen, public).await;
        if linked.is_ok() {
            for report in &imported {
                ctx.notices.notice(report.notice(&server.node));
            }
        }
        drop(ctx);
        drop(spine.kernel);
        drop(spine.replicator);
        drop(core);
        match linked {
            Ok(()) => {
                tracing::info!(
                    node = %server.node,
                    version = env!("CARGO_PKG_VERSION"),
                    "h7-server serving"
                );
                Ok(server)
            }
            Err(e) => {
                tracing::error!(
                    code = %h7_errors::Coded::code(&e),
                    "start failed; stopping what started: {e}"
                );
                server.stop().await;
                Err(e)
            }
        }
    }

    /// The gateway, the client route, the systems, then the listeners.
    async fn link(
        &mut self,
        ctx: &SystemCtx<'_>,
        listen: Vec<String>,
        public: bool,
    ) -> Result<(), ServerError> {
        let core = ctx.core;
        let owner = core.name.owner.clone();
        let config =
            GatewayConfig::new(&core.node).map_err(|e| ServerError::start("the gateway", e))?;
        let (gw_address, ttl) = (config.address.clone(), config.client_grant_ttl);
        // A client with no template of its own may only attach.
        let fallback = Tools::only(["gateway:attach"]);
        let grants = Arc::new(ClientGrants::new(
            core.key.clone(),
            client_limits(&owner, fallback),
            ttl,
        ));
        // Read again at each link: pairings count without a restart.
        let admission = Arc::new(
            LiveAdmission::load(
                &core.home.join(crate::pair::FILE),
                grants.clone(),
                &owner,
                &core.node,
            )
            .map_err(|e| ServerError::start("clients.toml", e))?,
        );
        let clients = Arc::new(ToClients::new());
        let gateway = Gateway::new(GatewayDeps {
            config,
            replicator: ctx.replicator.clone(),
            source: Arc::new(core.store.logs().clone()),
            warden: core.warden.clone(),
            clients: clients.clone(),
            server: Arc::new(RouterLink::new(ctx.kernel.router())),
            grants: grants.clone(),
            own_grant: Arc::new(ClientGrants::new(
                core.key.clone(),
                gateway_limits(&owner),
                ttl,
            )),
            services: RemoteServices::new(),
            notices: ctx.replicator.notices(),
            clock: system_clock(),
        })
        .map_err(|e| ServerError::start("the gateway", e))?;
        self.desk_task = Some(gateway.spawn());
        self.gateway = Some(gateway.clone());
        // `h7 debug` names a gateway stream's chunks from what was opened.
        self.debug.set_streams(Some(gateway.streams()));
        let to_gateway = Arc::new(ToGateway::new(
            core.warden.clone(),
            grants,
            ctx.kernel.router(),
            clients.clone(),
            system_clock(),
        ));
        to_gateway.set_gateway(gateway.clone(), gw_address);
        // Set before anything can fail, so `stop` always breaks the link cycles.
        self.clients = Some((clients.clone(), to_gateway.clone()));
        let cell = Arc::new(OnceLock::new());
        let _ = cell.set(gateway.clone());
        let clients_pattern = AddrPattern::parse("client/**", &core.node)
            .map_err(|e| ServerError::start("the client route", e))?;
        ctx.kernel
            .register(clients_pattern.clone(), Arc::new(ClientForward::new(cell)));
        self.clients_pattern = Some(clients_pattern);

        // The systems, in order: a client links only once everything answers.
        for s in &self.systems {
            s.start(ctx).await?;
            self.started += 1;
            tracing::info!(system = s.name(), "started");
        }
        for s in &self.systems {
            s.gateway_ready(&gateway);
        }

        // Only paired clients link; node and agent peers are refused in 0.6.0 (decision 6).
        let adm = admission.clone();
        let admit: AdmitFn =
            Arc::new(move |p: &Peer| p.kind == PeerKind::Client && adm.admit(&p.addr, &p.key));
        let mut node_cfg = NodeConfig::new(core.node.clone(), core.key.clone(), admit);
        // A client's link went down: end its gateway session, so its next
        // attach (on a new connection) starts a fresh one.
        let gone = gateway.clone();
        let hub = Arc::downgrade(&self.debug);
        node_cfg.on_link_down = Some(Arc::new(move |p: &Peer| {
            if p.kind == PeerKind::Client {
                gone.client_gone(&p.addr);
            }
            if let Some(hub) = hub.upgrade() {
                hub.link_down(p);
            }
        }));
        // `h7 debug`: what each link does, built only while a tap reads.
        node_cfg.on_link_up = Some(self.debug.link_up());
        node_cfg.tap = Some(self.debug.peer_tap());
        let max = node_cfg.wire.max_frame;
        let wire = WireNode::new(node_cfg, to_gateway);
        wire.add_transport(Arc::new(PipeTransport::new(max)));
        wire.add_transport(Arc::new(ws::OriginWs::new(admission, max).public(public)));
        clients.set_node(wire.clone());
        self.debug.set_wire(Some(wire.clone()));
        self.wire = Some(wire.clone());
        let listen = if listen.is_empty() {
            default_endpoints(&core.home)
        } else {
            listen
        };
        for ep in &listen {
            let bound = wire
                .listen(ep)
                .await
                .map_err(|e| ServerError::start("a wire listener", e))?;
            tracing::info!(endpoint = %bound, "listening");
            self.endpoints.push(bound);
        }
        Ok(())
    }

    /// What a client's `stop` call (`h7 stop`) flips; `serve` waits on it.
    pub fn stop_switch(&self) -> &StopSwitch {
        &self.stop_switch
    }

    /// Fills the catalog's providers: each of `engines` starts once in the
    /// background with no prompt and reports its models and commands (see
    /// [`crate::offers`]). `serve` passes the build's backends; tests pass
    /// fakes. Without a catalog this does nothing.
    pub fn offer_providers(&mut self, engines: Vec<Arc<dyn EngineFactory>>) {
        self.offer_switched(engines, None);
    }

    /// [`Server::offer_providers`], but a backend `switches` leaves off
    /// (`[backends.<id>] enabled`) is offered disabled and never started.
    pub fn offer_switched(
        &mut self,
        engines: Vec<Arc<dyn EngineFactory>>,
        switches: Option<crate::backend_switch::Switches>,
    ) {
        if let Some(catalog) = &self.catalog {
            let tasks = crate::offers::offer_switched(
                catalog.clone(),
                engines,
                self.home.clone(),
                switches,
            );
            self.probes.extend(tasks);
        }
    }

    /// Stops in reverse order and drops every handle on the store, so the
    /// home's lock is free when this returns: the clients' sessions and the
    /// links (no client reaches a stopping system), the systems that
    /// started, the client route, the checkpoint (saved once more), the
    /// gateway and replicator tasks, the client link cycles, the kernel
    /// handle, the store.
    pub async fn stop(self) {
        let Server {
            kernel,
            wire,
            gateway,
            clients,
            clients_pattern,
            systems,
            started,
            checkpointer,
            replicator_task,
            desk_task,
            store,
            catalog,
            probes,
            ..
        } = self;
        // The probes first: each one's process is stopped when its task drops.
        for probe in probes {
            probe.abort();
            let _ = probe.await;
        }
        drop(catalog);
        if let Some(wire) = wire {
            if let Some(gw) = &gateway {
                for peer in wire.peers() {
                    gw.client_gone(&peer.addr);
                }
            }
            wire.shutdown().await;
        }
        for s in systems[..started].iter().rev() {
            s.stop().await;
        }
        drop(systems);
        if let Some(pattern) = clients_pattern {
            kernel.unregister(&pattern);
        }
        if let Err(e) = checkpointer.shutdown().await {
            tracing::warn!("the last checkpoint failed: {e}");
        }
        if let Some(desk) = desk_task {
            desk.abort();
            let _ = desk.await;
        }
        replicator_task.abort();
        let _ = replicator_task.await;
        drop(gateway);
        // Break the link cycles: wire node -> ToGateway -> ToClients -> wire
        // node, and the same through the gateway.
        if let Some((to_clients, to_gateway)) = clients {
            to_clients.detach();
            to_gateway.detach();
        }
        // Dropping the last handle stops the kernel's supervisor and its children.
        drop(kernel);
        if let Err(e) = store.close().await {
            tracing::warn!(code = %e.code(), "the store did not close cleanly: {e}");
        }
    }
}

/// Waits for Ctrl-C, or on Unix also SIGTERM (`systemctl stop`, `timeout`).
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    r = tokio::signal::ctrl_c() => {
                        if let Err(e) = r {
                            tracing::warn!("cannot wait for Ctrl-C: {e}");
                        }
                    }
                    _ = term.recv() => {}
                }
                return;
            }
            Err(e) => tracing::warn!("cannot wait for SIGTERM: {e}"),
        }
    }
    if let Err(e) = tokio::signal::ctrl_c().await {
        tracing::warn!("cannot wait for Ctrl-C: {e}");
    }
}

/// Boots with tracing (before the runtime, Plan 11a), serves until Ctrl-C
/// (or SIGTERM, or a client's `stop` call), stops, and drops the trace
/// guard only after the runtime is gone (its blocking OTLP client must not
/// be dropped on a runtime worker).
pub fn serve(home: Option<PathBuf>, listen: Vec<String>, public: bool) -> Result<(), ServerError> {
    let home = resolve_home(home.as_deref());
    let mut booted = boot(&home, true)?;
    let guard = booted.guard.take();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| ServerError::start("the runtime", e))?;
    let served = runtime.block_on(async move {
        let vault = crate::systems::threads::vault(&home)?;
        let mut server = Server::start_with(booted, listen, public).await?;
        match crate::systems::threads::engines(Arc::new(vault), Some(&home)) {
            Ok(engines) => {
                // A probe runs on the main login, when that is the usual one.
                let logins = Logins::open(&server.home, std::env::vars_os());
                let engines = engines.into_iter().map(|e| logins.guard(e)).collect();
                let switches = crate::backend_switch::Switches::read(&home);
                server.offer_switched(engines, Some(switches));
            }
            Err(e) => tracing::warn!("the providers are not offered: {e}"),
        }
        for ep in &server.endpoints {
            println!("listening on {ep}");
        }
        let switch = server.stop_switch().clone();
        tokio::select! {
            _ = stop_signal() => {}
            _ = switch.wait() => {
                // The `stop` call's reply is on its way: let it out first.
                tokio::time::sleep(STOP_REPLY_GRACE).await;
            }
        }
        server.stop().await;
        Ok(())
    });
    drop(runtime);
    drop(guard);
    served
}
