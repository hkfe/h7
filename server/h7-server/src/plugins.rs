//! The Luau runtime lives on its own thread (Lua state cannot move
//! between threads). One runtime runs the built-ins and the user's
//! scripts and installed plugins in `<home>/scripts` (the defaults are
//! seeded there, see [`crate::seed`]), once for the whole server: it hears
//! every thread's events.
//!
//! A folder's own `.h7/scripts` no longer load (0.5.0): the first
//! `ui.load` for a folder that still has some shows a notice, once per
//! folder while the server runs. A folder's own Claude settings
//! (`.claude/settings`, `.mcp.json`) still wait for the user to trust the
//! folder: the first `ui.load` there asks, until the user answers; the
//! answer is kept in `<home>/trusted.json`.
//!
//! The user's plugin API v1 code does not load either (design spec
//! 20.1): a v1 plugin or loose script is listed as `needs-migrate`, with
//! one notice (and a log line) naming `h7/needs_migrate` and `h7 plugin
//! migrate`. Only the built-in script runs here: every Official plugin is
//! plugin API v2 code, which [`crate::plugins_v2`] runs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::gate::{GateRequest, Policy, Verdicts};
use h7_core::{Completion, Core, Session};
use h7_lua::{
    AgentStart, AgentsAccess, Budgets, BypassAccess, Check, ClientView, Consent, FaultBook,
    FormAnswer, HistoryAccess, HistoryAnswer, HistoryJob, HttpRequest, HttpResponse, KeyBinding,
    ModelAccess, NetAccess, Origin, PluginId, Run, RunAccess, RunOutput, ScriptCommand, Scripts,
    SessionsAccess, Setup, Size, StatsBook, StoreBook, Ui, UiPiece, V2Folders, next_ui_id,
};
use h7_protocol::{ClientKind, Event, Level};

use crate::conn::Conn;
use crate::hub::Hub;
use crate::log;
use crate::net::{self, Net};
use crate::presence::PresenceProvider;

const BUILTIN: &str = include_str!("builtin.luau");

/// Modules v1's `h7.require` gives in place of a plugin the v2 runtime
/// runs (see `Setup::bridges`).
const BRIDGES: &[(&str, &str)] = &[("motion", include_str!("bridges/motion.luau"))];

/// Whether the v1 gate is on: always, except in a test build told
/// `H7_TEST_V1_PLUGINS=load` (the server's own tests of the v1 runtime,
/// h7-qa and the TUI's snapshots, which run v1 test scripts until the v1
/// runtime goes).
pub fn v1_gate_on() -> bool {
    let test_build = h7_core::testkit::ON || cfg!(debug_assertions);
    !(test_build && std::env::var("H7_TEST_V1_PLUGINS").is_ok_and(|v| v == "load"))
}

/// The v1 gate the runtime loads with ([`h7_lua::Setup::v1`]).
fn v1_gate() -> Option<h7_lua::V1Allowed> {
    // Every Official plugin is v2 code now: no v1 plugin passes.
    v1_gate_on().then(|| Rc::new(|_: &str| false) as h7_lua::V1Allowed)
}

/// How often script files are checked for changes.
const RELOAD_CHECK: Duration = Duration::from_millis(500);

/// A thread's record as plugins read it (`h7.sessions()`,
/// `session:info()`): the v1 `SessionSnapshot` only. Every field is named,
/// so one added to the record is left out of plugins until chosen here.
fn plugin_record(info: h7_protocol::SessionInfo) -> h7_protocol::SessionInfo {
    let h7_protocol::SessionInfo {
        session_id,
        rev,
        chat_id,
        aliases,
        title,
        name,
        pinned,
        cwd,
        model,
        mode,
        effort,
        busy,
        waiting,
        since_ms,
        action,
        asks,
        attached_clients,
        background,
        dormant,
        // `SessionSnapshot.interrupted` (@since 1.1).
        interrupted,
        // Unsent prompts are not in the v1 API, nor is the agent, nor
        // what the mode may turn out to be.
        queued: _,
        backend: _,
        may_bypass: _,
    } = info;
    h7_protocol::SessionInfo {
        session_id,
        rev,
        chat_id,
        aliases,
        title,
        name,
        pinned,
        cwd,
        model,
        mode,
        effort,
        busy,
        waiting,
        since_ms,
        action,
        asks,
        attached_clients,
        background,
        dormant,
        interrupted,
        queued: Vec::new(),
        backend: None,
        may_bypass: None,
    }
}

/// What scripts see of a connection once it has said hello.
pub fn client_view(conn: &Conn, session: Option<String>) -> Option<ClientView> {
    let info = conn.info()?;
    let declared = &info.declaration;
    Some(ClientView {
        conn: info.conn,
        kind: declared.kind,
        name: declared.name.clone(),
        version: declared.version.clone(),
        label: declared.label.clone(),
        platform: declared.platform.clone(),
        caps: info.caps.names(),
        instance: declared.instance.clone(),
        protocol: info.protocol,
        session,
        // QA plays a window for scripts, but leaves start-up warnings
        // and the thread's window count to real windows.
        window: conn.is_window() || declared.kind == ClientKind::Qa,
        since: info.connected_ms,
    })
}

/// The event kinds some runtime listens for, so the hub's threads do not
/// pass on what nobody hears (text as it streams, mostly).
#[derive(Default)]
struct Wanted {
    /// The plugins have loaded once: until then every kind is kept.
    known: AtomicBool,
    star: AtomicBool,
    kinds: RwLock<HashSet<String>>,
}

impl Wanted {
    fn wants(&self, kind: &str) -> bool {
        if !self.known.load(Ordering::Relaxed) {
            return true;
        }
        let named = || (self.kinds.read().unwrap_or_else(|e| e.into_inner())).contains(kind);
        match h7_lua::opt_in(kind) {
            true => named(),
            false => self.star.load(Ordering::Relaxed) || named(),
        }
    }
}

/// What plugins get with each `turn_ended` of a thread, besides the event:
/// `is_error`, `cost_delta_usd` (what this turn cost: the event's
/// `cost_usd` is the chat's total), `model`, `chat_id`, `turn` (1, 2, ...
/// in this thread since the server started) and `id`, unique to the turn,
/// to count it once. Model and chat id follow the thread's events in
/// order, so a later turn's never shows on this one.
pub struct TurnFacts {
    turns: u64,
    /// The chat's highest total cost so far.
    cost: f64,
    model: Option<String>,
    chat_id: Option<String>,
    /// This server's epoch: thread ids and turn numbers start again with
    /// each server.
    epoch: u64,
}

impl TurnFacts {
    /// For a thread whose chat had cost `cost` so far, on `model`, as chat
    /// `chat_id`, in server `epoch`.
    pub fn new(cost: f64, model: Option<String>, chat_id: Option<String>, epoch: u64) -> TurnFacts {
        TurnFacts {
            turns: 0,
            cost,
            model,
            chat_id,
            epoch,
        }
    }

    /// The facts for `event` of thread `session_id`: none unless a turn
    /// ended.
    pub fn follow(
        &mut self,
        session_id: &str,
        event: &Event,
    ) -> serde_json::Map<String, serde_json::Value> {
        self.turn(session_id, event, now_ms())
    }

    fn turn(
        &mut self,
        session_id: &str,
        event: &Event,
        at: u64,
    ) -> serde_json::Map<String, serde_json::Value> {
        let (cost_usd, is_error) = match event {
            Event::Started {
                session_id, model, ..
            } => {
                self.chat_id = Some(session_id.clone());
                self.model = Some(model.clone());
                return serde_json::Map::new();
            }
            Event::Status {
                model: Some(model), ..
            } => {
                self.model = Some(model.clone());
                return serde_json::Map::new();
            }
            Event::TurnEnded {
                cost_usd, is_error, ..
            } => (*cost_usd, *is_error),
            _ => return serde_json::Map::new(),
        };
        self.turns += 1;
        // A total that is missing (0) or went down is no negative cost,
        // and the next turn still counts from the highest one.
        let delta = (cost_usd - self.cost).max(0.0);
        self.cost = self.cost.max(cost_usd);
        let facts = serde_json::json!({
            "is_error": is_error,
            "cost_delta_usd": delta,
            "model": self.model,
            "chat_id": self.chat_id,
            "turn": self.turns,
            "id": format!("{session_id}:{}:{}", self.epoch, self.turns),
            "at_ms": at,
        });
        match facts {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        }
    }
}

/// What the plugin thread last saw of the approvals hooks, published at
/// once: an approval skips the plugin thread only when no plugin has a
/// hook or lost one.
#[derive(Default)]
struct Guards(Mutex<GuardView>);

#[derive(Default)]
struct GuardView {
    /// The plugins have loaded once: until then approvals wait for them.
    known: bool,
    /// Hooks registered plus hooks lost.
    armed: usize,
}

impl Guards {
    fn active(&self) -> bool {
        let view = self.0.lock().unwrap_or_else(|e| e.into_inner());
        !view.known || view.armed > 0
    }

    fn publish(&self, view: GuardView) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = view;
    }
}

/// The approvals gate of one thread (see [`h7_core::gate`]): its requests
/// go to every approvals hook.
struct LuaPolicy {
    /// The thread's id, known once the hub took it in.
    thread: Arc<OnceLock<String>>,
    jobs: Sender<Job>,
    guards: Arc<Guards>,
}

impl Policy for LuaPolicy {
    fn active(&self, _cwd: &Path) -> bool {
        self.guards.active()
    }

    fn decide(
        &self,
        mut req: GateRequest,
        deadline: Duration,
        done: Box<dyn FnOnce(Verdicts) + Send>,
    ) {
        req.session_id = self.thread.get().cloned().unwrap_or_default();
        let until = Instant::now() + deadline;
        // A plugin thread that is gone never answers: the gate's own
        // deadline asks the user.
        let _ = self.jobs.send(Job::Gate {
            request: Box::new(req),
            until,
            done,
        });
    }
}

/// The folder a job is for (its window's or its thread's): the base of a
/// plugin's relative `cwd` when it runs for no thread.
type Here = Arc<Mutex<Option<PathBuf>>>;

/// The last command list, shared with the plugin thread, which writes it
/// and keeps it current as plugins change.
type Listed = Arc<LastList>;

/// The last command list the plugins gave. Every folder has the same one
/// (a folder's `.h7/scripts` no longer load), so there is one list, not
/// one per folder that ever asked: keeping it current costs the same with
/// one folder or thousands.
#[derive(Default)]
struct LastList(Mutex<Option<Arc<Vec<ScriptCommand>>>>);

