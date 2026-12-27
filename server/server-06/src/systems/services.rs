//! Plan 7's services, hosted by `h7-services-host`: one actor per service at
//! `<node>/svc/<key>`, each with its own narrow grant.
//!
//! The services are built once in `parts`, after the store is open, and the
//! classifier and `start` use those same instances: the Warden's I1 jail
//! sees the paths of every hosted call. `plugins` and `tools` are not hosted
//! here (Plan 11b decision 15; Plan 10 wires them).

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use bytes::Bytes;
use h7_identity::{Level, Limits, Tools, mint};
use h7_kernel::notice::NoticeSink;
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Body, Grant, Kernel, Letter};
use h7_services_host::follow::Follower;
use h7_services_host::{
    HostClassify, HostConfig, Hosted, Subscriptions, now_ms, register, service_address,
};
use h7_svc_workspace::WorkspaceBook;
use h7_warden::{Action, Classify};

use super::{System, SystemCtx, Tee, unknown};
use crate::error::ServerError;
use crate::node::{Core, Parts, PartsCtx};

/// Seconds a service grant lives. It is minted at every start, so a restart renews it.
const GRANT_TTL_S: u64 = 10 * 365 * 24 * 3600;

/// A system method called out of order (a bug in the binary, not the home).
#[derive(Debug, thiserror::Error)]
pub enum Misuse {
    #[error("parts ran twice")]
    PartsTwice,
    #[error("start ran before parts")]
    StartBeforeParts,
}

/// What `parts` builds once the store is open.
struct Built {
    hosted: Vec<Arc<dyn Hosted>>,
    followers: Vec<Arc<Follower>>,
}

/// What `start` registered and spawned, for `stop` to undo.
#[derive(Default)]
struct Running {
    kernel: Weak<Kernel>,
    patterns: Vec<AddrPattern>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
pub struct ServicesSystem {
    built: OnceLock<Built>,
    running: Mutex<Running>,
    /// The node's one event bus (Plan 10 decision 10): every hosted service
    /// and the plugin host share it.
    subs: Arc<Subscriptions>,
}

/// The tools a service calls other actors with; every service not named calls out with none.
pub fn tools_of(key: &str) -> &'static [&'static str] {
    match key {
        "threads" => &["thread:init"],
        _ => &[],
    }
}

/// A grant for one service, minted by the node key: I0, no workspace, no
/// budgets, only `tools`.
pub fn service_grant(core: &Core, tools: &[&str]) -> Result<Grant, ServerError> {
    let limits = Limits {
        owner: core.name.owner.clone(),
        tools: Tools::only(tools.iter().copied()),
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: now_ms() / 1000 + GRANT_TTL_S,
    };
    let token = mint(&core.key, &limits).map_err(|e| ServerError::start("a service grant", e))?;
    Ok(Grant::Token(Bytes::from(token.into_bytes())))
}

/// `HostClassify` over the hosted services, answering only for their
/// `svc/<key>` addresses. Any other address is [`unknown()`], so the chain
/// passes it on: `HostClassify` alone would also judge `svc/plugins` and
/// the thread kinds, which later systems own.
pub struct HostedClassify {
    keys: Vec<&'static str>,
    inner: HostClassify,
}

impl HostedClassify {
    pub fn new(hosted: &[Arc<dyn Hosted>]) -> HostedClassify {
        HostedClassify {
            keys: hosted.iter().map(|s| s.key()).collect(),
            inner: hosted
                .iter()
                .fold(HostClassify::new(), |c, svc| c.with(svc.clone())),
        }
    }
}

impl Classify<Body> for HostedClassify {
    fn action(&self, env: &Letter) -> Action {
        let hosted = env
            .to
            .pairs()
            .find(|(kind, _)| *kind == "svc")
            .is_some_and(|(_, id)| self.keys.contains(&id));
        if hosted {
            self.inner.action(env)
        } else {
            unknown()
        }
    }
}

impl ServicesSystem {
    pub fn new() -> ServicesSystem {
        ServicesSystem::default()
    }

