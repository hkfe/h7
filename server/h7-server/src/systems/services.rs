//! Plan 7's services, hosted by `h7-services-host`: one actor per service at
//! `<node>/svc/<key>`, each with its own narrow grant.
//!
//! The services are built once in `parts`, after the store is open, and the
//! classifier and `start` use those same instances: the Warden's I1 jail
//! sees the paths of every hosted call. Every schema service with calls is
//! hosted here except those in [`HOSTED_ELSEWHERE`]; a test holds that, so
//! a new schema service cannot be left unhosted.
//!
//! With the threads system's [`Shared`] parts, `usage` reads the caller's
//! tokens from the thread budgets ([`GrantTokens`]) and `backends` answers
//! helper calls through the node's helper queue ([`QueuedHelper`]), each on
//! the login of its thread ([`HelperLogins`]); without them (tests) they
//! take Plan 7's null forms (`NoBudgets`, `h7/backends_no_helper`). `tools`
//! runs plugin tools through the plugin host once it starts
//! ([`PluginToolRunner`]; plugin API v3 14.1). The schedule service fires
//! jobs on the wall clock from `start`; none fires until the plugin host
//! attaches itself as the jobs' owners. The context service has no
//! sources until the plugin host gives it its providers (plugin API v3
//! 23.3).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use bytes::Bytes;
use h7_backend_contract::{Backend, BackendManifest};
use h7_identity::{Level, Limits, Tools, VerifiedGrant, mint};
use h7_kernel::Address;
use h7_kernel::notice::NoticeSink;
use h7_kernel::store::BoxFuture;
use h7_kernel::{AddrPattern, Body, Grant, Kernel, Letter};
use h7_plugins_host::tools::PluginToolRunner;
use h7_services_api::pb::catalog as cat;
use h7_services_api::pb::usage::LimitsChangedEvent;
use h7_services_api::rt;
use h7_services_host::follow::Follower;
use h7_services_host::{
    HostClassify, HostConfig, Hosted, Subscriptions, now_ms, register, service_address,
};
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::Replicator;
use h7_statetree::traits::TreeRead;
use h7_statetree::value::Value;
use h7_svc_catalog::{
    AppendHook, Builtins, Catalog, CatalogDeriver, KeyBindings, PluginSettings, TomlSettings,
};
use h7_svc_workspace::WorkspaceBook;
use h7_threads::budgets::LogBudgets;
use h7_threads::limits::HelperQueue;
use h7_warden::{Action, Classify, budget_chain};
use prost::Message;

use super::helper_logins::HelperLogins;
use super::helpers::{HELPER_SLOTS, QueuedHelper, helper_askers};
use super::logins;
use super::plan_limits::PlanLimits;
use super::{System, SystemCtx, Tee, unknown};
use crate::error::ServerError;
use crate::node::{Core, Parts, PartsCtx};
use h7_svc_usage::PluginLedger;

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
    plan_limits: Arc<PlanLimits>,
    catalog: Arc<Catalog>,
    book: Arc<WorkspaceBook>,
    accounts: Arc<h7_svc_accounts::Accounts>,
    accounts_seen: h7_svc_accounts::Seen,
    home: PathBuf,
    /// The tools service and its address (`svc/tools`).
    tools: (Arc<h7_svc_tools::Tools>, Address),
    schedule: Arc<h7_svc_schedule::Schedule>,
}

