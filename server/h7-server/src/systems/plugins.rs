//! Plan 10's plugin host: one supervised actor per plugin at
//! `<node>/plugin/<name>`, the plugins service at `svc/plugins`, and the
//! plugins' UI mounts and accents as ephemeral state tree nodes (spec 9.6).
//!
//! The host lists every plugin it can start in the catalog (spec 9.5): its
//! manifest commands and its settings as Options, kept current on start,
//! reload, install, update and remove. Its `[tools]` go to the tools
//! service the same way, as `<plugin>.<tool>`, and the tools service runs
//! them through the host (plugin API v3 14.1).
//!
//! The host is started last (plugins call services and threads), after the
//! kernel and before clients link. Its notice sink is the outermost one, so
//! a plugin's stop becomes the one `h7/plugin_error` notice the person sees.
//!
//! Once every system runs, the host sends the plugins' intents through the
//! gateway's `deliver`, and the gateway tells it what windows say back
//! (contract spec 5.5).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use h7_gateway::deliver::{Declined, IntentListener, Reported};
use h7_gateway::gateway::Gateway;
use h7_identity::{Level, Limits, Tools, mint};
use h7_kernel::WorkspaceRef;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::NoticeSink;
use h7_kernel::store::{ActorStore, BoxFuture, Since};
use h7_kernel::{AddrPattern, Address, Body, ChainHead, Grant, Hash, Kernel, LogEntry};
use h7_plugins_host::audit::PluginAudit;
use h7_plugins_host::books::{Books, PluginNotices};
use h7_plugins_host::derive::PluginDeriver;
use h7_plugins_host::events::{Read, ThreadSource};
use h7_plugins_host::grant::GRANT_LIFETIME;
use h7_plugins_host::host::{Listings, PluginHost, PluginHostConfig};
use h7_plugins_host::packages::keys::Keys;
use h7_plugins_host::packages::{INDEX_URL, Web};
use h7_plugins_host::settings::ThreadInfo;
use h7_plugins_host::ui::{IntentSink, Intents, NoWindows, UiSink};
use h7_plugins_host::watch as dev_watch;
use h7_plugins_host::workspaces::{NoWorkspaces, WorkspaceFinder};
use h7_plugins_runtime::hooks::CoverageOf;
use h7_plugins_runtime::rt::{About, Budgets};
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::intents as i;
use h7_services_api::rt::ServiceError;
use h7_services_host::now_ms;
use h7_services_host::subscribe::Subscriptions;
use h7_statetree::Value;
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::Replicator;
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::View as TreeView;
use h7_svc_catalog::{Catalog, LOG_ID, PluginOffer};
use h7_svc_workspace::WorkspaceBook;
use h7_warden::Classify;
use prost::Message as _;
use tokio::sync::watch;

use super::services::ServicesSystem;
use super::threads::PluginChains;
use super::{Route, SchemaClassify, System, SystemCtx};
use crate::boot::Booted;
use crate::error::ServerError;
use crate::node::{Core, Parts, PartsCtx};

/// `svc/plugins` -> the `plugins` schema; `plugin/<name>/...` -> the `plugin` schema.
pub const PLUGINS_CLASSIFY: SchemaClassify =
    SchemaClassify::new(&[Route::Svc("plugins"), Route::Kind("plugin", "plugin")]);

/// The workspace book as the plugin host looks a folder up in it (G6).
struct BookFinder(Arc<WorkspaceBook>);

impl WorkspaceFinder for BookFinder {
    fn find(&self, path: &std::path::Path) -> Option<WorkspaceRef> {
        self.0.handle_for(path)
    }
}

/// Lua workers per host (Plan 10's default).
const WORKERS: usize = 2;

/// A system method called out of order (a bug in the binary, not the home).
#[derive(Debug, thiserror::Error)]
pub enum Misuse {
    #[error("the plugin notice sink is not in the kernel's chain")]
    NoNotices,
}

