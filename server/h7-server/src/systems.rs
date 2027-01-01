//! The systems the binary wires (decision 7): each brings its actors,
//! its classifier for the Warden and its state-tree derivers. The binary
//! only orders them.

use std::sync::Arc;

use h7_gateway::gateway::Gateway;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{ActorStore, BoxFuture};
use h7_kernel::{Address, Body, Kernel, Kind, Letter};
use h7_services_api::pb::common::{Call, call::Target};
use h7_services_api::{registry, rt};
use h7_services_host::subscribe;
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::Replicator;
use h7_warden::{Action, Classify, Paths};
use prost::Message;

use crate::boot::Booted;
use crate::error::ServerError;
use crate::node::{Core, Parts, PartsCtx};

pub mod commands;
pub mod debug;
pub mod helper_logins;
pub mod helpers;
pub mod logins;
pub mod plan_limits;
pub mod plugins;
pub mod services;
pub mod threads;

/// What a system sees when it starts. Everything in it is `Sync`, so `start` futures are `Send`.
pub struct SystemCtx<'a> {
    pub core: &'a Core,
    pub kernel: &'a Arc<Kernel>,
    pub replicator: &'a Replicator,
    pub config: &'a h7_config::Config,
    /// The kernel's notice sink, every wrapper included.
    pub notices: Arc<dyn NoticeSink>,
    /// The kernel's actor store, every wrapper included.
    pub store: Arc<dyn ActorStore>,
}

/// One system the binary wires: its parts for the Warden, its classifier,
/// its derivers, its store and notice wrappers, and its actors.
pub trait System: Send + Sync {
    fn name(&self) -> &'static str;

    /// Asked once the store is open (the home lock is held), before the Warden exists:
    /// what the Warden needs from this system (workspaces, budgets, audit). A system may build
    /// its store-backed parts here; nothing in the home is written before this point.
    fn parts(&self, _at: &PartsCtx<'_>, _parts: &mut Parts) -> Result<(), ServerError> {
        Ok(())
    }

    /// The Warden's classifier for the envelopes this system answers. Asked once the core is open.
    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        None
    }

    /// Derivers for the state tree, added in system order (the order is part of `Derivers::rules`).
    fn derivers(&self, _d: &mut Derivers) {}

    /// Wraps the kernel's actor store (Plan 9's `NotifyingStore` feeds the replicator and followers).
    fn wrap_store(
        &self,
        _core: &Core,
        store: Arc<dyn ActorStore>,
        _replicator: &Replicator,
    ) -> Arc<dyn ActorStore> {
        store
    }

    /// Wraps the kernel's notice sink (Plan 7's `NoticesSink`, Plan 9's keeper).
    fn wrap_notices(&self, _core: &Core, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        next
    }

    /// Registers actors and starts tasks. Awaited once, in `all()` order, after the kernel
    /// starts, before clients link.
    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>>;

    /// Called once every system started, with the node's gateway: a system
    /// that sends intents, or hears what windows say back, connects here
    /// (contract spec 5.5).
    fn gateway_ready(&self, _gateway: &Gateway) {}

    /// Awaited once at shutdown, in reverse start order (only for systems whose `start` returned).
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Plan 7 decision 4's "cannot read it".
pub const UNKNOWN_TOOL: &str = "h7:unknown";

/// What a classifier answers for an envelope it cannot read: refused at I1,
/// allowed at I0 only to an all-tools grant (Plan 7 decision 4).
pub fn unknown() -> Action {
    Action::Tool {
        name: UNKNOWN_TOOL.to_string(),
        paths: Paths::Unknown,
        web: false,
    }
}

pub fn is_unknown(a: &Action) -> bool {
    matches!(a, Action::Tool { name, .. } if name == UNKNOWN_TOOL)
}

/// The node's classifier: each system's in order; the first that knows the envelope decides.
pub struct ChainClassify {
    parts: Vec<Arc<dyn Classify<Body>>>,
}

impl ChainClassify {
    pub fn new(parts: Vec<Arc<dyn Classify<Body>>>) -> ChainClassify {
        ChainClassify { parts }
    }
}

impl Classify<Body> for ChainClassify {
    fn action(&self, env: &Letter) -> Action {
        for c in &self.parts {
            let a = c.action(env);
            if !is_unknown(&a) {
                return a;
            }
        }
        unknown()
    }
}