/// What `start` registered and spawned, for `stop` to undo.
#[derive(Default)]
struct Running {
    kernel: Weak<Kernel>,
    patterns: Vec<AddrPattern>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// What the services share with the threads system (Plan 9): the budgets
/// the Warden and the thread actors charge, and the node's one helper
/// queue, whose waiting callers the limits keeper reports.
#[derive(Clone)]
pub struct Shared {
    pub budgets: Arc<LogBudgets>,
    pub helpers: Arc<HelperQueue>,
}

impl Shared {
    /// Empty budgets, and a helper queue sized by `[limits] helper_queue`
    /// and `helper_timeout_s`.
    pub fn new(limits: &h7_config::Limits) -> Shared {
        Shared {
            budgets: Arc::new(LogBudgets::new()),
            helpers: Arc::new(HelperQueue::from_limits(limits, HELPER_SLOTS)),
        }
    }
}

/// `usage.budget`'s `tokens_used`: what the caller's own grant level has
/// used (its turns, its finished children, its helper calls), as the
/// thread budgets count it.
pub struct GrantTokens(pub Arc<LogBudgets>);

impl h7_svc_usage::BudgetReader for GrantTokens {
    fn tokens_used(&self, grant: &VerifiedGrant) -> Option<u64> {
        // The chain is root first: the caller's own level is the last.
        let own = budget_chain(grant).last()?.key;
        Some(self.0.tokens_used(&own))
    }
}

#[derive(Default)]
pub struct ServicesSystem {
    /// The threads system's parts; `None` serves the null forms.
    shared: Option<Shared>,
    built: OnceLock<Built>,
    running: Mutex<Running>,
    /// The node's one event bus (Plan 10 decision 10): every hosted service
    /// and the plugin host share it.
    subs: Arc<Subscriptions>,
    /// The replicator, once the spine made it: the append hooks of the
    /// catalog and the notices tell it of each entry ([`tells`]).
    replicator: Arc<OnceLock<Replicator>>,
    /// The tools service's runner: the plugins system gives it the plugin
    /// host's tool registry when the host starts.
    tool_runner: Arc<PluginToolRunner>,
    /// The context service: the plugins system gives it the plugin host's
    /// providers when the host starts.
    context: Arc<h7_svc_context::Context>,
}

/// Tells the replicator, once there is one, of an append to a log that a
/// service writes past the kernel's store, which would have told it.
fn tells(replicator: Arc<OnceLock<Replicator>>) -> AppendHook {
    Arc::new(move |log| {
        if let Some(r) = replicator.get() {
            r.appended(log);
        }
    })
}

/// The workspace book as the threads service names a thread's folder a
/// workspace: the folder the person starts a thread in becomes one, so
/// plugins (git status, /dispatch, /wt) can reach it.
struct BookFolders(Arc<WorkspaceBook>);

impl h7_svc_threads::Folders for BookFolders {
    fn adopt(&self, folder: &std::path::Path) {
        let home = std::env::home_dir();
        match self.0.adopt(folder, home.as_deref()) {
            Ok(Some(handle)) => {
                tracing::info!("{} is now the workspace {handle}", folder.display())
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("{} did not become a workspace: {e}", folder.display()),
        }
    }
}

/// The threads service's summary fields, from each Thread node of the
/// state tree (contract spec 8.3). Before the spine made the replicator,
/// there are none.
struct TreeSummaries(Arc<OnceLock<Replicator>>);

impl h7_svc_threads::Summaries for TreeSummaries {
    fn summary(&self, thread: &str) -> Option<h7_svc_threads::Summary> {
        let addr: Address = thread.parse().ok()?;
        let tree = self.0.get()?.read();
        if !tree.exists(&addr) {
            return None;
        }
        let text = |prop: &str| match tree.get(&addr, prop) {
            Some(Value::Str(s)) => Some(s.clone()),
            _ => None,
        };
        Some(h7_svc_threads::Summary {
            title: text("title"),
            state: match tree.get(&addr, "state") {
                Some(Value::I64(n)) => i32::try_from(*n).ok(),
                _ => None,
            },
            cwd: text("cwd"),
            pinned: match tree.get(&addr, "pinned") {
                Some(Value::Bool(b)) => Some(*b),
                _ => None,
            },
        })
    }
}

/// Schema services with calls that another part of the server answers,
/// and who. Every other schema service with calls is hosted here.
pub const HOSTED_ELSEWHERE: &[(&str, &str)] = &[
    ("commands", "the commands system, at svc/commands"),
    ("debug", "the debug system (h7 debug's tap), at svc/debug"),
    ("plugins", "the plugins system (Plan 10), at svc/plugins"),
    ("plugin", "each plugin actor, at plugin/<name>"),
    (
        "thread",
        "each thread actor, at thread/<id> (the threads system)",
    ),
    ("gateway", "the gateway, at gateway/main"),
    (
        "prompt",
        "the actor that asked the prompt; the gateway's prompt desk sends it the reply",
    ),
];

/// The plugin settings files the catalog reads and writes. A save through
/// `catalog.set` also goes to the node's subscribers as
/// `config.plugin_settings_saved`, as a save through the config service
/// does, so a running plugin gets its new `Settings` values either way.
struct SavedSettings {
    files: TomlSettings,
    home: PathBuf,
    /// Weak, as in the config service: the Warden's classifier holds the
    /// catalog, and the bus holds the router.
    subs: Weak<Subscriptions>,
    /// `svc/config`: where the event comes from.
    config: Address,
}

impl PluginSettings for SavedSettings {
    fn load(&self, plugin: &str) -> Result<BTreeMap<String, String>, rt::ServiceError> {
        self.files.load(plugin)
    }

