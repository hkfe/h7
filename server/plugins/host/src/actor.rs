//! One supervised kernel actor per plugin (decisions 4, 6, 8, 10, 12).
//!
//! Only the actor appends to the plugin's log, and every entry carries
//! `taint::PLUGIN` (spec 8). The pump sends envelopes and posts the
//! incarnation's wake letters; it never appends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_errors::{Code, Coded, codes};
use h7_identity::Keypair;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::store::{BoxFuture, NewEntry};
use h7_kernel::{
    ActorFault, Address, Behaviour, Body, Ctx, Factory, Grant, Kind, Letter, MsgId, taint,
};
use h7_plugins_runtime::error::{DEP_MISSING, PLUGIN_ERROR, UNAVAILABLE};
use h7_plugins_runtime::faults::{FaultBook, Level, Refusal, Stopped, Verdict};
use h7_plugins_runtime::outbox::{self, CallId, OUTBOX, Outbox};
use h7_plugins_runtime::rt::{
    About, Answer, Budgets, DEFAULT_HEAP, Entry, Fault, Pool, VmConfig, check_heap,
};
use h7_plugins_runtime::scrub::redact;
use h7_plugins_runtime::ui::intent::{self, AskOutcome};
use h7_plugins_runtime::{bridge, exports, future, health, hooks, loader, tasks, tools, ui};
use h7_services_api::pb::common::{Call, Event, Reply, StreamClose, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{
    AskPageRequest, CommandReply, CommandRequest, CompleteRequest, ExportsReply, HealthReply,
    InvokeReply, InvokeRequest, KeyReply, KeyRequest, UiEventReply, UiEventRequest,
};
use h7_services_api::pb::plugins::{
    self as plugins_pb, HealthSetEvent, RefusedEvent, StartedEvent, StoppedEvent,
};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::threads::{AppendedEvent, ThreadEvent};
use h7_services_api::problem;
use h7_services_api::rt::{self, ServiceError};
use prost::Message;

use crate::books::{Books, Unhandled};
use crate::catalog::{self, Uses};
use crate::grant::{mint_for, renew_after};
use crate::language::{SelfInfo, language};
use crate::manifest::{Manifest, code_dir};
use crate::pump::{
    Answers, Pending, Pump, PumpParts, Waiting, call_body, letter, lock, send_waiting,
};
use crate::redact::LogRedact;
use crate::settings::{self, SettingsBook};
use crate::ui::{
    Asks, BROADCAST_TIERS, Callers, Intents, OpenAsk, Owed, PICKER, UiChange, UiSink, UiWriter,
    stamp, stopped_reply,
};
use crate::workspaces::{Consents, WorkspaceFinder, WorkspaceGrants};

/// How long a turn that left work behind waits before it runs again.
pub const FRAME: Duration = Duration::from_millis(33);
/// `h7/needs_migrate` (Task 5's `BUILTIN` entry).
pub const NEEDS_MIGRATE: Code = codes::MANIFEST_NEEDS_MIGRATE;
/// `h7/plugin_unknown` (Task 9's schema).
pub const PLUGIN_UNKNOWN: Code = codes::PLUGIN_UNKNOWN;
/// `h7/plugin_ui_unknown` (`plugin.ui_event`, spec 9.6).
pub const PLUGIN_UI_UNKNOWN: Code = codes::PLUGIN_UI_UNKNOWN;
/// The tries a reply owed at stop gets while the caller is busy.
const STOP_REPLY_TRIES: u32 = 3;

/// Tells the replicator that `addr`'s log grew.
pub type Appended = Arc<dyn Fn(&Address) + Send + Sync>;

/// Sees every entry a plugin appends, after [`Appended`]: (plugin, kind,
/// payload). The plugin host publishes `plugins.started` and
/// `plugins.stopped` to the `plugins` service's subscribers through it.
pub type Life = Arc<dyn Fn(&Address, &str, &[u8]) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Registry,
    Dev,
}

#[derive(Clone)]
pub struct PluginSpec {
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub origin: Origin,
    pub tier: &'static str,
    /// What the person agreed to (contract spec 7.4), and whether they
    /// may be asked for the rest. Every plugin reads their workspaces.
    pub consents: Consents,
}

/// What every plugin actor of a node shares: the plugin host's state.
pub struct Shared {
    pub owner: String,
    pub key: Arc<Keypair>,
    pub pool: Arc<Pool>,
    pub budgets: Budgets,
    pub plugin_agents: u32,
    pub specs: Arc<RwLock<BTreeMap<String, PluginSpec>>>,
    pub books: Books,
    pub appended: Appended,
    /// The host's hook on appended entries (`|_, _, _| {}` in tests).
    pub life: Life,
    pub about: About,
    /// `grant::GRANT_LIFETIME` outside tests.
    pub grant_lifetime: Duration,
    /// The node's workspaces, for calls that need one (G6).
    pub workspaces: Arc<dyn WorkspaceFinder>,
    /// Where the plugins' UI mounts and accents go (spec 9.6).
    pub ui: Arc<dyn UiSink>,
    /// `<home>/secrets.toml`, where the plugins' secret settings are
    /// (`None` in tests: every secret setting reads as unset).
    pub secrets_file: Option<PathBuf>,
    /// Each running plugin's `Settings` values, and the home their files
    /// are read from.
    pub settings: Arc<SettingsBook>,
    /// Asks the person for a scope the first time a plugin needs it
    /// (`first_use`).
    pub first_use: Arc<dyn crate::first_use::FirstUse>,
    /// Where intents go, and the plugins that hear what windows say back
    /// (contract spec 5.5).
    pub intents: Arc<Intents>,
    /// Where a plugin's own notices go, such as handlers that do not
    /// match its manifest (contract spec 8.6).
    pub notices: Arc<dyn NoticeSink>,
    /// Who holds each hook point (plugin API v3 8.3).
    pub hooks: Arc<crate::hooks::HookRegistry>,
    /// Where `Hooks:Coverage` reads how much each point sees on a
    /// thread's backend (plugin API v3 8.6).
    pub coverage: Arc<dyn hooks::CoverageOf>,
    /// The running plugins that give tools (plugin API v3 14.1).
    pub tools: Arc<crate::tools::ToolRegistry>,
    /// The running plugins that have a health() (plugin API v3 16.3).
    pub health: Arc<crate::health::HealthRegistry>,
    /// The running plugins that declare jobs (plugin API v3 23.5).
    pub jobs: Arc<crate::schedule::JobRegistry>,
    /// The running plugins that provide context sources (plugin API v3
    /// 23.3).
    pub context: Arc<crate::context::ContextRegistry>,
    /// Where typed thread events read their entries and the Thread
    /// node (plugin API v3 8.5): none until the server sets one.
    pub threads: crate::events::Threads,
}

/// The incarnation's own wake letters (Plan 1B decision 12).
#[derive(Debug, Clone, PartialEq)]
pub enum Wake {
    /// A `Tasks` timer is due.
    Timer(CallId),
    /// The frame after a turn that left work behind.
    Frame,
    /// Mint the grant again.
    Renew,
    /// The host changed some `Settings` values: fire `Settings.Changed`.
    Settings,
    /// A mount (a panel's among them) or an accent changed (spec 9.6).
    /// `seq` numbers the pump's UI wakes in the order the VM sent them:
    /// wake letters are separate timers and may arrive out of order, so
    /// the incarnation's `UiWriter` drops an older one.
    Ui { seq: u64, change: UiChange },
    /// Writes that waited for the plugin's UI write limit may go now.
    UiFlush,
    /// The 60 s a pending reply may take are up (contract spec 5.4).
    ReplyDue(String),
    /// An ask ended without an answer from the prompt desk.
    AskEnded { call: CallId, outcome: AskOutcome },
    /// Ask `.0` (its prompt id) is past its deadline and grace: if it is
    /// still open, the host ends it as timed out.
    AskDue(String),
    /// A window declined an intent of this plugin.
    Declined {
        intent: String,
        reason: String,
        detail: String,
    },
    /// A window could not read this plugin's output (`diagnostics.report`):
    /// the line for its log, not yet redacted.
    Reported(String),
    /// A window drew its own picker because this plugin's was slow to
    /// draw an open ask (`ui::PICKER_FAULT`): a fault, counted like an
    /// error it raised, if the plugin provides `picker`. The line for its
    /// log, not yet redacted.
    Fault(String),
    /// The person closed this plugin's mount in a window.
    ViewClosed(String),
    /// A window's session ended (its client address).
    WindowGone(String),
    /// Run the hook call the registry numbered so (plugin API v3 8.3).
    Hook(u64),
    /// Run the tool call the registry numbered so (plugin API v3 14.1).
    Tool(u64),
    /// The tool call numbered so ran past its timeout: stop its handler.
    ToolStop(u64),
    /// Time to run health() again (plugin API v3 16.3): after load, then
    /// every `health::EVERY`.
    HealthDue,
    /// Run the health() run the registry numbered so.
    Health(u64),
    /// The health() run numbered so ran past its deadline: stop it.
    HealthStop(u64),
    /// What a health() run gave, when it changed: the node gets it.
    HealthSeen(crate::health::Checked),
    /// Run the job run the registry numbered so (plugin API v3 23.5).
    Job(u64),
    /// Job run `.0` passed its deadline: stop its handler.
    JobExpired(u64),
    /// Run the context search or fetch the registry numbered so (plugin
    /// API v3 23.3).
    Context(u64),
    /// The context call numbered so ran past its deadline: stop its
    /// handler.
    ContextStop(u64),
}

