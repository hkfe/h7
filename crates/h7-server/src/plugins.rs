//! The Luau runtime lives on its own thread (Lua state cannot move between
//! threads). There is one runtime per folder: the built-ins, the user's
//! scripts and installed plugins in `<home>/scripts` (the defaults are
//! seeded there, see [`crate::seed`]) and the folder's `.h7/scripts`.
//!
//! A folder's `.h7/scripts` came with the folder (a cloned repo), not from
//! the user: they load only once the user trusts the folder. The first
//! `ui.load` for a folder that has some asks, until the user answers; the
//! answer is kept in `<home>/trusted.json`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use h7_core::{Completion, Core, Session};
use h7_discord::Presence;
use h7_lua::{
    AgentStart, AgentsAccess, Budgets, BypassAccess, Consent, FaultBook, ModelAccess, Origin,
    PluginId, Run, RunAccess, RunOutput, ScriptCommand, Scripts, Setup, Size, Ui, UiPiece,
    next_ui_id,
};
use h7_protocol::{Event, Level};

use crate::hub::Hub;
use crate::log;

const BUILTIN: &str = include_str!("builtin.luau");

/// How often script files are checked for changes.
const RELOAD_CHECK: Duration = Duration::from_millis(500);

/// How long a caller waits for the plugin thread: a plugin that hangs is
/// stopped well before (see [`Budgets`]), so this only bounds the rest.
const CALL_WAIT: Duration = Duration::from_secs(5);