impl LastList {
    /// The list, once one was asked for.
    fn get(&self) -> Option<Arc<Vec<ScriptCommand>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether a list was asked for yet: until then there is none to keep.
    fn is_set(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Notes `commands` as the list. An unchanged one keeps the list
    /// there. Whether it changed.
    fn note(&self, commands: Vec<ScriptCommand>) -> bool {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_deref() == Some(&commands) {
            return false;
        }
        *last = Some(Arc::new(commands));
        true
    }
}

/// The folder plugin code runs for: its thread's, else the job's.
fn base(session: Option<&Session>, here: &Here) -> Option<PathBuf> {
    session
        .map(|s| s.status().cwd)
        .or_else(|| here.lock().unwrap_or_else(|e| e.into_inner()).clone())
}

/// How long a caller waits for the plugin thread: a plugin that hangs is
/// stopped well before (see [`Budgets`]), so this only bounds the rest.
const CALL_WAIT: Duration = Duration::from_secs(5);

/// [`CALL_WAIT`], or `H7_PLUGIN_CALL_WAIT_MS` (for tests).
fn call_wait() -> Duration {
    std::env::var("H7_PLUGIN_CALL_WAIT_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(CALL_WAIT, Duration::from_millis)
}

/// How long [`Plugins::commands_soon`] waits when it has no list yet.
const SOON: Duration = Duration::from_millis(300);

/// The answer to `job`, or `None` after [`call_wait`], logged.
fn wait<T>(answer: &mpsc::Receiver<T>, job: &str) -> Option<T> {
    wait_for(answer, job, call_wait())
}

/// The answer to `job`, or `None` after `limit`, logged.
fn wait_for<T>(answer: &mpsc::Receiver<T>, job: &str, limit: Duration) -> Option<T> {
    match answer.recv_timeout(limit) {
        Ok(answer) => Some(answer),
        Err(RecvTimeoutError::Timeout) => {
            log::write(format!(
                "plugins: {job} got no answer in {} ms",
                limit.as_millis()
            ));
            None
        }
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// What a command or key got from the plugin thread.
#[derive(Debug)]
pub enum Call<T> {
    /// A script took it and showed this.
    Done(T),
    /// No script has it.
    NotFound,
    /// The plugin thread did not answer in time. A command still queued
    /// then never runs; one that had started runs to its end, and what it
    /// shows is dropped (as it always was).
    TimedOut,
}

/// The answer to a command or key `job`, waited for as [`wait`] does. On a
/// timeout the job is marked `given_up`: the plugin thread skips a command
/// that has not started.
fn wait_call<T>(answer: &mpsc::Receiver<Option<T>>, given_up: &AtomicBool, job: &str) -> Call<T> {
    match wait(answer, job) {
        Some(Some(shown)) => Call::Done(shown),
        Some(None) => Call::NotFound,
        None => {
            given_up.store(true, Ordering::SeqCst);
            // It may have answered as it was given up.
            match answer.try_recv() {
                Ok(Some(shown)) => Call::Done(shown),
                Ok(None) => Call::NotFound,
                Err(_) => Call::TimedOut,
            }
        }
    }
}

/// The budgets plugins run with: [`Budgets::default`], or every handler,
/// key and call `H7_PLUGIN_BUDGET_MS` (for tests).
fn budgets() -> Budgets {
    std::env::var("H7_PLUGIN_BUDGET_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Budgets::scaled)
        .unwrap_or_default()
}

/// Whether each default plugin's files are as H7 ships them, by name:
/// hashing a plugin's files is worked out once, again after a reload.
#[derive(Clone, Default)]
pub struct DefaultCache(Arc<Mutex<HashMap<String, bool>>>);

impl DefaultCache {
    fn intact(&self, home: &Path, name: &str) -> bool {
        let mut known = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *known
            .entry(name.to_string())
            .or_insert_with(|| crate::seed::default_intact(home, name))
    }

    /// Files changed: work it out again.
    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Permissions the user is always asked for, even by H7's own default
/// plugins: `history` reads every Claude Code chat on the computer.
const ALWAYS_ASK: &[&str] = &["history"];

/// Permissions a plugin a folder's `.h7/scripts` brings never gets: they
/// reach past the folder (OS notifications, every chat).
const HOME_ONLY: &[&str] = &["notify", "history"];

/// Whether plugin `id` may use its permissions without asking: H7's
/// built-in script, and H7's default plugins as it ships them. An edited
/// default, a same-named plugin from a registry, a dev folder (`h7 plugin
/// dev`) of a default's name, and any plugin a folder's `.h7/scripts`
/// brings ask, as every other plugin does.
fn trusted_default(core: &Core, defaults: &DefaultCache, id: &PluginId) -> bool {
    match &id.origin {
        Origin::Builtin => true,
        Origin::Home => defaults.intact(core.h7_home(), &id.name),
        Origin::Folder(_) | Origin::Dev(_) => false,
    }
}

/// Whether the user let plugin `id` have `permission`: a home plugin under
/// `[plugins.allowed]` in config.toml, by name; a dev plugin in
/// `trusted.json`, for its dev folder only (never what an installed plugin
/// of its name was given). A folder's plugin no longer loads (0.5.0), so
/// it never has one.
fn allowed(core: &Core, id: &PluginId, permission: &str) -> bool {
    match &id.origin {
        Origin::Builtin => true,
        Origin::Home => core.plugin_allowed(&id.name, permission),
        Origin::Folder(_) => false,
        Origin::Dev(dir) => core.dev_plugin_allowed(dir, &id.name, permission),
    }
}

/// Records that plugin `id` may have `permission`, where [`allowed`] reads it.
fn allow(core: &Core, id: &PluginId, permission: &str) -> std::io::Result<()> {
    match &id.origin {
        Origin::Builtin => Ok(()),
        Origin::Home => core.allow_plugin(&id.name, permission),
        Origin::Folder(_) => Ok(()),
        Origin::Dev(dir) => core.allow_dev_plugin(dir, &id.name, permission),
    }
}

/// Who may use which permission, for the access builders.
#[derive(Clone)]
pub struct Grants {
    core: Arc<Core>,
    defaults: DefaultCache,
}

impl Grants {
    pub fn new(core: &Arc<Core>, defaults: &DefaultCache) -> Grants {
        Grants {
            core: Arc::clone(core),
            defaults: defaults.clone(),
        }
    }

    /// H7's own may (but for [`ALWAYS_ASK`]); others once the user said
    /// so. A folder's plugin never gets [`HOME_ONLY`] ones.
    pub fn allowed(&self, id: &PluginId, permission: &str) -> bool {
        let folder = matches!(id.origin, Origin::Folder(_));
        if folder && HOME_ONLY.contains(&permission) {
            return false;
        }
        let trusted =
            trusted_default(&self.core, &self.defaults, id) && !ALWAYS_ASK.contains(&permission);
        trusted || allowed(&self.core, id, permission)
    }

    /// The user said yes: kept, or logged when it cannot be (`what` it may do).
    pub fn allow(&self, id: &PluginId, permission: &str, what: &str) {
        if let Err(e) = allow(&self.core, id, permission) {
            let plugin = id.label();
            log::write(format!("could not record that {plugin} may {what}: {e}"));
        }
    }
}

/// Whether plugin `plugin` may turn Claude's approvals off
/// (`bypassPermissions`): a dev folder of that name if one loads, else the
/// home one.
pub fn may_bypass(core: &Core, plugin: &str) -> bool {
    let origin = match dev_folder(core.h7_home(), plugin) {
        Some(dir) => Origin::Dev(dir),
        None => Origin::Home,
    };
    let id = PluginId {
        name: plugin.to_string(),
        origin,
    };
    trusted_default(core, &DefaultCache::default(), &id) || allowed(core, &id, "bypass")
}

/// The dev folder (`plugins.dev`) that loads as plugin `plugin`, if one
/// does: the last of that name with an `init.luau` (or `src/init.luau`),
/// as the scripts load.
fn dev_folder(home: &Path, plugin: &str) -> Option<PathBuf> {
    let dev = crate::plugin_cmd::dev_in(home).unwrap_or_default();
    (dev.into_iter().rev()).find(|dir| {
        dir.file_name().is_some_and(|n| n == plugin) && h7_manifest::code_dir(dir).is_some()
    })
}

/// Which plugins may use `h7.plugins` (the `manage` permission): H7's
/// default plugins may; others once allowed from a shell. Never asked.
fn manage_access(grants: &Grants, home: &Path, hub: &Weak<Hub>, at: &At) -> h7_lua::ManageAccess {
    let grants = grants.clone();
    let (home, hub, at) = (home.to_path_buf(), hub.clone(), at.clone());
    h7_lua::ManageAccess {
        allowed: Arc::new(move |id: &PluginId| grants.allowed(id, "manage")),
        // `h7 plugin available` (the install handler, in Python), off the
        // plugin thread: it may fetch the registry.
        registry: Some(Arc::new(move |id: u64, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let (home, jobs, here) = (home.clone(), at.jobs.clone(), at.now());
            thread::spawn(move || {
                let out = crate::pkg::run_argv(&home, &["available".to_string()]);
                let result = if out.failed {
                    Err(out.lines.join("\n"))
                } else {
                    Ok(out.lines)
                };
                let _ = jobs.send(Job::RegistryRead {
                    here,
                    session_id,
                    id,
                    result,
                });
            });
        })),
    }
}

/// How plugins turn Claude's approvals off (`bypassPermissions`): H7's
/// default plugins may; others once the user said so.
fn bypass_access(grants: &Grants) -> BypassAccess {
    let (a, b) = (grants.clone(), grants.clone());
    BypassAccess {
        allowed: Arc::new(move |id: &PluginId| a.allowed(id, "bypass")),
        allow: Arc::new(move |id: &PluginId| b.allow(id, "bypass", "turn approvals off")),
    }
}

/// How plugins drive threads other than the one their event or command is
/// about: H7's default plugins may; others once the user said so
/// (`sessions` under `[plugins.allowed]`).
fn sessions_access(grants: &Grants) -> SessionsAccess {
    let (a, b) = (grants.clone(), grants.clone());
    SessionsAccess {
        allowed: Arc::new(move |id: &PluginId| a.allowed(id, "sessions")),
        allow: Arc::new(move |id: &PluginId| b.allow(id, "sessions", "drive other threads")),
    }
}

/// How plugins of runtime `runtime` ask a model: H7's default plugins
/// may; others once the user said so (`[plugins.allowed]` in config.toml).
/// A call runs the user's `claude` headless on its own thread, in the
/// thread's folder (else the window's, else the H7 home), and its answer
/// comes back to the plugin thread as a job. A call about a thread on
/// another backend (Codex) is refused: its text is not sent to Claude. So
/// is one about a thread whose change of agent is pending ([`may_ask`]).
fn model_access(grants: &Grants, core: &Arc<Core>, hub: &Weak<Hub>, at: &At) -> ModelAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "model");
    let allow = move |id: &PluginId| b.allow(id, "model", "use the model");
    let start = {
        let (core, hub, at) = (Arc::clone(core), hub.clone(), at.clone());
        move |id: u64, completion: Completion, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            if session.is_some_and(|s| !may_ask(&s.snapshot())) {
                let _ = at.jobs.send(Job::Completed {
                    here: at.now(),
                    session_id,
                    id,
                    result: Err("Plugin model calls are unavailable for this backend".into()),
                });
                return;
            }
            let folder = base(session, &at.here).unwrap_or_else(|| core.h7_home().to_path_buf());
            let (program, jobs) = (core.claude_program(), at.jobs.clone());
            let here = at.now();
            thread::spawn(move || {
                let timeout = h7_claude::complete::TIMEOUT;
                let result = h7_claude::complete::complete(&program, &folder, &completion, timeout);
                if let Err(e) = &result {
                    log::write(format!("model call for a plugin: {e}"));
                }
                let _ = jobs.send(Job::Completed {
                    here,
                    session_id,
                    id,
                    result,
                });
            });
        }
    };
    ModelAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(start),
    }
}

/// Whether text of a thread may go to Claude for a plugin: it is on Claude,
/// and Claude has the conversation. After a swap from Codex it gets that
/// only with the user's next message, so not while the swap is pending.
/// `now` is one moment of the thread: a swap that settles, or a second one,
/// cannot come between the two.
fn may_ask(now: &h7_core::Snapshot) -> bool {
    let pending = now.swap.as_ref().is_some_and(|swap| swap.pending.is_some());
    now.backend == h7_core::backends::DEFAULT && !pending
}

/// How plugins of a runtime run programs (`h7.run`): a program the user
/// let the plugin run (`run:<cmd>` under `[plugins.allowed]`; H7's
/// defaults may), found on `PATH`, on its own thread, in the folder asked
/// for (a relative one from the thread's folder, else the window's); the
/// result comes back to the plugin thread as a job.
fn run_access(grants: &Grants, hub: &Weak<Hub>, at: &At) -> RunAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId, cmd: &str| a.allowed(id, &format!("run:{cmd}"));
    let allow = move |id: &PluginId, cmds: &[String]| {
        for cmd in cmds {
            b.allow(id, &format!("run:{cmd}"), &format!("run {cmd}"));
        }
    };
    let start = {
        let (hub, at) = (hub.clone(), at.clone());
        move |id: u64, mut run: Run, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let folder = match base(session, &at.here) {
                Some(base) => Ok(base.join(&run.cwd)),
                None if run.cwd.is_absolute() => Ok(run.cwd.clone()),
                None => Err("h7.run: no folder; pass cwd".to_string()),
            };
            let (jobs, here) = (at.jobs.clone(), at.now());
            thread::spawn(move || {
                let path = std::env::var_os("PATH");
                let result = match folder {
                    Err(why) => Err(why),
                    Ok(folder) => {
                        run.cwd = folder;
                        match h7_core::run::find(&run.cmd, path) {
                            Some(program) => h7_core::run::run(&program, &run),
                            None => {
                                Err(format!("{} is not installed (not found on PATH)", run.cmd))
                            }
                        }
                    }
                };
                if let Err(e) = &result {
                    log::write(format!("a plugin ran {}: {e}", run.cmd));
                }
                let _ = jobs.send(Job::Ran {
                    here,
                    session_id,
                    id,
                    result,
                });
            });
        }
    };
    RunAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(start),
    }
}

/// Runs one `h7.history` job against Claude's folder.
fn history_job(job: HistoryJob, claude_dir: &Path) -> std::io::Result<HistoryAnswer> {
    match job {
        HistoryJob::Scan(cursor) => {
            h7_core::history_scan(claude_dir, cursor.as_deref(), h7_lua::SCAN_BYTES)
                .map(HistoryAnswer::Scan)
        }
        HistoryJob::Usage(since) => {
            h7_core::history_usage(claude_dir, since).map(HistoryAnswer::Usage)
        }
    }
}

/// How plugins of a runtime reach the network (`h7.http`): the hosts the
/// user let the plugin reach (`network:<host>` under `[plugins.allowed]`;
/// H7's defaults may), each request checked and sent by [`Net`] off the
/// plugin thread; the result comes back to the plugin thread as a job.
fn net_access(grants: &Grants, net: &Arc<Net>, at: &At) -> NetAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId, host: &str| a.allowed(id, &format!("network:{host}"));
    let allow = move |id: &PluginId, hosts: &[String]| {
        for host in hosts {
            b.allow(id, &format!("network:{host}"), &format!("reach {host}"));
        }
    };
    let start = {
        let (net, at) = (Arc::clone(net), at.clone());
        move |id: u64, plugin: &PluginId, hosts: Vec<String>, request: HttpRequest| {
            let (jobs, here) = (at.jobs.clone(), at.now());
            let name = plugin.name.clone();
            let done = Box::new(
                move |result: Result<net::Response, h7_lua::error::H7Error>| {
                    if let Err(e) = &result {
                        log::write(format!("{name}: a request failed: {}", e.code));
                    }
                    let result = result.map(|r| HttpResponse {
                        status: r.status,
                        headers: r.headers,
                        body: r.body,
                        url: r.url,
                    });
                    let _ = jobs.send(Job::Fetched { here, id, result });
                },
            );
            net.submit(&plugin.key(), &plugin.name, hosts, to_net(request), done)
        }
    };
    NetAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(start),
    }
}

fn to_net(request: HttpRequest) -> net::Request {
    net::Request {
        method: request.method,
        url: request.url,
        headers: (request.headers.into_iter())
            .map(|h| net::Header {
                name: h.name,
                value: h.value,
                secret: h.secret,
            })
            .collect(),
        body: request.body,
        timeout: request.timeout,
        max_bytes: request.max_bytes,
    }
}