/// What `start` registered, for `stop` to undo.
#[derive(Default)]
struct Running {
    kernel: Weak<Kernel>,
    patterns: Vec<AddrPattern>,
    host: Option<PluginHost>,
    /// Feeds the host's listings to the catalog.
    feed: Option<tokio::task::JoinHandle<()>>,
    /// Feeds the host's listed tools to the tools service.
    tools_feed: Option<tokio::task::JoinHandle<()>>,
    /// Reloads a dev plugin when its folder changes.
    watch: Option<tokio::task::JoinHandle<()>>,
    /// Tells the host of each folder a thread works in.
    folders: Option<tokio::task::JoinHandle<()>>,
}

/// How long a typed thread event waits for the replicator to apply its
/// entry. Past it the event goes out with the node as it is.
const APPLIED_WAIT: Duration = Duration::from_secs(2);

/// Typed thread events read here (plugin API v3 8.5): the entry from the
/// kernel's store, `turn` and `backend` from the Thread node once the
/// replicator has applied the entry.
struct StoreThreads {
    store: Arc<dyn ActorStore>,
    tree: Replicator,
}

impl StoreThreads {
    fn has(&self, thread: &Address, seq: u64) -> bool {
        self.tree
            .read()
            .position(thread)
            .is_some_and(|m| m.seq >= seq)
    }

    /// Waits until the tree has applied `thread` up to `seq`. The append
    /// hook only marks the thread dirty, so the event can come first.
    async fn applied(&self, thread: &Address, seq: u64) {
        let mut changed = self.tree.subscribe();
        let wait = async {
            while !self.has(thread, seq) {
                changed.mark_unchanged();
                // Returns at once when another run holds the thread: the
                // tree's signal below then says when that run is done.
                if self.tree.catch_up_thread(thread).await.is_err() {
                    return;
                }
                if self.has(thread, seq) || changed.changed().await.is_err() {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(APPLIED_WAIT, wait).await;
    }
}

impl ThreadSource for StoreThreads {
    fn read<'a>(
        &'a self,
        thread: &'a Address,
        from_seq: u64,
        from_hash: &'a [u8],
        seq: u64,
    ) -> BoxFuture<'a, Option<Read>> {
        Box::pin(async move {
            let from = if from_seq == 0 {
                ChainHead::genesis(thread)
            } else {
                ChainHead {
                    seq: from_seq,
                    hash: Hash::from_slice(from_hash).ok()?,
                }
            };
            let max = usize::try_from(seq.checked_sub(from_seq)?).ok()?;
            let Since::Entries { entries, .. } = self.store.since(thread, from, max).await.ok()?
            else {
                return None;
            };
            let entry = LogEntry::decode(entries.last()?).ok()?;
            if entry.seq != seq {
                return None;
            }
            self.applied(thread, seq).await;
            let tree = self.tree.read();
            let turn = match tree.get(thread, "turn") {
                Some(Value::U64(n)) => Some(*n),
                _ => None,
            };
            let backend = match tree.get(thread, "backend") {
                Some(Value::Str(s)) => Some(s.clone()),
                _ => None,
            };
            Some(Read {
                at_ms: entry.time_ms,
                body: entry.payload.to_vec(),
                turn,
                backend,
            })
        })
    }
}

pub struct PluginsSystem {
    home: PathBuf,
    /// `[plugins] dev` in `config.toml`: folders loaded as dev plugins,
    /// watched and reloaded on change.
    dev: Vec<PathBuf>,
    plugin_agents: u32,
    /// The default plugins installed at start (`Booted::default_plugins`).
    defaults: &'static [crate::defaults::Embedded],
    /// Fault books, shared by `PluginNotices` and the host.
    books: Books,
    /// Set by `wrap_notices`; attached to the kernel in `start`.
    notices: OnceLock<Arc<PluginNotices>>,
    /// The node's one event bus, shared with the hosted services.
    subs: Arc<Subscriptions>,
    running: Mutex<Running>,
    /// The catalog's owner, once `with_catalog` named it.
    services: Option<Arc<ServicesSystem>>,
    /// Where the thread actors find the host to run hook chains.
    chains: Arc<PluginChains>,
    /// The schedule service's owners: the host while it runs (plugin API
    /// v3 23.5). Attached to the service once, as it takes one.
    jobs: Arc<h7_plugins_host::schedule::PluginJobs>,
}

impl PluginsSystem {
    /// Writes nothing into the home: that waits for `start`, after the store lock.
    pub fn new(booted: &Booted, subs: Arc<Subscriptions>) -> PluginsSystem {
        PluginsSystem {
            home: booted.home.clone(),
            dev: booted.config.dev_plugins().to_vec(),
            plugin_agents: booted.config.limits().plugin_agents,
            defaults: booted.default_plugins,
            books: Books::default(),
            notices: OnceLock::new(),
            subs,
            running: Mutex::default(),
            services: None,
            chains: Arc::default(),
            jobs: Arc::new(h7_plugins_host::schedule::PluginJobs::new(Arc::new(
                h7_svc_schedule::SystemClock,
            ))),
        }
    }