/// The answer to `job`, or `None` after [`CALL_WAIT`], logged.
fn wait<T>(answer: &mpsc::Receiver<T>, job: &str) -> Option<T> {
    match answer.recv_timeout(CALL_WAIT) {
        Ok(answer) => Some(answer),
        Err(RecvTimeoutError::Timeout) => {
            log::write(format!(
                "plugins: {job} got no answer in {} s",
                CALL_WAIT.as_secs()
            ));
            None
        }
        Err(RecvTimeoutError::Disconnected) => None,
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

/// Whether plugin `id` may use its permissions without asking: H7's
/// built-in script, and H7's default plugins as it ships them. An edited
/// default, a same-named plugin from a registry, and any plugin a folder's
/// `.h7/scripts` brings ask, as every other plugin does.
fn trusted_default(core: &Core, defaults: &DefaultCache, id: &PluginId) -> bool {
    match &id.origin {
        Origin::Builtin => true,
        Origin::Home => defaults.intact(core.h7_home(), &id.name),
        Origin::Folder(_) => false,
    }
}

/// Whether the user let plugin `id` have `permission`: a home plugin under
/// `[plugins.allowed]` in config.toml, by name; a folder's plugin in
/// `trusted.json`, for that folder only.
fn allowed(core: &Core, id: &PluginId, permission: &str) -> bool {
    match &id.origin {
        Origin::Builtin => true,
        Origin::Home => core.plugin_allowed(&id.name, permission),
        Origin::Folder(dir) => core.folder_plugin_allowed(dir, &id.name, permission),
    }
}

/// Records that plugin `id` may have `permission`, where [`allowed`] reads it.
fn allow(core: &Core, id: &PluginId, permission: &str) -> std::io::Result<()> {
    match &id.origin {
        Origin::Builtin => Ok(()),
        Origin::Home => core.allow_plugin(&id.name, permission),
        Origin::Folder(dir) => core.allow_folder_plugin(dir, &id.name, permission),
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

    /// H7's own may; others once the user said so.
    pub fn allowed(&self, id: &PluginId, permission: &str) -> bool {
        trusted_default(&self.core, &self.defaults, id) || allowed(&self.core, id, permission)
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
/// brings one, else the home one.
pub fn may_bypass(core: &Core, cwd: &Path, plugin: &str) -> bool {
    let origin = if folder_brings(core, cwd, plugin) {
        Origin::Folder(PathBuf::from(h7_core::folder_key(cwd)))
    } else {
        Origin::Home
    };
    let id = PluginId {
        name: plugin.to_string(),
        origin,
    };
    trusted_default(core, &DefaultCache::default(), &id) || allowed(core, &id, "bypass")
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

/// How plugins turn Claude's approvals off (`bypassPermissions`): H7's
/// default plugins may; others once the user said so.
fn bypass_access(grants: &Grants) -> BypassAccess {
    let (a, b) = (grants.clone(), grants.clone());
    BypassAccess {
        allowed: Arc::new(move |id: &PluginId| a.allowed(id, "bypass")),
        allow: Arc::new(move |id: &PluginId| b.allow(id, "bypass", "turn approvals off")),
    }
}

/// How plugins in `cwd` ask a model: H7's default plugins may; others once
/// the user said so (`[plugins.allowed]` in config.toml). A call runs the
/// user's `claude` headless on its own thread, and its answer comes back
/// to the plugin thread as a job.
fn model_access(
    grants: &Grants,
    core: &Arc<Core>,
    hub: &Weak<Hub>,
    jobs: &Sender<Job>,
    cwd: &Path,
) -> ModelAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "model");
    let allow = move |id: &PluginId| b.allow(id, "model", "use the model");
    let start = {
        let (core, hub, jobs, cwd) = (
            Arc::clone(core),
            hub.clone(),
            jobs.clone(),
            cwd.to_path_buf(),
        );
        move |id: u64, completion: Completion, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let folder = session
                .map(|s| s.status().cwd)
                .unwrap_or_else(|| cwd.clone());
            let (program, jobs, cwd) = (core.claude_program(), jobs.clone(), cwd.clone());
            thread::spawn(move || {
                let timeout = h7_core::complete::TIMEOUT;
                let result = h7_core::complete::complete(&program, &folder, &completion, timeout);
                if let Err(e) = &result {
                    log::write(format!("model call for a plugin: {e}"));
                }
                let _ = jobs.send(Job::Completed {
                    cwd,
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

/// How plugins in `cwd` run programs (`h7.run`): a program the user let
/// the plugin run (`run:<cmd>` under `[plugins.allowed]`; H7's defaults
/// may), found on `PATH`, on its own thread; the result comes back to the
/// plugin thread as a job.
fn run_access(grants: &Grants, hub: &Weak<Hub>, jobs: &Sender<Job>, cwd: &Path) -> RunAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId, cmd: &str| a.allowed(id, &format!("run:{cmd}"));
    let allow = move |id: &PluginId, cmds: &[String]| {
        for cmd in cmds {
            b.allow(id, &format!("run:{cmd}"), &format!("run {cmd}"));
        }
    };
    let start = {
        let (hub, jobs, cwd) = (hub.clone(), jobs.clone(), cwd.to_path_buf());
        move |id: u64, mut run: Run, session: Option<&Session>| {
            let session_id = session.and_then(|s| hub.upgrade().and_then(|hub| hub.id_of(s)));
            let base = session
                .map(|s| s.status().cwd)
                .unwrap_or_else(|| cwd.clone());
            run.cwd = base.join(&run.cwd);
            let (jobs, cwd) = (jobs.clone(), cwd.clone());
            thread::spawn(move || {
                let path = std::env::var_os("PATH");
                let result = match h7_core::run::find(&run.cmd, path) {
                    Some(program) => h7_core::run::run(&program, &run),
                    None => Err(format!("{} is not installed (not found on PATH)", run.cmd)),
                };
                if let Err(e) = &result {
                    log::write(format!("a plugin ran {}: {e}", run.cmd));
                }
                let _ = jobs.send(Job::Ran {
                    cwd,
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

/// How plugins in `cwd` start background sessions (`h7.agents.start`):
/// once the user let the plugin (`agents` under `[plugins.allowed]`; H7's
/// defaults may). The session opens in its folder, its first message goes
/// out, and the hub lists it as a background session.
fn agents_access(grants: &Grants, hub: &Weak<Hub>, cwd: &Path) -> AgentsAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "agents");
    let allow = move |id: &PluginId| b.allow(id, "agents", "start sessions");
    let start = {
        let (hub, cwd) = (hub.clone(), cwd.to_path_buf());
        move |id: &PluginId, start: AgentStart, origin: Option<&Session>| {
            let plugin = id.name.as_str();
            let hub = hub.upgrade().ok_or("H7 is stopping")?;
            let base = origin
                .map(|s| s.status().cwd)
                .unwrap_or_else(|| cwd.clone());
            let folder = base.join(&start.cwd);
            if !folder.is_dir() {
                return Err(format!("no folder {}", folder.display()));
            }
            let session = (hub.core)
                .open(h7_core::Open::New(folder))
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
                cwd: cwd.clone(),
                session_id: origin.and_then(|s| hub.id_of(s)),
            };
            let id = hub.add_background(session.clone(), background, origin);
            log::write(format!(
                "session {id}: started in the background by {plugin}"
            ));
            session.send(&start.prompt).map_err(|e| e.to_string())?;
            Ok(id)
        }
    };
    AgentsAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        start: Arc::new(start),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// What a script showed, and the session it is about.
pub struct Shown {
    pub session_id: Option<String>,
    pub ui: Vec<Ui>,
}

enum Job {
    Commands {
        cwd: PathBuf,
        reply: Sender<Vec<ScriptCommand>>,
    },
    Run {
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
        reply: Sender<Option<Shown>>,
    },
    /// A model call a script made has its answer.
    Completed {
        cwd: PathBuf,
        session_id: Option<String>,
        id: u64,
        result: Result<String, String>,
    },
    /// A program a script ran has ended.
    Ran {
        cwd: PathBuf,
        session_id: Option<String>,
        id: u64,
        result: Result<RunOutput, String>,
    },
    Event {
        session_id: String,
        session: Session,
        /// A protocol event, or one only scripts see (`opened`).
        event: serde_json::Value,
    },
    /// Something only scripts see, for a folder's scripts and maybe one of
    /// its sessions (`background_ended`).
    About {
        cwd: PathBuf,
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
        cwd: PathBuf,
        key: String,
        view: Option<String>,
        size: Size,
        session: Option<(String, Session)>,
        reply: Sender<Option<Shown>>,
    },
}

/// A key for the scripts: a bound key, or one for an open screen or popup.
pub struct Key {
    pub cwd: PathBuf,
    pub key: String,
    pub view: Option<String>,
    pub size: Size,
    pub session: Option<(String, Session)>,
}

pub struct Plugins {
    jobs: Sender<Job>,
    /// Each folder's last theme and keys, for a `load` that gets no answer.
    loaded: Mutex<HashMap<PathBuf, Vec<Ui>>>,
}

impl Plugins {
    pub fn start(hub: Weak<Hub>, core: Arc<Core>, presence: Arc<Presence>) -> Plugins {
        let (jobs, queue) = mpsc::channel();
        let later = jobs.clone();
        thread::spawn(move || {
            let disabled = disabled_plugins(&core).unwrap_or_default();
            let mut host = Host {
                hub,
                core,
                presence,
                jobs: later,
                runtimes: HashMap::new(),
                picks: HashMap::new(),
                trust_picks: HashMap::new(),
                trust_asked: HashSet::new(),
                disabled,
                built: HashMap::new(),
                budgets: budgets(),
                faults: FaultBook::new(),
                consent: Consent::new(),
                defaults: DefaultCache::default(),
            };
            let mut checked = Instant::now();
            loop {
                match queue.recv_timeout(RELOAD_CHECK) {
                    Ok(job) => {
                        host.run(job);
                        host.forget_dropped();
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if checked.elapsed() >= RELOAD_CHECK {
                    checked = Instant::now();
                    host.reload_changed();
                }
            }
        });
        Plugins {
            jobs,
            loaded: Mutex::default(),
        }
    }

    /// The built-ins and script commands for a folder.
    pub fn commands(&self, cwd: PathBuf) -> Vec<ScriptCommand> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Commands { cwd, reply });
        wait(&answer, "commands").unwrap_or_default()
    }

    /// Runs a command. `None` if no script has it.
    pub fn run(
        &self,
        cwd: PathBuf,
        name: String,
        args: String,
        session: Option<(String, Session)>,
    ) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let job = Job::Run {
            cwd,
            name,
            args,
            session,
            reply,
        };
        let _ = self.jobs.send(job);
        wait(&answer, "command").flatten()
    }

    /// Passes a session's event to the scripts; what they show goes to the
    /// session's clients.
    pub fn event(&self, session_id: &str, session: Session, event: Event) {
        if let Ok(event) = serde_json::to_value(&event) {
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
        let event = serde_json::json!({"kind": kind, "cwd": cwd});
        let session_id = session_id.into();
        let _ = (self.jobs).send(Job::Event {
            session_id,
            session,
            event,
        });
    }

    /// Tells a folder's scripts something only they see, as about
    /// `session` if there is one: `background_ended` (see
    /// [`Hub::background_ended`]).
    pub fn about(
        &self,
        cwd: PathBuf,
        session: Option<(String, Session)>,
        event: serde_json::Value,
    ) {
        let _ = (self.jobs).send(Job::About {
            cwd,
            session,
            event,
        });
    }

    /// The folder's theme and keys.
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

    /// Passes a key to the scripts. `None` if none took it.
    pub fn key(&self, key: Key) -> Option<Shown> {
        let (reply, answer) = mpsc::channel();
        let _ = self.jobs.send(Job::Key {
            cwd: key.cwd,
            key: key.key,
            view: key.view,
            size: key.size,
            session: key.session,
            reply,
        });
        wait(&answer, "key").flatten()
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

struct Host {
    hub: Weak<Hub>,
    core: Arc<Core>,
    presence: Arc<Presence>,
    /// For answers that come back later (model calls).
    jobs: Sender<Job>,
    runtimes: HashMap<PathBuf, Scripts>,
    /// Open pick-lists: the folder whose runtime has it, and its session.
    picks: HashMap<String, (PathBuf, Option<String>)>,
    /// Open "trust this folder?" questions, by `ui_id`.
    trust_picks: HashMap<String, PathBuf>,
    /// Folders whose question the user answered since the server started.
    trust_asked: HashSet<PathBuf>,
    /// `plugins.disabled` as config.toml last said it (kept while the file
    /// does not parse).
    disabled: Vec<String>,
    /// What each folder's runtime was built with.
    built: HashMap<PathBuf, Built>,
    budgets: Budgets,
    /// Each plugin's errors and overruns, across reloads and runtimes.
    faults: FaultBook,
    /// The user's answers about permissions, across reloads and runtimes.
    consent: Consent,
    defaults: DefaultCache,
}

impl Host {
    fn run(&mut self, job: Job) {
        match job {
            Job::Commands { cwd, reply } => {
                let _ = reply.send(self.scripts(&cwd).commands());
            }
            Job::Run {
                cwd,
                name,
                args,
                session,
                reply,
            } => {
                let (session_id, session) = session.unzip();
                let scripts = self.scripts(&cwd);
                let shown = scripts
                    .run_command(&name, &args, session.as_ref())
                    .then(|| scripts.take_output())
                    .map(|ui| self.shown(&cwd, session_id, ui));
                let _ = reply.send(shown);
            }
            Job::Ran {
                cwd,
                session_id,
                id,
                result,
            } => {
                let Some(scripts) = self.runtimes.get_mut(&cwd) else {
                    return;
                };
                scripts.ran(id, result);
                let ui = scripts.take_output();
                if !ui.is_empty() {
                    let shown = self.shown(&cwd, session_id, ui);
                    if let Some(hub) = self.hub.upgrade() {
                        hub.deliver(None, shown);
                    }
                }
            }
            Job::Completed {
                cwd,
                session_id,
                id,
                result,
            } => {
                let Some(scripts) = self.runtimes.get_mut(&cwd) else {
                    return;
                };
                scripts.completed(id, result);
                let ui = scripts.take_output();
                if !ui.is_empty() {
                    let shown = self.shown(&cwd, session_id, ui);
                    if let Some(hub) = self.hub.upgrade() {
                        hub.deliver(None, shown);
                    }
                }
            }
            Job::Event {
                session_id,
                session,
                event,
            } => {
                let cwd = session.status().cwd;
                let scripts = self.scripts(&cwd);
                scripts.dispatch(&event, Some(&session));
                let ui = scripts.take_output();
                if !ui.is_empty() {
                    let shown = self.shown(&cwd, Some(session_id), ui);
                    if let Some(hub) = self.hub.upgrade() {
                        hub.deliver(None, shown);
                    }
                }
            }
            Job::About {
                cwd,
                session,
                event,
            } => {
                let (session_id, session) = session.unzip();
                let scripts = self.scripts(&cwd);
                scripts.dispatch(&event, session.as_ref());
                let ui = scripts.take_output();
                if !ui.is_empty() {
                    let shown = self.shown(&cwd, session_id, ui);
                    if let Some(hub) = self.hub.upgrade() {
                        hub.deliver(None, shown);
                    }
                }
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } if self.trust_picks.contains_key(&ui_id) => {
                let cwd = self.trust_picks.remove(&ui_id).unwrap_or_default();
                // Answered: the folder's other copies of the question
                // (asked again of an unanswered window) are void.
                self.trust_picks.retain(|_, asked| *asked != cwd);
                self.trust_asked.insert(cwd.clone());
                let _ = reply.send(Some(self.trust_answer(&cwd, value == Some(0))));
            }
            Job::Reply {
                ui_id,
                value,
                reply,
            } => {
                let answered = self.picks.remove(&ui_id).and_then(|(cwd, session_id)| {
                    let scripts = self.runtimes.get_mut(&cwd)?;
                    let answered = scripts.reply(&ui_id, value);
                    answered.then(|| (cwd, session_id, scripts.take_output()))
                });
                let shown = answered
                    .map(|(cwd, session_id, ui)| self.shown(&cwd, session_id, ui))
                    .or_else(|| self.late_answer(&ui_id, value));
                let _ = reply.send(shown);
            }
            Job::Load { cwd, reply } => {
                let mut pieces = self.scripts(&cwd).lasting();
                pieces.extend(self.ask_trust(&cwd));
                let _ = reply.send(pieces);
            }
            Job::Key {
                cwd,
                key,
                view,
                size,
                session,
                reply,
            } => {
                let (session_id, session) = session.unzip();
                let scripts = self.scripts(&cwd);
                let handled = match &view {
                    Some(view) => scripts.view_key(view, &key, session.as_ref(), size),
                    None => scripts.key(&key, session.as_ref(), size),
                };
                let shown = handled
                    .then(|| scripts.take_output())
                    .map(|ui| self.shown(&cwd, session_id, ui));
                let _ = reply.send(shown);
            }
        }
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
        })
    }

    /// The question whether to trust `cwd`'s `.h7/scripts`, if it has
    /// scripts the user has not trusted and has not answered about yet. A
    /// question that went unanswered (its window closed, or replaced it)
    /// is asked again.
    fn ask_trust(&mut self, cwd: &Path) -> Option<Ui> {
        if !needs_trust(&self.core, cwd) || self.trust_asked.contains(cwd) {
            return None;
        }
        let folder = cwd.join(".h7").join("scripts");
        let ui = Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Pick {
                title: format!(
                    "Trust the scripts in {}? They would run as H7 plugins, with your account.",
                    folder.display()
                ),
                options: vec![
                    h7_protocol::PickOption {
                        label: "Trust this folder".into(),
                        description: Some(
                            "load them now and from now on (saved in trusted.json)".into(),
                        ),
                        current: None,
                    },
                    h7_protocol::PickOption {
                        label: "Don't load them".into(),
                        description: Some("until H7 restarts".into()),
                        current: None,
                    },
                ],
            },
            script: String::new(),
        };
        self.trust_picks.insert(ui.ui_id.clone(), cwd.to_path_buf());
        Some(ui)
    }

    /// The user answered whether to trust `cwd`: trusted, its runtime
    /// loads again with the folder's scripts, and every session there
    /// gets what they show.
    fn trust_answer(&mut self, cwd: &Path, trusted: bool) -> Shown {
        let notice = |text: String, level| Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice { text, level },
            script: String::new(),
        };
        let folder = cwd.join(".h7").join("scripts");
        if !trusted {
            let text = format!("not loading {} until H7 restarts", folder.display());
            return Shown {
                session_id: None,
                ui: vec![notice(text, Level::Info)],
            };
        }
        if let Err(e) = self.core.trust_folder(cwd) {
            log::write(format!("could not record trust in {}: {e}", cwd.display()));
            let text = format!("could not save that you trust {}: {e}", cwd.display());
            return Shown {
                session_id: None,
                ui: vec![notice(text, Level::Error)],
            };
        }
        log::write(format!("trusted {}", cwd.display()));
        self.runtimes.remove(cwd);
        let scripts = self.scripts(cwd);
        let mut ui = scripts.take_output();
        ui.extend(scripts.lasting());
        if let Some(hub) = self.hub.upgrade() {
            for session_id in hub.sessions_in(cwd) {
                hub.deliver(
                    None,
                    Shown {
                        session_id: Some(session_id),
                        ui: ui.clone(),
                    },
                );
            }
        }
        ui.push(notice(format!("loaded {}", folder.display()), Level::Info));
        Shown {
            session_id: None,
            ui,
        }
    }

    /// Notes the pick-lists in `ui` so their answers find their runtime.
    fn shown(&mut self, cwd: &Path, session_id: Option<String>, ui: Vec<Ui>) -> Shown {
        for piece in &ui {
            if matches!(piece.piece, UiPiece::Pick { .. }) {
                let at = (cwd.to_path_buf(), session_id.clone());
                self.picks.insert(piece.ui_id.clone(), at);
            }
        }
        Shown { session_id, ui }
    }

    fn scripts(&mut self, cwd: &Path) -> &mut Scripts {
        let core = &self.core;
        let hub = self.hub.clone();
        let grants = Grants::new(core, &self.defaults);
        let model = model_access(&grants, core, &hub, &self.jobs, cwd);
        let run = run_access(&grants, &hub, &self.jobs, cwd);
        let agents = agents_access(&grants, &hub, cwd);
        let presence = crate::presence::access(&grants, &self.presence);
        let bypass = bypass_access(&grants);
        let (budgets, faults) = (self.budgets, self.faults.clone());
        let consent = self.consent.clone();
        let (disabled, built) = (&self.disabled, &mut self.built);
        self.runtimes.entry(cwd.to_path_buf()).or_insert_with(|| {
            let now = built_for(core, cwd, disabled);
            built.insert(cwd.to_path_buf(), now.clone());
            let Built { disabled, folder } = now;
            Scripts::load_with(Setup {
                dirs: vec![core.h7_home().join("scripts")],
                folder,
                builtin: Some(BUILTIN),
                disabled,
                core: Some(Arc::clone(core)),
                bundled: Vec::new(),
                sessions: Some(Arc::new({
                    let hub = hub.clone();
                    move || hub.upgrade().map(|hub| hub.infos()).unwrap_or_default()
                })),
                chat_changed: Some(Arc::new(move |id: &str| {
                    if let Some(hub) = hub.upgrade() {
                        hub.chat_changed(id)
                    }
                })),
                model: Some(model),
                presence: Some(presence),
                run: Some(run),
                agents: Some(agents),
                bypass: Some(bypass),
                about: Some(h7_lua::About {
                    version: env!("CARGO_PKG_VERSION").into(),
                    git_ref: crate::pkg::REGISTRY_REF.into(),
                    home: core.h7_home().to_path_buf(),
                }),
                budgets,
                faults: Some(faults),
                consent: Some(consent),
                log: Some(Arc::new(|line: String| log::write(line))),
            })
        })
    }

    /// What plugins turned off after faults showed leaves every window.
    fn forget_dropped(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        for (cwd, scripts) in &mut self.runtimes {
            if scripts.take_dropped().is_empty() {
                continue;
            }
            let loaded = scripts.loaded();
            for session_id in hub.sessions_in(cwd) {
                hub.forget_scripts(&session_id, &loaded);
            }
        }
    }

    /// Reloads changed runtimes and tells the sessions in their folders.
    /// A runtime is built again when what it was built with changed:
    /// `plugins.disabled` in config.toml, or a trusted folder's
    /// `.h7/scripts` appearing or going.
    fn reload_changed(&mut self) {
        let Some(hub) = self.hub.upgrade() else {
            return;
        };
        if let Some(disabled) = disabled_plugins(&self.core) {
            self.disabled = disabled;
        }
        let stale: Vec<PathBuf> = (self.runtimes.keys())
            .filter(|cwd| self.built.get(*cwd) != Some(&built_for(&self.core, cwd, &self.disabled)))
            .cloned()
            .collect();
        for cwd in &stale {
            self.runtimes.remove(cwd);
            self.scripts(cwd);
        }
        for (cwd, scripts) in &mut self.runtimes {
            if !stale.contains(cwd) && !scripts.reload_if_changed() {
                continue;
            }
            // An edited default plugin is no longer H7's own.
            self.defaults.clear();
            log::write(format!("scripts reloaded for {}", cwd.display()));
            let loaded = scripts.loaded();
            let mut ui = scripts.take_output();
            ui.extend(scripts.lasting());
            ui.push(Ui {
                ui_id: next_ui_id(),
                piece: UiPiece::Notice {
                    text: "scripts reloaded".into(),
                    level: Level::Info,
                },
                script: String::new(),
            });
            for session_id in hub.sessions_in(cwd) {
                // What a script that is gone showed leaves every window.
                hub.forget_scripts(&session_id, &loaded);
                hub.deliver(
                    None,
                    Shown {
                        session_id: Some(session_id),
                        ui: ui.clone(),
                    },
                );
            }
        }
    }
}

/// What a folder's runtime is built with.
#[derive(Debug, Clone, PartialEq)]
struct Built {
    /// `plugins.disabled`.
    disabled: Vec<String>,
    /// The folder whose own `.h7/scripts` load: a trusted one that has some.
    folder: Option<PathBuf>,
}

/// What `cwd`'s runtime is built with now, given `plugins.disabled`.
fn built_for(core: &Core, cwd: &Path, disabled: &[String]) -> Built {
    Built {
        disabled: disabled.to_vec(),
        folder: (folder_scripts(core, cwd).is_some() && core.folder_trusted(cwd))
            .then(|| cwd.to_path_buf()),
    }
}

/// `plugins.disabled` in config.toml (empty without the file or the key);
/// `None` while the file cannot be read or parsed (being saved, a typo).
fn disabled_plugins(core: &Core) -> Option<Vec<String>> {
    let text = match std::fs::read_to_string(core.h7_home().join("config.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let table: toml::Table = toml::from_str(&text).ok()?;
    let listed = (table.get("plugins"))
        .and_then(|p| p.get("disabled"))
        .and_then(|d| d.as_array());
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

/// Whether `cwd` has scripts the user has not trusted yet.
fn needs_trust(core: &Core, cwd: &Path) -> bool {
    folder_scripts(core, cwd).is_some() && !core.folder_trusted(cwd)
}