/// How plugins of a runtime read every Claude chat (`h7.history`):
/// once the user let the plugin (`history` under `[plugins.allowed]`;
/// H7's defaults are asked too). Each job runs on a thread of its own.
fn history_access(grants: &Grants, core: &Arc<Core>, hub: &Weak<Hub>, at: &At) -> HistoryAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "history");
    let allow = move |id: &PluginId| b.allow(id, "history", "read every chat");
    let scan = {
        let (claude_dir, hub, at) = (core.claude_dir().to_path_buf(), hub.clone(), at.clone());
        move |id: u64, job: HistoryJob, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let claude_dir = claude_dir.clone();
            let (jobs, here) = (at.jobs.clone(), at.now());
            let spawned = thread::Builder::new()
                .name("h7-history-scan".into())
                .spawn(move || {
                    let result = history_job(job, &claude_dir)
                        .map_err(|e| format!("cannot read Claude's chats: {e}"));
                    if let Err(e) = &result {
                        log::write(format!("a plugin called h7.history: {e}"));
                    }
                    let _ = jobs.send(Job::Scanned {
                        here,
                        session_id,
                        id,
                        result,
                    });
                });
            if let Err(e) = spawned {
                log::write(format!("cannot start a scan of the chats: {e}"));
            }
        }
    };
    HistoryAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(scan),
    }
}

/// How plugins of a runtime start background sessions
/// (`h7.agents.start`): once the user let the plugin (`agents` under
/// `[plugins.allowed]`; H7's defaults may). The session opens in its
/// folder (a relative one from the thread's folder, else the window's),
/// its first message goes out, and the hub lists it as a background
/// session.
fn agents_access(grants: &Grants, hub: &Weak<Hub>, at: &At) -> AgentsAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "agents");
    let allow = move |id: &PluginId| b.allow(id, "agents", "start sessions");
    let start = {
        let (hub, at) = (hub.clone(), at.clone());
        move |id: &PluginId, start: AgentStart, origin: Option<&Session>| {
            let plugin = id.name.as_str();
            let hub = hub.upgrade().ok_or("H7 is stopping")?;
            let base = base(origin, &at.here);
            let folder = match base {
                Some(base) => base.join(&start.cwd),
                None if start.cwd.is_absolute() => start.cwd.clone(),
                None => return Err("h7.agents.start: no folder; pass cwd".into()),
            };
            let folder = folder_at(&folder)?;
            let session = (hub.core)
                .open(h7_core::Open::New(folder.clone()))
                .map_err(|e| e.to_string())?;
            // The environment of the shell that opened the thread it was
            // started from.
            session.set_env(origin.and_then(Session::env));
            if let Some(model) = &start.model {
                session.set_model(model).map_err(|e| e.to_string())?;
            }
            // Never a mode the plugin did not ask for that turns approvals
            // off: a config that does is the user's own sessions' default.
            let mode = match &start.mode {
                Some(mode) => mode.clone(),
                None => match hub.core.default_mode() {
                    mode if mode == h7_lua::BYPASS_MODE => "default".to_string(),
                    mode => mode,
                },
            };
            session.set_mode(&mode).map_err(|e| e.to_string())?;
            let background = h7_protocol::Background {
                by: plugin.to_string(),
                name: start.name.clone(),
                started_at: now_ms(),
                ..Default::default()
            };
            // The chat that started it hears when it is done.
            let origin = crate::hub::Origin {
                cwd: base_or(&folder, origin, &at.here),
                session_id: origin.and_then(|s| hub.id_of(s)),
            };
            let id = hub.add_background(session.clone(), background, origin);
            log::write(format!(
                "session {id}: started in the background by {plugin}"
            ));
            // Its launch looks for `claude` on its PATH (a folder on a drive
            // that does not answer can take long): never on the plugins'
            // thread, which a script's time budget counts. One that fails
            // tells the plugin (`background_ended`, reason `ended`) and
            // leaves no row behind. The id goes back once the launch holds
            // the session: what the plugin sends then comes after the
            // prompt, and an interrupt stops the launch.
            let (prompt, launching) = (start.prompt.clone(), id.clone());
            let weak = Arc::downgrade(&hub);
            let (held, holds) = mpsc::channel();
            let spawned = thread::Builder::new()
                .name("h7-agent-start".into())
                .spawn(move || {
                    let _ = h7_core::testkit::fault("agents.start");
                    let sent = session.send_first(&prompt, || {
                        let _ = held.send(());
                    });
                    let Err(e) = sent else {
                        return;
                    };
                    log::write(format!(
                        "session {launching}: could not start ({e}), closed"
                    ));
                    if let Some(hub) = weak.upgrade() {
                        let end = serde_json::json!({
                            "reason": "ended",
                            "text": format!("could not start: {e}"),
                        });
                        hub.background_ended(&launching, vec![end]);
                        hub.close(&launching);
                    }
                });
            if let Err(e) = spawned {
                hub.close(&id);
                return Err(format!("cannot start a session: {e}"));
            }
            let _ = holds.recv();
            Ok(id)
        }
    };
    AgentsAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(start),
    }
}

/// The folder `path` names, checked on disk, in one spelling per folder
/// (`repo/.`, `repo/` or `x/../repo` is `repo`): chats are listed by it.
fn folder_at(path: &Path) -> Result<PathBuf, String> {
    // The filesystem resolves it: a link or a missing folder before `..`
    // is what the system says it is.
    if !path.is_dir() {
        return Err(format!("no folder {}", path.display()));
    }
    // A link's target may be named in bytes that are not UTF-8: threads keep
    // their folder as text, and one such folder would stop them all being kept.
    let folder = tidy(path)?;
    if folder.to_str().is_none() {
        return Err(format!("folder {} is not named in UTF-8", folder.display()));
    }
    Ok(folder)
}

/// `path` without `.` and `..` parts, naming the same folder as the
/// filesystem resolves it. Windows takes `..` off the part before it
/// whatever that part is, and resolves a drive-relative `C:..`. A trailing
/// separator goes too: `C:\repo\` would be another project key.
#[cfg(windows)]
pub(crate) fn tidy(path: &Path) -> Result<PathBuf, String> {
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    Ok(full.components().collect())
}

/// `path` without `.` and `..` parts, naming the same folder as the
/// filesystem resolves it: `..` after a link is the link's target's parent,
/// so the part before it is resolved first. A part that cannot be looked
/// up (the folder changed since it was checked) is an error, not a guess.
#[cfg(not(windows))]
pub(crate) fn tidy(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    let gone =
                        |at: &Path, e: std::io::Error| format!("no folder {}: {e}", at.display());
                    let meta = out.symlink_metadata().map_err(|e| gone(&out, e))?;
                    if meta.is_symlink() {
                        out = std::fs::canonicalize(&out).map_err(|e| gone(&out, e))?;
                    }
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(".."),
            },
            part => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    Ok(out)
}

/// The folder a background session was started from: its thread's, else
/// the window's, else its own.
fn base_or(folder: &Path, session: Option<&Session>, here: &Here) -> PathBuf {
    base(session, here).unwrap_or_else(|| folder.to_path_buf())
}

/// What the access builders need to send results back to the runtime.
#[derive(Clone)]
struct At {
    jobs: Sender<Job>,
    here: Here,
}

impl At {
    /// The folder of the job that runs now, for its callback.
    fn now(&self) -> Option<PathBuf> {
        self.here.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// A hook's name as an event kind's: `PreToolUse` gives `pre_tool_use`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        }
    }
    out
}