/// Wakes incarnation `inc`, whose context is `ctx`, to fire
/// `Settings.Changed` for the values the host changed.
pub(crate) fn wake_settings(ctx: &Ctx, inc: u64) {
    let _ = ctx.timer_after(
        Duration::ZERO,
        Body::local(Stamped {
            inc,
            wake: Wake::Settings,
        }),
    );
}

/// A wake letter with the stamp of the incarnation that set it: a letter
/// still queued when the incarnation ends never reaches the next (D4).
#[derive(Debug)]
pub(crate) struct Stamped {
    pub inc: u64,
    pub wake: Wake,
}

/// Stamps only need to be unique within the process.
static INCARNATION: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct PluginStopped(String);

pub struct PluginFactory {
    pub shared: Arc<Shared>,
}

impl Factory for PluginFactory {
    fn make(&self, addr: &Address) -> Box<dyn Behaviour> {
        Box::new(PluginActor {
            shared: Arc::clone(&self.shared),
            name: addr.id().unwrap_or_default().to_string(),
            inc: INCARNATION.fetch_add(1, Ordering::Relaxed),
            live: None,
            trace: None,
        })
    }
}

/// What a running incarnation holds; `None` before boot and after stop.
/// Whoever takes it frees it with [`PluginActor::release`]: `stop`, or
/// `Drop` when the kernel drops the behaviour without a stop (a park, a
/// panic, a store fault; review I1).
struct Live {
    /// The incarnation's context, for the letters `Drop` still sends.
    ctx: Ctx,
    vm: h7_plugins_runtime::rt::VmHandle,
    pump: Pump,
    /// Shared with the pump: set when this incarnation stops.
    stopped: Arc<AtomicBool>,
    pending: Pending,
    answers: Answers,
    uses: Uses,
    frame_armed: bool,
    /// The incarnation's mounts and accents in the state tree.
    ui: UiWriter,
    /// A `UiFlush` wake is set.
    ui_armed: bool,
    /// The caller tokens its calls carried: the only ones it may address.
    callers: Callers,
    /// Its asks whose Prompt nodes are open.
    asks: Asks,
    /// The pending replies it still owes.
    owed: Owed,
    /// Its `Threads.Events` connections (shared with the pump).
    events: Arc<crate::events::Book>,
    /// It has a `src/health.luau` (plugin API v3 16.3).
    health: bool,
}

pub struct PluginActor {
    shared: Arc<Shared>,
    name: String,
    inc: u64,
    live: Option<Live>,
    /// The request the letter being handled is part of: the calls its VM
    /// jobs make carry it (contract spec 8.5).
    trace: Option<MsgId>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A refusal row as `plugins.Refusal`: the fix is the scope hint.
pub(crate) fn refusal_pb(r: &Refusal) -> plugins_pb::Refusal {
    plugins_pb::Refusal {
        tool: r.tool.clone(),
        code: r.code.clone(),
        count: r.count,
        scope_hint: r.fix.clone(),
        first_ms: r.first_ms,
        last_ms: r.last_ms,
    }
}

/// The `h7/plugin_refused` notice's words: the refusal and the author's
/// fix. The person's next step is the code's own.
fn refused_detail(name: &str, r: &Refusal) -> String {
    format!(
        "{name} was refused {} ({}); the author's fix: {}",
        r.tool, r.code, r.fix
    )
}

/// A VM job's answer; a dropped answer means the pool lost the VM.
async fn ask<R>(rx: Answer<Result<R, Fault>>) -> Result<R, Fault> {
    rx.await.unwrap_or(Err(Fault::Dead))
}

/// The body's bytes: wire bytes, or a local prost value.
fn bytes_of<T: Message + Default + 'static>(body: &Body) -> Option<Vec<u8>> {
    match body {
        Body::Wire(b) => Some(b.to_vec()),
        local => local.get::<T>().map(Message::encode_to_vec),
    }
}

/// The dotted names of the hook points `m` declares (`[hooks.<key>]`):
/// the only ones its `Hooks:On` may name.
fn hook_points(m: &Manifest) -> BTreeSet<String> {
    (m.hooks.keys())
        .filter_map(|key| h7_services_api::registry::hook(key))
        .map(|h| h.name.to_string())
        .collect()
}

fn heap_of(memory: u64) -> usize {
    usize::try_from(memory)
        .ok()
        .filter(|n| *n > 0)
        .and_then(|n| check_heap(n).ok())
        .unwrap_or(DEFAULT_HEAP)
}