    /// The keys of the services built, in build order (empty before `parts`).
    pub fn keys(&self) -> Vec<&'static str> {
        self.built
            .get()
            .map(|b| b.hosted.iter().map(|s| s.key()).collect())
            .unwrap_or_default()
    }

    /// The node's event subscriptions, shared with the plugin host.
    pub fn subs(&self) -> Arc<Subscriptions> {
        self.subs.clone()
    }

    /// The log followers (search and usage, once those services land);
    /// Task 14 chains them into Plan 9's append hook.
    pub fn followers(&self) -> Vec<Arc<Follower>> {
        self.built
            .get()
            .map(|b| b.followers.clone())
            .unwrap_or_default()
    }

    /// The services merged on core-0.6. Each service still to come adds its
    /// constructor here (and its follower, for search and usage).
    fn build(at: &PartsCtx<'_>, book: Arc<WorkspaceBook>) -> Built {
        let store = at.store.clone();
        let config = Arc::new(at.booted.config.clone());
        let hosted: Vec<Arc<dyn Hosted>> = vec![
            Arc::new(h7_svc_workspace::Workspace::new(book)),
            Arc::new(h7_svc_exec::Exec),
            Arc::new(h7_svc_git::Git),
            Arc::new(h7_svc_net::Net::new()),
            Arc::new(h7_svc_notices::Notices::new(store.clone())),
            Arc::new(h7_svc_config::Configuration::new(
                config,
                at.home.to_path_buf(),
                store,
            )),
            // No history source yet: the backend adapters come with Plan 7 Task 26.
            Arc::new(h7_svc_history::History::new(Vec::new())),
        ];
        Built {
            hosted,
            followers: Vec::new(),
        }
    }
}

impl System for ServicesSystem {
    fn name(&self) -> &'static str {
        "services"
    }

    fn parts(&self, at: &PartsCtx<'_>, parts: &mut Parts) -> Result<(), ServerError> {
        if self.built.get().is_some() {
            return Err(ServerError::start("the services", Misuse::PartsTwice));
        }
        let book = WorkspaceBook::open(at.home, &at.name.owner, &at.name.node)
            .map_err(|e| ServerError::start("workspaces.toml", e))?;
        parts.workspaces = book.clone();
        if self.built.set(ServicesSystem::build(at, book)).is_err() {
            return Err(ServerError::start("the services", Misuse::PartsTwice));
        }
        Ok(())
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        let built = self.built.get()?;
        Some(Arc::new(HostedClassify::new(&built.hosted)))
    }

    fn wrap_notices(&self, core: &Core, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        let Ok(log) = service_address(&core.node, h7_svc_notices::KEY) else {
            return next;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return next;
        };
        let sink = h7_svc_notices::NoticesSink::new(core.store.clone(), log, handle);
        Arc::new(Tee(Arc::new(sink), next))
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let started = self.start_all(ctx);
            if started.is_err() {
                self.undo();
            }
            started
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.undo() })
    }
}

impl ServicesSystem {
    fn start_all(&self, ctx: &SystemCtx<'_>) -> Result<(), ServerError> {
        let Some(built) = self.built.get() else {
            return Err(ServerError::start("the services", Misuse::StartBeforeParts));
        };
        let mut running = self.running();
        running.kernel = Arc::downgrade(ctx.kernel);
        // One event bus for every hosted service and the plugin host (Plan 10 decision 10).
        let subs = self.subs();
        for svc in &built.hosted {
            let grant = service_grant(ctx.core, tools_of(svc.key()))?;
            let mut cfg = HostConfig::new(ctx.core.warden.clone(), grant);
            cfg.subs = subs.clone();
            let addr = register(ctx.kernel, &ctx.core.node, svc.clone(), Arc::new(cfg))
                .map_err(|e| ServerError::start("a service", e))?;
            running.patterns.push(AddrPattern::exact(&addr));
        }
        for f in &built.followers {
            f.mark_all()
                .map_err(|e| ServerError::start("a service feed", e))?;
            running.tasks.push(f.clone().spawn());
        }
        Ok(())
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Unregisters every service and ends the followers. A registered
    /// service's host config holds the kernel's router, and the kernel holds
    /// the service: unregistering breaks that cycle, so the services' handles
    /// on the store drop with the kernel and the home's lock is freed.
    fn undo(&self) {
        let mut running = self.running();
        for task in running.tasks.drain(..) {
            task.abort();
        }
        let patterns = std::mem::take(&mut running.patterns);
        if let Some(kernel) = running.kernel.upgrade() {
            for pattern in &patterns {
                kernel.unregister(pattern);
            }
        }
        running.kernel = Weak::new();
    }
}

#[cfg(test)]
mod tests {
    use super::tools_of;

    #[test]
    fn only_threads_calls_out() {
        assert_eq!(tools_of("threads"), &["thread:init"]);
        for key in ["files", "search", "notices", "backends", "unknown"] {
            assert!(tools_of(key).is_empty(), "{key}");
        }
    }
}