    /// Hands the host to the thread actors through `chains` while it runs
    /// (plugin API v3 8.3).
    pub fn with_chains(mut self, chains: Arc<PluginChains>) -> PluginsSystem {
        self.chains = chains;
        self
    }

    /// Lists the plugins' commands and settings in the catalog of
    /// `services` (built by its `parts`, before this system starts).
    pub fn with_catalog(mut self, services: Arc<ServicesSystem>) -> PluginsSystem {
        self.services = Some(services);
        self
    }

    fn wrap(&self, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        let pn = PluginNotices::new(next, self.books.clone());
        if self.notices.set(pn.clone()).is_err() {
            tracing::warn!("the plugin notice sink was wrapped twice; keeping the first");
        }
        pn
    }

    fn about(&self) -> About {
        let version = env!("CARGO_PKG_VERSION");
        About {
            version: version.to_owned(),
            channel: channel(version).to_owned(),
            // `windows`, `macos` or `linux`, as plugins read it.
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            home: self.home.display().to_string(),
        }
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn start_host(&self, ctx: &SystemCtx<'_>) -> Result<(), ServerError> {
        let Some(notices) = self.notices.get().cloned() else {
            return Err(ServerError::start("the plugin host", Misuse::NoNotices));
        };
        notices.attach(ctx.kernel);
        // The catalog raises its name collisions through the same sink.
        let sink: Arc<dyn NoticeSink> = notices.clone();
        // The services attach the bus when they register; attach it here too,
        // so a node with no hosted service still sends plugin events.
        self.subs.attach(ctx.kernel.router());
        let core = ctx.core;
        let svc = core
            .node
            .child("svc", "plugins")
            .map_err(|e| ServerError::start("the plugin host", e))?;
        let route = AddrPattern::parse("plugin/*", &core.node)
            .map_err(|e| ServerError::start("the plugin host", e))?;
        {
            let mut running = self.running();
            running.kernel = Arc::downgrade(ctx.kernel);
            // Recorded before the host registers them, so a failed start is undone too.
            running.patterns = vec![route, AddrPattern::exact(&svc)];
        }
        // An empty home has no plugins folder yet; the store lock is held now.
        let plugins = self.home.join("plugins");
        tokio::task::spawn_blocking(move || std::fs::create_dir_all(plugins))
            .await
            .map_err(|e| ServerError::start("the plugins folder", e))?
            .map_err(|e| ServerError::start("the plugins folder", e))?;
        // The default plugins this H7 can start, before the host reads the
        // folder. Never fatal: a failure leaves the plugins as they were.
        let home = self.home.clone();
        let h7v = crate::plugin_cmd::this_h7();
        let defaults = self.defaults;
        let installed =
            tokio::task::spawn_blocking(move || crate::defaults::install(&home, defaults, &h7v))
                .await;
        match installed {
            Ok(Ok(done)) => crate::defaults::log(&done),
            Ok(Err(e)) => tracing::warn!(error = %e, "the default plugins were not installed"),
            Err(e) => tracing::warn!(error = %e, "the default plugins were not installed"),
        }
        let rep = ctx.replicator.clone();
        let keys = Keys::embedded()
            .map_err(|e| ServerError::start("the plugin keys", std::io::Error::other(e)))?;
        let h7 = semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .map_err(|e| ServerError::start("the plugin host", e))?;
        let cfg = PluginHostConfig {
            home: self.home.clone(),
            dev: self.dev.clone(),
            node: core.node.clone(),
            owner: core.name.owner.clone(),
            key: core.key.clone(),
            plugin_agents: self.plugin_agents,
            workers: WORKERS,
            budgets: Budgets::default(),
            books: self.books.clone(),
            notices,
            appended: Arc::new(move |thread| rep.appended(thread)),
            source: Arc::new(Web::new(INDEX_URL)),
            keys,
            h7,
            about: self.about(),
            grant: host_grant(core, GRANT_LIFETIME)?,
            subs: self.subs.clone(),
            policy: RestartPolicy::plugin(),
            grant_lifetime: GRANT_LIFETIME,
            workspaces: match self.services.as_ref().and_then(|s| s.workspaces()) {
                Some(book) => Arc::new(BookFinder(book)),
                None => Arc::new(NoWorkspaces),
            },
            ui: Arc::new(TreeUi(ctx.replicator.clone())),
            coverage: Arc::new(TreeCoverage {
                tree: ctx.replicator.clone(),
                catalog: core
                    .node
                    .child("catalog", LOG_ID)
                    .map_err(|e| ServerError::start("the plugin host", e))?,
            }),
        };
        let host = PluginHost::start(ctx.kernel, cfg)
            .await
            .map_err(|e| ServerError::start("the plugin host", e))?;
        host.set_threads(Arc::new(StoreThreads {
            store: ctx.store.clone(),
            tree: ctx.replicator.clone(),
        }));
        let feed = self
            .services
            .as_ref()
            .and_then(|s| s.catalog())
            .map(|catalog| {
                catalog.attach_notices(sink);
                tokio::spawn(feed_catalog(host.listings(), catalog, self.books.clone()))
            });
        // The tools service runs plugin tools through the host from now on.
        let tools_feed = self.services.as_ref().and_then(|services| {
            services.tool_runner().set(Some(host.tools()));
            let (tools, at) = services.tools()?;
            Some(tokio::spawn(feed_tools(
                host.listings(),
                host.tools().down(),
                tools,
                at,
                core.node.clone(),
            )))
        });
        // Context sources are the host's from now on (plugin API v3 23.3).
        if let Some(services) = self.services.as_ref() {
            services.context().set(Some(host.context()));
        }
        // Jobs fire through the host from now on (plugin API v3 23.5).
        if let Some(schedule) = self.services.as_ref().and_then(|s| s.schedule()) {
            self.jobs.set(Some(&host));
            host.jobs()
                .set_sink(Some(Arc::new(h7_plugins_host::schedule::ScheduleSink(
                    Arc::downgrade(&schedule),
                ))));
            // Once only: a restarted host is set on the same owners.
            schedule.attach(self.jobs.clone());
            schedule.wake();
        }
        let watch = (!self.dev.is_empty()).then(|| dev_watch::spawn(&host, self.dev.clone()));
        self.chains.set(Some(host.clone()));
        let folders = tokio::spawn(follow_folders(
            host.clone(),
            ctx.replicator.clone(),
            core.node.clone(),
        ));
        let mut running = self.running();
        running.host = Some(host);
        running.feed = feed;
        running.tools_feed = tools_feed;
        running.watch = watch;
        running.folders = Some(folders);
        Ok(())
    }

    /// Unregisters `plugin/*` and `svc/plugins` and drops the host. The
    /// kernel's routes hold the host, and the host holds the event bus and
    /// its router: unregistering breaks that cycle, so the home's lock is
    /// freed with the kernel. Dropping the host ends its restarter.
    fn undo(&self) {
        let mut running = self.running();
        let patterns = std::mem::take(&mut running.patterns);
        if let Some(kernel) = running.kernel.upgrade() {
            for pattern in &patterns {
                kernel.unregister(pattern);
            }
        }
        running.kernel = Weak::new();
        // The thread actors let go of the host before it is dropped.
        self.chains.set(None);
        // The gateway outlives the host: its sink goes first.
        if let Some(host) = running.host.as_ref() {
            host.set_intent_sink(Arc::new(NoWindows));
            host.jobs().set_sink(None);
        }
        // No job fires until a host runs again.
        self.jobs.set(None);
        running.host = None;
        if let Some(feed) = running.feed.take() {
            feed.abort();
        }
        if let Some(feed) = running.tools_feed.take() {
            feed.abort();
        }
        if let Some(services) = self.services.as_ref() {
            services.tool_runner().set(None);
            services.context().set(None);
        }
        if let Some(watch) = running.watch.take() {
            watch.abort();
        }
        if let Some(folders) = running.folders.take() {
            folders.abort();
        }
    }
}

/// Tells the host of the folder of each thread that opens, or moves to a
/// new folder (plugin API v3 spec 11.3): the host watches its repo's
/// `.h7/config.toml` and asks the person about a file it has not accepted.
/// The host asks nothing for a folder answered or already asking, so a
/// pack that timed out or found no window asks again on the next thread.
/// It also tells the host each thread's folder and the setting values the
/// thread sets for itself (its Selection's `<plugin>/<key>` options, spec
/// 11.2), for `Settings:For(thread)`.
async fn follow_folders(host: PluginHost, rep: Replicator, node: h7_kernel::Address) {
    let (Ok(pattern), Ok(picks)) = (
        AddrPattern::parse("thread/*", &node),
        AddrPattern::parse("thread/*/selection/*", &node),
    ) else {
        return;
    };
    let mut changed = rep.subscribe();
    // Each thread's folder when last seen, by thread address.
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    // The repo root of each folder a thread works in, by folder.
    let mut roots: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
    // What the host was last told of each thread.
    let mut told: BTreeMap<String, ThreadInfo> = BTreeMap::new();
    loop {
        let (now, mut own): (
            BTreeMap<String, String>,
            BTreeMap<String, BTreeMap<String, String>>,
        ) = {
            let tree = rep.read();
            let mut out = BTreeMap::new();
            tree.visit(&pattern, TreeView::Server, &mut |n| {
                if let Some(cwd) = n.get("cwd").and_then(|v| v.as_str())
                    && !cwd.is_empty()
                {
                    out.insert(n.addr.to_string(), cwd.to_string());
                }
            });
            let mut own = BTreeMap::new();
            tree.visit(&picks, TreeView::Server, &mut |n| {
                let (Some(thread), Some(Value::Map(options))) = (n.addr.parent(), n.get("options"))
                else {
                    return;
                };
                // A plugin setting's id is <plugin>/<key>; a model's
                // option has no slash.
                let values: BTreeMap<String, String> = (options.iter())
                    .filter(|(id, _)| id.contains('/'))
                    .filter_map(|(id, v)| Some((id.clone(), v.as_str()?.to_string())))
                    .collect();
                own.insert(thread.to_string(), values);
            });
            (out, own)
        };
        let fresh: BTreeSet<&String> = (now.iter())
            .filter(|(addr, cwd)| seen.get(*addr) != Some(*cwd))
            .map(|(_, cwd)| cwd)
            .collect();
        for cwd in fresh {
            host.open_folder(std::path::Path::new(cwd), None).await;
        }
        roots.retain(|cwd, _| now.values().any(|c| c == cwd));
        let threads: BTreeMap<String, ThreadInfo> = (now.iter())
            .map(|(addr, cwd)| {
                let root = (roots.entry(cwd.clone()))
                    .or_insert_with(|| {
                        h7_plugins_host::folders::repo_root(std::path::Path::new(cwd))
                    })
                    .clone();
                let values = own.remove(addr).unwrap_or_default();
                (addr.clone(), ThreadInfo { root, values })
            })
            .collect();
        if threads != told {
            host.threads_are(threads.clone()).await;
            told = threads;
        }
        seen = now;
        if changed.changed().await.is_err() {
            return;
        }
        // The tree changes with each streamed token: look at most once a
        // poll, not on every change.
        tokio::time::sleep(h7_plugins_host::folders::POLL).await;
    }
}

/// The plugins' UI mounts and accents (spec 9.6) as ephemeral nodes of
/// the state tree. The host builds each address under the plugin's own,
/// so a write here never reaches outside `plugin/<name>/ui/**` and
/// `plugin/<name>/accent/**`.
struct TreeUi(Replicator);

impl UiSink for TreeUi {
    fn set(&self, addr: &h7_kernel::Address, props: Vec<(&'static str, h7_statetree::Value)>) {
        for (prop, value) in props {
            if let Err(e) = self.0.set_ephemeral(addr, prop, value) {
                tracing::warn!(%addr, prop, "a plugin UI write was refused: {e}");
            }
        }
    }

    fn remove(&self, addr: &h7_kernel::Address) {
        if let Err(e) = self.0.remove_ephemeral(addr) {
            tracing::warn!(%addr, "a plugin UI node was not removed: {e}");
        }
    }
}

/// `Hooks:Coverage` from the state tree (plugin API v3 8.6): the
/// thread's `backend`, then that provider's `hook_coverage` in the
/// catalog, which the server fills from each `backend.toml`.
struct TreeCoverage {
    tree: Replicator,
    /// This node's `catalog/main`.
    catalog: h7_kernel::Address,
}

impl CoverageOf for TreeCoverage {
    fn coverage(&self, thread: &str) -> Option<Vec<c::HookCoverage>> {
        let addr: h7_kernel::Address = thread.parse().ok()?;
        let tree = self.tree.read();
        let Some(h7_statetree::Value::Str(backend)) = tree.get(&addr, "backend") else {
            return None;
        };
        let listed: Vec<c::HookCoverage> = self
            .catalog
            .child("provider", backend)
            .ok()
            .and_then(|p| match tree.get(&p, "hook_coverage") {
                Some(h7_statetree::Value::List(items)) => Some(
                    (items.iter())
                        .filter_map(|v| match v {
                            h7_statetree::Value::Bytes(b) => {
                                c::HookCoverage::decode(b.as_ref()).ok()
                            }
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        Some(every_point(listed))
    }
}

/// One entry per hook point: what the provider listed, and for a point it
/// did not list (a provider not probed yet), `asked` for `tool.check`,
/// which only the backend can widen, and `all` for the points H7 runs.
fn every_point(listed: Vec<c::HookCoverage>) -> Vec<c::HookCoverage> {
    (h7_services_api::registry::HOOKS.iter())
        .map(|h| {
            listed
                .iter()
                .find(|l| l.point == h.name)
                .cloned()
                .unwrap_or_else(|| {
                    let reach = match h.key {
                        "tool_check" => c::HookReach::Asked,
                        _ => c::HookReach::All,
                    };
                    c::HookCoverage {
                        point: h.name.to_owned(),
                        reach: reach as i32,
                    }
                })
        })
        .collect()
}

/// The gateway's `deliver` as the plugin host's intent sink.
struct GatewayIntents(Gateway);

impl IntentSink for GatewayIntents {
    fn deliver(&self, intent: i::Intent, target: i::Target) -> Result<(), ServiceError> {
        self.0
            .deliver_intent(intent, target)
            .map(|_| ())
            .map_err(|e| ServiceError::new(e.code(), e.to_string(), e.next_step()))
    }
}

/// What windows say back, handed to the plugins. It holds the host's
/// intents weakly: the gateway lives on after the host stops.
struct HostIntents(Weak<Intents>);

impl IntentListener for HostIntents {
    fn declined(&self, d: Declined) {
        if let Some(intents) = self.0.upgrade() {
            intents.declined(&d.intent, reason_word(d.reason), &d.detail);
        }
    }

    fn closed(&self, _client: &h7_kernel::Address, view: i::View) {
        if let Some(intents) = self.0.upgrade() {
            intents.closed(&view);
        }
    }

    fn ended(&self, client: &h7_kernel::Address) {
        if let Some(intents) = self.0.upgrade() {
            intents.ended(client);
        }
    }

    fn reported(&self, r: Reported) {
        if let Some(intents) = self.0.upgrade() {
            let client = r.client.to_string();
            intents.reported(&r.plugin, &client, &r.kind, &r.detail, r.address.as_deref());
        }
    }
}

/// A decline reason as the plugin's log writes it.
fn reason_word(r: i::DeclineReason) -> &'static str {
    match r {
        i::DeclineReason::NoRoom => "no_room",
        i::DeclineReason::NoInput => "no_input",
        i::DeclineReason::NoView => "no_view",
        i::DeclineReason::TooOld => "too_old",
        i::DeclineReason::Unspecified => "unknown",
    }
}

/// The host's listings as the catalog's offers.
fn offers(listings: &Listings) -> BTreeMap<String, PluginOffer> {
    listings
        .iter()
        .map(|(name, l)| {
            let offer = PluginOffer {
                commands: l.commands.clone(),
                options: l.options.clone(),
                actions: l.actions.clone(),
                provides: l.provides.clone(),
            };
            (name.clone(), offer)
        })
        .collect()
}

/// Offers the host's listings to the catalog now and after each change,
/// until the host is gone. A failed offer is logged; the next change
/// offers every plugin again. The catalog's conflicts go to the plugins'
/// books after each merge, for `/plugin` (contract spec 8.8), and so do
/// the plugins its interfaces go to, for `Plugins:Interface` (plugin API
/// v3 13.2).
async fn feed_catalog(
    mut listings: watch::Receiver<Listings>,
    catalog: Arc<Catalog>,
    books: Books,
) {
    let mut conflicts = catalog.conflicts();
    let mut interfaces = catalog.interfaces();
    let mut offer = true;
    loop {
        if offer {
            let now = offers(&listings.borrow_and_update());
            if let Err(e) = catalog.offer_plugins(now).await {
                tracing::warn!(code = %e.code, "the plugins' commands, settings and keys were not listed: {}", e.message);
            }
        }
        tokio::select! {
            changed = listings.changed() => {
                if changed.is_err() {
                    return;
                }
                offer = true;
            }
            changed = conflicts.changed() => {
                if changed.is_err() {
                    return;
                }
                books.set_conflicts(conflicts.borrow_and_update().clone());
                offer = false;
            }
            changed = interfaces.changed() => {
                if changed.is_err() {
                    return;
                }
                books.set_interfaces(interfaces.borrow_and_update().clone());
                offer = false;
            }
        }
    }
}

/// The host's listed tools as the tools service lists them: each
/// `<plugin>.<tool>`, owned by the plugin's address on `node`. The tools
/// of a plugin in `down` (its last incarnation stopped) are left out.
pub fn listed_tools(
    listings: &Listings,
    down: &BTreeSet<String>,
    node: &Address,
) -> Vec<h7_services_api::pb::tools::ToolInfo> {
    let mut out = Vec::new();
    for (plugin, l) in listings.iter() {
        if down.contains(plugin) {
            continue;
        }
        let Ok(owner) = node.child("plugin", plugin) else {
            continue;
        };
        for t in &l.tools {
            out.push(h7_services_api::pb::tools::ToolInfo {
                name: format!("{plugin}.{}", t.name),
                description: t.description.clone(),
                input_schema_json: t.input_schema_json.clone(),
                owner: owner.to_string(),
                model_doc: t.model_doc.clone(),
                confirm: t.confirm.clone(),
            });
        }
    }
    out
}

/// Lists the plugins' tools in the tools service at `at` now and after
/// each change of the host's listings or of the plugins that are down,
/// until the host is gone: a plugin the host can start has its tools
/// listed, a lazy one before it loads, and the tools of a removed or
/// stopped plugin go (plugin API v3 14.1). A refused tool is logged.
async fn feed_tools(
    mut listings: watch::Receiver<Listings>,
    mut down: watch::Receiver<BTreeSet<String>>,
    tools: Arc<h7_svc_tools::Tools>,
    at: Address,
    node: Address,
) {
    loop {
        let gone = down.borrow_and_update().clone();
        let now = listed_tools(&listings.borrow_and_update(), &gone, &node);
        match tools.sync_plugins(&at, now).await {
            Ok(refused) => {
                for (name, e) in refused {
                    tracing::warn!(tool = %name, "a plugin tool was not listed: {e}");
                }
            }
            Err(e) => tracing::warn!("the plugins' tools were not listed: {e}"),
        }
        let changed = tokio::select! {
            r = listings.changed() => r,
            r = down.changed() => r,
        };
        if changed.is_err() {
            return;
        }
    }
}

/// A pre-release build is `dev`, anything else `stable`.
pub fn channel(version: &str) -> &'static str {
    if version.contains('-') {
        "dev"
    } else {
        "stable"
    }
}

/// The host's own grant, minted by the node key: I0, every tool. `svc/plugins`
/// subscribes to any service's events for the plugins' event triggers, and
/// Plan 7 does not list those subscribe tools yet (Plan 10's note).
pub fn host_grant(core: &Core, lifetime: Duration) -> Result<Grant, ServerError> {
    let limits = Limits {
        owner: core.name.owner.clone(),
        tools: Tools::All,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: now_ms() / 1000 + lifetime.as_secs(),
    };
    let token =
        mint(&core.key, &limits).map_err(|e| ServerError::start("the plugin host grant", e))?;
    Ok(Grant::Token(Bytes::from(token.into_bytes())))
}

impl System for PluginsSystem {
    fn name(&self) -> &'static str {
        "plugins"
    }

    /// A plugin's refusals go to its log once, with the fix, and to
    /// server.log once; repeats are counted in its book.
    fn parts(&self, _at: &PartsCtx<'_>, parts: &mut Parts) -> Result<(), ServerError> {
        let inner = Arc::clone(&parts.audit);
        parts.audit = Arc::new(PluginAudit::new(inner, self.books.clone()));
        Ok(())
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        Some(Arc::new(PLUGINS_CLASSIFY))
    }

    fn derivers(&self, d: &mut Derivers) {
        d.add(Arc::new(PluginDeriver));
    }

    /// Plugins is last in `all()` and the chain folds in order, so this is the
    /// outermost sink: it turns the kernel's stop notice for `plugin/*` into
    /// one `h7/plugin_error` and passes every other notice on unchanged.
    fn wrap_notices(&self, _core: &Core, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        self.wrap(next)
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let started = self.start_host(ctx).await;
            if started.is_err() {
                self.undo();
            }
            started
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.undo();
            // With no host, no plugin runs its tools: they go.
            if let Some((tools, at)) = self.services.as_ref().and_then(|s| s.tools())
                && let Err(e) = tools.sync_plugins(&at, Vec::new()).await
            {
                tracing::warn!("the plugins' tools were not removed: {e}");
            }
        })
    }