impl PluginActor {
    fn spec(&self) -> Option<PluginSpec> {
        self.shared
            .specs
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.name)
            .cloned()
    }

    fn entry(&self, ctx: &Ctx, kind: &str, payload: Vec<u8>) -> NewEntry {
        // Spec 8: every plugin entry carries the taint.
        NewEntry::new(ctx.addr().clone(), kind, payload).with_taint(taint::PLUGIN)
    }

    /// Appends (the store's busy answers are waited out by `Ctx::append`),
    /// then tells the replicator.
    async fn append(&self, ctx: &Ctx, e: NewEntry) -> Result<(), ActorFault> {
        ctx.append(&e).await?;
        (self.shared.appended)(ctx.addr());
        (self.shared.life)(ctx.addr(), &e.kind, e.payload.as_ref());
        Ok(())
    }

    fn stamped(&self, wake: Wake) -> Body {
        Body::local(Stamped {
            inc: self.inc,
            wake,
        })
    }

    /// Mints the plugin's grant and sets the renewal.
    fn mint(&self, ctx: &Ctx, uses: &Uses) -> Result<(), Stopped> {
        let s = &self.shared;
        let token = mint_for(
            &s.key,
            &s.owner,
            uses,
            s.plugin_agents,
            now_secs(),
            s.grant_lifetime,
        )
        .map_err(|e| {
            self.decided(
                PLUGIN_ERROR,
                format!("{} could not get its grant", self.name),
                e.to_string(),
            )
        })?;
        ctx.set_grant(Grant::Token(token.into_bytes().into()));
        let _ = ctx.timer_after(renew_after(s.grant_lifetime), self.stamped(Wake::Renew));
        Ok(())
    }

    /// A stop the host decided: counted by the book and kept for the notice.
    fn decided(&self, code: Code, message: String, cause: String) -> Stopped {
        self.shared.books.with(&self.name, |b| {
            b.stopped(Stopped {
                code,
                message,
                cause,
            })
        })
    }

    /// Hides vault values in a fault's text ([`LogRedact`]), as the
    /// plugin's own log lines are: an error can quote one.
    fn vault(&self) -> LogRedact {
        LogRedact::new(self.shared.secrets_file.clone())
    }

    /// The error is redacted before the books' lock is taken: the
    /// scrubber runs Luau, and every plugin's book waits on that lock.
    /// Vault values go first, so one the scrubber would cut still hides.
    fn load_failed(&self, error: &str) -> Stopped {
        let error = redact(&self.vault().line(error));
        self.shared
            .books
            .with(&self.name, |b| b.load_failed(&error, Instant::now()))
    }

    /// How `Plugins:Interface` finds a provider for the plugin of manifest
    /// `m`: among the installed plugins that provide the interface, as they
    /// are when it is called, the one the catalog names for it
    /// (`interfaces/<name>`), else the first by name (plugin API v3 13.2).
    fn find_interface(&self, m: &Manifest) -> exports::FindInterface {
        let uses = m.uses.clone();
        let specs = Arc::clone(&self.shared.specs);
        let books = self.shared.books.clone();
        Arc::new(move |name: &str| {
            let providers: BTreeMap<String, semver::Version> = {
                let specs = specs.read().unwrap_or_else(PoisonError::into_inner);
                (specs.iter())
                    .filter_map(|(plugin, s)| {
                        let version = s.manifest.provides.get(name)?;
                        Some((plugin.clone(), version.clone()))
                    })
                    .collect()
            };
            let chosen = books.interface(name);
            crate::interfaces::resolve(
                crate::interfaces::INTERFACES,
                &uses,
                &providers,
                chosen.as_deref(),
                name,
            )
        })
    }

    /// Start steps 1 to 6. `Ok(Err(s))`: stop with `s`. `Err(f)`: a kernel fault.
    async fn boot(&mut self, ctx: &Ctx) -> Result<Result<(), Stopped>, ActorFault> {
        let Some(spec) = self.spec() else {
            return Err(ActorFault::failed(
                PLUGIN_UNKNOWN.as_str(),
                PluginStopped(format!("no plugin is named {}", self.name)),
            ));
        };
        let m = &spec.manifest;
        // Refusals are kept per plugin version (contract spec 8.1).
        let version = m.version.to_string();
        self.shared
            .books
            .with(&self.name, |b| b.refusals_of(&version));
        if m.schema < 3 {
            return Ok(Err(self.decided(
                NEEDS_MIGRATE,
                format!(
                    "{} needs H7 0.5's h7 plugin migrate, then h7-server plugin migrate",
                    self.name
                ),
                format!("plugin.toml schema {}", m.schema),
            )));
        }
        if let Some(p) = crate::manifest::api_old(m) {
            return Ok(Err(self.decided(
                codes::PLUGIN_API_OLD,
                format!("{} needs h7-server plugin migrate", self.name),
                p.message,
            )));
        }
        // A registry plugin is held to its tier's scopes; a dev folder is
        // the person's own.
        let tier = (spec.origin == Origin::Registry).then_some(spec.tier);
        let uses = match catalog::uses_for(m, h7_services_api::registry::GRANTS, tier) {
            Ok(u) => u,
            Err(e) => {
                return Ok(Err(self.decided(
                    e.code(),
                    format!("{} cannot start", self.name),
                    e.to_string(),
                )));
            }
        };
        let deps: BTreeSet<String> = {
            let specs = self
                .shared
                .specs
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            for (dep, d) in m.dependencies.iter().filter(|(_, d)| !d.optional) {
                let ok = specs
                    .get(dep)
                    .and_then(|s| s.manifest.exports.as_ref())
                    .and_then(|x| x.version.as_ref())
                    .is_some_and(|v| d.req.matches(v));
                if !ok {
                    return Ok(Err(self.decided(
                        DEP_MISSING,
                        format!("{} cannot start", self.name),
                        format!(
                            "[dependencies] {dep} {}: not installed or no matching [exports] version",
                            d.req
                        ),
                    )));
                }
            }
            m.dependencies.keys().cloned().collect()
        };
        if let Err(s) = self.mint(ctx, &uses) {
            return Ok(Err(s));
        }
        let Some(code) = code_dir(&spec.dir) else {
            return Ok(Err(self.load_failed("the plugin has no src/init.luau")));
        };
        let has_health = code.join("health.luau").is_file();

        // The saved settings, read off the workers (a file read).
        let home = self.shared.settings.home().map(PathBuf::from);
        let manifest = m.clone();
        let loaded =
            tokio::task::spawn_blocking(move || settings::load(&manifest, home.as_deref()))
                .await
                .unwrap_or_else(|_| settings::load(m, None));
        let values = settings::declare(m, &loaded);

        let (outbox, rx) = Outbox::channel(OUTBOX);
        let mut budgets = self.shared.budgets;
        budgets.heap = heap_of(m.load.memory);
        // A dev folder's plugin gets no secrets: the file is the person's,
        // by plugin name, and a folder can bring a plugin of any name.
        let secrets_file = match spec.origin {
            Origin::Registry => self.shared.secrets_file.clone(),
            Origin::Dev => None,
        };
        let secret_settings = crate::secrets::settings_for(m, secrets_file);
        let ui_fn: bridge::LocalFn = Arc::new(ui::ui_table);
        let input_fn: bridge::LocalFn = Arc::new(ui::input_table);
        let tasks_fn: bridge::LocalFn = Arc::new(tasks::tasks_table);
        let locals: Vec<(&'static str, bridge::LocalFn)> = vec![
            ("UI", ui_fn),
            ("Input", input_fn),
            ("Tasks", tasks_fn),
            (
                "Plugins",
                exports::plugins_local(deps, self.find_interface(m)),
            ),
            (
                "Secrets",
                h7_plugins_runtime::secrets::secrets_local(secret_settings.clone()),
            ),
            (
                "Net",
                h7_plugins_runtime::secrets::net_local(secret_settings),
            ),
            (
                "Settings",
                h7_plugins_runtime::settings::local(
                    Arc::clone(&values),
                    self.shared.settings.view_fn(&self.name, self.inc),
                ),
            ),
            ("Log", h7_plugins_runtime::log::local()),
            ("Notices", h7_plugins_runtime::errors::notices_local()),
            (
                "Hooks",
                hooks::hooks_local(hook_points(m), Arc::clone(&self.shared.coverage)),
            ),
            (
                "Tools",
                tools::tools_local(m.tools.keys().cloned().collect()),
            ),
            ("Threads", h7_plugins_runtime::events::threads_local()),
            (
                "Schedule",
                h7_plugins_runtime::schedule::schedule_local(m.schedule.keys().cloned().collect()),
            ),
            (
                "Context",
                h7_plugins_runtime::context::context_local(crate::context::sources_of(m)),
            ),
        ];
        // Its codes, for `h7 explain` and for the plugins it hands errors.
        crate::codes::fill(&m.name, &m.errors);
        let mut me = SelfInfo::of(m, spec.origin == Origin::Dev, &uses);
        me.tier = spec.tier;
        let config = VmConfig::new(budgets)
            .with_get_service(bridge::get_service(uses.names.clone(), locals))
            .with_language(language(me, m.errors.clone()))
            .with_about(self.shared.about.clone())
            .with_print(self.shared.books.print_to(&self.name, self.vault()));
        // `Pool::spawn` waits on the plugin worker, which may be running
        // another plugin's job: not on a tokio worker (review M5).
        let pool = Arc::clone(&self.shared.pool);
        let name = self.name.clone();
        let spawned = tokio::task::spawn_blocking(move || pool.spawn(&name, config)).await;
        let vm = match spawned {
            Ok(Ok(vm)) => vm,
            Ok(Err(e)) => return Ok(Err(self.load_failed(&e.to_string()))),
            Err(join) => return Ok(Err(self.load_failed(&join.to_string()))),
        };
        let version = m
            .exports
            .as_ref()
            .and_then(|x| x.version.as_ref())
            .map(ToString::to_string)
            .unwrap_or_default();
        // A test harness's clock (`crate::clock`), read before the code runs.
        let clock = crate::clock::of(ctx.addr());
        // "all" until scopes land (contract part c): official plugins only.
        let broadcast = spec.origin == Origin::Registry && BROADCAST_TIERS.contains(&spec.tier);
        let load = ask(vm.run(Entry::Load, move |lua| {
            outbox.install(lua);
            intent::allow_broadcast(lua, broadcast);
            future::install(lua)?;
            if let Some(clock) = clock {
                tasks::set_clock(lua, std::rc::Rc::new(move || clock.now_ms()));
            }
            exports::set_version(lua, &version);
            loader::load(lua, &code)?;
            exports::loaded(lua);
            Ok((ui::handlers(lua), hooks::loaded(lua), tools::loaded(lua)))
        }))
        .await;
        let (handlers, hooked, handled) = match load {
            Ok(h) => h,
            Err(f) => {
                self.shared.pool.remove(&vm);
                return Ok(Err(self.load_failed(&f.to_string())));
            }
        };

        let pending: Pending = Arc::default();
        let answers: Answers = Arc::default();
        let callers = Callers::default();
        let asks: Asks = Arc::default();
        let owed: Owed = Arc::default();
        let stopped = Arc::new(AtomicBool::new(false));
        let events: Arc<crate::events::Book> = Arc::default();
        let s = &self.shared;
        // A test harness answers for the person (`first_use::install`): a
        // dev plugin there has agreed to nothing and is asked each consent.
        let tester = crate::first_use::of(ctx.addr());
        let consents = if tester.is_some() && spec.origin == Origin::Dev {
            Consents {
                may_ask: true,
                ..Consents::default()
            }
        } else {
            spec.consents.clone()
        };
        let grants = WorkspaceGrants::new(
            Arc::clone(&s.key),
            &s.owner,
            uses.clone(),
            s.plugin_agents,
            s.grant_lifetime,
            consents,
        );
        let pump = Pump::start(PumpParts {
            ctx: ctx.clone(),
            rx,
            pending: Arc::clone(&pending),
            answers: Arc::clone(&answers),
            vm: vm.clone(),
            books: self.shared.books.clone(),
            name: self.name.clone(),
            dev: spec.origin == Origin::Dev,
            inc: self.inc,
            workspaces: Arc::clone(&self.shared.workspaces),
            grants: Arc::new(grants),
            ui: 0,
            first_use: tester.unwrap_or_else(|| Arc::clone(&self.shared.first_use)),
            intents: Arc::clone(&self.shared.intents),
            ui_sink: Arc::clone(&self.shared.ui),
            callers: callers.clone(),
            asks: Arc::clone(&asks),
            owed: Arc::clone(&owed),
            broadcast,
            stopped: Arc::clone(&stopped),
            events: Arc::clone(&events),
            // A dry run begun for this plugin (`dry::begin`) holds back
            // every call that is not a read.
            dry: crate::dry::of(ctx.addr()),
        });
        self.live = Some(Live {
            ctx: ctx.clone(),
            vm,
            pump,
            stopped,
            pending,
            answers,
            uses,
            frame_armed: false,
            ui: UiWriter::new(ctx.addr().clone(), Arc::clone(&self.shared.ui)),
            ui_armed: false,
            callers,
            asks: Arc::clone(&asks),
            owed,
            events,
            health: has_health,
        });
        self.shared
            .intents
            .started(&self.name, self.inc, ctx.clone(), asks);
        self.shared
            .settings
            .started(&self.name, self.inc, ctx.clone(), values, m, &loaded);
        // The daily plugin report counts only registry plugins, and only
        // while telemetry/plugin_reports is on (plugin API v3 17.6).
        let reports = self.shared.books.reports();
        let listed = crate::reports::reportable(spec.origin, spec.tier)
            .then(|| crate::reports::Listed::of(m, &spec.dir));
        reports.loaded(&self.name, &m.version.to_string(), listed);
        if self.name == crate::reports::TELEMETRY {
            reports.set_on(crate::reports::on_in(&loaded.values));
        }
        // A guard that holds a point and registered a handler joins its
        // chain now; one that did not, or no longer does, leaves it.
        self.shared.hooks.started(
            &self.name,
            self.inc,
            ctx.clone(),
            crate::hooks::holders(m, &hooked),
        );
        // Its tools take calls from now on (plugin API v3 14.1).
        self.shared.tools.started(
            &self.name,
            self.inc,
            ctx.clone(),
            (m.tools.iter())
                .map(|(name, t)| (name.clone(), t.timeout_ms))
                .collect(),
        );
        // Its health() answers from now on (plugin API v3 16.3).
        if has_health {
            self.shared.health.started(m, self.inc, ctx.clone());
        }
        // Its jobs may run from now on (plugin API v3 23.5).
        if !m.schedule.is_empty() {
            self.shared.jobs.started(&self.name, self.inc, ctx.clone());
        }
        // Its context sources take calls from now on (plugin API v3 23.3).
        self.shared.context.started(
            &self.name,
            self.inc,
            ctx.clone(),
            crate::context::sources_of(m),
        );
        let started = StartedEvent {
            name: self.name.clone(),
            version: m.version.to_string(),
            runs: m.runs.as_str().into(),
            trust: crate::host::trust_of(spec.origin, spec.tier).map(|t| t as i32),
        };
        self.append(
            ctx,
            self.entry(ctx, "plugins.started", started.encode_to_vec()),
        )
        .await?;
        // The manifest's warnings (`h7/runs_parked` among them) go to the
        // plugin's log, where `/plugin log` shows them.
        self.shared.books.with(&self.name, |b| {
            b.started();
            for w in &m.warnings {
                b.write(Level::Warn, &format!("{}: {}", w.code, w.message));
            }
            for w in &loaded.warnings {
                b.write(Level::Warn, w);
            }
        });
        // After `plugins.started`, which clears the notices of earlier runs.
        let handled: BTreeSet<String> = handled.into_iter().collect();
        self.check_handlers(ctx, m, &handlers, &handled);
        // The first health() run, once the load is done.
        if has_health {
            let due = Stamped {
                inc: self.inc,
                wake: Wake::HealthDue,
            };
            let _ = ctx.timer_after(Duration::ZERO, Body::local(due));
        }
        Ok(Ok(()))
    }

    /// Compares the manifest's commands, keys and tools with the handlers
    /// the load registered (contract spec 8.6). What differs goes in the log
    /// once per plugin version, a line per name, and in the plugin's
    /// `/plugin` row while it runs. The notice is raised on every start
    /// that finds it, as each start clears the last one.
    fn check_handlers(
        &self,
        ctx: &Ctx,
        m: &Manifest,
        (commands, keys): &(BTreeSet<String>, BTreeSet<String>),
        tools: &BTreeSet<String>,
    ) {
        let problems = crate::host::unhandled(m, commands, keys, tools);
        if problems.is_empty() {
            self.shared.books.set_unhandled(&self.name, None);
            return;
        }
        let found = Unhandled {
            version: m.version.to_string(),
            problems: problems.clone(),
        };
        let code = codes::PLUGIN_COMMAND_UNHANDLED;
        if self.shared.books.set_unhandled(&self.name, Some(found)) {
            self.shared.books.with(&self.name, |b| {
                for p in &problems {
                    b.write(Level::Error, &format!("{code}: {p}"));
                }
            });
        }
        self.shared.notices.notice(Notice::new(
            code.as_str(),
            ctx.addr().clone(),
            crate::host::unhandled_message(&self.name, &problems),
            crate::host::UNHANDLED_NEXT,
        ));
    }

    /// Runs a VM job; its fault is collected, not returned early (review M14).
    async fn job<R: Send + 'static>(
        &self,
        faults: &mut Vec<Fault>,
        entry: Entry,
        f: impl FnOnce(&mlua::Lua) -> mlua::Result<R> + Send + 'static,
    ) -> Option<R> {
        let vm = self.live.as_ref()?.vm.clone();
        let trace = self.trace.map(MsgId::as_u128);
        let f = move |lua: &mlua::Lua| {
            outbox::set_trace(lua, trace);
            let r = f(lua);
            outbox::set_trace(lua, None);
            r
        };
        match ask(vm.run(entry, f)).await {
            Ok(r) => Some(r),
            Err(fault) => {
                faults.push(fault);
                None
            }
        }
    }

    /// One letter. `Ok(Some(s))`: the host decided to stop (design D8).
    async fn on_letter(
        &mut self,
        ctx: &Ctx,
        letter: Letter,
        faults: &mut Vec<Fault>,
    ) -> Result<Option<Stopped>, ActorFault> {
        // Clone what the arms need, so no borrow of `live` is held (D11).
        let Some(pending) = self.live.as_ref().map(|l| Arc::clone(&l.pending)) else {
            return Ok(None);
        };
        if letter.from == *ctx.addr() && letter.payload.is::<Stamped>() {
            let Ok(Stamped { inc, wake }) = letter.payload.take::<Stamped>() else {
                return Ok(None);
            };
            if inc != self.inc {
                return Ok(None);
            }
            match wake {
                Wake::Timer(id) => {
                    self.job(faults, Entry::Event, move |lua| {
                        // A mirror's timer sends its next wait for a change.
                        exports::fired(lua, id)?;
                        tasks::fire(lua, id)?;
                        future::settle(lua, id, Ok(mlua::Value::Nil))
                    })
                    .await;
                }
                Wake::Frame => {
                    if let Some(l) = self.live.as_mut() {
                        l.frame_armed = false;
                    }
                }
                Wake::Settings => {
                    let keys = self.shared.settings.take_changed(&self.name, self.inc);
                    self.job(faults, Entry::Event, move |lua| {
                        h7_plugins_runtime::settings::changed(lua, &keys)
                    })
                    .await;
                }
                Wake::Ui { seq, change } => {
                    if let Some(l) = self.live.as_mut() {
                        l.ui.offer(seq, change);
                    }
                    self.write_ui(ctx);
                }
                Wake::UiFlush => {
                    if let Some(l) = self.live.as_mut() {
                        l.ui_armed = false;
                    }
                    self.write_ui(ctx);
                }
                Wake::ReplyDue(request) => {
                    self.job(faults, Entry::Event, move |lua| {
                        intent::expire(lua, &request).map(|_| ())
                    })
                    .await;
                }
                Wake::AskDue(pid) => {
                    let asks = self.take_asks(|id, _| id == pid);
                    self.end_asks(asks, AskOutcome::Timeout, faults).await;
                }
                Wake::AskEnded { call, outcome } => {
                    self.job(faults, Entry::Event, move |lua| {
                        intent::answered(lua, call, outcome, None)
                    })
                    .await;
                }
                Wake::Declined {
                    intent: id,
                    reason,
                    detail,
                } => {
                    self.shared.books.with(&self.name, |b| {
                        b.write(
                            Level::Warn,
                            &format!("a window declined intent {id}: {reason}: {detail}"),
                        )
                    });
                    let asks = self.take_asks(|_, a| a.intent == id);
                    self.end_asks(asks, AskOutcome::Declined, faults).await;
                }
                Wake::Reported(line) => {
                    // The window's words: redacted before the books' lock.
                    let line = redact(&line);
                    self.shared
                        .books
                        .with(&self.name, |b| b.write(Level::Warn, &line));
                }
                Wake::Fault(line) => {
                    let line = redact(&line);
                    if self.provides(PICKER) {
                        faults.push(Fault::Error(line));
                    } else {
                        // Not a picker provider: no window fed it an ask.
                        self.shared
                            .books
                            .with(&self.name, |b| b.write(Level::Warn, &line));
                    }
                }
                Wake::ViewClosed(mount) => {
                    self.job(faults, Entry::Event, move |lua| {
                        ui::closed(lua, &mount).map(|_| ())
                    })
                    .await;
                }
                Wake::Hook(id) => {
                    if let Some(call) = self.shared.hooks.take(id, &self.name, self.inc) {
                        let (point, input, reply) = (call.point, call.input, call.reply);
                        // A job that never runs drops `reply`: the caller
                        // hears the plugin stopped.
                        self.job(faults, Entry::Call, move |lua| {
                            let reply: hooks::Reply = Box::new(move |outcome| {
                                let _ = reply.send(outcome);
                            });
                            hooks::serve(lua, point, &input, reply)
                        })
                        .await;
                    }
                }
                Wake::Tool(id) => {
                    if let Some(call) = self.shared.tools.take(id, &self.name, self.inc) {
                        let (tool, input, thread, reply) =
                            (call.tool, call.input, call.thread, call.reply);
                        // Its H7 name words a failure; `tool` finds the handler.
                        let named = format!("{}.{tool}", self.name);
                        // A job that never runs drops `reply`: the caller
                        // hears the plugin stopped.
                        self.job(faults, Entry::Call, move |lua| {
                            let reply: tools::Reply = Box::new(move |outcome| {
                                let _ = reply.send(outcome);
                            });
                            tools::serve(lua, id, &named, &tool, &input, thread.as_deref(), reply)
                        })
                        .await;
                    }
                }
                Wake::ToolStop(id) => {
                    self.job(faults, Entry::Call, move |lua| {
                        tools::stop(lua, id).map(|_| ())
                    })
                    .await;
                }
                Wake::Context(id) => {
                    if let Some(call) = self.shared.context.take(id, &self.name, self.inc) {
                        // Its id words a failure; `source` finds the handlers.
                        let named = format!("{}.{}", self.name, call.source);
                        let reply = call.reply;
                        // A job that never runs drops `reply`: the caller
                        // hears the plugin stopped.
                        self.job(faults, Entry::Call, move |lua| {
                            let reply: h7_plugins_runtime::context::Reply =
                                Box::new(move |outcome| {
                                    let _ = reply.send(outcome);
                                });
                            let asked = h7_plugins_runtime::context::Asked {
                                call: id,
                                named: &named,
                                source: &call.source,
                                kinds: &call.kinds,
                                ask: &call.ask,
                                thread: &call.thread,
                            };
                            h7_plugins_runtime::context::serve(lua, asked, reply)
                        })
                        .await;
                    }
                }
                Wake::ContextStop(id) => {
                    self.job(faults, Entry::Call, move |lua| {
                        h7_plugins_runtime::context::stop(lua, id).map(|_| ())
                    })
                    .await;
                }
                Wake::HealthDue => {
                    let registry = Arc::clone(&self.shared.health);
                    let name = self.name.clone();
                    tokio::spawn(async move { registry.check(&name).await });
                    let due = Stamped {
                        inc: self.inc,
                        wake: Wake::HealthDue,
                    };
                    let _ = ctx.timer_after(crate::health::EVERY, Body::local(due));
                }
                Wake::Health(id) => {
                    if let Some(run) = self.shared.health.take(id, &self.name, self.inc) {
                        let reply = run.reply;
                        // A job that never runs drops `reply`: the caller
                        // hears the plugin stopped.
                        self.job(faults, Entry::Call, move |lua| {
                            let reply: health::Reply = Box::new(move |outcome| {
                                let _ = reply.send(outcome);
                            });
                            health::serve(lua, id, reply)
                        })
                        .await;
                    }
                }
                Wake::Job(id) => {
                    if let Some(run) = self.shared.jobs.take(id, &self.name, self.inc) {
                        let (fired, reply) = (run.fired, run.reply);
                        // A job that never runs drops `reply`: the service
                        // hears the run ended.
                        self.job(faults, Entry::Call, move |lua| {
                            let reply: h7_plugins_runtime::schedule::Reply =
                                Box::new(move |outcome| {
                                    let _ = reply.send(outcome);
                                });
                            h7_plugins_runtime::schedule::serve(lua, id, &fired, reply)
                        })
                        .await;
                    }
                }
                Wake::HealthStop(id) => {
                    self.job(faults, Entry::Call, move |lua| {
                        health::stop(lua, id).map(|_| ())
                    })
                    .await;
                }
                Wake::HealthSeen(checked) => self.write_health(ctx, checked).await,
                Wake::JobExpired(id) => {
                    self.job(faults, Entry::Event, move |lua| {
                        h7_plugins_runtime::schedule::expire(lua, id).map(|_| ())
                    })
                    .await;
                }
                Wake::WindowGone(client) => {
                    // An ask shown only there can no longer be answered.
                    let asks = self.take_asks(|_, a| a.client.as_deref() == Some(client.as_str()));
                    self.end_asks(asks, AskOutcome::Declined, faults).await;
                    self.job(faults, Entry::Event, move |lua| {
                        ui::window_gone(lua, &client).map(|_| ())
                    })
                    .await;
                }
                Wake::Renew => {
                    // A failing mint will fail again: stop now (design D8).
                    let uses = self
                        .live
                        .as_ref()
                        .map(|l| l.uses.clone())
                        .unwrap_or_default();
                    if let Err(s) = self.mint(ctx, &uses) {
                        return Ok(Some(s));
                    }
                }
            }
            return Ok(None);
        }
        let cause = letter.cause;
        self.trace = ctx.trace();
        match letter.kind {
            Kind::Reply | Kind::StreamChunk | Kind::StreamClose | Kind::Event => {
                // Only the address the letter went to settles it (review M3).
                let waiting = {
                    let mut p = lock(&pending);
                    match cause {
                        Some(c) if p.get(&c).is_some_and(|w| *w.to() == letter.from) => {
                            if matches!(letter.kind, Kind::Reply | Kind::StreamClose) {
                                p.remove(&c)
                            } else {
                                p.get(&c).cloned()
                            }
                        }
                        _ => None,
                    }
                };
                // An answer wakes the plugin as part of the call's request.
                if let Some(t) = waiting.as_ref().and_then(Waiting::trace) {
                    self.trace = Some(t);
                }
                self.answered(letter, waiting, faults).await;
            }
            Kind::Call => self.serve_call(ctx, letter, faults).await,
            // The plugin service has no streams: its sender hears so
            // instead of waiting forever (review M7).
            Kind::StreamOpen => {
                let err = ServiceError::bad_request("the plugin service has no streams");
                let _ = ctx.reply(&letter, Body::wire(rt::reply(Err(err)).encode_to_vec()));
            }
            _ => {}
        }
        Ok(None)
    }

    /// A reply, stream item, stream end or event for something the plugin sent.
    async fn answered(
        &mut self,
        letter: Letter,
        waiting: Option<Waiting>,
        faults: &mut Vec<Fault>,
    ) {
        match (letter.kind, waiting) {
            (Kind::Reply, Some(Waiting::Call { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::reply(lua, id, &b))
                    .await;
            }
            (Kind::Reply, Some(Waiting::Invoke { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                let bad = |why: String| future::Failure {
                    code: codes::BAD_REQUEST.to_string(),
                    message: why,
                    next: String::new(),
                };
                let result = match Reply::decode(b.as_slice()).ok().and_then(|r| r.result) {
                    Some(reply::Result::Ok(ok)) => InvokeReply::decode(ok.as_slice())
                        .map(|r| r.result)
                        .map_err(|e| bad(e.to_string())),
                    Some(reply::Result::Error(e)) => Err(bridge::failure_of(&e)),
                    None => Err(bad("an empty reply".into())),
                };
                self.job(faults, Entry::Event, move |lua| {
                    exports::answered(lua, id, result)
                })
                .await;
            }
            (Kind::StreamChunk, Some(Waiting::Stream { id, .. })) => {
                let b = bytes_of::<Reply>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::chunk(lua, id, &b))
                    .await;
            }
            (Kind::StreamClose, Some(Waiting::Stream { id, .. })) => {
                let b = bytes_of::<StreamClose>(&letter.payload).unwrap_or_default();
                self.job(faults, Entry::Event, move |lua| bridge::close(lua, id, &b))
                    .await;
            }
            (Kind::Event, Some(Waiting::Events { service, event, .. })) => {
                let body = bytes_of::<Event>(&letter.payload)
                    .and_then(|b| Event::decode(b.as_slice()).ok())
                    .map(|e| e.body)
                    .unwrap_or_default();
                let typed = (service == crate::events::SERVICE && event == crate::events::EVENT)
                    .then(|| body.clone());
                self.job(faults, Entry::Event, move |lua| {
                    bridge::event(lua, service, event, &body)
                })
                .await;
                if let Some(body) = typed {
                    self.thread_event(&body, faults).await;
                }
            }
            (Kind::StreamClose, Some(Waiting::Events { service, event, to })) => {
                // A service that gave up on a subscriber that fell behind
                // closes with `h7/svc_busy` and says to subscribe again: the
                // events in between are lost, the later ones still come.
                let busy = bytes_of::<StreamClose>(&letter.payload)
                    .and_then(|b| StreamClose::decode(b.as_slice()).ok())
                    .and_then(|c| c.error)
                    .is_some_and(|e| e.code == h7_services_host::codes::BUSY);
                let open = self
                    .live
                    .as_ref()
                    .map(|l| (l.ctx.clone(), Arc::clone(&l.pending)));
                let again = match open {
                    Some((ctx, pending)) if busy => {
                        resubscribe(&ctx, &pending, service, event, to).await
                    }
                    _ => false,
                };
                let (level, said) = if again {
                    (
                        Level::Info,
                        format!("the {service}.{event} subscription fell behind; subscribed again"),
                    )
                } else {
                    (
                        Level::Warn,
                        format!("the {service}.{event} subscription closed"),
                    )
                };
                self.shared
                    .books
                    .with(&self.name, |b| b.write(level, &said));
                // Typed thread events come through it: what they missed is
                // lost, so each connection closes with its last seq.
                if service == crate::events::SERVICE && event == crate::events::EVENT {
                    let code = if busy {
                        h7_services_host::codes::BUSY
                    } else {
                        UNAVAILABLE.as_str()
                    };
                    self.thread_events_lost(code, &said, faults).await;
                }
            }
            // A late reply to a call the plugin no longer waits for.
            _ => {}
        }
    }

    /// One `threads.appended` for the plugin's `Threads.Events`
    /// connections (plugin API v3 8.5). It is matched against their
    /// filters before anything goes into the VM; for a match the entry is
    /// read with the Thread node's `turn` and `backend`, as it is now, and
    /// each connection gets its own `threads.ThreadEvent`.
    async fn thread_event(&self, body: &[u8], faults: &mut Vec<Fault>) {
        let Some(l) = self.live.as_ref() else {
            return;
        };
        let Ok(ev) = AppendedEvent::decode(body) else {
            return;
        };
        let ids = l.events.matching(&ev.thread, &ev.kind);
        if ids.is_empty() {
            return;
        }
        let Ok(thread) = ev.thread.parse::<Address>() else {
            return;
        };
        let source = self.shared.threads.get();
        let Some(read) = source
            .read(&thread, ev.from_seq, &ev.from_hash, ev.seq)
            .await
        else {
            return;
        };
        let bytes = ThreadEvent {
            thread: ev.thread,
            seq: ev.seq,
            turn: read.turn,
            kind: ev.kind,
            at_ms: read.at_ms,
            backend: read.backend,
            body: read.body,
        }
        .encode_to_vec();
        for id in ids {
            let b = bytes.clone();
            self.job(faults, Entry::Event, move |lua| {
                h7_plugins_runtime::events::deliver(lua, id, &b)
            })
            .await;
        }
    }

    /// The subscription typed thread events come through closed: every
    /// connection closes with `code` and its last seq.
    async fn thread_events_lost(&self, code: &'static str, why: &str, faults: &mut Vec<Fault>) {
        let Some(l) = self.live.as_ref() else {
            return;
        };
        if l.events.clear() == 0 {
            return;
        }
        let why = why.to_string();
        self.job(faults, Entry::Event, move |lua| {
            h7_plugins_runtime::events::closed_all(lua, code, &why)
        })
        .await;
    }

    /// Writes the plugin's waiting UI changes as far as its write limit
    /// allows, and sets a `UiFlush` wake for the rest.
    fn write_ui(&mut self, ctx: &Ctx) {
        let inc = self.inc;
        let Some(l) = self.live.as_mut() else {
            return;
        };
        let now = Instant::now();
        if let Some(at) = l.ui.flush(now)
            && !l.ui_armed
        {
            l.ui_armed = true;
            let wake = Stamped {
                inc,
                wake: Wake::UiFlush,
            };
            let _ = ctx.timer_after(at.saturating_duration_since(now), Body::local(wake));
        }
    }

    /// The plugin service (Task 9). Every call gets a reply, a failing
    /// handler included (its fault is also counted).
    ///
    /// `command` runs a handler of this plugin's VM only: a caller
    /// addresses `plugin/<name>`, so a panel's button (spec 9.6), which
    /// clients press as a `ui_event` on the panel's mount at the panel
    /// owner's address, can only ever run the owner's own commands.
    /// `UI:SetPanel` already refuses a button whose command the VM has
    /// not registered.
    async fn serve_call(&mut self, ctx: &Ctx, letter: Letter, faults: &mut Vec<Fault>) {
        let call = bytes_of::<Call>(&letter.payload).and_then(|b| Call::decode(b.as_slice()).ok());
        let Some(Call {
            target: Some(Target::Method(method)),
            args,
        }) = call
        else {
            let err = ServiceError::bad_request("not a plugin call");
            let _ = ctx.reply(&letter, Body::wire(rt::reply(Err(err)).encode_to_vec()));
            return;
        };
        let before = faults.len();
        let handler_failed = |faults: &Vec<Fault>| {
            faults.get(before).map(|f| {
                ServiceError::new(
                    PLUGIN_ERROR.as_str(),
                    f.to_string(),
                    "/plugin log shows the error",
                )
            })
        };
        let result: Result<Vec<u8>, ServiceError> = match method.as_str() {
            "command" => match CommandRequest::decode(args.as_slice()) {
                Ok(r) => {
                    self.remember(r.caller.as_ref());
                    let token = r.caller.as_ref().map(|c| c.token.clone());
                    let out = self
                        .job(faults, Entry::Key, move |lua| {
                            let call = intent::Call {
                                thread: r.thread.as_deref(),
                                caller: r.caller,
                                request: r.request,
                            };
                            ui::run_command(lua, &r.name, &r.args, call)
                        })
                        .await;
                    let reply = out.flatten().map(|cr| self.finish_reply(ctx, cr, token));
                    handler_failed(faults).map_or(
                        Ok(CommandReply {
                            ran: reply.is_some(),
                            reply,
                        }
                        .encode_to_vec()),
                        Err,
                    )
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            "key" => match KeyRequest::decode(args.as_slice()) {
                Ok(r) => {
                    self.remember(r.caller.as_ref());
                    let token = r.caller.as_ref().map(|c| c.token.clone());
                    let out = self
                        .job(faults, Entry::Key, move |lua| {
                            let call = intent::Call {
                                thread: r.thread.as_deref(),
                                caller: r.caller,
                                request: r.request,
                            };
                            ui::run_key(lua, &r.action, call)
                        })
                        .await;
                    let reply = out.flatten().map(|cr| self.finish_reply(ctx, cr, token));
                    handler_failed(faults).map_or(
                        Ok(KeyReply {
                            ran: reply.is_some(),
                            reply,
                        }
                        .encode_to_vec()),
                        Err,
                    )
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            // The prompt desk's answer to one of this plugin's asks.
            "reply" => self.prompt_reply(ctx, &letter.from, &args, faults).await,
            "ui_event" => match UiEventRequest::decode(args.as_slice()) {
                Ok(r) => {
                    self.remember(r.caller.as_ref());
                    let (mount, path, kind) = (r.mount.clone(), r.path.clone(), r.kind.clone());
                    let acted = self
                        .job(faults, Entry::Key, move |lua| {
                            // A button's handler acts for the window that
                            // pressed it (contract spec 5.3).
                            let call = intent::Call {
                                thread: r.thread.as_deref(),
                                caller: r.caller,
                                request: None,
                            };
                            ui::act_as(lua, &r.mount, &r.path, &r.kind, &r.value, call)
                        })
                        .await;
                    match (handler_failed(faults), acted) {
                        (Some(e), _) => Err(e),
                        (None, Some(ui::Acted::Ran)) => {
                            Ok(UiEventReply { handled: true }.encode_to_vec())
                        }
                        (None, Some(ui::Acted::Unknown)) => Err(ServiceError::new(
                            PLUGIN_UI_UNKNOWN.as_str(),
                            format!("{} has no {kind} at {mount} {path}", self.name),
                            "the plugin's UI changed; try again on what it shows now",
                        )),
                        (None, Some(ui::Acted::Bad(why))) => Err(ServiceError::bad_request(why)),
                        (None, None) => Err(self.not_running()),
                    }
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            // One page of a paged ask's choices, from the window that shows
            // it. The pump replies when `Outgoing::Page { id }` comes.
            "ask_page" => match AskPageRequest::decode(args.as_slice()) {
                Ok(r) => {
                    self.remember(r.caller.as_ref());
                    let pid = r
                        .prompt
                        .parse::<Address>()
                        .ok()
                        .and_then(|a| a.id().map(String::from))
                        .unwrap_or_else(|| r.prompt.clone());
                    let ask = self
                        .live
                        .as_ref()
                        .and_then(|l| lock(&l.asks).get(&pid).map(|a| a.call));
                    match ask {
                        None => Err(ServiceError::new(
                            codes::PROMPT_UNKNOWN.as_str(),
                            format!("{} has no open ask at {}", self.name, r.prompt),
                            "the ask was answered or timed out",
                        )),
                        Some(ask) => match self
                            .job(faults, Entry::Event, |lua| Ok(Outbox::of(lua)?.next_id()))
                            .await
                        {
                            Some(id) => {
                                if let Some(l) = self.live.as_ref() {
                                    lock(&l.answers).insert(id, (letter.from.clone(), letter.id));
                                }
                                self.job(faults, Entry::Call, move |lua| {
                                    intent::page(lua, id, ask, &r.query, r.page, r.caller)
                                })
                                .await;
                                return;
                            }
                            None => Err(self.not_running()),
                        },
                    }
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            // One command argument's completions, from the window that
            // types it. The pump replies when `Outgoing::Completed { id }`
            // comes.
            "complete" => match CompleteRequest::decode(args.as_slice()) {
                Ok(r) => {
                    self.remember(r.caller.as_ref());
                    match self
                        .job(faults, Entry::Event, |lua| Ok(Outbox::of(lua)?.next_id()))
                        .await
                    {
                        Some(id) => {
                            if let Some(l) = self.live.as_ref() {
                                lock(&l.answers).insert(id, (letter.from.clone(), letter.id));
                            }
                            self.job(faults, Entry::Call, move |lua| {
                                let call = intent::Completing {
                                    arg: &r.arg,
                                    partial: &r.partial,
                                    thread: r.thread.as_deref(),
                                    caller: r.caller,
                                };
                                ui::complete(lua, id, &r.name, call)
                            })
                            .await;
                            return;
                        }
                        None => Err(self.not_running()),
                    }
                }
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            // health() runs as a task of its own; the reply goes once the
            // registry has its answer or the deadline passed.
            "health" => {
                let has = self.live.as_ref().is_some_and(|l| l.health);
                if self.live.is_none() {
                    Err(self.not_running())
                } else if !has {
                    Ok(HealthReply::default().encode_to_vec())
                } else {
                    let registry = Arc::clone(&self.shared.health);
                    let (ctx, name) = (ctx.clone(), self.name.clone());
                    let (from, cause) = (letter.from.clone(), letter.id);
                    tokio::spawn(async move {
                        let reply = match registry.check(&name).await {
                            Some(c) => Ok(HealthReply {
                                items: c.items,
                                at_ms: Some(c.at_ms),
                            }
                            .encode_to_vec()),
                            None => Err(ServiceError::new(
                                PLUGIN_ERROR.as_str(),
                                format!("{name} stopped before its health() answered"),
                                "/plugin log shows why",
                            )),
                        };
                        let body = Body::wire(rt::reply(reply).encode_to_vec());
                        let _ = ctx.follow(from, Kind::Reply, cause, body);
                    });
                    return;
                }
            }
            "exports" => {
                let l = self
                    .job(faults, Entry::Event, |lua| Ok(exports::listing(lua)))
                    .await;
                match l {
                    Some(l) => Ok(ExportsReply {
                        version: l.version,
                        functions: l.functions,
                        data: l.data,
                    }
                    .encode_to_vec()),
                    None => Err(self.not_running()),
                }
            }
            "invoke" => match InvokeRequest::decode(args.as_slice()) {
                // Numbered from the VM's own outbox counter, so an exported
                // call never shares an id with the plugin's own calls.
                Ok(r) => match self
                    .job(faults, Entry::Event, |lua| Ok(Outbox::of(lua)?.next_id()))
                    .await
                {
                    Some(id) => {
                        if let Some(l) = self.live.as_ref() {
                            lock(&l.answers).insert(id, (letter.from.clone(), letter.id));
                        }
                        // The calling plugin, which `h7:Deprecate` names.
                        let caller = (letter.from.pairs().next())
                            .filter(|(kind, _)| *kind == "plugin")
                            .map(|(_, name)| name.to_string());
                        self.job(faults, Entry::Call, move |lua| {
                            let caller = caller.as_deref();
                            exports::serve_for(lua, id, &r.function, &r.args, r.depth, caller)
                        })
                        .await;
                        // The pump replies when `Outgoing::Answer { id }` comes.
                        return;
                    }
                    None => Err(self.not_running()),
                },
                Err(e) => Err(ServiceError::bad_request(e)),
            },
            m => Err(ServiceError::unknown_method("plugin", m)),
        };
        let _ = ctx.reply(&letter, Body::wire(rt::reply(result).encode_to_vec()));
    }

    /// Remembers the caller token a call carried: the plugin may address
    /// it.
    fn remember(&self, caller: Option<&i::Caller>) {
        if let (Some(l), Some(c)) = (self.live.as_ref(), caller) {
            l.callers.remember(&c.token);
        }
    }

    /// Stamps the intents of a handler's reply (contract spec 5.5): an
    /// intent that names another plugin's mount is dropped and logged. A
    /// pending reply is owed to `token`'s window and gets its wait
    /// ([`Intents::reply_wait`]).
    fn finish_reply(
        &self,
        ctx: &Ctx,
        mut reply: i::CommandReply,
        token: Option<String>,
    ) -> i::CommandReply {
        let now = now_ms();
        reply
            .intents
            .retain_mut(|it| match stamp(&self.name, it, now) {
                Ok(()) => true,
                Err(e) => {
                    self.shared.books.with(&self.name, |b| {
                        b.write(
                            Level::Warn,
                            &format!("an intent was not sent: {}: {}", e.code, e.message),
                        )
                    });
                    false
                }
            });
        if reply.outcome == i::Outcome::Pending as i32 && !reply.request.is_empty() {
            if let Some(l) = self.live.as_ref() {
                lock(&l.owed).insert(reply.request.clone(), token.filter(|t| !t.is_empty()));
            }
            let wake = Wake::ReplyDue(reply.request.clone());
            let _ = ctx.timer_after(self.shared.intents.reply_wait(), self.stamped(wake));
        }
        reply
    }

    /// Whether this plugin's manifest provides the interface `name`.
    fn provides(&self, name: &str) -> bool {
        let specs = self
            .shared
            .specs
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        specs
            .get(&self.name)
            .is_some_and(|s| s.manifest.provides.contains_key(name))
    }

    /// Takes the open asks `f` picks, by prompt id and ask, off the books.
    fn take_asks(&self, f: impl Fn(&str, &OpenAsk) -> bool) -> Vec<OpenAsk> {
        let Some(l) = self.live.as_ref() else {
            return Vec::new();
        };
        let mut asks = lock(&l.asks);
        let ids: Vec<String> = asks
            .iter()
            .filter(|(id, a)| f(id.as_str(), a))
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter().filter_map(|id| asks.remove(&id)).collect()
    }

    /// Removes the asks' Prompt nodes and ends them with `outcome`.
    async fn end_asks(&self, asks: Vec<OpenAsk>, outcome: AskOutcome, faults: &mut Vec<Fault>) {
        for a in asks {
            self.shared.ui.remove(&a.addr);
            let call = a.call;
            self.job(faults, Entry::Event, move |lua| {
                intent::answered(lua, call, outcome, None)
            })
            .await;
        }
    }

    /// `prompt.reply` from the prompt desk: the first answer to one of
    /// this plugin's asks, or that it timed out. Its live Prompt node goes,
    /// and the code that waits gets the answer.
    async fn prompt_reply(
        &self,
        ctx: &Ctx,
        from: &Address,
        args: &[u8],
        faults: &mut Vec<Fault>,
    ) -> Result<Vec<u8>, ServiceError> {
        let desk = from.node_address() == ctx.addr().node_address()
            && from
                .pairs()
                .next()
                .is_some_and(|(kind, _)| kind == "gateway");
        if !desk {
            return Err(ServiceError::new(
                codes::DENIED.as_str(),
                "only the prompt desk answers a plugin's ask",
                "answer it in an H7 client",
            ));
        }
        let req = match ReplyRequest::decode(args) {
            Ok(r) => r,
            Err(e) => return Err(ServiceError::bad_request(e)),
        };
        let id = req
            .prompt
            .parse::<Address>()
            .ok()
            .and_then(|a| a.id().map(String::from))
            .unwrap_or_else(|| req.prompt.clone());
        let open = self.live.as_ref().and_then(|l| lock(&l.asks).remove(&id));
        let Some(open) = open else {
            // Answered already, or not ours: first answer wins.
            return Ok(Vec::new());
        };
        self.shared.ui.remove(&open.addr);
        let (outcome, value) = if req.timed_out {
            (AskOutcome::Timeout, None)
        } else {
            (AskOutcome::Answered, req.answer)
        };
        let call = open.call;
        self.job(faults, Entry::Event, move |lua| {
            intent::answered(lua, call, outcome, value)
        })
        .await;
        Ok(Vec::new())
    }

    fn not_running(&self) -> ServiceError {
        ServiceError::new(
            PLUGIN_ERROR.as_str(),
            format!("{} is not running", self.name),
            "/plugin log shows why",
        )
    }

    /// After every letter: run what is due, redraw, drain the backlog.
    async fn settle(&mut self, ctx: &Ctx, faults: &mut Vec<Fault>) {
        let Some(vm) = self.live.as_ref().map(|l| l.vm.clone()) else {
            return;
        };
        match vm.deliver_for(self.trace.map(MsgId::as_u128)).await {
            Ok(fs) => faults.extend(fs),
            Err(_) => faults.push(Fault::Dead),
        }
        let more = self
            .job(faults, Entry::Render, |lua| {
                ui::flush(lua)?;
                Ok(ui::pending(lua) + Outbox::drain(lua)?)
            })
            .await
            .unwrap_or(0);
        let inc = self.inc;
        if let Some(l) = self.live.as_mut()
            && more > 0
            && !l.frame_armed
        {
            l.frame_armed = true;
            let frame = Stamped {
                inc,
                wake: Wake::Frame,
            };
            let _ = ctx.timer_after(FRAME, Body::local(frame));
        }
    }

    /// Writes the plugin's refusal rows to its node when they changed, and
    /// raises `h7/plugin_refused` for each row not raised since the start
    /// (contract spec 8.1). The rows go through the plugin's own log, as
    /// every prop of its node does. This is bookkeeping: a failed write is
    /// logged and never stops the plugin.
    ///
    /// Known gap: a start's `plugins.started` clears the core's notices
    /// of this plugin in a task of its own. A notice raised here at start
    /// can land before that clear and go with it, and it is not raised
    /// again until the next start. The rows on the node stay. The handler
    /// check at start has the same race.
    async fn write_refusals(&self, ctx: &Ctx) {
        let Some(due) = self.shared.books.with(&self.name, FaultBook::take_refusals) else {
            return;
        };
        for r in &due.notice {
            // The id is the once key's: a raise again updates the notice.
            self.shared.notices.notice(
                Notice::kernel(
                    codes::PLUGIN_REFUSED,
                    ctx.addr().clone(),
                    refused_detail(&self.name, r),
                )
                .with_id(r.once.clone()),
            );
        }
        let ev = RefusedEvent {
            name: self.name.clone(),
            refusals: due.rows.iter().map(refusal_pb).collect(),
        };
        let entry = self.entry(ctx, "plugins.refused", ev.encode_to_vec());
        if let Err(f) = self.append(ctx, entry).await {
            tracing::warn!(plugin = %self.name, error = %f, "its refusals were not written");
        }
    }

    /// Writes what a health() run gave to the plugin's node (plugin API v3
    /// 16.3), through its own log. The registry posts it only when the
    /// items changed. This is bookkeeping: a failed write is logged and
    /// never stops the plugin.
    async fn write_health(&self, ctx: &Ctx, checked: crate::health::Checked) {
        let ev = HealthSetEvent {
            name: self.name.clone(),
            items: checked.items,
            at_ms: checked.at_ms,
        };
        let entry = self.entry(ctx, "plugins.health_set", ev.encode_to_vec());
        if let Err(f) = self.append(ctx, entry).await {
            tracing::warn!(plugin = %self.name, error = %f, "its health was not written");
        }
    }

    /// Records every fault in order; the first that stops wins, none is
    /// dropped. The book ignores `Fault::Dead`, but a running plugin that
    /// lost its VM can do nothing, so the host stops it (review M1).
    /// Each fault is redacted before the books' lock is taken, vault
    /// values first.
    fn verdict(&self, faults: Vec<Fault>) -> Option<Stopped> {
        let now = Instant::now();
        let vault = self.vault();
        let mut stop = None;
        for f in &faults {
            let f = f.hidden(|text| vault.line(text)).redacted();
            // Only its code and frames, for the daily plugin report.
            self.shared.books.reports().fault(&self.name, &f);
            if let Verdict::Stop(s) = self.shared.books.with(&self.name, |b| b.record(&f, now)) {
                stop.get_or_insert(s);
            }
        }
        if stop.is_none() && self.live.is_some() && faults.iter().any(|f| matches!(f, Fault::Dead))
        {
            stop = Some(self.decided(
                PLUGIN_ERROR,
                format!("{} lost its VM", self.name),
                "its plugin worker no longer has the VM".into(),
            ));
        }
        stop
    }

    /// Frees what a live incarnation holds: the VM leaves the pool, the
    /// pump stops, every open stream and
    /// subscription is cancelled (one try each: review M4), and the
    /// replies owed to the invokes it served and did not answer come back
    /// for the caller to send (design D9).
    fn release(&self, mut live: Live) -> (Ctx, Vec<Letter>) {
        // Its mounts and accents go with it (spec 9.6), and its open asks'
        // Prompt nodes (contract spec 5.4).
        live.ui.clear();
        for a in std::mem::take(&mut *lock(&live.asks)).into_values() {
            self.shared.ui.remove(&a.addr);
        }
        // A reply it still owes will never come: the server closes it
        // (contract spec 5.4), so no window waits for good.
        let now = now_ms();
        for (request, token) in std::mem::take(&mut *lock(&live.owed)) {
            let mut it = stopped_reply(&self.name, &request);
            let target = i::Target {
                caller: token,
                all: false,
            };
            let sent = stamp(&self.name, &mut it, now)
                .and_then(|()| self.shared.intents.deliver(it, target));
            if let Err(e) = sent {
                self.shared.books.with(&self.name, |b| {
                    b.write(
                        Level::Warn,
                        &format!("an owed reply was not closed: {}: {}", e.code, e.message),
                    )
                });
            }
        }
        self.shared.intents.stopped(&self.name, self.inc);
        self.shared.pool.remove(&live.vm);
        self.shared.settings.stopped(&self.name, self.inc);
        self.shared.hooks.stopped(&self.name, self.inc);
        self.shared.tools.stopped(&self.name, self.inc);
        self.shared.health.stopped(&self.name, self.inc);
        self.shared.jobs.stopped(&self.name, self.inc);
        self.shared.context.stopped(&self.name, self.inc);
        let ctx = live.ctx.clone();
        // The pump stops first. An open it is sending right now is not in
        // the list below; it sees `stopped` and cancels that one itself.
        live.stopped.store(true, Ordering::SeqCst);
        live.pump.stop();
        let open: Vec<(MsgId, Address)> = lock(&live.pending)
            .iter()
            .filter(|(_, w)| w.is_open())
            .map(|(m, w)| (*m, w.to().clone()))
            .collect();
        let owed: Vec<_> = lock(&live.answers).drain().map(|(_, a)| a).collect();
        drop(live);
        for (m, to) in open {
            let _ = ctx.send_letter(letter(
                &ctx,
                Kind::Cancel,
                to,
                Body::wire(Vec::new()),
                Some(m),
            ));
        }
        let replies = owed
            .into_iter()
            .map(|(from, cause)| {
                let err = ServiceError::new(
                    PLUGIN_ERROR.as_str(),
                    format!("{} stopped", self.name),
                    format!("/plugin log {}", self.name),
                );
                let body = Body::wire(rt::reply(Err(err)).encode_to_vec());
                letter(&ctx, Kind::Reply, from, body, Some(cause))
            })
            .collect();
        (ctx, replies)
    }

    /// Stops this incarnation: the VM goes, the pump goes (the incarnation
    /// timers die with the cell), every invoke it
    /// served and did not answer gets an error (design D9),
    /// `plugins.stopped` is logged, and the Err makes the kernel hold the
    /// address.
    async fn stop(&mut self, ctx: &Ctx, s: Stopped) -> ActorFault {
        // Stopped by faults or a crash: its hook points stay held, lost,
        // until the person fixes, disables or removes it (plugin API v3
        // 8.3).
        self.shared.hooks.lose(&self.name, self.inc);
        if let Some(live) = self.live.take() {
            let (_, replies) = self.release(live);
            for l in replies {
                let _ = send_waiting(ctx, l, Some(STOP_REPLY_TRIES)).await;
            }
        }
        let restarts = self.shared.books.with(&self.name, |b| b.restarts());
        // The old text fields say no more than the envelope (error codes
        // spec 6.6); the plugin's log keeps the full text.
        let envelope = plugin_problem(&self.name, s.code.as_str(), &s.message, "", &s.cause);
        let ev = StoppedEvent {
            name: self.name.clone(),
            code: problem::legacy_code(s.code.as_str()).to_string(),
            message: envelope.message.clone(),
            cause: envelope.cause.clone().unwrap_or_default(),
            restarts,
            problem: Some(envelope),
        };
        // A new version that failed to load cleared the old rows: the node
        // drops them before it keeps what it has at the stop.
        self.write_refusals(ctx).await;
        if let Err(f) = self
            .append(ctx, self.entry(ctx, "plugins.stopped", ev.encode_to_vec()))
            .await
        {
            return f;
        }
        ActorFault::failed(PLUGIN_ERROR.as_str(), PluginStopped(s.message))
    }
}

/// The error codes envelope of what a plugin did (error codes spec 9.3):
/// from `plugin:<name>`, so an `author` fixer has a plugin to name. An
/// empty cause is no cause.
pub fn plugin_problem(
    plugin: &str,
    code: &str,
    message: &str,
    next: &str,
    cause: &str,
) -> h7_services_api::pb::problems::Problem {
    let cause = (!cause.is_empty()).then_some(cause);
    problem::notice_problem(code, message, next, cause, &format!("plugin:{plugin}"))
}

/// The kernel drops the behaviour without a stop on a park, a panic in
/// `handle`, or a store fault: the VM is freed and every caller still owed
/// an answer gets one (review I1). No await here: one try per letter.
impl Drop for PluginActor {
    fn drop(&mut self) {
        if let Some(live) = self.live.take() {
            // Only a park the host asked for lets the hook points go. A
            // panic, a store fault or any other drop is a crash: they stay
            // held, lost (plugin API v3 8.3).
            if !self.shared.hooks.is_parking(&self.name) {
                self.shared.hooks.lose(&self.name, self.inc);
            }
            let (ctx, replies) = self.release(live);
            for l in replies {
                let _ = ctx.send_letter(l);
            }
        }
    }
}

impl Behaviour for PluginActor {
    fn start<'a>(&'a mut self, ctx: &'a Ctx) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            // A restart in place starts the same behaviour again: free
            // what the last start left first.
            if let Some(live) = self.live.take() {
                let (_, replies) = self.release(live);
                for l in replies {
                    let _ = send_waiting(ctx, l, Some(STOP_REPLY_TRIES)).await;
                }
            }
            // A new stamp for every start: a wake a last start left queued
            // (a timer, a renewal or a panel) never reaches this one.
            self.inc = INCARNATION.fetch_add(1, Ordering::Relaxed);
            match self.boot(ctx).await? {
                Err(s) => {
                    // A fresh update that fails to load rolls back (plugin
                    // API v3 17.1). Its log already has the error.
                    let why = format!("it failed to load ({})", s.code);
                    self.shared.health.load_failed(&self.name, why);
                    Err(self.stop(ctx, s).await)
                }
                Ok(()) => {
                    let mut faults = Vec::new();
                    self.settle(ctx, &mut faults).await;
                    let stop = self.verdict(faults);
                    self.write_refusals(ctx).await;
                    match stop {
                        Some(s) => Err(self.stop(ctx, s).await),
                        None => Ok(()),
                    }
                }
            }
        })
    }

    fn handle<'a>(
        &'a mut self,
        ctx: &'a Ctx,
        letter: Letter,
    ) -> BoxFuture<'a, Result<(), ActorFault>> {
        Box::pin(async move {
            let mut faults = Vec::new();
            let decided = self.on_letter(ctx, letter, &mut faults).await;
            if decided.is_ok() {
                // The tasks the letter woke run here, as part of its request.
                self.settle(ctx, &mut faults).await;
            }
            self.trace = None;
            let decided = decided?;
            // Faults are always recorded; the host's own stop wins.
            let counted = self.verdict(faults);
            self.write_refusals(ctx).await;
            match decided.or(counted) {
                Some(s) => Err(self.stop(ctx, s).await),
                None => Ok(()),
            }
        })
    }
}

/// Opens `service`'s `event` subscription again, at the address the closed
/// one went to; false when the send failed for good.
async fn resubscribe(
    ctx: &Ctx,
    pending: &Pending,
    service: &'static str,
    event: &'static str,
    to: Address,
) -> bool {
    let body = call_body("subscribe", event.as_bytes().to_vec());
    let l = letter(ctx, Kind::StreamOpen, to.clone(), body, None);
    let id = l.id;
    // Recorded before the send, so a fast event always finds it.
    lock(pending).insert(id, Waiting::Events { service, event, to });
    if send_waiting(ctx, l, None).await.is_err() {
        lock(pending).remove(&id);
        return false;
    }
    true
}