fn now_ms() -> u64 {
    h7_core::testkit::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// What a script showed, and the session it is about.
#[derive(Default)]
pub struct Shown {
    pub session_id: Option<String>,
    pub ui: Vec<Ui>,
    /// The pieces shown for one window (from its key or command, or
    /// inside `h7.window`), by `ui_id`: they go to that window alone.
    pub windows: BTreeMap<String, u64>,
}

enum Job {
    /// Finish the jobs ahead of this one and stop running plugins.
    Stop(Sender<()>),
    /// An approval for the approvals hooks: `done` gets their answers.
    Gate {
        request: Box<GateRequest>,
        until: Instant,
        done: Box<dyn FnOnce(Verdicts) + Send>,
    },
    Commands {
        cwd: PathBuf,
        reply: Sender<Vec<ScriptCommand>>,
    },
    /// A home plugin's health (`/plugin info`), one line per check.
    /// Opens plugin `name`'s settings form: the piece and its `ui_id`, or
    /// why there is none.
    Form {
        name: String,
        reply: Sender<Option<Result<Ui, String>>>,
        given_up: Arc<AtomicBool>,
    },
    /// Answers settings form `ui_id`: the form again (`Some`), or closed.
    FormReply {
        ui_id: String,
        rev: String,
        op: h7_protocol::FormOp,
        values: BTreeMap<String, serde_json::Value>,
        reply: Sender<Option<Result<Option<Ui>, String>>>,
        given_up: Arc<AtomicBool>,
    },
    Health {
        name: String,
        reply: Sender<Option<Vec<Check>>>,
        /// Set when the caller stopped waiting: not run if not started.
        given_up: Arc<AtomicBool>,
    },
    Run {
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
        /// The window that sent it.
        window: u64,
        reply: Sender<Option<Shown>>,
        /// Set when the caller stopped waiting: not run if not started.
        given_up: Arc<AtomicBool>,
    },
    /// A model call a script made has its answer.
    Completed {
        /// The folder of the job that made the call.
        here: Option<PathBuf>,
        session_id: Option<String>,
        id: u64,
        result: Result<String, String>,
    },
    /// A program a script ran has ended.
    Ran {
        /// The folder of the job that started it.
        here: Option<PathBuf>,
        session_id: Option<String>,
        id: u64,
        result: Result<RunOutput, String>,
    },
    /// A plugin manager's read of the registry has its answer.
    RegistryRead {
        /// The folder of the job that asked.
        here: Option<PathBuf>,
        /// The thread the call was about, if any.
        session_id: Option<String>,
        id: u64,
        result: Result<Vec<String>, String>,
    },
    /// An HTTP request a script made has its response.
    Fetched {
        /// The folder of the job that made it.
        here: Option<PathBuf>,
        id: u64,
        result: Result<HttpResponse, h7_lua::error::H7Error>,
    },
    /// A scan of Claude's chats a script started has its batch.
    Scanned {
        /// The folder of the job that started it.
        here: Option<PathBuf>,
        session_id: Option<String>,
        id: u64,
        result: Result<h7_lua::HistoryAnswer, String>,
    },
    Event {
        session_id: String,
        session: Session,
        /// A protocol event, or one only scripts see (`opened`).
        event: serde_json::Value,
    },
    /// Something only scripts see, for one runtime and maybe one of its
    /// sessions (`background_ended`, `client_joined`, `client_left`).
    About {
        /// The folder it is about, if any: the base of a relative `cwd`.
        cwd: Option<PathBuf>,
        session: Option<(String, Session)>,
        event: serde_json::Value,
    },
    Reply {
        ui_id: String,
        value: Option<u64>,
        reply: Sender<Option<Shown>>,
    },
    Load {
        cwd: PathBuf,
        reply: Sender<Vec<Ui>>,
    },
    /// Agent `agent` may not run in `cwd` until the user trusts it.
    AskAgentTrust {
        cwd: PathBuf,
        agent: String,
        wanted: TrustFor,
        reply: Sender<Ui>,
    },
    Key {
        window: u64,
        cwd: PathBuf,
        key: String,
        view: Option<String>,
        row: Option<String>,
        size: Size,
        session: Option<(String, Session)>,
        reply: Sender<Option<Shown>>,
    },
}

/// A key for the scripts: a bound key, or one for an open screen or popup.
pub struct Key {
    /// The window that sent it: what the scripts show for it goes there.
    pub window: u64,
    pub cwd: PathBuf,
    pub key: String,
    pub view: Option<String>,
    /// The row selected in list `view`.
    pub row: Option<String>,
    pub size: Size,
    pub session: Option<(String, Session)>,
}

pub struct Plugins {
    jobs: Sender<Job>,
    guards: Arc<Guards>,
    /// Each folder's last theme and keys, for a `load` that gets no answer.
    loaded: Mutex<HashMap<PathBuf, Vec<Ui>>>,
    /// The last command list, for a `/claude:` send that must not wait
    /// on the plugin thread.
    listed: Listed,
    wanted: Arc<Wanted>,
    /// Each window client event sent, as `kind conn`, for tests.
    #[cfg(test)]
    pub(crate) client_events: Mutex<Vec<String>>,
}

impl Plugins {
    /// Starts the v1 runtime. `v2` is the plugin folders the v2 runtime
    /// runs: v1 skips them.
    pub fn start(
        hub: Weak<Hub>,
        core: Arc<Core>,
        presence: Arc<dyn PresenceProvider>,
        store: StoreBook,
        v2: V2Folders,
    ) -> Plugins {
        let (jobs, queue) = mpsc::channel();
        let later = jobs.clone();
        let wanted = Arc::new(Wanted::default());
        let heard = Arc::clone(&wanted);
        let guards = Arc::new(Guards::default());
        let guarded = Arc::clone(&guards);
        let listed = Listed::default();
        let lists = Arc::clone(&listed);
        thread::spawn(move || {
            let mut host = Host::new(hub, core, presence, later, heard, store, lists, v2);
            host.note_guards(&guarded);
            let mut checked = Instant::now();
            loop {
                // Whether plugin code ran, and may have changed commands.
                let mut ran = false;
                // Wake for the next timer, if it is due before the check.
                let wait = (host.next_timer())
                    .map(|due| due.saturating_duration_since(Instant::now()))
                    .map_or(RELOAD_CHECK, |due| due.min(RELOAD_CHECK));
                match queue.recv_timeout(wait) {
                    Ok(job) => {
                        if !host.run(job) {
                            return;
                        }
                        host.fan_out();
                        host.forget_dropped();
                        ran = true;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                ran |= host.run_timers();
                ran |= host.note_lazy();
                ran |= host.answer_health();
                if checked.elapsed() >= RELOAD_CHECK {
                    checked = Instant::now();
                    host.reload_changed();
                }
                host.note_guards(&guarded);
                host.note_listed(ran);
            }
        });
        Plugins {
            jobs,
            guards,
            loaded: Mutex::default(),
            listed,
            wanted,
            #[cfg(test)]
            client_events: Mutex::default(),
        }
    }

    /// Let the plugin thread finish its last changes. If a plugin stalls,
    /// still drain what made it into the book. Whether the jobs finished:
    /// not when one is still at work (a write the disk holds up, say).
    pub fn stop(&self) -> bool {
        let (reply, stopped) = mpsc::channel();
        let finished = self.jobs.send(Job::Stop(reply)).is_ok()
            && stopped.recv_timeout(Duration::from_secs(2)).is_ok();
        if !finished {
            log::write("plugins: could not finish the last jobs before shutdown");
        }
        finished
    }

    /// The approvals gate of a thread: `thread` is its id, set once known.
    pub fn policy(&self, thread: Arc<OnceLock<String>>) -> Arc<dyn Policy> {
        Arc::new(LuaPolicy {
            thread,
            jobs: self.jobs.clone(),
            guards: Arc::clone(&self.guards),
        })
    }

    /// The built-ins and script commands for a folder. `None` when the
    /// plugin thread did not answer in time (or is gone).
    pub fn commands(&self, cwd: PathBuf) -> Option<Vec<ScriptCommand>> {
        self.ask_commands(cwd, call_wait())
    }

    /// [`Plugins::commands`], or the last list when the plugin thread does
    /// not answer in time. `None` only when there is neither.
    pub fn commands_or_last(&self, cwd: PathBuf) -> Option<Vec<ScriptCommand>> {
        self.commands(cwd).or_else(|| self.last_commands())
    }

    fn last_commands(&self) -> Option<Vec<ScriptCommand>> {
        self.listed.get().map(|last| last.as_ref().clone())
    }

    /// The last command list, or a new one if the plugin thread gives it
    /// within [`SOON`]: a caller in the control lane must not hold back
    /// interrupts and approvals behind a slow script.
    pub fn commands_soon(&self, cwd: PathBuf) -> Option<Vec<ScriptCommand>> {
        if let Some(last) = self.last_commands() {
            return Some(last);
        }
        self.ask_commands(cwd, SOON.min(call_wait()))
    }

    /// The plugin thread notes the list in `listed` as it answers.
    fn ask_commands(&self, cwd: PathBuf, limit: Duration) -> Option<Vec<ScriptCommand>> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Commands { cwd, reply });
        wait_for(&answer, "commands", limit)
    }

    /// The health of plugin `name` in the user's plugin folder:
    /// [`Call::NotFound`] when it is not there.
    /// Plugin `name`'s settings form (as the runtime reads it), or
    /// why there is none.
    pub fn settings_form(&self, name: String) -> Call<Result<Ui, String>> {
        let (reply, answer) = mpsc::channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let job = Job::Form {
            name,
            reply,
            given_up: Arc::clone(&given_up),
        };
        let _ = self.jobs.send(job);
        wait_call(&answer, &given_up, "settings form")
    }

    /// Answers settings form `ui_id`: the form again, or `None` once it
    /// closed. [`Call::NotFound`] for a form that is not open.
    pub fn form_reply(
        &self,
        ui_id: String,
        rev: String,
        op: h7_protocol::FormOp,
        values: BTreeMap<String, serde_json::Value>,
    ) -> Call<Result<Option<Ui>, String>> {
        let (reply, answer) = mpsc::channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let job = Job::FormReply {
            ui_id,
            rev,
            op,
            values,
            reply,
            given_up: Arc::clone(&given_up),
        };
        let _ = self.jobs.send(job);
        wait_call(&answer, &given_up, "settings form")
    }

    pub fn health(&self, name: String) -> Call<Vec<Check>> {
        let (reply, answer) = mpsc::channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let job = Job::Health {
            name,
            reply,
            given_up: Arc::clone(&given_up),
        };
        let _ = self.jobs.send(job);
        wait_call(&answer, &given_up, "health")
    }

    /// Runs a command: [`Call::NotFound`] if no script has it.
    pub fn run(
        &self,
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
        window: u64,
    ) -> Call<Shown> {
        let (reply, answer) = mpsc::channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let job = Job::Run {
            cwd,
            name,
            args,
            session,
            window,
            reply,
            given_up: Arc::clone(&given_up),
        };
        let _ = self.jobs.send(job);
        wait_call(&answer, &given_up, "command")
    }

    /// Passes a session's event to the scripts; what they show goes to the
    /// session's clients. One no runtime listens for is dropped here.
    pub fn event(&self, session_id: &str, session: Session, event: Event) {
        self.event_with(session_id, session, event, serde_json::Map::new());
    }

    /// [`Plugins::event`] with `facts` added to the table scripts get (a
    /// turn's, see [`TurnFacts`]). Every event gets `at_ms`, when it was
    /// passed on.
    pub fn event_with(
        &self,
        session_id: &str,
        session: Session,
        event: Event,
        facts: serde_json::Map<String, serde_json::Value>,
    ) {
        if let Ok(mut event) = serde_json::to_value(&event) {
            let kind = event["kind"].as_str().unwrap_or_default();
            if !self.wanted.wants(kind) {
                return;
            }
            if let Some(fields) = event.as_object_mut() {
                fields.extend(facts);
                fields.entry("at_ms").or_insert_with(|| now_ms().into());
            }
            let session_id = session_id.into();
            let _ = (self.jobs).send(Job::Event {
                session_id,
                session,
                event,
            });
        }
    }

    /// Tells the scripts a session opened (`{kind = "opened", cwd}`), new
    /// or reopened, before its first message: a script can draw what it
    /// knows of the folder at once.
    pub fn opened(&self, session_id: &str, session: Session) {
        self.told(session_id, session, "opened");
    }

    /// Tells the scripts that Claude ran hook `event` (`PreToolUse`):
    /// `{kind = "claude.pre_tool_use", input, tool_use_id, cwd}`, only to
    /// handlers that name the kind. H7 already answered the CLI, with no
    /// change, so a handler only watches.
    pub fn hook(
        &self,
        session_id: &str,
        session: Session,
        hook: &str,
        input: serde_json::Value,
        tool_use_id: Option<String>,
    ) {
        let kind = format!("claude.{}", snake(hook));
        if !self.wanted.wants(&kind) {
            return;
        }
        let cwd = session.status().cwd.to_string_lossy().into_owned();
        let event = serde_json::json!({
            "kind": kind, "input": input, "tool_use_id": tool_use_id,
            "cwd": cwd, "at_ms": now_ms(),
        });
        let session_id = session_id.into();
        let _ = (self.jobs).send(Job::Event {
            session_id,
            session,
            event,
        });
    }

    /// Tells the scripts something about a session that is not one of its
    /// events (`{kind, cwd}`): `opened`; `attached` and `detached` (a
    /// window came or went: it shows another thread, or closed); `closed`
    /// (it ended, once: `session.close`, its last window left a thread
    /// nobody used, or it sat idle with no chat yet; `h7.sessions()` no
    /// longer lists it), `dormant` (it was idle: its `claude` stopped, and
    /// it is still listed with `dormant`) and `woke` (a dormant one read
    /// its chat again: a window opened it or a message came).
    pub fn told(&self, session_id: &str, session: Session, kind: &str) {
        let cwd = session.status().cwd.to_string_lossy().into_owned();
        let event = serde_json::json!({"kind": kind, "cwd": cwd, "at_ms": now_ms()});
        let session_id = session_id.into();
        let _ = (self.jobs).send(Job::Event {
            session_id,
            session,
            event,
        });
    }

    /// Tells the scripts that a window client joined or
    /// left. Its last thread, if any, belongs to the record, not the
    /// handler's ctx. A `debug` or `cli` client is no event: its joining
    /// must not run plugin jobs (and take output meant for a window).
    /// Sent whether or not a handler was known to listen: one can be
    /// added at any time, and these are rare.
    pub fn client_event(&self, kind: &str, conn: &Conn, session: Option<String>) {
        if let Some(client) = client_view(conn, session)
            && client.window
        {
            #[cfg(test)]
            (self.client_events.lock().unwrap_or_else(|e| e.into_inner()))
                .push(format!("{kind} {}", conn.id));
            let event = serde_json::json!({"kind": kind, "client": client});
            self.about(None, None, event);
        }
    }

    /// Tells the scripts something only they see, as about `session` if
    /// there is one.
    pub fn about(
        &self,
        cwd: Option<PathBuf>,
        session: Option<(String, Session)>,
        event: serde_json::Value,
    ) {
        let mut event = event;
        if let Some(fields) = event.as_object_mut() {
            fields.entry("at_ms").or_insert_with(|| now_ms().into());
        }
        let _ = (self.jobs).send(Job::About {
            cwd,
            session,
            event,
        });
    }

    /// The theme and keys for a window in `cwd`, with a notice once if
    /// the folder still has `.h7/scripts` and the question whether to
    /// trust its own Claude settings, if it has some.
    pub fn load(&self, cwd: PathBuf) -> Vec<Ui> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Load {
            cwd: cwd.clone(),
            reply,
        });
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        // It may have answered as the wait ran out. Once `answer` drops, a
        // late answer fails to send and its notice is told again later.
        let pieces = wait(&answer, "load").or_else(|| answer.try_recv().ok());
        drop(answer);
        match pieces {
            Some(pieces) => {
                // Only what lasts is kept: a question or notice is shown
                // once.
                let lasting = (pieces.iter())
                    .filter(|ui| !matches!(ui.piece, UiPiece::Pick { .. } | UiPiece::Notice { .. }))
                    .cloned()
                    .collect();
                loaded.insert(cwd, lasting);
                pieces
            }
            None => loaded.get(&cwd).cloned().unwrap_or_default(),
        }
    }

    /// The keys bound for a window in `cwd` as its last load gave them
    /// (none before one): what the v2 runtime's keys are resolved over.
    pub fn keys(&self, cwd: &Path) -> Vec<KeyBinding> {
        let loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        let folder = folder_of(cwd);
        let pieces = (loaded.get(cwd))
            .or_else(|| (loaded.iter()).find_map(|(at, p)| (folder_of(at) == folder).then_some(p)));
        (pieces.into_iter().flatten())
            .flat_map(|ui| match &ui.piece {
                UiPiece::Keys { bindings } => bindings.clone(),
                _ => Vec::new(),
            })
            .collect()
    }

    /// The question whether to trust `cwd`, so that `agent` may run there
    /// for what the user `wanted`.
    pub fn ask_agent_trust(&self, cwd: PathBuf, agent: String, wanted: TrustFor) -> Option<Ui> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::AskAgentTrust {
            cwd,
            agent,
            wanted,
            reply,
        });
        wait(&answer, "trust question")
    }

    /// Passes a key to the scripts: [`Call::NotFound`] if none took it. A
    /// key whose caller gave up still runs (a view's `close` must reach its
    /// plugin).
    pub fn key(&self, key: Key) -> Call<Shown> {
        let (reply, answer) = mpsc::channel();
        let given_up = Arc::new(AtomicBool::new(false));
        let _ = self.jobs.send(Job::Key {
            window: key.window,
            row: key.row,
            cwd: key.cwd,
            key: key.key,
            view: key.view,
            size: key.size,
            session: key.session,
            reply,
        });
        wait_call(&answer, &given_up, "key")
    }

    /// Answers a pick-list. `None` if none waits under `ui_id`.
    pub fn reply(&self, ui_id: String, value: Option<u64>) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Reply {
            ui_id,
            value,
            reply,
        });
        wait(&answer, "pick answer").flatten()
    }
}

/// What an agent was to do in a folder the user has not trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustFor {
    /// Answer a message.
    Message,
    /// Take over thread `session_id`, as the backend `backend`: a yes does it.
    Thread { session_id: String, backend: String },
}

/// An open "trust this folder?" question.
struct TrustPick {
    cwd: PathBuf,
    /// The agent waiting to run there, and for what, when that asked.
    agent: Option<(String, TrustFor)>,
}

