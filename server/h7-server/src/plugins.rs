//! The Luau runtimes live on their own thread (Lua state cannot move
//! between threads). One global runtime runs the built-ins and the user's
//! scripts and installed plugins in `<home>/scripts` (the defaults are
//! seeded there, see [`crate::seed`]), once for the whole server: it hears
//! every thread's events. A trusted folder's own `.h7/scripts` run in a
//! small runtime of their own, which hears only the threads in that
//! folder; it is made when needed and goes after [`FOLDER_IDLE`] with no
//! thread there.
//!
//! A folder's `.h7/scripts` came with the folder (a cloned repo), not from
//! the user: they load only once the user trusts the folder. The first
//! `ui.load` for a folder that has some asks, until the user answers; the
//! answer is kept in `<home>/trusted.json`. In a folder that brings plugins, its
//! commands and keys replace the global ones of the same name there.
//!
//! The bus carries built-in and home events to every runtime. A folder's
//! events go only to its own runtime and global handlers that opt in.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::gate::{GateRequest, Narrow, Policy, Verdicts};
use h7_core::{Completion, Core, Session};
use h7_lua::{
    AgentStart, AgentsAccess, Budgets, BypassAccess, Check, ClientView, Consent, FaultBook,
    FormAnswer, HistoryAccess, HistoryAnswer, HistoryJob, HttpRequest, HttpResponse, ModelAccess,
    NetAccess, Origin, PluginId, Run, RunAccess, RunOutput, ScriptCommand, Scripts, SessionsAccess,
    Setup, Size, StatsBook, StoreBook, Ui, UiPiece, bus, next_ui_id,
};
use h7_protocol::{ClientKind, Event, Level};

use crate::conn::Conn;
use crate::hub::Hub;
use crate::log;
use crate::net::{self, Net};
use crate::presence::PresenceProvider;

const BUILTIN: &str = include_str!("builtin.luau");

/// How often script files are checked for changes.
const RELOAD_CHECK: Duration = Duration::from_millis(500);

/// Commands only the global runtime runs (the plugin manager and the
/// install handler): a folder's plugins cannot register them.
const RESERVED_COMMANDS: &[&str] = &["plugins", "plugin"];

/// How long a folder's runtime stays with no thread in the folder.
const FOLDER_IDLE: Duration = Duration::from_secs(600);

/// [`FOLDER_IDLE`], or `H7_FOLDER_IDLE_SECS` (for tests).
fn folder_idle() -> Duration {
    std::env::var("H7_FOLDER_IDLE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(FOLDER_IDLE)
}

/// Which runtime: the global one, or a trusted folder's (by
/// `h7_core::folder_key`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RuntimeKey {
    Global,
    Folder(PathBuf),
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
/// once: an approval skips the plugin thread only when no runtime has a
/// hook or lost one, and its folder's own plugins are known.
#[derive(Default)]
struct Guards(Mutex<GuardView>);

#[derive(Default)]
struct GuardView {
    /// The plugins have loaded once: until then approvals wait for them.
    known: bool,
    /// Hooks registered plus hooks lost, in every runtime.
    armed: usize,
    /// Folders (by `folder_key`) whose own plugins are loaded, or were
    /// looked for lately and there were none to run.
    ready: HashSet<PathBuf>,
}

impl Guards {
    fn active(&self, cwd: &Path) -> bool {
        let view = self.0.lock().unwrap_or_else(|e| e.into_inner());
        !view.known || view.armed > 0 || !view.ready.contains(&folder_of(cwd))
    }

    fn publish(&self, view: GuardView) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = view;
    }
}

/// The approvals gate of one thread (see [`h7_core::gate`]): its requests
/// go to every approvals hook of the global runtime and of its folder's.
struct LuaPolicy {
    /// The thread's id, known once the hub took it in.
    thread: Arc<OnceLock<String>>,
    jobs: Sender<Job>,
    guards: Arc<Guards>,
}