/// Which schema service an address belongs to.
pub enum Route {
    /// `<node>/svc/<key>`.
    Svc(&'static str),
    /// Every address whose first kind is `.0` belongs to service `.1` (`plugin/*` to `plugin`).
    Kind(&'static str, &'static str),
}

/// What a schema classifier answers for an envelope at an address it owns but cannot judge
/// (an unknown or unreadable method, a remote, a non-call kind, a nested `svc` pair).
/// Refused at I1 like [`UNKNOWN_TOOL`], but it is not the fall-through sentinel: the chain
/// stops here, so no later classifier judges an address this one owns.
pub const UNREADABLE_TOOL: &str = "h7:unreadable";

fn refused() -> Action {
    Action::Tool {
        name: UNREADABLE_TOOL.to_string(),
        paths: Paths::Unknown,
        web: false,
    }
}

/// A classifier straight from the schema registry, for services whose calls name no paths.
/// For an address it owns it never answers [`unknown()`], so a [`ChainClassify`] stops at it.
pub struct SchemaClassify {
    routes: &'static [Route],
}

/// Whether a route owns an address, and if so whether the address is the service itself.
enum Owned {
    /// Not this classifier's address: answer [`unknown()`].
    No,
    /// The service's address: judge the call.
    Service(&'static str),
    /// Owned, but not an address the service answers (`svc/commands/x/y`, `thread/1/svc/commands`).
    Malformed,
}

impl SchemaClassify {
    pub const fn new(routes: &'static [Route]) -> SchemaClassify {
        SchemaClassify { routes }
    }

    /// A `Kind` route reads the address's first pair (`Address::kind` is the last pair's, so
    /// `plugin/manager/view/x` would miss `Route::Kind("plugin", ..)`). A `Svc` route owns any
    /// address with its `svc/<key>` pair, at any depth (as Plan 7's `HostClassify` reads it),
    /// but only `<node>/svc/<key>` itself is the service.
    fn owner(&self, env: &Letter) -> Owned {
        let first = env.to.pairs().next();
        for r in self.routes {
            match r {
                Route::Kind(k, key) if first.is_some_and(|(kind, _)| kind == *k) => {
                    return Owned::Service(key);
                }
                Route::Svc(key) if env.to.pairs().any(|(kind, id)| kind == "svc" && id == *key) => {
                    return if env.to.depth() == 1 {
                        Owned::Service(key)
                    } else {
                        Owned::Malformed
                    };
                }
                _ => {}
            }
        }
        Owned::No
    }
}

/// The called method, from a local `Call` or a wire body. A remote is not a method.
fn method_of(body: &Body) -> Option<String> {
    let decoded;
    let call = match body.get::<Call>() {
        Some(c) => c,
        None => {
            decoded = Call::decode(body.as_wire()?.as_ref()).ok()?;
            &decoded
        }
    };
    match call.target.as_ref()? {
        Target::Method(m) => Some(m.clone()),
        Target::Remote(_) => None,
    }
}

/// The action for one call to a schema service, from its registry entry (`None`: unknown,
/// unreadable or a remote). Never [`unknown()`]: the classifier owns the address.
fn decide(info: Option<&rt::MethodInfo>) -> Action {
    match info {
        Some(info) if info.requires.spawns => Action::Spawn,
        Some(info) if matches!(info.requires.workspace, rt::Workspace::None) => Action::Tool {
            name: info.requires.tool.to_string(),
            paths: Paths::None,
            web: false,
        },
        // A call that touches a workspace needs its paths, which only Plan 7's HostClassify
        // computes. This classifier cannot list them: refused at I1, and the chain stops.
        Some(info) => Action::Tool {
            name: info.requires.tool.to_string(),
            paths: Paths::Unknown,
            web: false,
        },
        None => refused(),
    }
}

impl Classify<Body> for SchemaClassify {
    fn action(&self, env: &Letter) -> Action {
        let key = match self.owner(env) {
            Owned::No => return unknown(),
            Owned::Malformed => return refused(),
            Owned::Service(key) => key,
        };
        // The Warden classifies only calls and stream opens (Plan 7 decision 4); prost decodes
        // leniently, so any other body must not be read as a call.
        if !matches!(env.kind, Kind::Call | Kind::StreamOpen) {
            return refused();
        }
        let method = method_of(&env.payload);
        // `subscribe` is no schema method: every service with events answers it, and it needs
        // `<key>:subscribe`, as `HostClassify` says for hosted services.
        if env.kind == Kind::StreamOpen
            && method.as_deref() == Some(subscribe::SUBSCRIBE)
            && registry::method(key, subscribe::SUBSCRIBE).is_none()
        {
            return Action::Tool {
                name: subscribe::tool(key),
                paths: Paths::None,
                web: false,
            };
        }
        decide(method.and_then(|m| registry::method(key, &m)))
    }
}

/// Two notice sinks, both told.
pub struct Tee(pub Arc<dyn NoticeSink>, pub Arc<dyn NoticeSink>);

impl NoticeSink for Tee {
    fn notice(&self, n: Notice) {
        self.0.notice(n.clone());
        self.1.notice(n);
    }