struct Host {
    hub: Weak<Hub>,
    core: Arc<Core>,
    presence: Arc<dyn PresenceProvider>,
    /// For answers that come back later (model calls).
    jobs: Sender<Job>,
    /// The built-in script and `<home>/scripts`, for every thread.
    global: Scripts,
    /// Open pick-lists: their session, and the folder of the job that
    /// showed it.
    picks: HashMap<String, (Option<String>, Option<PathBuf>)>,
    /// Open settings forms, by `ui_id`: the plugin each is for (one per
    /// plugin; a form left open stays until it is opened again or closed).
    forms: HashMap<String, String>,
    /// Open "trust this folder?" questions, by `ui_id`.
    trust_picks: HashMap<String, TrustPick>,
    /// Questions of threads whose change went ahead with the yes to another
    /// question of their folder: a window may still answer them.
    trust_done: HashSet<String>,
    /// Folders whose question the user answered since the server started.
    trust_asked: HashSet<PathBuf>,
    /// Folders told since the server started that their `.h7/scripts` no
    /// longer load.
    scripts_told: HashSet<PathBuf>,
    /// `plugins.disabled` as config.toml last said it (kept while the file
    /// does not parse); the runtime is built with it.
    disabled: Vec<String>,
    /// `plugins.dev` as config.toml last said it: plugin folders an author
    /// works on (`h7 plugin dev`). Only the global runtime loads them.
    dev: Vec<PathBuf>,
    budgets: Budgets,
    /// Each plugin's errors and overruns, across reloads and runtimes.
    faults: FaultBook,
    /// What each plugin costs, across reloads and runtimes.
    stats: StatsBook,
    /// The user's answers about permissions, across reloads and runtimes.
    consent: Consent,
    /// Each plugin's store, also kept across reloads and runtimes.
    store: StoreBook,
    /// The workers of every plugin's HTTP requests.
    net: Arc<Net>,
    defaults: DefaultCache,
    /// The plugin folders the v2 runtime runs.
    v2: V2Folders,
    /// The folder of the job that runs.
    here: Here,
    wanted: Arc<Wanted>,
    /// The last command list, shared with [`Plugins`].
    listed: Listed,
}

/// `cwd` as runtimes are keyed.
fn folder_of(cwd: &Path) -> PathBuf {
    PathBuf::from(h7_core::folder_key(cwd))
}

impl Host {
    #[allow(clippy::too_many_arguments)]
    fn new(
        hub: Weak<Hub>,
        core: Arc<Core>,
        presence: Arc<dyn PresenceProvider>,
        jobs: Sender<Job>,
        wanted: Arc<Wanted>,
        store: StoreBook,
        listed: Listed,
        v2: V2Folders,
    ) -> Host {
        let disabled = disabled_plugins(&core).unwrap_or_default();
        let dev = crate::plugin_cmd::dev_in(core.h7_home()).unwrap_or_default();
        let mut host = Host {
            hub,
            core,
            presence,
            jobs,
            global: Scripts::load(Vec::new()),
            picks: HashMap::new(),
            forms: HashMap::new(),
            trust_picks: HashMap::new(),
            trust_done: HashSet::new(),
            trust_asked: HashSet::new(),
            scripts_told: HashSet::new(),
            disabled,
            dev,
            budgets: budgets(),
            faults: FaultBook::new(),
            stats: StatsBook::new(),
            consent: Consent::new(),
            store,
            net: Arc::new(Net::start()),
            defaults: DefaultCache::default(),
            v2,
            here: Here::default(),
            wanted,
            listed,
        };
        // No plugin command starts while the plugins are read. One that
        // runs already (it held up seeding) does not hold H7 up: what it
        // changes reloads once it is done.
        let whole = h7_core::plugins_lock::try_hold(host.core.h7_home());
        host.global = Scripts::load_with(host.setup());
        drop(whole);
        // There are no other runtimes yet to hear load-time emits.
        drop(host.global.take_outgoing());
        host.listen();
        host
    }

    /// Run one job. False ends the plugin thread.
    fn run(&mut self, job: Job) -> bool {
        match job {
            Job::Stop(reply) => {
                let _ = reply.send(());
                return false;
            }
            Job::Gate {
                request,
                until,
                done,
            } => {
                self.at(Some(&request.cwd));
                let hub = self.hub.upgrade();
                let session = (hub.as_ref()).and_then(|hub| hub.session(&request.session_id));
                let mut verdicts = Verdicts::default();
                let scripts = &mut self.global;
                scripts.approvals(&request, session.as_ref(), until, &mut verdicts);
                verdicts.lost.extend(scripts.guards().1);
                let ui = scripts.take_output();
                // The answer first: the thread waits for it.
                done(verdicts);
                self.deliver(Some(request.session_id), ui);
            }
            Job::Commands { cwd, reply } => {
                self.at(Some(&cwd));
                let commands = self.global.commands();
                self.listed.note(commands.clone());
                let _ = reply.send(commands);
            }
            Job::Form {
                name,
                reply,
                given_up,
            } => {
                if given_up.load(Ordering::SeqCst) {
                    return true;
                }
                self.at(None);
                let form = self.global.settings_form(&name).map(|piece| {
                    // One form per plugin: opened again, it keeps its id.
                    let open = (self.forms.iter()).find(|(_, n)| **n == name);
                    let ui_id = open.map_or_else(next_ui_id, |(id, _)| id.clone());
                    self.forms.insert(ui_id.clone(), name.clone());
                    Ui {
                        ui_id,
                        piece,
                        script: String::new(),
                    }
                });
                let _ = reply.send(Some(form));
            }
            Job::FormReply {
                ui_id,
                rev,
                op,
                values,
                reply,
                given_up,
            } => {
                if given_up.load(Ordering::SeqCst) {
                    return true;
                }
                self.at(None);
                let Some(name) = self.forms.get(&ui_id).cloned() else {
                    let _ = reply.send(None);
                    return true;
                };
                // The form keeps its id until it closes, so a reply sent
                // again (after a timeout) still finds it.
                let answer = match self.global.settings_reply(&name, &rev, &op, &values) {
                    Ok(FormAnswer::Again(piece)) => Ok(Some(Ui {
                        ui_id,
                        piece: *piece,
                        script: String::new(),
                    })),
                    Ok(FormAnswer::Closed) => {
                        self.forms.remove(&ui_id);
                        Ok(None)
                    }
                    Err(e) => {
                        self.forms.remove(&ui_id);
                        Err(e)
                    }
                };
                let wrote = !matches!(op, h7_protocol::FormOp::Cancel);
                let _ = reply.send(Some(answer));
                // The plugins see what was saved now, not at the next poll.
                if wrote {
                    self.reload_changed();
                }
            }
            Job::Health {
                name,
                reply,
                given_up,
            } => {
                if given_up.load(Ordering::SeqCst) {
                    return true;
                }
                self.at(None);
                let _ = reply.send(self.global.health(&name));
            }
            Job::Run {
                cwd,
                name,
                args,
                session,
                window,
                reply,
                given_up,
            } => {
                if given_up.load(Ordering::SeqCst) {
                    log::write(format!("plugins: /{name} was given up before it ran"));
                    return true;
                }
                let (session_id, session) = session.unzip();
                self.at(Some(&cwd));
                let scripts = &mut self.global;
                let shown =
                    (scripts.run_command_from(Some(window), &name, &args, session.as_ref()))
                        .then(|| scripts.take_output());
                let shown = shown.map(|ui| self.shown(session_id, ui));
                let _ = reply.send(shown);
            }
            Job::Ran {
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                self.global.ran(id, result);
                let ui = self.global.take_output();
                self.deliver(session_id, ui);
            }
            Job::RegistryRead {
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                self.global.registry_read(id, result);
                let ui = self.global.take_output();
                self.deliver(session_id, ui);
            }
            Job::Fetched { here, id, result } => {
                self.at(here.as_deref());
                self.global.fetched(id, result);
                self.flush();
            }
            Job::Scanned {
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                self.global.scanned(id, result);
                let ui = self.global.take_output();
                self.deliver(session_id, ui);
            }
            Job::Completed {
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                self.global.completed(id, result);
                let ui = self.global.take_output();
                self.deliver(session_id, ui);
            }
            Job::Event {
                session_id,
                mut event,
                session,
            } => {
                let cwd = session.status().cwd;
                self.at(Some(&cwd));
                // Every event says which thread it is about.
                if let Some(fields) = event.as_object_mut() {
                    (fields.entry("session_id")).or_insert_with(|| session_id.clone().into());
                }
                self.global.dispatch(&event, Some(&session));
                let ui = self.global.take_output();
                self.deliver(Some(session_id), ui);
            }
            Job::About {
                cwd,
                session,
                event,
            } => {
                let (session_id, session) = session.unzip();
                self.at(cwd.as_deref());
                self.global.dispatch(&event, session.as_ref());
                let ui = self.global.take_output();
                self.deliver(session_id, ui);
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } if self.trust_picks.contains_key(&ui_id) => {
                self.at(None);
                let Some(TrustPick { cwd, agent }) = self.trust_picks.remove(&ui_id) else {
                    return true;
                };
                let trusted = value == Some(0);
                let scripts = agent.is_none();
                let changing = match &agent {
                    Some((_, TrustFor::Thread { session_id, .. })) => Some(session_id.clone()),
                    _ => None,
                };
                let shown = self.trust_answer(&cwd, agent, trusted);
                if trusted && self.core.folder_trusted(&cwd) {
                    self.trust_settled(&cwd, changing);
                } else if scripts {
                    // Its other copies (asked again of an unanswered window)
                    // are void. An agent waiting for the folder still is.
                    let folder = folder_of(&cwd);
                    self.trust_picks.retain(|_, asked| {
                        asked.agent.is_some() || folder_of(&asked.cwd) != folder
                    });
                    self.trust_asked.insert(folder);
                }
                let _ = reply.send(Some(shown));
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } => {
                if self.trust_done.remove(&ui_id) {
                    let _ = reply.send(Some(Shown::default()));
                    return true;
                }
                let pick = self.picks.remove(&ui_id);
                self.at(pick.as_ref().and_then(|(_, here)| here.as_deref()));
                let answered = pick.and_then(|(session_id, _)| {
                    let scripts = &mut self.global;
                    let answered = scripts.reply(&ui_id, value);
                    answered.then(|| (session_id, scripts.take_output()))
                });
                let shown = answered
                    .map(|(session_id, ui)| self.shown(session_id, ui))
                    .or_else(|| self.late_answer(&ui_id, value));
                let _ = reply.send(shown);
            }
            Job::Load { cwd, reply } => {
                self.at(Some(&cwd));
                let mut pieces = self.lasting();
                let notice = self.scripts_notice(&cwd);
                let told = notice.is_some();
                pieces.extend(notice);
                pieces.extend(self.ask_trust(&cwd));
                // Its caller gave up: the notice never reached a window.
                if reply.send(pieces).is_err() && told {
                    self.scripts_told.remove(&folder_of(&cwd));
                }
            }
            Job::AskAgentTrust {
                cwd,
                agent,
                wanted,
                reply,
            } => {
                self.at(Some(&cwd));
                let _ = reply.send(self.ask_agent_trust(&cwd, agent, wanted));
            }
            Job::Key {
                window,
                row,
                cwd,
                key,
                view,
                size,
                session,
                reply,
            } => {
                let (session_id, session) = session.unzip();
                self.at(Some(&cwd));
                let scripts = &mut self.global;
                let handled = match &view {
                    Some(view) => scripts.view_key_from(
                        Some(window),
                        view,
                        &key,
                        session.as_ref(),
                        size,
                        row.clone(),
                    ),
                    None => scripts.key_from(Some(window), &key, session.as_ref(), size),
                };
                let shown = handled.then(|| scripts.take_output());
                let shown = shown.map(|ui| self.shown(session_id, ui));
                let _ = reply.send(shown);
            }
        }
        true
    }

    /// Notes the folder of the job that runs, for plugin calls with no
    /// thread (`None`: none, as for an answer that comes later).
    fn at(&self, cwd: Option<&Path>) {
        *self.here.lock().unwrap_or_else(|e| e.into_inner()) = cwd.map(Path::to_path_buf);
    }

    /// The theme, motion, words and keys for a window.
    fn lasting(&self) -> Vec<Ui> {
        self.global.lasting()
    }

    /// Sends what the scripts showed, about `session_id` if any.
    fn deliver(&mut self, session_id: Option<String>, ui: Vec<Ui>) {
        if ui.is_empty() {
            return;
        }
        let shown = self.shown(session_id, ui);
        if let Some(hub) = self.hub.upgrade() {
            hub.deliver(None, shown);
        }
    }

    /// Answers plugin managers' `h7.plugins.health` calls, between
    /// entry points.
    /// Whether any did.
    fn answer_health(&mut self) -> bool {
        if !self.global.health_asked() {
            return false;
        }
        self.run_without_session(|scripts| scripts.answer_health());
        self.fan_out();
        self.forget_dropped();
        true
    }

    /// After a lazy plugin loaded on first use, listens again: it may want
    /// other events, and no longer the ones that loaded it.
    /// Whether one did.
    fn note_lazy(&mut self) -> bool {
        let any = self.global.take_activated();
        if any {
            self.listen();
        }
        any
    }

    /// Notes which event kinds the plugins listen for.
    fn listen(&self) {
        let (star, kinds) = self.global.wants();
        self.wanted.star.store(star, Ordering::Relaxed);
        *self.wanted.kinds.write().unwrap_or_else(|e| e.into_inner()) = kinds.into_iter().collect();
        self.wanted.known.store(true, Ordering::Relaxed);
    }

    /// Keeps the last command list current as plugins reload, load
    /// lazily or go: a `/claude:` send reads it without asking. It is
    /// checked again once plugin code `ran` (it may add or drop commands);
    /// a reload brings it up to date itself.
    fn note_listed(&mut self, ran: bool) {
        if ran {
            self.relist();
        }
    }

    /// Brings the last command list up to date, if one was asked for. The
    /// cost is one list, however many folders asked: it runs after every
    /// job.
    fn relist(&mut self) {
        if self.listed.is_set() {
            self.listed.note(self.global.commands());
        }
    }

