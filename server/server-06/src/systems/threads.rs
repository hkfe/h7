//! Plan 9's thread system: thread actors, tiers and the hot set, the
//! limits keeper and placement, started on the binary's one kernel.
//! The binary hands it the kernel, the store, the limits and the engines
//! (decision 7).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::{Coded, H7Error};
use h7_identity::{KeyKind, KeyStore, Keyring, TrustedIssuers};
use h7_kernel::notice::NoticeSink;
use h7_kernel::store::{ActorStore, BoxFuture};
use h7_kernel::{Address, Body, ChainHead, Letter};
use h7_services_api::pb::approvals::Rule;
use h7_services_host::follow::Follower;
use h7_services_host::{ThreadEvents, service_address};
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::Replicator;
use h7_store::store::Store;
use h7_threads::actor::ThreadDeps;
use h7_threads::approval::kept::ApprovalsConfig;
use h7_threads::approval::narrow::{ApprovalRules, RulesSource};
use h7_threads::approve::WardenTools;
use h7_threads::budgets::LogBudgets;
use h7_threads::grants::{NodeGrants, root_limits};
use h7_threads::host::{BackendHost, CliFactory, EngineFactory};
use h7_threads::keeper::{KeeperConfig, SysinfoProbe};
use h7_threads::signals::{AppendHook, NotifyingStore};
use h7_threads::system::{KeeperSlot, ReplicatorHook, SystemConfig, SystemGrant, ThreadSystem};
use h7_warden::{Action, Classify, Vault};

use super::services::ServicesSystem;
use super::{System, SystemCtx, Tee, unknown};
use crate::boot::Booted;
use crate::error::ServerError;
use crate::node::{Core, Parts, PartsCtx};

/// How long the system's own calls (creates, placement) wait for a reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// `<home>/secrets.toml`: the vault the CLI backends read their secrets from.
pub const SECRETS_FILE: &str = "secrets.toml";

/// Thread letters (`ThreadMsg`) and placement calls (`PlacementMsg`), read
/// from local bodies only: a client's envelope arrives as wire bytes and
/// is never judged here, so it falls through as [`unknown()`].
pub struct ThreadClassify;

impl Classify<Body> for ThreadClassify {
    fn action(&self, env: &Letter) -> Action {
        if let Some(a) = h7_threads::msg::action_of(&env.payload) {
            return a;
        }
        if env.payload.get::<h7_placement::PlacementMsg>().is_some() {
            return Action::Call;
        }
        unknown()
    }
}

/// One engine per CLI backend this build ships. The only place outside
/// `backends/` that names an agent (spec 15, I4; decision 19). Builds the
/// factories only: no CLI starts until a thread needs one.
pub fn engines(vault: Arc<Vault>) -> Result<Vec<Arc<dyn EngineFactory>>, ServerError> {
    let claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let codex = h7_backend_codex::CodexBackend::new()
        .map_err(|e| ServerError::start("the codex backend", e))?;
    let acp =
        h7_backend_acp::AcpBackend::new().map_err(|e| ServerError::start("the acp backend", e))?;
    Ok(vec![
        Arc::new(CliFactory::new(Arc::new(claude), vault.clone())) as Arc<dyn EngineFactory>,
        Arc::new(CliFactory::new(Arc::new(codex), vault.clone())),
        Arc::new(CliFactory::new(Arc::new(acp), vault)),
    ])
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

pub struct ThreadsSystem {
    limits: h7_config::Limits,
    isolation: h7_config::Isolation,
    budgets: Arc<LogBudgets>,
    slot: Arc<KeeperSlot>,
    services: Option<Arc<ServicesSystem>>,
    system: Mutex<Option<ThreadSystem>>,
}

impl ThreadsSystem {
    /// Reads `[limits]` and `[isolation]`; opens nothing.
    pub fn new(booted: &Booted, services: Option<Arc<ServicesSystem>>) -> ThreadsSystem {
        ThreadsSystem {
            limits: booted.config.limits().clone(),
            isolation: *booted.config.isolation(),
            budgets: Arc::new(LogBudgets::new()),
            slot: KeeperSlot::new(),
            services,
            system: Mutex::new(None),
        }
    }

    fn system(&self) -> std::sync::MutexGuard<'_, Option<ThreadSystem>> {
        self.system.lock().unwrap_or_else(PoisonError::into_inner)
    }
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
            for engine in engines(Arc::new(vault(&core.home)?))? {
                host = host.with_backend(engine);
            }
            let backends = host.backends();
            let deps = ThreadDeps::new(
                core.store.clone(),
                &core.home,
                grants.clone(),
                Arc::new(host),
            )
            .with_facts(Arc::new(h7_threads::facts::SchemaFacts))
            .with_budgets(self.budgets.clone())
            .with_isolation(self.isolation)
            .with_tools(Arc::new(WardenTools::new(core.warden.clone())));
            // G8: the gate applies the approvals service's deny and ask rules.
            let deps = match service_address(&core.node, "approvals") {
                Ok(log) => deps.with_hooks(Arc::new(ApprovalRules::new(Arc::new(ServiceRules {
                    store: core.store.clone(),
                    log,
                })))),
                Err(e) => {
                    tracing::warn!(error = %e, "the gate reads no approvals rules");
                    deps
                }
            };
            // The system's own grant (creates, keeper letters, placement
            // calls): a root grant for `system/threads`, renewed before it
            // expires.
            let wide =
                root_limits(&core.name.owner, None, &self.isolation, now_secs()).map_err(coded)?;
            let grant = SystemGrant::new(grants, &core.node, wide).map_err(coded)?;
            let approvals = ApprovalsConfig::load(&core.home).map_err(coded)?;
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
                |k| k.with_backends(backends),
            )
            .map_err(coded)?;
            *self.system() = Some(system);
            Ok(())
        })
    }

    /// Stops the keeper and waits for it, then drops the system's
    /// `Arc<Kernel>` before the binary drops its own (decision 8's reverse
    /// order).
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let system = self.system().take();
            if let Some(system) = system {
                system.shutdown().await;
            }
        })
    }
}

/// The approvals service's rules, read from its log for the gate (G8).
struct ServiceRules {
    store: Arc<Store>,
    log: Address,
}

impl RulesSource for ServiceRules {
    fn rules_for(&self, folder: &Path) -> BoxFuture<'static, Option<Vec<Rule>>> {
        let (store, log, folder) = (self.store.clone(), self.log.clone(), folder.to_path_buf());
        Box::pin(async move {
            h7_svc_approvals::rules_in(&store, &log, &folder)
                .await
                .inspect_err(|e| {
                    tracing::warn!(code = %e.code, "the approvals rules could not be read: asking")
                })
                .ok()
        })
    }
}