    fn save(
        &self,
        plugin: &str,
        id: &str,
        value: &str,
        kind: cat::OptionKind,
        list: bool,
    ) -> Result<(), rt::ServiceError> {
        self.files.save(plugin, id, value, kind, list)?;
        let file = self.home.join("plugins").join(plugin).join("settings.toml");
        let rev = std::fs::read(file)
            .map(|b| h7_svc_config::rev_of(&b))
            .unwrap_or_default();
        let ev = h7_services_api::pb::config::PluginSettingsSavedEvent {
            plugin: plugin.to_owned(),
            rev,
        };
        if let Some(subs) = self.subs.upgrade() {
            subs.publish(&self.config, "plugin_settings_saved", &ev.encode_to_vec());
        }
        Ok(())
    }
}

/// The manifests of the backends this build ships, for the `backends`
/// catalog. The binary names the agents (spec 15, I4).
pub fn backend_manifests() -> Result<Vec<BackendManifest>, ServerError> {
    let claude = h7_backend_claude::ClaudeBackend::new()
        .map_err(|e| ServerError::start("the claude backend", e))?;
    let codex = h7_backend_codex::CodexBackend::new()
        .map_err(|e| ServerError::start("the codex backend", e))?;
    let acp =
        h7_backend_acp::AcpBackend::new().map_err(|e| ServerError::start("the acp backend", e))?;
    let gemini = h7_backend_acp::AcpBackend::gemini()
        .map_err(|e| ServerError::start("the gemini backend", e))?;
    let opencode = h7_backend_acp::AcpBackend::opencode()
        .map_err(|e| ServerError::start("the opencode backend", e))?;
    Ok(vec![
        claude.manifest().clone(),
        codex.manifest().clone(),
        acp.manifest().clone(),
        gemini.manifest().clone(),
        opencode.manifest().clone(),
    ])
}

/// The `backends` catalog: the build's backends with the model lists
/// installed plugins ship, then each preset a plugin ships that the
/// person agreed to run, listed with `source = "plugin:<name>"` (plugin
/// API v3 V2.8). Read once, when the server starts.
pub fn backend_catalog(home: &Path) -> Result<h7_backend_services::ManifestCatalog, ServerError> {
    use h7_backend_services::{mark_models, plugin_info};
    let offered = h7_plugins_host::backends::offered(home);
    let mut manifests = backend_manifests()?;
    let added: Vec<_> = (manifests.iter_mut())
        .map(|m| offered.add_models(m))
        .collect();
    let mut catalog = h7_backend_services::catalog(&manifests);
    // A model a plugin's list adds says which plugin.
    for (info, added) in catalog.0.0.iter_mut().zip(&added) {
        for (plugin, ids) in added {
            mark_models(info, plugin, ids);
        }
    }
    let taken: Vec<&str> = manifests.iter().map(|m| m.backend.id.as_str()).collect();
    for (plugin, preset) in offered.presets_without(&taken) {
        let mut m = preset.manifest.clone();
        let added = offered.add_models(&mut m);
        let mut info = plugin_info(&m, plugin);
        for (by, ids) in &added {
            mark_models(&mut info, by, ids);
        }
        catalog.0.0.push(info);
    }
    Ok(catalog)
}

/// Claude Code's folder, for the history service: `CLAUDE_CONFIG_DIR`, else
/// `~/.claude`. Read only, and only when a client calls `history`.
fn claude_dir() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => std::env::home_dir().unwrap_or_default().join(".claude"),
    }
}