    /// Tells the threads' gates whether any approvals hook exists, or was
    /// lost.
    fn note_guards(&self, guards: &Guards) {
        let (hooks, lost) = self.global.guards();
        guards.publish(GuardView {
            known: true,
            armed: hooks + lost.len(),
        });
    }

    /// The notice that `cwd`'s `.h7/scripts` no longer load, once per
    /// folder while the server runs.
    fn scripts_notice(&mut self, cwd: &Path) -> Option<Ui> {
        let scripts = folder_scripts(&self.core, cwd)?;
        if !self.scripts_told.insert(folder_of(cwd)) {
            return None;
        }
        log::write(format!("plugins: not loading {}", scripts.display()));
        let text = format!(
            "{} no longer load: H7 0.5.0 runs only your own plugins. \
             To keep one, make it a user plugin in {}.",
            scripts.display(),
            self.core.h7_home().join("scripts").display()
        );
        Some(Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice {
                text,
                level: Level::Warn,
            },
            script: String::new(),
        })
    }

    /// A permission question answered after the scripts that asked it
    /// reloaded: the answer still counts.
    fn late_answer(&mut self, ui_id: &str, value: Option<u64>) -> Option<Shown> {
        let settled = self.consent.settle(ui_id)?;
        if value == Some(0) {
            let grants = Grants::new(&self.core, &self.defaults);
            for permission in &settled.grants {
                grants.allow(&settled.id, permission, permission);
            }
        } else {
            self.consent.deny(&settled.id, &settled.kind);
        }
        Some(Shown {
            session_id: None,
            ui: Vec::new(),
            ..Shown::default()
        })
    }

    /// The question whether to trust `cwd`'s own Claude settings, if it
    /// has some the user has not trusted and has not answered about yet.
    /// A question that went unanswered (its window closed, or replaced it)
    /// is asked again.
    fn ask_trust(&mut self, cwd: &Path) -> Option<Ui> {
        if !needs_trust(&self.core, cwd) || self.trust_asked.contains(&folder_of(cwd)) {
            return None;
        }
        let claude = self.core.brings_claude_config(cwd);
        let env = brings_env(cwd);
        let title = if claude {
            format!(
                "Trust {}? Its Claude settings (.claude/settings, .mcp.json) can run hooks \
                 and MCP servers, with your account; until then Claude runs there without them.",
                cwd.display()
            )
        } else {
            format!(
                "Trust {}? Its .h7/env.toml would set the PATH and variables Claude runs \
                 with; until then it is not read.",
                cwd.display()
            )
        };
        let title = if env && claude {
            format!("{title} Its .h7/env.toml would set the PATH and variables Claude runs with.")
        } else {
            title
        };
        let ui = Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Pick {
                title,
                options: vec![
                    h7_protocol::PickOption {
                        label: "Trust this folder".into(),
                        description: Some(
                            "load them now and from now on (saved in trusted.json)".into(),
                        ),
                        current: None,
                    },
                    // What holds now, and so what the list opens on: an
                    // Enter meant for something else does not trust them.
                    h7_protocol::PickOption {
                        label: "Don't load them".into(),
                        description: Some("until H7 restarts".into()),
                        current: Some(true),
                    },
                ],
            },
            script: String::new(),
        };
        let pick = TrustPick {
            cwd: cwd.to_path_buf(),
            agent: None,
        };
        self.trust_picks.insert(ui.ui_id.clone(), pick);
        Some(ui)
    }

    /// The question whether to trust `cwd` because `agent` was sent a
    /// message there, or was to take over a thread: it reads settings of its own that H7 does not know.
    /// Asked whatever the user answered before, as each is a new
    /// try, but under the same id while it is open: windows show it once.
    fn ask_agent_trust(&mut self, cwd: &Path, agent: String, wanted: TrustFor) -> Ui {
        let folder = folder_of(cwd);
        let open = (self.trust_picks.iter())
            .find(|(_, p)| {
                // Each thread its own: the answer changes that one.
                (p.agent.as_ref()).is_some_and(|(a, w)| *a == agent && *w == wanted)
                    && folder_of(&p.cwd) == folder
            })
            .map(|(ui_id, _)| ui_id.clone());
        let mut title = format!(
            "Trust {}? {agent} runs only in a folder you trust: the folder's own settings \
             can run programs, with your account.",
            cwd.display()
        );
        // Trust covers these as well.
        if self.core.brings_claude_config(cwd) {
            title.push_str(" Its Claude settings (.claude/settings, .mcp.json) would load too.");
        }
        if brings_env(cwd) {
            title.push_str(" Its .h7/env.toml would set the PATH and variables agents run with.");
        }
        let option = |label: &str, description: &str, current| h7_protocol::PickOption {
            label: label.into(),
            description: Some(description.into()),
            current,
        };
        let ui = Ui {
            ui_id: open.unwrap_or_else(next_ui_id),
            piece: UiPiece::Pick {
                title,
                options: vec![
                    option(
                        "Trust this folder",
                        "from now on (saved in trusted.json)",
                        None,
                    ),
                    // An Enter meant for something else trusts nothing.
                    option(
                        "Not now",
                        match wanted {
                            TrustFor::Message => "asked again at the next message",
                            TrustFor::Thread { .. } => "the thread stays on its agent",
                        },
                        Some(true),
                    ),
                ],
            },
            script: String::new(),
        };
        let pick = TrustPick {
            cwd: cwd.to_path_buf(),
            agent: Some((agent, wanted)),
        };
        self.trust_picks.insert(ui.ui_id.clone(), pick);
        ui
    }

    /// The user trusted `cwd`: its other open questions are answered too, and
    /// the threads that waited for it change their agents, but for
    /// `changing`, which does already.
    fn trust_settled(&mut self, cwd: &Path, changing: Option<String>) {
        let folder = folder_of(cwd);
        let settled: Vec<(String, TrustPick)> = (self.trust_picks)
            .extract_if(|_, asked| folder_of(&asked.cwd) == folder)
            .collect();
        let mut changing: HashSet<String> = changing.into_iter().collect();
        for (ui_id, asked) in settled {
            if let Some((
                _,
                TrustFor::Thread {
                    session_id,
                    backend,
                },
            )) = asked.agent
            {
                self.trust_done.insert(ui_id);
                if changing.insert(session_id.clone()) {
                    self.take_over(session_id, backend);
                }
            }
        }
        self.trust_asked.insert(folder);
    }

    /// Changes the agent of thread `session_id` to `backend`, which waited
    /// for the folder to be trusted. On a thread of its own: it waits for the
    /// old agent to stop.
    fn take_over(&self, session_id: String, backend: String) {
        let hub = self.hub.clone();
        thread::spawn(move || {
            let Some(hub) = hub.upgrade() else {
                return;
            };
            let Err((_, why)) = hub.swap_backend(&session_id, &backend) else {
                return;
            };
            let piece = UiPiece::Notice {
                text: format!("the agent was not changed: {why}"),
                level: Level::Warn,
            };
            let ui = Ui {
                ui_id: next_ui_id(),
                piece,
                script: String::new(),
            };
            let shown = Shown {
                session_id: Some(session_id),
                ui: vec![ui],
                ..Shown::default()
            };
            hub.deliver(None, shown);
        });
    }

    /// The user answered whether to trust `cwd`'s Claude settings (and
    /// `.h7/env.toml`). `agent` is the one waiting to run there, if
    /// that asked, and for what.
    fn trust_answer(
        &mut self,
        cwd: &Path,
        agent: Option<(String, TrustFor)>,
        trusted: bool,
    ) -> Shown {
        let notice = |text: String, level| Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice { text, level },
            script: String::new(),
        };
        let shown = |ui| Shown {
            session_id: None,
            ui: vec![ui],
            ..Shown::default()
        };
        if !trusted {
            let what = match self.core.brings_claude_config(cwd) {
                true => cwd.join(".claude"),
                false => cwd.join(".h7").join(h7_core::env::FILE),
            };
            let text = match agent {
                Some((agent, _)) => format!(
                    "{agent} does not run in {} until you trust it",
                    cwd.display()
                ),
                None => format!("not loading {} until H7 restarts", what.display()),
            };
            return shown(notice(text, Level::Info));
        }
        if let Err(e) = self.core.trust_folder(cwd) {
            log::write(format!("could not record trust in {}: {e}", cwd.display()));
            let text = format!("could not save that you trust {}: {e}", cwd.display());
            return shown(notice(text, Level::Error));
        }
        log::write(format!("trusted {}", cwd.display()));
        let text = match (agent, self.core.brings_claude_config(cwd)) {
            (
                Some((
                    agent,
                    TrustFor::Thread {
                        session_id,
                        backend,
                    },
                )),
                _,
            ) => {
                self.take_over(session_id, backend);
                format!("trusted {}: {agent} takes over the thread", cwd.display())
            }
            (Some((agent, TrustFor::Message)), _) => format!(
                "trusted {}: send your message again to start {agent}",
                cwd.display()
            ),
            (None, true) => format!(
                "trusted {}: its Claude settings load when Claude next starts there",
                cwd.display()
            ),
            (None, false) => format!(
                "trusted {}: its .h7/env.toml is read when Claude next starts there",
                cwd.display()
            ),
        };
        shown(notice(text, Level::Info))
    }

    /// What the scripts showed, about `session_id`: what they showed
    /// inside `h7.with` goes to that thread now, and the rest is returned.
    /// Notes the pick-lists so their answers find their thread.
    fn shown(&mut self, session_id: Option<String>, ui: Vec<Ui>) -> Shown {
        let (routes, windows) = (self.global.take_routes(), self.global.take_windows());
        let mut elsewhere: Vec<(String, Vec<Ui>)> = Vec::new();
        let mut here = Vec::new();
        for piece in ui {
            if windows.contains_key(&piece.ui_id) {
                here.push(piece);
                continue;
            }
            let to = routes
                .get(&piece.ui_id)
                .filter(|to| Some(*to) != session_id.as_ref());
            let Some(to) = to else {
                here.push(piece);
                continue;
            };
            match elsewhere.iter_mut().find(|(id, _)| id == to) {
                Some((_, pieces)) => pieces.push(piece),
                None => elsewhere.push((to.clone(), vec![piece])),
            }
        }
        for (to, ui) in elsewhere {
            self.note_picks(Some(&to), &ui);
            if let Some(hub) = self.hub.upgrade() {
                hub.deliver(
                    None,
                    Shown {
                        session_id: Some(to),
                        ui,
                        ..Shown::default()
                    },
                );
            }
        }
        self.note_picks(session_id.as_ref(), &here);
        let windows = windows
            .into_iter()
            .filter(|(id, _)| here.iter().any(|ui| ui.ui_id == *id))
            .collect();
        Shown {
            session_id,
            ui: here,
            windows,
        }
    }

    /// Sends what was shown for one window there (once), and returns the
    /// rest, for the threads it goes to.
    fn windowed(&self, shown: Shown) -> Vec<Ui> {
        let Shown { ui, windows, .. } = shown;
        let (windowed, rest): (Vec<Ui>, Vec<Ui>) =
            (ui.into_iter()).partition(|ui| windows.contains_key(&ui.ui_id));
        if let (false, Some(hub)) = (windowed.is_empty(), self.hub.upgrade()) {
            let shown = Shown {
                ui: windowed,
                windows,
                ..Shown::default()
            };
            hub.deliver(None, shown);
        }
        rest
    }

    fn note_picks(&mut self, session_id: Option<&String>, ui: &[Ui]) {
        for piece in ui {
            if matches!(piece.piece, UiPiece::Pick { .. }) {
                let here = self.here.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let at = (session_id.cloned(), here);
                self.picks.insert(piece.ui_id.clone(), at);
            }
        }
    }

    /// What the runtime loads with.
    fn setup(&self) -> Setup {
        let core = &self.core;
        let hub = self.hub.clone();
        let grants = Grants::new(core, &self.defaults);
        let at = At {
            jobs: self.jobs.clone(),
            here: Arc::clone(&self.here),
        };
        let disabled = self.disabled.clone();
        let dev = self.dev.clone();
        Setup {
            dirs: vec![core.h7_home().join("scripts")],
            dev,
            testkit: false,
            folder_only: false,
            folder: None,
            builtin: Some(BUILTIN),
            disabled,
            // H7's default plugins as it ships them hold keys in the official tier.
            official: Some(Rc::new({
                let core = Arc::clone(core);
                let defaults = self.defaults.clone();
                move |name: &str| defaults.intact(core.h7_home(), name)
            })),
            v2: Some(Arc::clone(&self.v2)),
            // Plugin API v1 code does not load (spec 20.1), but for the
            // Official plugins still shipped as v1.
            v1: v1_gate(),
            core: Some(Arc::clone(core)),
            bundled: Vec::new(),
            // v1 plugins that still `h7.require("motion")` once motion is
            // a v2 plugin get v1's module in its place.
            bridges: BRIDGES.to_vec(),
            manifests: Vec::new(),
            sessions: Some(Arc::new({
                let hub = hub.clone();
                move || {
                    (hub.upgrade().map(|hub| hub.infos()).unwrap_or_default())
                        .into_iter()
                        .map(plugin_record)
                        .collect()
                }
            })),
            clients: Some(Rc::new({
                let hub = hub.clone();
                move || hub.upgrade().map(|hub| hub.clients()).unwrap_or_default()
            })),
            client: Some(Rc::new({
                let hub = hub.clone();
                move |conn: u64| hub.upgrade().and_then(|hub| hub.client(conn))
            })),
            session_by_id: Some(Arc::new({
                let hub = hub.clone();
                move |id: &str| hub.upgrade().and_then(|hub| hub.lookup(id))
            })),
            id_of: Some(Arc::new({
                let hub = hub.clone();
                move |session: &Session| hub.upgrade().and_then(|hub| hub.id_of(session))
            })),
            window: Some(Arc::new({
                let hub = hub.clone();
                move |window: u64| hub.upgrade().and_then(|hub| hub.window_thread(window))
            })),
            drive: Some(sessions_access(&grants)),
            fork: Some(Arc::new({
                let hub = hub.clone();
                move |session: &Session, at_entry: Option<String>, name: Option<String>| {
                    let hub = hub.upgrade().ok_or("H7 is stopping")?;
                    let id = hub.id_of(session).ok_or("the thread is closed")?;
                    (hub.fork(&id, crate::hub::ForkSpec { at_entry, name }))
                        .map_err(|e| e.to_string())
                }
            })),
            new_thread: Some(Arc::new({
                let hub = hub.clone();
                move |session: &Session, backend: String, name: Option<String>| {
                    let hub = hub.upgrade().ok_or("H7 is stopping")?;
                    let id = hub.id_of(session).ok_or("the thread is closed")?;
                    (hub.switch_backend(&id, &backend, name)).map_err(|(_, why)| why)
                }
            })),
            backends: Some(Arc::new({
                let hub = hub.clone();
                move || hub.upgrade().map(|hub| hub.backends()).unwrap_or_default()
            })),
            chat_changed: Some(Arc::new({
                let hub = hub.clone();
                move |id: &str| {
                    if let Some(hub) = hub.upgrade() {
                        hub.chat_changed(id)
                    }
                }
            })),
            model: Some(model_access(&grants, core, &hub, &at)),
            presence: Some(crate::presence::access(&grants, &self.presence)),
            notify: Some(crate::notify::access(&grants)),
            run: Some(run_access(&grants, &hub, &at)),
            agents: Some(agents_access(&grants, &hub, &at)),
            history: Some(history_access(&grants, core, &hub, &at)),
            net: Some(net_access(&grants, &self.net, &at)),
            bypass: Some(bypass_access(&grants)),
            manage: Some(manage_access(&grants, core.h7_home(), &hub, &at)),
            about: Some(h7_lua::About {
                version: env!("CARGO_PKG_VERSION").into(),
                git_ref: crate::pkg::REGISTRY_REF.into(),
                home: core.h7_home().to_path_buf(),
            }),
            budgets: self.budgets,
            faults: Some(self.faults.clone()),
            stats: Some(self.stats.clone()),
            consent: Some(self.consent.clone()),
            store: Some(self.store.clone()),
            log: Some(Arc::new(|line: String| log::write(line))),
        }
    }

    /// Sends the theme, motion, words and keys again to every thread.
    fn resend_lasting(&mut self, hub: &Hub) {
        for session_id in hub.all_session_ids() {
            if hub.session(&session_id).is_none() {
                continue;
            }
            let ui = self.lasting();
            hub.deliver(
                None,
                Shown {
                    session_id: Some(session_id),
                    ui,
                    ..Shown::default()
                },
            );
        }
    }

    /// Tells the scripts, in each thread, that `config.toml [keys]`
    /// changed (`keys_changed`).
    fn keys_changed(&self, hub: &Hub) {
        for session_id in hub.all_session_ids() {
            let Some(session) = hub.session(&session_id) else {
                continue;
            };
            let cwd = session.status().cwd;
            let event = serde_json::json!({
                "kind": "keys_changed", "session_id": session_id, "at_ms": now_ms(),
            });
            let _ = self.jobs.send(Job::About {
                cwd: Some(cwd),
                session: Some((session_id, session)),
                event,
            });
        }
    }

    /// When the runtime's next timer is due.
    fn next_timer(&self) -> Option<Instant> {
        self.global.next_timer()
    }

    /// Runs work about no thread. What it shows goes to every thread, or
    /// to the thread or window it named with `h7.with` or `h7.window`.
    fn run_without_session(&mut self, run: impl FnOnce(&mut Scripts)) {
        self.at(None);
        run(&mut self.global);
        self.flush();
    }

    /// Drains the runtime's outgoing bus queue. A handler's emits are
    /// delivered where they were made; with one runtime there is nowhere
    /// else to send them.
    fn fan_out(&mut self) {
        drop(self.global.take_outgoing());
    }

    /// Runs the due timers. What they show about no thread goes to every
    /// window; what they show inside `h7.with`, to that thread. Whether
    /// any ran.
    fn run_timers(&mut self) -> bool {
        // Now after asking: work that is ready says it is due now.
        if (self.global.next_timer()).is_none_or(|due| due > Instant::now()) {
            return false;
        }
        self.run_without_session(|scripts| {
            scripts.run_timers();
        });
        self.fan_out();
        self.forget_dropped();
        true
    }

    /// Sends what the scripts showed about no thread to every window; what
    /// they showed inside `h7.with`, to that thread.
    fn flush(&mut self) {
        let ui = self.global.take_output();
        self.deliver(None, ui);
    }

    /// What plugins turned off after faults showed leaves every window.
    fn forget_dropped(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        if self.global.take_dropped().is_empty() {
            return;
        }
        let loaded = self.global.loaded();
        for session_id in hub.all_session_ids() {
            hub.forget_scripts(&session_id, &loaded);
        }
    }

    /// Reloads the runtime if it changed and tells every thread, once. It
    /// is built again when `plugins.disabled` or `plugins.dev` in
    /// config.toml changed.
    fn reload_changed(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        // A settings edit can change the order of decorations.
        hub.read_decoration_order();
        // Defaults H7 could not seed at start (a plugin command held the
        // folder) are seeded once it is free.
        crate::seed::retry_pending(self.core.h7_home());
        // A plugin command is changing the plugin folder: what is there
        // may be half of it. Nothing reloads until it is done; the lock is
        // held while the files are read, so none starts meanwhile.
        let Some(whole) = h7_core::plugins_lock::try_hold(self.core.h7_home()) else {
            return;
        };
        let mut rebuild = false;
        if let Some(disabled) = disabled_plugins(&self.core)
            && disabled != self.disabled
        {
            self.disabled = disabled;
            rebuild = true;
        }
        if let Some(dev) = crate::plugin_cmd::dev_in(self.core.h7_home())
            && dev != self.dev
        {
            self.dev = dev;
            rebuild = true;
        }
        // Whether a default is still H7's own is worked out again before
        // any changed code loads: the new code never runs on old trust.
        if rebuild || self.global.changed() {
            self.defaults.clear();
        }
        if rebuild {
            let mut scripts = Scripts::load_with(self.setup());
            let old = &self.global;
            // What the old runtime showed on Discord stays only while its
            // plugin loads in the new one.
            scripts.adopt_presence(old.presence_owner());
            // So does an approvals hook, lost while its plugin is off or
            // fails to load.
            scripts.adopt_lost(old.guard_owners());
            // And what its plugins raised, with their rate limit.
            scripts.adopt_problems(old);
            // What its plugins had open closes in every window.
            scripts.adopt_views(old);
            self.global = scripts;
        }
        if !rebuild && !self.global.reload_if_changed() {
            // Settings changed in config.toml: the plugins are told, and
            // what they show goes out now; or, for a `reload = true` one,
            // they reload.
            if !self.global.settings_pending() {
                return;
            }
            self.at(None);
            match self.global.settings_if_changed() {
                h7_lua::SettingsPoll::Reloaded => {}
                h7_lua::SettingsPoll::Raised => {
                    self.flush();
                    drop(whole);
                    self.fan_out();
                    self.forget_dropped();
                    self.listen();
                    return;
                }
                h7_lua::SettingsPoll::Rebound => {
                    self.flush();
                    // `[keys]` changed: open windows get the keys now read,
                    // so what they send is what runs.
                    self.resend_lasting(&hub);
                    // And the scripts hear it in each thread, so a key hint
                    // they draw (the status line's) is redrawn.
                    self.keys_changed(&hub);
                    drop(whole);
                    self.fan_out();
                    self.forget_dropped();
                    self.listen();
                    return;
                }
                h7_lua::SettingsPoll::Same => return,
            }
        }
        // An edited default plugin is no longer H7's own (cleared above,
        // before it loaded, and again for what it did as it loaded).
        self.defaults.clear();
        log::write("scripts reloaded");
        // A `/claude:` send after the notice reads the new commands.
        self.relist();
        let threads = hub.all_session_ids();
        if !threads.is_empty() {
            self.tell_reloaded(&hub, threads);
        }
        // With no thread, what the scripts showed (a question they asked
        // as they loaded) waits in the runtime.
        drop(whole);
        self.fan_out();
        self.forget_dropped();
        self.listen();
    }

    /// Tells `threads` the scripts reloaded: what they showed as they
    /// loaded, the lasting pieces, and the threads' `opened` again.
    fn tell_reloaded(&mut self, hub: &Hub, threads: Vec<String>) {
        let loaded = self.global.loaded();
        let ui = self.global.take_output();
        // A question the scripts asked as they loaded can be answered.
        let shown = self.shown(None, ui);
        let ui = self.windowed(shown);
        for session_id in threads {
            // What a script that is gone showed leaves every window.
            hub.forget_scripts(&session_id, &loaded);
            let session = hub.session(&session_id);
            let status = session.as_ref().map(|s| s.status());
            let mut ui = ui.clone();
            let chat = status.as_ref().is_some_and(|s| s.session_id.is_some());
            if status.is_some() {
                ui.extend(self.lasting());
            }
            // Only a thread with a chat is told: in a window with none,
            // the notice would take the home screen's place (#603).
            if chat {
                ui.push(Ui {
                    ui_id: next_ui_id(),
                    piece: UiPiece::Notice {
                        text: "scripts reloaded".into(),
                        level: Level::Info,
                    },
                    script: String::new(),
                });
            }
            hub.deliver(
                None,
                Shown {
                    session_id: Some(session_id.clone()),
                    ui,
                    ..Shown::default()
                },
            );
            // The new scripts have not seen this thread open: they hear
            // it now, as when it opened, so a plugin just installed
            // starts (and asks what it asks) without a restart (#290).
            if let Some(session) = session {
                let cwd = session.status().cwd;
                let event = serde_json::json!({
                    "kind": "opened", "cwd": cwd.to_string_lossy(),
                    "session_id": session_id, "at_ms": now_ms(),
                });
                let _ = self.jobs.send(Job::About {
                    cwd: Some(cwd),
                    session: Some((session_id, session)),
                    event,
                });
            }
        }
    }
}