    /// The plugins' intents go out through the gateway, and what windows
    /// say back comes in to the host.
    fn gateway_ready(&self, gateway: &Gateway) {
        let running = self.running();
        let Some(host) = running.host.as_ref() else {
            return;
        };
        host.set_intent_sink(Arc::new(GatewayIntents(gateway.clone())));
        gateway.set_intent_listener(Arc::new(HostIntents(Arc::downgrade(&host.intents()))));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use h7_kernel::Address;
    use h7_kernel::notice::Notice;

    #[test]
    fn a_pre_release_is_the_dev_channel() {
        assert_eq!(channel("0.6.0-rc.1"), "dev");
        assert_eq!(channel("0.6.0"), "stable");
    }

    #[derive(Default)]
    struct Seen(Mutex<Vec<Notice>>);

    impl NoticeSink for Seen {
        fn notice(&self, n: Notice) {
            self.0.lock().unwrap().push(n);
        }
    }

    #[test]
    fn a_notice_not_about_a_plugin_passes_through_once_unchanged() {
        let seen = Arc::new(Seen::default());
        let books = Books::default();
        let notices = PluginNotices::new(seen.clone(), books);
        let addr: Address = "h7://o/n/svc/notices".parse().unwrap();
        let n = Notice::new("h7/actor_failed", addr, "it failed", "try again");
        notices.notice(n.clone());
        assert_eq!(*seen.0.lock().unwrap(), vec![n]);
    }
}