/// The tools a service calls other actors with; every service not named calls out with none.
pub fn tools_of(key: &str) -> &'static [&'static str] {
    match key {
        "threads" => &["thread:init"],
        // A thread's pick (`catalog.select`) is applied through the
        // thread's own set_route, set_mode and set_effort. A pick of
        // another account needs accounts:use too: the catalog checks its
        // caller holds it before it asks the thread.
        "catalog" => &["thread:control", "accounts:use"],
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

    /// The services over the threads system's budgets and helper queue.
    pub fn with_shared(shared: Shared) -> ServicesSystem {
        ServicesSystem {
            shared: Some(shared),
            ..ServicesSystem::default()
        }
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

    /// The log followers of search, usage and plan limits; the
    /// threads system chains them into Plan 9's append hook.
    pub fn followers(&self) -> Vec<Arc<Follower>> {
        self.built
            .get()
            .map(|b| b.followers.clone())
            .unwrap_or_default()
    }

    /// The workspace book, once `parts` opened it: plugins call into the
    /// person's workspaces through it (G6).
    pub fn workspaces(&self) -> Option<Arc<WorkspaceBook>> {
        self.built.get().map(|b| b.book.clone())
    }

    /// What each backend and account last said of its plan's limits, once
    /// `parts` built it.
    pub fn plan_limits(&self) -> Option<Arc<PlanLimits>> {
        self.built.get().map(|b| b.plan_limits.clone())
    }

    /// The catalog service, once `parts` built it: the server offers each
    /// backend's provider through it.
    pub fn catalog(&self) -> Option<Arc<Catalog>> {
        self.built.get().map(|b| b.catalog.clone())
    }

    /// The tools service and its address, once `parts` built it: the
    /// plugins system lists the plugins' tools in it.
    pub fn tools(&self) -> Option<(Arc<h7_svc_tools::Tools>, Address)> {
        self.built.get().map(|b| b.tools.clone())
    }

    /// The tools service's runner, for the plugins system to give the
    /// plugin host's tool registry to.
    pub fn tool_runner(&self) -> Arc<PluginToolRunner> {
        self.tool_runner.clone()
    }

    /// The context service, for the plugins system to give the plugin
    /// host's providers to.
    pub fn context(&self) -> Arc<h7_svc_context::Context> {
        self.context.clone()
    }

    /// The schedule service, once `parts` built it: the plugins system
    /// attaches the plugin host to it and clears an uninstalled plugin's jobs.
    pub fn schedule(&self) -> Option<Arc<h7_svc_schedule::Schedule>> {
        self.built.get().map(|b| b.schedule.clone())
    }

    /// Every service this system hosts (a new schema service adds its
    /// constructor here, and a follower if it reads thread logs).
    fn build(
        at: &PartsCtx<'_>,
        book: Arc<WorkspaceBook>,
        replicator: Arc<OnceLock<Replicator>>,
        subs: Arc<Subscriptions>,
        shared: Option<&Shared>,
        tool_runner: Arc<PluginToolRunner>,
        context: Arc<h7_svc_context::Context>,
    ) -> Result<Built, ServerError> {
        let store = at.store.clone();
        let tools_at = service_address(at.node, "tools")
            .map_err(|e| ServerError::start("the tools service", e))?;
        let tools = Arc::new(h7_svc_tools::Tools::new(store.clone(), tool_runner));
        let schedule = Arc::new(
            h7_svc_schedule::Schedule::new(
                store.clone(),
                at.node,
                Arc::new(h7_svc_schedule::SystemClock),
            )
            .map_err(|e| ServerError::start("the schedule service", e))?,
        );
        let config_at = service_address(at.node, "config")
            .map_err(|e| ServerError::start("the config service", e))?;
        let hook = tells(replicator.clone());
        let catalog = Arc::new(
            Catalog::new(
                at.node,
                store.clone(),
                builtins(),
                Arc::new(SavedSettings {
                    files: TomlSettings::new(at.home.to_path_buf()),
                    home: at.home.to_path_buf(),
                    subs: Arc::downgrade(&subs),
                    config: config_at,
                }),
                Some(hook.clone()),
            )
            .map_err(|e| ServerError::start("the catalog", e))?
            // The person's config.toml [keys]. A folder's unbinds need a
            // folder; the catalog's lists are the server's, so none yet.
            .with_keys(KeyBindings {
                user: at.booted.config.keys().bind.clone(),
                folder: Vec::new(),
            }),
        );
        let config = Arc::new(at.booted.config.clone());
        let search_feed = Follower::new(
            at.node.clone(),
            store.clone(),
            h7_svc_search::SearchSink::new(store.clone()),
        );
        let usage_feed = Follower::new(
            at.node.clone(),
            store.clone(),
            h7_svc_usage::UsageSink::new(store.clone()),
        );
        let usage_at = service_address(at.node, "usage")
            .map_err(|e| ServerError::start("the usage service", e))?;
        // Weak: the subscriptions hold the node, and the node its services
        // with the store in them, which must close when the server stops.
        let weak = Arc::downgrade(&subs);
        let plan_limits = Arc::new(PlanLimits::new(store.clone()).telling(move || {
            if let Some(subs) = weak.upgrade() {
                let event = LimitsChangedEvent {}.encode_to_vec();
                subs.publish(&usage_at, "limits_changed", &event);
            }
        }));
        let limits_feed = Follower::new(at.node.clone(), store.clone(), plan_limits.clone());
        let threads = h7_svc_threads::Threads::new(store.clone())
            .map_err(|e| ServerError::start("the threads service", e))?
            .with_summaries(Arc::new(TreeSummaries(replicator.clone())))
            .with_folders(Arc::new(BookFolders(book.clone())));
        let mut backends = backend_catalog(at.home)?;
        // Each entry says whether config.toml turns it on (as in 0.5).
        let switches = crate::backend_switch::Switches::read(at.home);
        for info in &mut backends.0.0 {
            switches.mark(info);
        }
        let backends = Arc::new(backends);
        let history: Arc<dyn h7_svc_history::HistorySource> =
            Arc::new(h7_backend_services::ClaudeHistory::new(claude_dir()));
        type Helping = (
            Arc<dyn h7_svc_backends::Helper>,
            Arc<dyn h7_svc_backends::Logins>,
        );
        let (budget_reader, helper): (Arc<dyn h7_svc_usage::BudgetReader>, Option<Helping>) =
            match shared {
                Some(shared) => {
                    let vault = Arc::new(super::threads::vault(at.home)?);
                    // Its own handle on the accounts: every check reads the
                    // file, as the threads' does.
                    let on = h7_threads::logins::Logins::open(at.home, std::env::vars_os());
                    let on = Arc::new(HelperLogins::new(store.clone(), on, backend_manifests()?));
                    let helper = QueuedHelper::new(
                        shared.helpers.clone(),
                        helper_askers(on.clone(), vault, at.home.to_path_buf())?,
                        shared.budgets.clone(),
                    )
                    .with_plan_limits(plan_limits.clone())
                    .with_ledger(Arc::new(
                        PluginLedger::new(store.clone(), at.node)
                            .map_err(|e| ServerError::start("the plugin usage ledger", e))?,
                    ));
                    (
                        Arc::new(GrantTokens(shared.budgets.clone())),
                        Some((Arc::new(helper), on)),
                    )
                }
                None => (Arc::new(h7_svc_usage::NoBudgets), None),
            };
        let accounts = logins::accounts(at.home)?;
        // Before the server runs: what is changed from now on is told.
        let accounts_seen = accounts.seen(None);
        let hosted: Vec<Arc<dyn Hosted>> = vec![
            Arc::new(h7_svc_workspace::Workspace::new(book.clone())),
            Arc::new(h7_svc_files::Files::guarded(logins::shield(at.home))),
            Arc::new(h7_svc_exec::Exec),
            Arc::new(h7_svc_git::Git),
            Arc::new(
                h7_svc_net::Net::new().with_secrets(at.home.join(super::threads::SECRETS_FILE)),
            ),
            Arc::new(h7_svc_search::Search::new(
                store.clone(),
                search_feed.clone(),
            )),
            Arc::new(threads),
            accounts.clone(),
            Arc::new(h7_svc_approvals::Approvals::new(store.clone())),
            Arc::new(h7_svc_notices::Notices::new(store.clone()).with_hook(hook.clone())),
            Arc::new(
                h7_svc_config::Configuration::new(config, at.home.to_path_buf(), store.clone())
                    .with_subs(&subs),
            ),
            tools.clone(),
            context,
            Arc::new(h7_svc_secrets::Secrets::new(
                at.home.join(super::threads::SECRETS_FILE),
            )),
            Arc::new(h7_svc_notify::Notify::from_env()),
            Arc::new(h7_svc_problems::Problems::new()),
            Arc::new(h7_svc_activity::ActivityService::new(Arc::new(
                h7_svc_activity::DiscordSink::start_h7(),
            ))),
            Arc::new(h7_svc_storage::Storage::new(store.clone())),
            schedule.clone(),
            Arc::new(
                h7_svc_history::History::new(vec![history]).with_opener(Arc::new(
                    crate::open_chat::StoredChats::new(
                        store.clone(),
                        claude_dir(),
                        hook,
                        replicator,
                    ),
                )),
            ),
            Arc::new(
                h7_svc_usage::Usage::new(store, budget_reader).with_limits(plan_limits.clone()),
            ),
            Arc::new(h7_svc_backends::Backends::new(backends, helper)),
            catalog.clone(),
        ];
        Ok(Built {
            hosted,
            followers: vec![search_feed, usage_feed, limits_feed],
            plan_limits,
            catalog,
            book,
            accounts,
            accounts_seen,
            home: at.home.to_path_buf(),
            tools: (tools, tools_at),
            schedule,
        })
    }
}

/// The setting for what follows a finished thought's line in a client's
/// chat (0.5's `thinking` plugin, now drawn by the clients themselves,
/// spec 9.3): `visible`, the thought's first words, or `off`.
pub const THINKING_SUMMARY: &str = "thinking.summary";

/// The setting for reduced motion (0.5's `motion` plugin's `reduced`, now
/// the clients' own, spec 9.6): `"true"` holds every animation, plugin UI
/// motion presets included, on its still frame.
pub const MOTION_REDUCED: &str = "motion.reduced";

/// The settings H7 itself offers: the ones clients read for what they
/// draw, `seed_fill` and `context/max_per_turn`.
fn builtin_settings() -> Vec<cat::Option> {
    let choice = |value: &str, label: &str, help: &str| cat::Choice {
        value: value.to_owned(),
        label: label.to_owned(),
        help: help.to_owned(),
        risk: None,
    };
    let summary = cat::Option {
        id: THINKING_SUMMARY.to_owned(),
        label: "Thinking summary".to_owned(),
        help: "What follows \"thought for 7s\" in the chat: the thought's first words, or nothing."
            .to_owned(),
        kind: cat::OptionKind::Choice as i32,
        choices: vec![
            choice(
                "visible",
                "The first words",
                "The first words of the thought, as it said them.",
            ),
            choice(
                "off",
                "Only the duration",
                "Only how long the model thought.",
            ),
        ],
        value: None,
        default: Some("visible".to_owned()),
        enabled: true,
        reason: None,
        source: "builtin".to_owned(),
        list: None,
        secret: None,
        origin: None,
        layers: Vec::new(),
    };
    let reduced = cat::Option {
        id: MOTION_REDUCED.to_owned(),
        label: "Reduced motion".to_owned(),
        help: "Hold every animation on its still frame: no spinners turning, no pulses, no sweeps."
            .to_owned(),
        kind: cat::OptionKind::Toggle as i32,
        choices: Vec::new(),
        value: None,
        default: Some("false".to_owned()),
        enabled: true,
        reason: None,
        source: "builtin".to_owned(),
        list: None,
        secret: None,
        origin: None,
        layers: Vec::new(),
    };
    // How much of a new model's window a moved thread's history may fill
    // (routes spec 7.3), and how many context items the agent may fetch
    // in a turn (plugin API v3 23.3). `claude_session_file` is
    // config-only, not listed.
    vec![
        summary,
        reduced,
        h7_svc_catalog::seed_fill(),
        h7_svc_catalog::max_per_turn(),
    ]
}

/// What H7 itself offers the catalog: the built-in commands (spec 12), in
/// `/help` order, with their usage, and its own settings.
pub fn builtins() -> Builtins {
    let commands = h7_commands::builtin::COMMANDS
        .iter()
        .map(|b| {
            let args_hint = b
                .usage
                .strip_prefix('/')
                .and_then(|u| u.strip_prefix(b.name))
                .unwrap_or("")
                .trim()
                .to_owned();
            cat::Command {
                name: b.name.to_owned(),
                description: b.summary.to_owned(),
                takes_args: Some(!args_hint.is_empty()),
                args_hint,
                source: "builtin".to_owned(),
                usage: Some(b.usage.to_owned()),
                needs_thread: b.needs_thread.then_some(true),
                arg_option: b.arg_option.map(str::to_owned),
                shadowed_by: None,
                args: Vec::new(),
                aliases: Vec::new(),
                category: None,
                hidden: None,
            }
        })
        .collect();
    Builtins {
        commands,
        settings: builtin_settings(),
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
        let built = ServicesSystem::build(
            at,
            book,
            self.replicator.clone(),
            self.subs(),
            self.shared.as_ref(),
            self.tool_runner.clone(),
            self.context.clone(),
        )?;
        if self.built.set(built).is_err() {
            return Err(ServerError::start("the services", Misuse::PartsTwice));
        }
        Ok(())
    }

    fn classify(&self, _core: &Core) -> Option<Arc<dyn Classify<Body>>> {
        let built = self.built.get()?;
        Some(Arc::new(HostedClassify::new(&built.hosted)))
    }

    /// The catalog log shapes `catalog/main`, its providers and models, and
    /// each thread's selection.
    fn derivers(&self, d: &mut Derivers) {
        d.add(Arc::new(CatalogDeriver));
    }

    fn wrap_notices(&self, core: &Core, next: Arc<dyn NoticeSink>) -> Arc<dyn NoticeSink> {
        let Ok(log) = service_address(&core.node, h7_svc_notices::KEY) else {
            return next;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return next;
        };
        let sink = h7_svc_notices::NoticesSink::new(core.store.clone(), log, handle)
            .with_hook(tells(self.replicator.clone()));
        Arc::new(Tee(Arc::new(sink), next))
    }

    fn start<'a>(&'a self, ctx: &'a SystemCtx<'a>) -> BoxFuture<'a, Result<(), ServerError>> {
        Box::pin(async move {
            let mut started = self.start_all(ctx);
            if started.is_ok() {
                started = self.publish(ctx).await;
            }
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
        let at = service_address(&ctx.core.node, h7_svc_accounts::KEY)
            .map_err(|e| ServerError::start("the accounts service", e))?;
        let tell = logins::tell(at, subs, ctx.notices.clone());
        // One task, so that an older list never comes last.
        let changed = Arc::new(tokio::sync::Notify::new());
        changed.notify_one();
        let named = logins::name_accounts(&built.home, built.catalog.clone(), changed.clone());
        running.tasks.push(tokio::spawn(named));
        let tell = move |changes: &[h7_svc_accounts::Change]| {
            tell(changes);
            changed.notify_one();
        };
        let watch = built
            .accounts
            .clone()
            .watch(built.accounts_seen.clone(), tell);
        running.tasks.push(tokio::spawn(watch));
        running
            .tasks
            .push(tokio::spawn(built.schedule.clone().run()));
        Ok(())
    }

    /// Hooks the catalog to the replicator and writes its merged lists if
    /// they changed (the builtins may have). The replicator is told of the
    /// catalog and notices logs once, so a tree restored without them
    /// catches up.
    async fn publish(&self, ctx: &SystemCtx<'_>) -> Result<(), ServerError> {
        let Some(built) = self.built.get() else {
            return Err(ServerError::start("the services", Misuse::StartBeforeParts));
        };
        let _ = self.replicator.set(ctx.replicator.clone());
        built
            .catalog
            .publish()
            .await
            .map_err(|e| ServerError::start("the catalog", e))?;
        ctx.replicator.appended(built.catalog.log());
        // The log keeps plugin tools from the last run. None runs until
        // the plugin host starts and lists them again, so they go.
        let (tools, at) = &built.tools;
        if let Err(e) = tools.sync_plugins(at, Vec::new()).await {
            tracing::warn!("the plugins' tools from the last run were not removed: {e}");
        }
        // A notice raised while the server came up had no replicator to tell.
        if let Ok(log) = service_address(&ctx.core.node, h7_svc_notices::KEY) {
            ctx.replicator.appended(&log);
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
    fn only_threads_and_the_catalog_call_out() {
        assert_eq!(tools_of("threads"), &["thread:init"]);
        assert_eq!(tools_of("catalog"), &["thread:control", "accounts:use"]);
        for key in ["files", "search", "notices", "backends", "unknown"] {
            assert!(tools_of(key).is_empty(), "{key}");
        }
    }
}