/// `plugins.disabled` in config.toml (empty without the file or the key;
/// an edit kept in memory for lack of room counts); `None` while the file
/// cannot be read or parsed (being saved, a typo).
fn disabled_plugins(core: &Core) -> Option<Vec<String>> {
    disabled_in(core.h7_home())
}

/// [`disabled_plugins`] for the H7 home `home`.
pub(crate) fn disabled_in(home: &Path) -> Option<Vec<String>> {
    let listed = h7_core::config::get(home, &["plugins", "disabled"]).ok()?;
    let listed = listed.as_ref().and_then(|d| d.as_array());
    Some(
        listed
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
    )
}

/// `cwd`'s `.h7/scripts` when it holds scripts (a `*.luau` file or a
/// plugin folder, its code in `init.luau` or, schema 3, `src/init.luau`
/// beside `plugin.toml`) and is not the user's own folder
/// (`<home>/scripts`). They no longer load: H7 only tells the user so, once.
fn folder_scripts(core: &Core, cwd: &Path) -> Option<PathBuf> {
    let folder = cwd.join(".h7").join("scripts");
    let own = core.h7_home().join("scripts");
    if h7_core::folder_key(&folder) == h7_core::folder_key(&own) {
        return None;
    }
    let has = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .any(|p| {
            (p.is_file() && p.extension().is_some_and(|e| e == "luau"))
                || p.join("init.luau").is_file()
                || (p.join("plugin.toml").is_file() && p.join("src").join("init.luau").is_file())
        });
    has.then_some(folder)
}

/// Whether `cwd` has Claude settings of its own (hooks, MCP servers) or
/// an `.h7/env.toml` the user has not trusted yet.
fn needs_trust(core: &Core, cwd: &Path) -> bool {
    (core.brings_claude_config(cwd) || brings_env(cwd)) && !core.folder_trusted(cwd)
}