impl Policy for LuaPolicy {
    fn active(&self, cwd: &Path) -> bool {
        self.guards.active(cwd)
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

/// Each folder's last command list, by the `cwd` it was asked for. The
/// plugin thread writes it and keeps it current as runtimes change.
type Listed = Arc<Mutex<HashMap<PathBuf, Last>>>;

/// A folder's last command list.
struct Last {
    /// The `cwd`'s runtime folder, worked out once: it reads the file system.
    folder: PathBuf,
    commands: Vec<ScriptCommand>,
}

/// Which last command lists [`Host::relist`] brings up to date.
#[derive(Clone, Copy)]
enum Which<'a> {
    All,
    /// Those runtime `key`'s commands reach (all of them for the global one).
    Of(&'a RuntimeKey),
    /// Those of folders with no runtime.
    Unloaded,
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
/// `[plugins.allowed]` in config.toml, by name; a folder's plugin in
/// `trusted.json`, for that folder only; a dev plugin there too, for its
/// dev folder only (never what an installed plugin of its name was given).
fn allowed(core: &Core, id: &PluginId, permission: &str) -> bool {
    match &id.origin {
        Origin::Builtin => true,
        Origin::Home => core.plugin_allowed(&id.name, permission),
        Origin::Folder(dir) => core.folder_plugin_allowed(dir, &id.name, permission),
        Origin::Dev(dir) => core.dev_plugin_allowed(dir, &id.name, permission),
    }
}

/// Records that plugin `id` may have `permission`, where [`allowed`] reads it.
fn allow(core: &Core, id: &PluginId, permission: &str) -> std::io::Result<()> {
    match &id.origin {
        Origin::Builtin => Ok(()),
        Origin::Home => core.allow_plugin(&id.name, permission),
        Origin::Folder(dir) => core.allow_folder_plugin(dir, &id.name, permission),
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

/// Whether `plugin`, run for folder `cwd`, may turn Claude's approvals off
/// (`bypassPermissions`): the folder's own plugin of that name if it
/// brings one, else a dev folder of that name if one loads, else the home
/// one.
pub fn may_bypass(core: &Core, cwd: &Path, plugin: &str) -> bool {
    let origin = if folder_brings(core, cwd, plugin) {
        Origin::Folder(PathBuf::from(h7_core::folder_key(cwd)))
    } else if let Some(dir) = dev_folder(core.h7_home(), plugin) {
        Origin::Dev(dir)
    } else {
        Origin::Home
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

/// Whether `cwd`'s `.h7/scripts` has a plugin named `plugin` that loads
/// there (the folder is trusted).
fn folder_brings(core: &Core, cwd: &Path, plugin: &str) -> bool {
    let Some(folder) = folder_scripts(core, cwd) else {
        return false;
    };
    core.folder_trusted(cwd)
        && (folder.join(format!("{plugin}.luau")).is_file()
            || folder.join(plugin).join("init.luau").is_file())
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
            let (home, jobs, runtime, here) =
                (home.clone(), at.jobs.clone(), at.key.clone(), at.now());
            thread::spawn(move || {
                let out = crate::pkg::run_argv(&home, &["available".to_string()]);
                let result = if out.failed {
                    Err(out.lines.join("\n"))
                } else {
                    Ok(out.lines)
                };
                let _ = jobs.send(Job::RegistryRead {
                    runtime,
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
/// comes back to the plugin thread as a job.
fn model_access(grants: &Grants, core: &Arc<Core>, hub: &Weak<Hub>, at: &At) -> ModelAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "model");
    let allow = move |id: &PluginId| b.allow(id, "model", "use the model");
    let start = {
        let (core, hub, at) = (Arc::clone(core), hub.clone(), at.clone());
        move |id: u64, completion: Completion, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let folder = base(session, &at.here).unwrap_or_else(|| core.h7_home().to_path_buf());
            let (program, jobs, runtime) = (core.claude_program(), at.jobs.clone(), at.key.clone());
            let here = at.now();
            thread::spawn(move || {
                let timeout = h7_claude::complete::TIMEOUT;
                let result = h7_claude::complete::complete(&program, &folder, &completion, timeout);
                if let Err(e) = &result {
                    log::write(format!("model call for a plugin: {e}"));
                }
                let _ = jobs.send(Job::Completed {
                    runtime,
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
            let (jobs, runtime, here) = (at.jobs.clone(), at.key.clone(), at.now());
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
                    runtime,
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

/// All plugin runtimes share one chat index. Hold the lock from opening
/// through closing it so a purge cannot remove an open database.
fn history_job(job: HistoryJob, claude_dir: &Path, path: &Path) -> std::io::Result<HistoryAnswer> {
    static INDEX: Mutex<()> = Mutex::new(());
    let lock = || INDEX.lock().unwrap_or_else(|e| e.into_inner());
    match job {
        HistoryJob::Scan(cursor) => {
            h7_core::history_scan(claude_dir, cursor.as_deref(), h7_lua::SCAN_BYTES)
                .map(HistoryAnswer::Scan)
        }
        HistoryJob::Usage(since) => {
            h7_core::history_usage(claude_dir, since).map(HistoryAnswer::Usage)
        }
        HistoryJob::Index => {
            let _guard = lock();
            let done = h7_search::Index::open(path, claude_dir)
                .and_then(|mut index| index.update(claude_dir, h7_lua::SCAN_BYTES));
            purge_if_corrupt(path, done).map(HistoryAnswer::Index)
        }
        HistoryJob::Search { query, limit } => {
            let _guard = lock();
            let found = h7_search::Index::open(path, claude_dir)
                .and_then(|index| index.search(&query, limit));
            purge_if_corrupt(path, found).map(HistoryAnswer::Search)
        }
        HistoryJob::Purge => {
            let _guard = lock();
            h7_search::purge(path)?;
            Ok(HistoryAnswer::Purged)
        }
    }
}

/// A damaged index is deleted, so the next `h7.history.index` builds it
/// again; the error still goes back.
fn purge_if_corrupt<T>(path: &Path, result: std::io::Result<T>) -> std::io::Result<T> {
    if let Err(e) = &result
        && h7_search::is_corrupt(e)
    {
        log::write(format!("the chat index is damaged, deleting it: {e}"));
        if let Err(e) = h7_search::purge(path) {
            log::write(format!("cannot delete the damaged chat index: {e}"));
        }
    }
    result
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
            let (jobs, runtime, here) = (at.jobs.clone(), at.key.clone(), at.now());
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
                    let _ = jobs.send(Job::Fetched {
                        runtime,
                        here,
                        id,
                        result,
                    });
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
        let index = core.h7_home().join("index").join("chats.sqlite");
        move |id: u64, job: HistoryJob, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let (claude_dir, index) = (claude_dir.clone(), index.clone());
            let (jobs, runtime, here) = (at.jobs.clone(), at.key.clone(), at.now());
            let spawned = thread::Builder::new()
                .name("h7-history-scan".into())
                .spawn(move || {
                    let action = match job {
                        HistoryJob::Scan(_) | HistoryJob::Usage(_) => "read Claude's chats",
                        HistoryJob::Index => "update the chat index",
                        HistoryJob::Search { .. } => "search the chat index",
                        HistoryJob::Purge => "purge the chat index",
                    };
                    let result = history_job(job, &claude_dir, &index)
                        .map_err(|e| format!("cannot {action}: {e}"));
                    if let Err(e) = &result {
                        log::write(format!("a plugin called h7.history: {e}"));
                    }
                    let _ = jobs.send(Job::Scanned {
                        runtime,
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
                runtime: at.key.clone(),
                cwd: base_or(&folder, origin, &at.here),
                session_id: origin.and_then(|s| hub.id_of(s)),
            };
            let id = hub.add_background(session.clone(), background, origin);
            log::write(format!(
                "session {id}: started in the background by {plugin}"
            ));
            // It never started: no row is left behind for it.
            if let Err(e) = session.send(&start.prompt) {
                log::write(format!("session {id}: could not start ({e}), closed"));
                hub.close(&id);
                return Err(e.to_string());
            }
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

/// What a runtime's access builders need to send results back to it.
#[derive(Clone)]
struct At {
    key: RuntimeKey,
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
        runtime: RuntimeKey,
        /// The folder of the job that made the call.
        here: Option<PathBuf>,
        session_id: Option<String>,
        id: u64,
        result: Result<String, String>,
    },
    /// A program a script ran has ended.
    Ran {
        runtime: RuntimeKey,
        /// The folder of the job that started it.
        here: Option<PathBuf>,
        session_id: Option<String>,
        id: u64,
        result: Result<RunOutput, String>,
    },
    /// A plugin manager's read of the registry has its answer.
    RegistryRead {
        runtime: RuntimeKey,
        /// The folder of the job that asked.
        here: Option<PathBuf>,
        /// The thread the call was about, if any.
        session_id: Option<String>,
        id: u64,
        result: Result<Vec<String>, String>,
    },
    /// An HTTP request a script made has its response.
    Fetched {
        runtime: RuntimeKey,
        /// The folder of the job that made it.
        here: Option<PathBuf>,
        id: u64,
        result: Result<HttpResponse, h7_lua::error::H7Error>,
    },
    /// A scan of Claude's chats a script started has its batch.
    Scanned {
        runtime: RuntimeKey,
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
        runtime: RuntimeKey,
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
    /// Each folder's last command list, for a `/claude:` send that must
    /// not wait on the plugin thread.
    listed: Listed,
    wanted: Arc<Wanted>,
}

impl Plugins {
    pub fn start(
        hub: Weak<Hub>,
        core: Arc<Core>,
        presence: Arc<dyn PresenceProvider>,
        store: StoreBook,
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
            let mut host = Host::new(hub, core, presence, later, heard, store, lists);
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
                let swept = checked.elapsed() >= RELOAD_CHECK;
                if swept {
                    checked = Instant::now();
                    host.reload_changed();
                    host.drop_idle();
                    // A folder may have been trusted or got scripts since:
                    // its next approval looks again.
                    host.bare.clear();
                }
                host.note_guards(&guarded);
                host.note_listed(ran, swept);
            }
        });
        Plugins {
            jobs,
            guards,
            loaded: Mutex::default(),
            listed,
            wanted,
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

    /// [`Plugins::commands`], or the folder's last list when the plugin
    /// thread does not answer in time. `None` only when there is neither.
    pub fn commands_or_last(&self, cwd: PathBuf) -> Option<Vec<ScriptCommand>> {
        self.commands(cwd.clone())
            .or_else(|| self.last_commands(&cwd))
    }

    fn last_commands(&self, cwd: &Path) -> Option<Vec<ScriptCommand>> {
        let listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        listed.get(cwd).map(|last| last.commands.clone())
    }

    /// The folder's last command list, or a new one if the plugin thread
    /// gives it within [`SOON`]: a caller in the control lane must not hold
    /// back interrupts and approvals behind a slow script.
    pub fn commands_soon(&self, cwd: PathBuf) -> Option<Vec<ScriptCommand>> {
        if let Some(last) = self.last_commands(&cwd) {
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
    /// Plugin `name`'s settings form (as the global runtime reads it), or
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

    /// Tells only the global runtime that a window client joined or
    /// left. Its last thread, if any, belongs to the record, not the
    /// handler's ctx. A `debug` or `cli` client is no event: its joining
    /// must not run plugin jobs (and take output meant for a window).
    /// Sent whether or not a handler was known to listen: one can be
    /// added at any time, and these are rare.
    pub fn client_event(&self, kind: &str, conn: &Conn, session: Option<String>) {
        if let Some(client) = client_view(conn, session)
            && client.window
        {
            let event = serde_json::json!({"kind": kind, "client": client});
            self.about(RuntimeKey::Global, None, None, event);
        }
    }

    /// Tells one runtime's scripts something only they see, as about
    /// `session` if there is one.
    pub fn about(
        &self,
        runtime: RuntimeKey,
        cwd: Option<PathBuf>,
        session: Option<(String, Session)>,
        event: serde_json::Value,
    ) {
        let mut event = event;
        if let Some(fields) = event.as_object_mut() {
            fields.entry("at_ms").or_insert_with(|| now_ms().into());
        }
        let _ = (self.jobs).send(Job::About {
            runtime,
            cwd,
            session,
            event,
        });
    }

    /// The folder's theme and keys: the global ones, with what the
    /// folder's own plugins set laid over them.
    pub fn load(&self, cwd: PathBuf) -> Vec<Ui> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Load {
            cwd: cwd.clone(),
            reply,
        });
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        match wait(&answer, "load") {
            Some(pieces) => {
                // Only what lasts is kept: a question is asked once.
                let lasting = (pieces.iter())
                    .filter(|ui| !matches!(ui.piece, UiPiece::Pick { .. }))
                    .cloned()
                    .collect();
                loaded.insert(cwd, lasting);
                pieces
            }
            None => loaded.get(&cwd).cloned().unwrap_or_default(),
        }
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

/// A trusted folder's runtime, and when a job last used it.
struct FolderRuntime {
    scripts: Scripts,
    used: Instant,
}

struct Host {
    hub: Weak<Hub>,
    core: Arc<Core>,
    presence: Arc<dyn PresenceProvider>,
    /// For answers that come back later (model calls).
    jobs: Sender<Job>,
    /// The built-in script and `<home>/scripts`, for every thread.
    global: Scripts,
    /// Trusted folders' own `.h7/scripts`, by `folder_key`.
    folders: HashMap<PathBuf, FolderRuntime>,
    /// Folders looked at since the last reload check that have no
    /// runtime: not trusted, or no scripts.
    bare: HashSet<PathBuf>,
    /// Open pick-lists: the runtime that has it, its session, and the
    /// folder of the job that showed it.
    picks: HashMap<String, (RuntimeKey, Option<String>, Option<PathBuf>)>,
    /// Open settings forms, by `ui_id`: the plugin each is for (one per
    /// plugin; a form left open stays until it is opened again or closed).
    forms: HashMap<String, String>,
    /// Open "trust this folder?" questions, by `ui_id`.
    trust_picks: HashMap<String, PathBuf>,
    /// Folders whose question the user answered since the server started.
    trust_asked: HashSet<PathBuf>,
    /// `plugins.disabled` as config.toml last said it (kept while the file
    /// does not parse); every runtime is built with it.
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
    /// The folder of the job that runs.
    here: Here,
    wanted: Arc<Wanted>,
    /// The folders' last command lists, shared with [`Plugins`].
    listed: Listed,
}

/// `cwd` as runtimes are keyed.
fn folder_of(cwd: &Path) -> PathBuf {
    PathBuf::from(h7_core::folder_key(cwd))
}

impl Host {
    fn new(
        hub: Weak<Hub>,
        core: Arc<Core>,
        presence: Arc<dyn PresenceProvider>,
        jobs: Sender<Job>,
        wanted: Arc<Wanted>,
        store: StoreBook,
        listed: Listed,
    ) -> Host {
        let disabled = disabled_plugins(&core).unwrap_or_default();
        let dev = crate::plugin_cmd::dev_in(core.h7_home()).unwrap_or_default();
        let mut host = Host {
            hub,
            core,
            presence,
            jobs,
            global: Scripts::load(Vec::new()),
            folders: HashMap::new(),
            bare: HashSet::new(),
            picks: HashMap::new(),
            forms: HashMap::new(),
            trust_picks: HashMap::new(),
            trust_asked: HashSet::new(),
            disabled,
            dev,
            budgets: budgets(),
            faults: FaultBook::new(),
            stats: StatsBook::new(),
            consent: Consent::new(),
            store,
            net: Arc::new(Net::start()),
            defaults: DefaultCache::default(),
            here: Here::default(),
            wanted,
            listed,
        };
        // No plugin command starts while the plugins are read. One that
        // runs already (it held up seeding) does not hold H7 up: what it
        // changes reloads once it is done.
        let whole = h7_core::plugins_lock::try_hold(host.core.h7_home());
        host.global = Scripts::load_with(host.setup(&RuntimeKey::Global));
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
                let mut shown = Vec::new();
                for folder in [false, true] {
                    // A deny is final: the folder's hooks are not asked, and
                    // its runtime is not even made (that takes time).
                    let denied = (verdicts.answers.iter())
                        .any(|(_, narrow, _)| matches!(narrow, Narrow::Deny { .. }));
                    let runtime = match folder {
                        false => RuntimeKey::Global,
                        true if denied => break,
                        true => match self.folder_runtime(&request.cwd, true) {
                            Some(key) => key,
                            None => break,
                        },
                    };
                    let Some(scripts) = self.runtime(&runtime) else {
                        continue;
                    };
                    scripts.approvals(&request, session.as_ref(), until, &mut verdicts);
                    verdicts.lost.extend(scripts.guards().1);
                    shown.push((runtime, scripts.take_output()));
                }
                // The answer first: the thread waits for it.
                done(verdicts);
                for (runtime, ui) in shown {
                    self.deliver(&runtime, Some(request.session_id.clone()), ui);
                }
            }
            Job::Commands { cwd, reply } => {
                self.at(Some(&cwd));
                let commands = self.commands(&cwd);
                let last = Last {
                    folder: folder_of(&cwd),
                    commands: commands.clone(),
                };
                let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
                listed.insert(cwd, last);
                drop(listed);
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
                let runtime = self.command_runtime(&cwd, &name);
                let shown = self.runtime(&runtime).and_then(|scripts| {
                    (scripts.run_command_from(Some(window), &name, &args, session.as_ref()))
                        .then(|| scripts.take_output())
                });
                let shown = shown.map(|ui| self.shown(&runtime, session_id, ui));
                let _ = reply.send(shown);
            }
            Job::Ran {
                runtime,
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                let Some(scripts) = self.runtime(&runtime) else {
                    log::write(format!(
                        "plugins: a run ended for a runtime that is gone ({runtime:?})"
                    ));
                    return true;
                };
                scripts.ran(id, result);
                let ui = scripts.take_output();
                self.deliver(&runtime, session_id, ui);
            }
            Job::RegistryRead {
                runtime,
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                if let Some(scripts) = self.runtime(&runtime) {
                    scripts.registry_read(id, result);
                    let ui = scripts.take_output();
                    self.deliver(&runtime, session_id, ui);
                }
            }
            Job::Fetched {
                runtime,
                here,
                id,
                result,
            } => {
                self.at(here.as_deref());
                let Some(scripts) = self.runtime(&runtime) else {
                    log::write(format!(
                        "plugins: a request ended for a runtime that is gone ({runtime:?})"
                    ));
                    return true;
                };
                scripts.fetched(id, result);
                self.flush(&runtime);
            }
            Job::Scanned {
                runtime,
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                let Some(scripts) = self.runtime(&runtime) else {
                    log::write(format!(
                        "plugins: a scan ended for a runtime that is gone ({runtime:?})"
                    ));
                    return true;
                };
                scripts.scanned(id, result);
                let ui = scripts.take_output();
                self.deliver(&runtime, session_id, ui);
            }
            Job::Completed {
                runtime,
                here,
                session_id,
                id,
                result,
            } => {
                self.at(here.as_deref());
                let Some(scripts) = self.runtime(&runtime) else {
                    log::write(format!(
                        "plugins: a model call ended for a runtime that is gone ({runtime:?})"
                    ));
                    return true;
                };
                scripts.completed(id, result);
                let ui = scripts.take_output();
                self.deliver(&runtime, session_id, ui);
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
                // A thread that ended makes no runtime for its folder.
                let make = event["kind"] != "closed";
                let mut runtimes = vec![RuntimeKey::Global];
                runtimes.extend(self.folder_runtime(&cwd, make));
                for runtime in runtimes {
                    let Some(scripts) = self.runtime(&runtime) else {
                        continue;
                    };
                    scripts.dispatch(&event, Some(&session));
                    let ui = scripts.take_output();
                    self.deliver(&runtime, Some(session_id.clone()), ui);
                }
            }
            Job::About {
                runtime,
                cwd,
                session,
                event,
            } => {
                let (session_id, session) = session.unzip();
                self.at(cwd.as_deref());
                let Some(scripts) = self.runtime(&runtime) else {
                    return true;
                };
                scripts.dispatch(&event, session.as_ref());
                let ui = scripts.take_output();
                self.deliver(&runtime, session_id, ui);
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } if self.trust_picks.contains_key(&ui_id) => {
                self.at(None);
                let cwd = self.trust_picks.remove(&ui_id).unwrap_or_default();
                // Answered: the folder's other copies of the question
                // (asked again of an unanswered window) are void.
                let folder = folder_of(&cwd);
                self.trust_picks
                    .retain(|_, asked| folder_of(asked) != folder);
                self.trust_asked.insert(folder);
                let _ = reply.send(Some(self.trust_answer(&cwd, value == Some(0))));
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } => {
                let pick = self.picks.remove(&ui_id);
                self.at(pick.as_ref().and_then(|(_, _, here)| here.as_deref()));
                let answered = pick.and_then(|(runtime, session_id, _)| {
                    let scripts = self.runtime(&runtime)?;
                    let answered = scripts.reply(&ui_id, value);
                    answered.then(|| (runtime, session_id, scripts.take_output()))
                });
                let shown = answered
                    .map(|(runtime, session_id, ui)| self.shown(&runtime, session_id, ui))
                    .or_else(|| self.late_answer(&ui_id, value));
                let _ = reply.send(shown);
            }
            Job::Load { cwd, reply } => {
                self.at(Some(&cwd));
                let mut pieces = self.lasting(&cwd);
                pieces.extend(self.ask_trust(&cwd));
                let _ = reply.send(pieces);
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
                let folder = self.folder_runtime(&cwd, true);
                // The folder's own view or binding, else the global one.
                let runtime = match (folder, &view) {
                    (Some(folder), Some(view))
                        if self.has(&folder, |s| s.shows_in(Some(window), view)) =>
                    {
                        folder
                    }
                    (Some(folder), None) if self.has(&folder, |s| s.binds(&key)) => folder,
                    _ => RuntimeKey::Global,
                };
                let shown = self.runtime(&runtime).and_then(|scripts| {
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
                    handled.then(|| scripts.take_output())
                });
                let shown = shown.map(|ui| self.shown(&runtime, session_id, ui));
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

    fn runtime(&mut self, key: &RuntimeKey) -> Option<&mut Scripts> {
        match key {
            RuntimeKey::Global => Some(&mut self.global),
            RuntimeKey::Folder(folder) => Some(&mut self.folders.get_mut(folder)?.scripts),
        }
    }

    fn has(&mut self, key: &RuntimeKey, test: impl Fn(&Scripts) -> bool) -> bool {
        self.runtime(key).is_some_and(|scripts| test(scripts))
    }

    /// The runtime of `cwd`'s own scripts: the one there is, or (with
    /// `make`) a new one if the user trusts the folder and it has scripts.
    fn folder_runtime(&mut self, cwd: &Path, make: bool) -> Option<RuntimeKey> {
        let folder = folder_of(cwd);
        if let Some(runtime) = self.folders.get_mut(&folder) {
            runtime.used = Instant::now();
            return Some(RuntimeKey::Folder(folder));
        }
        if !make {
            return None;
        }
        if folder_scripts(&self.core, cwd).is_none() || !self.core.folder_trusted(cwd) {
            self.bare.insert(folder);
            return None;
        }
        self.bare.remove(&folder);
        // Its runtime reads the home's plugins too (as libraries). The
        // lock keeps a plugin command from starting meanwhile; one already
        // running does not hold the runtime up (nothing here waits): what
        // it changes reloads once it is done.
        let _whole = h7_core::plugins_lock::try_hold(self.core.h7_home());
        let key = RuntimeKey::Folder(folder.clone());
        let scripts = Scripts::load_with(self.setup(&key));
        self.folders.insert(
            folder.clone(),
            FolderRuntime {
                scripts,
                used: Instant::now(),
            },
        );
        log::write(format!(
            "plugins: a runtime for {} ({} folders)",
            folder.display(),
            self.folders.len()
        ));
        if let Some(runtime) = self.folders.get(&folder) {
            for c in runtime.scripts.commands() {
                if RESERVED_COMMANDS.contains(&c.name.as_str()) {
                    log::write(format!(
                        "plugins: {}'s /{} is ignored: that command is H7's own",
                        c.script, c.name
                    ));
                }
            }
        }
        self.listen();
        // What its scripts showed as they loaded goes to the folder's
        // threads, its questions noted so they can be answered. With no
        // thread there it waits in the runtime for the next one.
        self.flush(&key);
        Some(key)
    }

    /// The commands for a window or thread in `cwd`: the built-ins, then
    /// the folder's own plugins' (which replace the global ones of the
    /// same name there), then the global ones.
    fn commands(&mut self, cwd: &Path) -> Vec<ScriptCommand> {
        let folder = self.folder_runtime(cwd, true);
        self.merged_commands(folder.as_ref())
    }

    /// The built-ins and global commands, with those of runtime `folder`.
    fn merged_commands(&mut self, folder: Option<&RuntimeKey>) -> Vec<ScriptCommand> {
        let mut commands = self.global.commands();
        let Some(folder) = folder else {
            return commands;
        };
        let own: Vec<ScriptCommand> = (self.runtime(folder))
            .map(|s| s.commands())
            .unwrap_or_default()
            .into_iter()
            .filter(|c| !RESERVED_COMMANDS.contains(&c.name.as_str()))
            .map(|c| ScriptCommand {
                script: format!(".h7/scripts/{}", c.script),
                ..c
            })
            .collect();
        commands.retain(|c| c.builtin || !own.iter().any(|o| o.name == c.name));
        let at = commands.iter().take_while(|c| c.builtin).count();
        commands.splice(at..at, own);
        commands
    }

    /// The runtime that runs command `name` in `cwd`: a built-in's, else
    /// the folder's if it has it, else the global one. `/plugins` and
    /// `/plugin` are always the global runtime's: a folder cannot shadow
    /// the plugin manager.
    fn command_runtime(&mut self, cwd: &Path, name: &str) -> RuntimeKey {
        if RESERVED_COMMANDS.contains(&name) {
            return RuntimeKey::Global;
        }
        let builtin = (self.global.commands().iter()).any(|c| c.builtin && c.name == name);
        let folder = self.folder_runtime(cwd, true);
        match folder {
            Some(folder)
                if !builtin
                    && self.has(&folder, |s| s.commands().iter().any(|c| c.name == name)) =>
            {
                folder
            }
            _ => RuntimeKey::Global,
        }
    }

    /// The theme, motion, words and keys for a window in `cwd`.
    fn lasting(&mut self, cwd: &Path) -> Vec<Ui> {
        let folder = self.folder_runtime(cwd, true);
        let over = match &folder {
            Some(RuntimeKey::Folder(folder)) => self.folders.get(folder).map(|r| &r.scripts),
            _ => None,
        };
        Scripts::lasting_over(&self.global, over)
    }

    /// Sends what a runtime's scripts showed, about `session_id` if any.
    fn deliver(&mut self, runtime: &RuntimeKey, session_id: Option<String>, ui: Vec<Ui>) {
        if ui.is_empty() {
            return;
        }
        let shown = self.shown(runtime, session_id, ui);
        if let Some(hub) = self.hub.upgrade() {
            hub.deliver(None, shown);
        }
    }

    /// Sends `ui` to each of a folder's threads.
    fn to_threads(hub: &Hub, threads: Vec<String>, ui: &[Ui]) {
        if ui.is_empty() {
            return;
        }
        for session_id in threads {
            let shown = Shown {
                session_id: Some(session_id),
                ui: ui.to_vec(),
                ..Shown::default()
            };
            hub.deliver(None, shown);
        }
    }

    /// After a lazy plugin loaded on first use, listens again: it may want
    /// other events, and no longer the ones that loaded it.
    /// Answers plugin managers' `h7.plugins.health` calls, between
    /// entry points.
    fn answer_health(&mut self) -> bool {
        let mut ran = false;
        for key in self.keys() {
            if !self.runtime(&key).is_some_and(|s| s.health_asked()) {
                continue;
            }
            ran = true;
            self.run_without_session(&key, |scripts| scripts.answer_health());
        }
        if ran {
            self.fan_out();
            self.forget_dropped();
        }
        ran
    }

    /// Whether a lazy plugin loaded.
    fn note_lazy(&mut self) -> bool {
        let mut any = self.global.take_activated();
        for runtime in self.folders.values_mut() {
            any |= runtime.scripts.take_activated();
        }
        if any {
            self.listen();
        }
        any
    }

    /// Notes which event kinds some runtime listens for.
    fn listen(&self) {
        let mut star = false;
        let mut kinds = HashSet::new();
        let all = std::iter::once(&self.global).chain(self.folders.values().map(|r| &r.scripts));
        for scripts in all {
            let (any, named) = scripts.wants();
            star |= any;
            kinds.extend(named);
        }
        self.wanted.star.store(star, Ordering::Relaxed);
        *self.wanted.kinds.write().unwrap_or_else(|e| e.into_inner()) = kinds;
        self.wanted.known.store(true, Ordering::Relaxed);
    }

    /// Keeps the last command lists current as plugins reload, load
    /// lazily or go: a `/claude:` send reads them without asking. They are
    /// built again once plugin code `ran` (it may add or drop commands);
    /// a reload or a runtime that goes brings its own up to date. A folder
    /// with no runtime is looked at again after each reload check
    /// (`swept`), as a `commands.list` would (it may have been trusted or
    /// got scripts).
    fn note_listed(&mut self, ran: bool, swept: bool) {
        if ran {
            self.relist(Which::All, swept);
        } else if swept {
            self.relist(Which::Unloaded, true);
        }
    }

    /// Rebuilds the last command lists `which` says. With `load`, a folder
    /// not yet looked at gets its runtime if it should have one; without,
    /// its list waits. The lock is not held while lists are built: a
    /// runtime may load, and a `/claude:` send must not wait for it.
    fn relist(&mut self, which: Which, load: bool) {
        let cwds: Vec<(PathBuf, PathBuf)> = {
            let listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
            (listed.iter())
                .map(|(cwd, last)| (cwd.clone(), last.folder.clone()))
                .collect()
        };
        let mut lists = Vec::new();
        for (cwd, folder) in cwds {
            let skip = match which {
                Which::All | Which::Of(RuntimeKey::Global) => false,
                Which::Of(RuntimeKey::Folder(only)) => *only != folder,
                Which::Unloaded => self.folders.contains_key(&folder),
            };
            if skip {
                continue;
            }
            let runtime = if self.folders.contains_key(&folder) {
                Some(RuntimeKey::Folder(folder))
            } else if self.bare.contains(&folder) {
                None
            } else if load {
                self.at(Some(&cwd));
                self.folder_runtime(&cwd, true)
            } else {
                continue;
            };
            lists.push((cwd, self.merged_commands(runtime.as_ref())));
        }
        let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        for (cwd, commands) in lists {
            // One dropped meanwhile stays dropped.
            if let Some(last) = listed.get_mut(&cwd) {
                last.commands = commands;
            }
        }
    }

    /// Tells the threads' gates whether any approvals hook exists, or was
    /// lost.
    fn note_guards(&self, guards: &Guards) {
        let all = std::iter::once(&self.global).chain(self.folders.values().map(|r| &r.scripts));
        let mut armed = 0;
        for scripts in all {
            let (hooks, lost) = scripts.guards();
            armed += hooks + lost.len();
        }
        let ready = (self.folders.keys()).chain(&self.bare).cloned().collect();
        guards.publish(GuardView {
            known: true,
            armed,
            ready,
        });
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

    /// The question whether to trust `cwd`'s `.h7/scripts` and its own
    /// Claude settings, if it has some the user has not trusted and has not
    /// answered about yet. A question that went unanswered (its window
    /// closed, or replaced it) is asked again.
    fn ask_trust(&mut self, cwd: &Path) -> Option<Ui> {
        if !needs_trust(&self.core, cwd) || self.trust_asked.contains(&folder_of(cwd)) {
            return None;
        }
        let folder = cwd.join(".h7").join("scripts");
        let scripts = folder_scripts(&self.core, cwd).is_some();
        let claude = self.core.brings_claude_config(cwd);
        let title = match (scripts, claude) {
            (true, false) => format!(
                "Trust the scripts in {}? They would run as H7 plugins, with your account.",
                folder.display()
            ),
            (false, _) => format!(
                "Trust {}? Its Claude settings (.claude/settings, .mcp.json) can run hooks \
                 and MCP servers, with your account; until then Claude runs there without them.",
                cwd.display()
            ),
            (true, true) => format!(
                "Trust {}? Its .h7/scripts would run as H7 plugins, and its Claude settings \
                 (.claude/settings, .mcp.json) can run hooks and MCP servers, with your account.",
                cwd.display()
            ),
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
        self.trust_picks.insert(ui.ui_id.clone(), cwd.to_path_buf());
        Some(ui)
    }

    /// The user answered whether to trust `cwd`: trusted, the folder's
    /// runtime loads its scripts, and every thread there gets what they
    /// show. The global runtime is not touched.
    fn trust_answer(&mut self, cwd: &Path, trusted: bool) -> Shown {
        let notice = |text: String, level| Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice { text, level },
            script: String::new(),
        };
        let folder = cwd.join(".h7").join("scripts");
        if !trusted {
            let what = match folder_scripts(&self.core, cwd) {
                Some(_) => folder.clone(),
                None => cwd.join(".claude"),
            };
            let text = format!("not loading {} until H7 restarts", what.display());
            return Shown {
                session_id: None,
                ui: vec![notice(text, Level::Info)],
                ..Shown::default()
            };
        }
        if let Err(e) = self.core.trust_folder(cwd) {
            log::write(format!("could not record trust in {}: {e}", cwd.display()));
            let text = format!("could not save that you trust {}: {e}", cwd.display());
            return Shown {
                session_id: None,
                ui: vec![notice(text, Level::Error)],
                ..Shown::default()
            };
        }
        log::write(format!("trusted {}", cwd.display()));
        // What the old runtime showed on Discord stays only while its
        // plugin loads in the new one.
        let owner =
            (self.folders.remove(&folder_of(cwd))).and_then(|old| old.scripts.presence_owner());
        let mut ui = Vec::new();
        if let Some(key) = self.folder_runtime(cwd, true) {
            if let Some(scripts) = self.runtime(&key) {
                scripts.adopt_presence(owner);
            }
            let lasting = self.lasting(cwd);
            if let Some(hub) = self.hub.upgrade() {
                Self::to_threads(&hub, hub.sessions_in_folder(&folder_of(cwd)), &lasting);
            }
            ui.extend(lasting);
        } else if owner.is_some() {
            self.presence.clear();
        }
        let text = match folder_scripts(&self.core, cwd) {
            Some(_) => format!("loaded {}", folder.display()),
            None => format!(
                "trusted {}: its Claude settings load when Claude next starts there",
                cwd.display()
            ),
        };
        ui.push(notice(text, Level::Info));
        Shown {
            session_id: None,
            ui,
            ..Shown::default()
        }
    }

    /// What a runtime's scripts showed, about `session_id`: what they
    /// showed inside `h7.with` goes to that thread now, and the rest is
    /// returned. Notes the pick-lists so their answers find their runtime.
    fn shown(&mut self, runtime: &RuntimeKey, session_id: Option<String>, ui: Vec<Ui>) -> Shown {
        let (routes, windows) = (self.runtime(runtime))
            .map(|scripts| (scripts.take_routes(), scripts.take_windows()))
            .unwrap_or_default();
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
            self.note_picks(runtime, Some(&to), &ui);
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
        self.note_picks(runtime, session_id.as_ref(), &here);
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

    fn note_picks(&mut self, runtime: &RuntimeKey, session_id: Option<&String>, ui: &[Ui]) {
        for piece in ui {
            if matches!(piece.piece, UiPiece::Pick { .. }) {
                let here = self.here.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let at = (runtime.clone(), session_id.cloned(), here);
                self.picks.insert(piece.ui_id.clone(), at);
            }
        }
    }

    /// What runtime `key` loads with.
    fn setup(&self, key: &RuntimeKey) -> Setup {
        let core = &self.core;
        let hub = self.hub.clone();
        let grants = Grants::new(core, &self.defaults);
        let at = At {
            key: key.clone(),
            jobs: self.jobs.clone(),
            here: Arc::clone(&self.here),
        };
        let disabled = self.disabled.clone();
        let (folder, builtin, dev) = match key {
            RuntimeKey::Global => (None, Some(BUILTIN), self.dev.clone()),
            RuntimeKey::Folder(folder) => (Some(folder.clone()), None, Vec::new()),
        };
        Setup {
            // A folder's plugins may use the home ones as libraries.
            dirs: vec![core.h7_home().join("scripts")],
            dev,
            testkit: false,
            folder_only: folder.is_some(),
            folder,
            builtin,
            disabled,
            core: Some(Arc::clone(core)),
            bundled: Vec::new(),
            manifests: Vec::new(),
            sessions: Some(Arc::new({
                let hub = hub.clone();
                move || hub.upgrade().map(|hub| hub.infos()).unwrap_or_default()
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

    /// The threads runtime `key` shows to: every one for the global
    /// runtime, its folder's for a folder's.
    fn threads_of(hub: &Hub, key: &RuntimeKey) -> Vec<String> {
        match key {
            RuntimeKey::Global => hub.all_session_ids(),
            RuntimeKey::Folder(folder) => hub.sessions_in_folder(folder),
        }
    }

    /// When the next timer of any runtime is due.
    fn next_timer(&self) -> Option<Instant> {
        let all = std::iter::once(&self.global).chain(self.folders.values().map(|r| &r.scripts));
        all.filter_map(Scripts::next_timer).min()
    }

    /// Runs work about no thread in the receiving runtime's folder.
    /// What it shows goes to that runtime's threads, or to the thread
    /// or window it named with `h7.with` or `h7.window`.
    fn run_without_session(&mut self, key: &RuntimeKey, run: impl FnOnce(&mut Scripts)) {
        self.at(match key {
            RuntimeKey::Global => None,
            RuntimeKey::Folder(folder) => Some(folder),
        });
        let Some(scripts) = self.runtime(key) else {
            return;
        };
        run(scripts);
        self.flush(key);
    }

    /// Drains the runtimes' outgoing queues in order. A handler's emits
    /// join its own queue, never a recursive call. Each pass reaches at
    /// least one more level of replies, up to the bus depth limit.
    fn fan_out(&mut self) {
        let keys = self.keys();
        for _ in 0..bus::MAX_DEPTH {
            let mut sent = false;
            for source in &keys {
                let Some(scripts) = self.runtime(source) else {
                    continue;
                };
                for event in scripts.take_outgoing() {
                    sent = true;
                    let targets: &[RuntimeKey] = match event.from.origin {
                        Origin::Folder(_) => &[RuntimeKey::Global],
                        Origin::Builtin | Origin::Home | Origin::Dev(_) => &keys,
                    };
                    for target in targets {
                        // The source already delivered this event locally.
                        if target != source && self.has(target, |s| s.hears_bus(&event)) {
                            self.run_without_session(target, |s| {
                                s.deliver_from_elsewhere(event.clone());
                            });
                        }
                    }
                }
            }
            if !sent {
                break;
            }
        }
    }

    /// Runs every runtime's due timers. What they show about no thread
    /// goes to the runtime's threads (every window, for the global one);
    /// what they show inside `h7.with`, to that thread.
    /// Whether any ran.
    fn run_timers(&mut self) -> bool {
        let mut ran = false;
        for key in self.keys() {
            let Some(scripts) = self.runtime(&key) else {
                continue;
            };
            // Now after asking: work that is ready says it is due now.
            if scripts.next_timer().is_none_or(|due| due > Instant::now()) {
                continue;
            }
            ran = true;
            self.run_without_session(&key, |scripts| {
                scripts.run_timers();
            });
        }
        if ran {
            self.fan_out();
            self.forget_dropped();
        }
        ran
    }

    /// Sends what runtime `key`'s scripts showed about no thread to its
    /// threads (every window, for the global one); what they showed inside
    /// `h7.with`, to that thread. With no threads in the folder, only
    /// pieces addressed to a thread or window go out now.
    fn flush(&mut self, key: &RuntimeKey) {
        let hub = self.hub.upgrade();
        let Some(scripts) = self.runtime(key) else {
            return;
        };
        let RuntimeKey::Folder(folder) = key else {
            let ui = scripts.take_output();
            self.deliver(key, None, ui);
            return;
        };
        let mut threads = Vec::new();
        let ui = scripts.take_output_for(|| {
            if let Some(hub) = &hub {
                threads = hub.sessions_in_folder(folder);
            }
            !threads.is_empty()
        });
        if ui.is_empty() {
            return;
        }
        let shown = self.shown(key, None, ui);
        let ui = self.windowed(shown);
        if let Some(hub) = hub {
            Self::to_threads(&hub, threads, &ui);
        }
    }

    fn keys(&self) -> Vec<RuntimeKey> {
        let folders = self.folders.keys().cloned().map(RuntimeKey::Folder);
        std::iter::once(RuntimeKey::Global).chain(folders).collect()
    }

    /// What plugins turned off after faults showed leaves every window.
    fn forget_dropped(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        for key in self.keys() {
            let Some(scripts) = self.runtime(&key) else {
                continue;
            };
            if scripts.take_dropped().is_empty() {
                continue;
            }
            let loaded = scripts.loaded();
            for session_id in Host::threads_of(&hub, &key) {
                hub.forget_scripts(&session_id, &loaded);
            }
        }
    }

    /// Reloads changed runtimes and tells the threads each shows to, once
    /// each. Every runtime is built again when `plugins.disabled` or
    /// `plugins.dev` in config.toml changed; a folder's goes when its
    /// `.h7/scripts` went or it is no longer trusted (one is made again
    /// when needed).
    fn reload_changed(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let gone: Vec<PathBuf> = (self.folders.keys())
            .filter(|folder| {
                folder_scripts(&self.core, folder).is_none() || !self.core.folder_trusted(folder)
            })
            .cloned()
            .collect();
        for folder in gone {
            // What its plugins showed on Discord goes with it.
            if let Some(old) = self.folders.remove(&folder)
                && old.scripts.presence_owner().is_some()
            {
                self.presence.clear();
            }
            log::write(format!(
                "plugins: the runtime for {} went",
                folder.display()
            ));
        }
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
        let mut changed = rebuild;
        for key in self.keys() {
            changed = changed || self.runtime(&key).is_some_and(|s| s.changed());
        }
        if changed {
            self.defaults.clear();
        }
        let mut ran_scripts = false;
        for key in self.keys() {
            if rebuild {
                let mut scripts = Scripts::load_with(self.setup(&key));
                // What the old runtime showed on Discord stays only while
                // its plugin loads in the new one.
                let owner = self.runtime(&key).and_then(|old| old.presence_owner());
                scripts.adopt_presence(owner);
                // So does an approvals hook, lost while its plugin is off
                // or fails to load.
                let lost = self.runtime(&key).map(|old| old.guard_owners());
                scripts.adopt_lost(lost.unwrap_or_default());
                // And what its plugins raised, with their rate limit.
                if let Some(old) = self.runtime(&key) {
                    scripts.adopt_problems(old);
                    // What its plugins had open closes in every window.
                    scripts.adopt_views(old);
                }
                match &key {
                    RuntimeKey::Global => self.global = scripts,
                    RuntimeKey::Folder(folder) => {
                        if let Some(runtime) = self.folders.get_mut(folder) {
                            runtime.scripts = scripts;
                        }
                    }
                }
            }
            let Some(scripts) = self.runtime(&key) else {
                continue;
            };
            if !rebuild && !scripts.reload_if_changed() {
                // Settings changed in config.toml: the plugins are told,
                // in their runtime's folder, and what they show goes out
                // now; or, for a `reload = true` one, they reload.
                if !self.has(&key, Scripts::settings_pending) {
                    continue;
                }
                match &key {
                    RuntimeKey::Global => self.at(None),
                    RuntimeKey::Folder(folder) => self.at(Some(&folder.clone())),
                }
                let Some(scripts) = self.runtime(&key) else {
                    continue;
                };
                match scripts.settings_if_changed() {
                    h7_lua::SettingsPoll::Reloaded => {}
                    h7_lua::SettingsPoll::Raised => {
                        ran_scripts = true;
                        self.flush(&key);
                        continue;
                    }
                    h7_lua::SettingsPoll::Same => continue,
                }
            }
            ran_scripts = true;
            // An edited default plugin is no longer H7's own (cleared above,
            // before it loaded, and again for what it did as it loaded).
            self.defaults.clear();
            log::write(format!("scripts reloaded ({key:?})"));
            // A `/claude:` send after the notice reads the new commands.
            self.relist(Which::Of(&key), false);
            let threads = Host::threads_of(&hub, &key);
            if threads.is_empty() {
                // Nobody to show it to: what the scripts showed (a question
                // they asked as they loaded) waits in the runtime.
                continue;
            }
            let Some(scripts) = self.runtime(&key) else {
                continue;
            };
            let loaded = scripts.loaded();
            let ui = scripts.take_output();
            // A question the scripts asked as they loaded can be answered.
            let shown = self.shown(&key, None, ui);
            let ui = self.windowed(shown);
            for session_id in threads {
                // What a script that is gone showed leaves every window.
                hub.forget_scripts(&session_id, &loaded);
                let session = hub.session(&session_id);
                let status = session.as_ref().map(|s| s.status());
                let mut ui = ui.clone();
                let chat = status.as_ref().is_some_and(|s| s.session_id.is_some());
                ui.extend(status.map(|s| self.lasting(&s.cwd)).unwrap_or_default());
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
                        runtime: key.clone(),
                        cwd: Some(cwd),
                        session: Some((session_id, session)),
                        event,
                    });
                }
            }
        }
        drop(whole);
        if ran_scripts {
            self.fan_out();
            self.forget_dropped();
            self.listen();
        }
    }

    /// Lets folder runtimes go that nothing used for [`FOLDER_IDLE`] while
    /// no thread was in their folder.
    fn drop_idle(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        let idle = folder_idle();
        // Worked out once a sweep: it reads the file system.
        let busy = hub.session_folders();
        // Never one with an approvals hook, or a lost one: a new runtime
        // whose guard then failed to load would not know it had one.
        let gone: Vec<PathBuf> = (self.folders.iter())
            .filter(|(folder, runtime)| {
                runtime.used.elapsed() >= idle
                    && !busy.contains(*folder)
                    && runtime.scripts.guard_owners().is_empty()
            })
            .map(|(folder, _)| folder.clone())
            .collect();
        // A list goes with its runtime; one with no runtime when no thread
        // is in its folder (a bare or untrusted one, or one a window only
        // looked at). A later `commands.list` notes it again.
        let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        listed.retain(|_, last| {
            let folder = &last.folder;
            !gone.contains(folder) && (self.folders.contains_key(folder) || busy.contains(folder))
        });
        drop(listed);
        if gone.is_empty() {
            return;
        }
        for folder in gone {
            self.folders.remove(&folder);
            let runtime = RuntimeKey::Folder(folder.clone());
            self.picks.retain(|_, (key, ..)| *key != runtime);
            log::write(format!(
                "plugins: the runtime for {} went, unused ({} folders)",
                folder.display(),
                self.folders.len()
            ));
        }
        self.listen();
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
/// plugin folder) and is not the user's own folder (`<home>/scripts`).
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
        });
    has.then_some(folder)
}

/// Whether `cwd` has scripts, or Claude settings of its own (hooks, MCP
/// servers), the user has not trusted yet.
fn needs_trust(core: &Core, cwd: &Path) -> bool {
    (folder_scripts(core, cwd).is_some() || core.brings_claude_config(cwd))
        && !core.folder_trusted(cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_folder_plugin_never_gets_home_only_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let grants = grants(temp.path(), &[]);
        let dir = temp.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        // Trusted: else a folder plugin gets nothing at all.
        grants.core.trust_folder(&dir).unwrap();
        let folder = id("notify", Origin::Folder(dir.clone()));
        for permission in ["notify", "history"] {
            // Not even after an answer was recorded for it.
            grants.allow(&folder, permission, permission);
            assert!(!grants.allowed(&folder, permission), "{permission}");
        }
        grants.allow(&folder, "model", "model");
        assert!(grants.allowed(&folder, "model"));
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
        assert!(may_bypass(&grants.core, temp.path(), "manager"));
        let dir_text = dir.to_string_lossy();
        h7_core::config::set_dev(h7, &dir_text, true, |a, b| a == b).unwrap();
        assert_eq!(dev_folder(h7, "manager"), Some(dir));
        assert!(!may_bypass(&grants.core, temp.path(), "manager"));
    }

    #[test]
    fn approvals_skip_the_plugin_thread_only_when_no_hook_can_apply() {
        let guards = Guards::default();
        let here = Path::new("/work/repo");
        // Before the plugins loaded: every approval waits for them.
        assert!(guards.active(here));
        let ready = |armed: usize, folders: &[&Path]| GuardView {
            known: true,
            armed,
            ready: folders.iter().map(|f| folder_of(f)).collect(),
        };
        // Loaded, no hook anywhere, but this folder's plugins not looked at.
        guards.publish(ready(0, &[]));
        assert!(guards.active(here));
        guards.publish(ready(0, &[here]));
        assert!(!guards.active(here));
        // A hook (or a lost one) anywhere: every approval asks it.
        guards.publish(ready(1, &[here]));
        assert!(guards.active(here));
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