    fn recovered(&self, addr: &Address) {
        self.0.recovered(addr);
        self.1.recovered(addr);
    }
}

/// Every system this build wires, in start order. The order is fixed here:
/// services before threads (the keeper wraps the notice sink services
/// installs, and threads feeds the services' followers), plugins last (a
/// plugin starts once every service and thread answers). Each later task
/// replaces its own placeholder line and nothing else.
/// No system writes into the home here: that waits for `parts`, after the store lock.
pub fn all(booted: &Booted) -> Vec<Arc<dyn System>> {
    with_services(booted).0
}

/// [`all`], the services system in it (the server offers providers
/// through its catalog), and the debug tap's hub (the server hands it the
/// wire).
pub fn with_services(
    booted: &Booted,
) -> (
    Vec<Arc<dyn System>>,
    Arc<services::ServicesSystem>,
    Arc<debug::DebugHub>,
) {
    let shared = services::Shared::new(booted.config.limits());
    let services = Arc::new(services::ServicesSystem::with_shared(shared.clone()));
    let subs = services.subs();
    let debug = debug::DebugSystem::new(booted);
    let hub = debug.hub();
    // The threads system runs hook chains through the plugin host, which
    // starts after it: until then the gate waits for it.
    let chains = Arc::new(threads::PluginChains::starting());
    let all = vec![
        Arc::new(commands::CommandsSystem::with_catalog(booted, &services)) as Arc<dyn System>,
        Arc::new(debug),
        services.clone(),
        Arc::new(
            threads::ThreadsSystem::new(booted, Some(services.clone()), shared)
                .with_chains(chains.clone()),
        ),
        Arc::new(
            plugins::PluginsSystem::new(booted, subs)
                .with_catalog(services.clone())
                .with_chains(chains),
        ),
    ];
    (all, services, hub)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(workspace: rt::Workspace, spawns: bool) -> rt::MethodInfo {
        rt::MethodInfo {
            service: "fake",
            method: "touch",
            requires: rt::Requires {
                tool: "fake:touch",
                workspace,
                tokens: false,
                wall_clock: false,
                spawns,
                isolation: rt::Isolation::I1,
            },
            errors: &[],
            stream: false,
            vault: false,
            request: "",
            reply: "",
            status: rt::Status::Served,
            level: rt::Level::Stable,
            internal_for: &[],
            since: None,
            deprecated: None,
        }
    }

    fn tool(name: &str, paths: Paths) -> Action {
        Action::Tool {
            name: name.to_string(),
            paths,
            web: false,
        }
    }

    #[test]
    fn a_method_without_workspace_access_is_its_tool_with_no_paths() {
        let i = info(rt::Workspace::None, false);
        assert_eq!(decide(Some(&i)), tool("fake:touch", Paths::None));
    }

    #[test]
    fn a_method_with_workspace_access_is_never_judged_as_touching_no_paths() {
        for ws in [rt::Workspace::Read, rt::Workspace::Write] {
            let i = info(ws, false);
            let a = decide(Some(&i));
            assert_eq!(a, tool("fake:touch", Paths::Unknown), "{ws:?}");
            assert!(!is_unknown(&a), "the chain must stop at the owner");
        }
    }

    #[test]
    fn a_spawning_method_is_a_spawn() {
        for ws in [rt::Workspace::None, rt::Workspace::Read] {
            assert_eq!(decide(Some(&info(ws, true))), Action::Spawn);
        }
    }

    #[test]
    fn an_unknown_method_is_refused_not_passed_on() {
        let a = decide(None);
        assert_eq!(a, tool(UNREADABLE_TOOL, Paths::Unknown));
        assert!(!is_unknown(&a));
    }
}