/// Whether `cwd` has an `.h7/env.toml` (read only once trusted).
fn brings_env(cwd: &Path) -> bool {
    cwd.join(".h7").join(h7_core::env::FILE).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    // A test build runs v1 test scripts only when told; any other build
    // never can.
    #[test]
    fn the_v1_gate_is_on_unless_a_test_build_is_told_otherwise() {
        // The variable is this process's: the unit tests do not set it.
        if std::env::var_os("H7_TEST_V1_PLUGINS").is_none() {
            assert!(v1_gate_on());
            assert!(v1_gate().is_some());
        }
    }

    // A folder with only a schema 3 plugin was not found: no runtime, so
    // no notice that this h7 cannot run it.
    #[test]
    fn a_schema_3_plugin_alone_is_a_folders_scripts() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::create_dir_all(home.join("h7")).unwrap();
        let core = Core::new(
            home.join("h7"),
            home.join("claude"),
            Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        let cwd = home.join("project");
        let plugin = cwd.join(".h7/scripts/shiny");
        std::fs::create_dir_all(plugin.join("src")).unwrap();
        std::fs::write(plugin.join("src/init.luau"), "return {}\n").unwrap();
        assert_eq!(folder_scripts(&core, &cwd), None);
        std::fs::write(plugin.join("plugin.toml"), "schema = 3\n").unwrap();
        assert_eq!(
            folder_scripts(&core, &cwd),
            Some(cwd.join(".h7").join("scripts"))
        );
    }

    fn command(name: &str) -> ScriptCommand {
        ScriptCommand {
            name: name.into(),
            description: String::new(),
            script: format!("{name}.luau"),
            builtin: false,
        }
    }

    // Soak: the plugin thread checks the last command list after every
    // job. It must cost one list however many folders asked, and keep an
    // unchanged list as it is rather than build it again.
    #[test]
    fn the_last_command_list_is_one_list_for_every_folder() {
        let listed = LastList::default();
        assert!(!listed.is_set());
        assert!(listed.get().is_none());
        let commands: Vec<_> = (0..40).map(|n| command(&format!("c{n}"))).collect();
        // Hundreds of folders ask: one list, noted once.
        let mut changed = 0;
        for _ in 0..500 {
            changed += usize::from(listed.note(commands.clone()));
        }
        assert_eq!(changed, 1);
        let first = listed.get().unwrap();
        assert_eq!(*first, commands);
        // A burst of jobs that change nothing keeps the very same list.
        for _ in 0..10_000 {
            assert!(!listed.note(commands.clone()));
        }
        assert!(Arc::ptr_eq(&first, &listed.get().unwrap()));
        // A changed command set replaces it.
        let mut more = commands.clone();
        more.push(command("new"));
        assert!(listed.note(more.clone()));
        assert_eq!(*listed.get().unwrap(), more);
        assert_eq!(*first, commands);
    }

    #[test]
    fn hook_names_become_kinds() {
        assert_eq!(snake("PreToolUse"), "pre_tool_use");
        assert_eq!(snake("UserPromptSubmit"), "user_prompt_submit");
        assert_eq!(snake("Stop"), "stop");
        assert_eq!(snake("weird-Name"), "weird_name");
        assert_eq!(snake(""), "");
    }

    fn grants(home: &Path, intact: &[&str]) -> Grants {
        std::fs::create_dir_all(home.join("h7")).unwrap();
        let core = Arc::new(
            Core::new(
                home.join("h7"),
                home.join("claude"),
                Arc::new(crate::backends::Drivers),
            )
            .unwrap(),
        );
        let defaults = DefaultCache::default();
        for name in intact {
            (defaults.0.lock().unwrap()).insert(name.to_string(), true);
        }
        Grants::new(&core, &defaults)
    }

    fn id(name: &str, origin: Origin) -> PluginId {
        PluginId {
            name: name.into(),
            origin,
        }
    }

    #[test]
    fn an_intact_default_is_still_asked_for_history() {
        let temp = tempfile::tempdir().unwrap();
        let grants = grants(temp.path(), &["search"]);
        let search = id("search", Origin::Home);
        assert!(grants.allowed(&search, "notify"));
        assert!(grants.allowed(&search, "model"));
        assert!(!grants.allowed(&search, "history"));
        // Once the user says yes, it is kept.
        grants.allow(&search, "history", "read every chat");
        assert!(grants.allowed(&search, "history"));
    }

    #[test]
    fn a_folder_plugin_never_gets_a_permission() {
        let temp = tempfile::tempdir().unwrap();
        let grants = grants(temp.path(), &[]);
        let dir = temp.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        grants.core.trust_folder(&dir).unwrap();
        let folder = id("notify", Origin::Folder(dir.clone()));
        // Folder plugins no longer load: even a trusted folder's gets
        // nothing, not even after an answer was recorded for it.
        for permission in ["notify", "history", "model"] {
            grants.allow(&folder, permission, permission);
            assert!(!grants.allowed(&folder, permission), "{permission}");
        }
    }

    // `h7 plugin dev` on a folder named after an intact default, or after
    // a plugin the user let do things: it gets none of that by its name.
    #[test]
    fn a_dev_plugin_gets_no_trust_or_grants_by_its_name() {
        let temp = tempfile::tempdir().unwrap();
        let grants = grants(temp.path(), &["manager"]);
        let home = id("manager", Origin::Home);
        grants.allow(&home, "run:git", "run git");
        assert!(grants.allowed(&home, "manage"));
        let dir = temp.path().join("code").join("manager");
        let dev = id("manager", Origin::Dev(dir.clone()));
        for permission in ["manage", "model", "notify", "run:git", "bypass"] {
            assert!(!grants.allowed(&dev, permission), "{permission}");
        }
        // Its own answers are kept for that folder only.
        grants.allow(&dev, "model", "model");
        assert!(grants.allowed(&dev, "model"));
        let moved = id(
            "manager",
            Origin::Dev(temp.path().join("other").join("manager")),
        );
        assert!(!grants.allowed(&moved, "model"));
        // Nor given to the installed plugin of its name.
        assert!(!grants.core.plugin_allowed("manager", "model"));
        // `bypass` goes by the dev folder that loads, not the home one.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.luau"), "").unwrap();
        let h7 = grants.core.h7_home();
        grants.allow(&home, "bypass", "bypass");
        assert!(may_bypass(&grants.core, "manager"));
        let dir_text = dir.to_string_lossy();
        h7_core::config::set_dev(h7, &dir_text, true, |a, b| a == b).unwrap();
        assert_eq!(dev_folder(h7, "manager"), Some(dir));
        assert!(!may_bypass(&grants.core, "manager"));
    }

    #[test]
    fn approvals_skip_the_plugin_thread_only_when_no_hook_can_apply() {
        let guards = Guards::default();
        // Before the plugins loaded: every approval waits for them.
        assert!(guards.active());
        let ready = |armed: usize| GuardView { known: true, armed };
        // Loaded, no hook anywhere: no approval waits.
        guards.publish(ready(0));
        assert!(!guards.active());
        // A hook (or a lost one): every approval asks it.
        guards.publish(ready(1));
        assert!(guards.active());
    }

    #[test]
    fn a_home_plugin_asks_for_every_permission() {
        let temp = tempfile::tempdir().unwrap();
        let grants = grants(temp.path(), &[]);
        let other = id("someone-elses", Origin::Home);
        // `index` is no service: nothing grants it without asking.
        for permission in ["index", "notify", "history", "model"] {
            assert!(!grants.allowed(&other, permission), "{permission}");
        }
    }

    /// h7-core keeps its own copies (it depends on no manifest crate):
    /// they must say what h7-manifest says.
    #[test]
    fn core_and_manifest_agree_on_names() {
        let core: Vec<&str> = h7_core::config::PLUGIN_RESERVED.to_vec();
        assert_eq!(core, h7_manifest::RESERVED);
        let alphabet = ["a", "Z", "0", "_", "-", ".", "/", " ", "\t", ";", "~", "é"];
        let mut names = vec![String::new(), "a".repeat(64), "a".repeat(65)];
        for x in alphabet {
            names.push(x.to_string());
            for y in alphabet {
                names.push(format!("{x}{y}"));
                for z in alphabet {
                    names.push(format!("{x}{y}{z}"));
                }
            }
        }
        for name in names {
            let (core, manifest) = (h7_core::run::bare(&name), h7_manifest::program_name(&name));
            assert_eq!(core, manifest, "{name:?}");
        }
    }

    #[test]
    fn a_folder_is_spelled_once_as_the_filesystem_resolves_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("a").join("repo")).unwrap();
        std::fs::create_dir_all(root.join("b").join("sub")).unwrap();
        std::fs::create_dir_all(root.join("b").join("repo")).unwrap();
        let a = root.join("a");
        assert_eq!(
            folder_at(&a.join("repo").join(".")).unwrap(),
            a.join("repo")
        );
        // `repo` joined with an empty `cwd` ends in a separator.
        let trailing = folder_at(&a.join("repo").join("")).unwrap();
        assert_eq!(trailing.as_os_str(), a.join("repo").as_os_str());
        // A missing folder before `..` is no folder (Windows drops it unseen).
        #[cfg(unix)]
        assert_eq!(folder_at(&a.join("x").join("..").join("repo")).ok(), None);
        let up = root.join("b").join("sub").join("..").join("repo");
        assert_eq!(folder_at(&up).unwrap(), root.join("b").join("repo"));
        assert!(folder_at(Path::new(".")).unwrap().is_dir());
    }

    // `a/link/../repo` with `link` -> `b/sub` is `b/repo` on Unix, not `a/repo`.
    #[cfg(unix)]
    #[test]
    fn dot_dot_after_a_link_is_the_link_targets_parent() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        for dir in ["a/repo", "b/sub", "b/repo"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::os::unix::fs::symlink(root.join("b/sub"), root.join("a/link")).unwrap();
        let folder = folder_at(&root.join("a/link/../repo")).unwrap();
        assert_eq!(folder, root.join("b/repo"));
        assert_eq!(tidy(Path::new(".")).unwrap(), PathBuf::from("."));
    }

    // A part before `..` that is gone by the time it is resolved (the
    // folder changed after the check) is an error, not its parent.
    #[cfg(unix)]
    #[test]
    fn a_part_that_cannot_be_looked_up_is_no_folder() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::create_dir_all(root.join("repo")).unwrap();
        let refused = tidy(&root.join("gone/../repo")).unwrap_err();
        assert!(refused.contains("no folder"), "{refused}");
    }

    // A link whose target is not named in UTF-8 gives no folder.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_resolved_to_a_name_not_in_utf8_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let odd = root.join(std::ffi::OsStr::from_bytes(b"b\xff"));
        std::fs::create_dir_all(odd.join("sub")).unwrap();
        std::fs::create_dir_all(odd.join("repo")).unwrap();
        std::fs::create_dir_all(root.join("a/repo")).unwrap();
        std::os::unix::fs::symlink(odd.join("sub"), root.join("a/link")).unwrap();
        let refused = folder_at(&root.join("a/link/../repo")).unwrap_err();
        assert!(refused.contains("not named in UTF-8"), "{refused}");
    }

    // `C:..\repo` is the parent of the drive's own folder, not `C:repo`.
    #[cfg(windows)]
    #[test]
    fn a_drive_relative_dot_dot_is_kept() {
        let here = std::env::current_dir().unwrap();
        let Some(std::path::Component::Prefix(drive)) = here.components().next() else {
            return;
        };
        let drive = drive.as_os_str().to_string_lossy().into_owned();
        let up = tidy(Path::new(&format!("{drive}.."))).unwrap();
        assert_eq!(up, here.parent().unwrap_or(&here));
    }
}

#[cfg(test)]
mod turn_facts_tests {
    use super::*;

    fn ended(cost_usd: f64, is_error: bool) -> Event {
        Event::TurnEnded {
            usage: serde_json::Value::Null,
            cost_usd,
            duration_ms: 1,
            context_used: 0,
            context_window: 0,
            is_error,
        }
    }

    #[test]
    fn each_turn_gets_its_own_cost_count_and_id() {
        let mut facts = TurnFacts::new(0.25, Some("opus".into()), Some("c1".into()), 3);
        let first = facts.turn("s1-1", &ended(0.75, false), 10);
        assert_eq!(first["cost_delta_usd"], 0.5);
        assert_eq!(first["turn"], 1);
        assert_eq!(first["id"], "s1-1:3:1");
        assert_eq!(first["model"], "opus");
        assert_eq!(first["chat_id"], "c1");
        assert_eq!(first["at_ms"], 10);
        assert_eq!(first["is_error"], false);
        let second = facts.turn("s1-1", &ended(1.0, true), 20);
        assert_eq!(second["cost_delta_usd"], 0.25);
        assert_eq!(second["turn"], 2);
        assert_eq!(second["is_error"], true);
        assert_ne!(first["id"], second["id"]);
        // Other events get nothing.
        let text = Event::Text { text: "hi".into() };
        assert!(facts.turn("s1-1", &text, 40).is_empty());
        // Another server's turns have other ids.
        let mut later = TurnFacts::new(1.0, None, None, 4);
        assert_eq!(later.turn("s1-1", &ended(1.5, false), 10)["id"], "s1-1:4:1");
    }

    #[test]
    fn a_missing_or_lower_total_costs_nothing_and_is_not_kept() {
        let mut facts = TurnFacts::new(0.0, None, None, 1);
        assert_eq!(
            facts.turn("s", &ended(0.75, false), 1)["cost_delta_usd"],
            0.75
        );
        assert_eq!(
            facts.turn("s", &ended(0.0, false), 2)["cost_delta_usd"],
            0.0
        );
        assert_eq!(
            facts.turn("s", &ended(1.0, false), 3)["cost_delta_usd"],
            0.25
        );
    }

    #[test]
    fn model_and_chat_follow_the_events_in_order() {
        let mut facts = TurnFacts::new(0.0, Some("opus".into()), None, 1);
        let started = Event::Started {
            session_id: "chat-2".into(),
            model: "sonnet".into(),
            cwd: String::new(),
            tools: Vec::new(),
            mcp_servers: Vec::new(),
            slash_commands: Vec::new(),
        };
        assert!(facts.turn("s", &started, 1).is_empty());
        let first = facts.turn("s", &ended(0.1, false), 2);
        assert_eq!(first["model"], "sonnet");
        assert_eq!(first["chat_id"], "chat-2");
        let status = Event::Status {
            model: Some("haiku".into()),
            mode: "default".into(),
            effort: None,
            busy: false,
        };
        assert!(facts.turn("s", &status, 3).is_empty());
        assert_eq!(facts.turn("s", &ended(0.2, false), 4)["model"], "haiku");
    }
}
