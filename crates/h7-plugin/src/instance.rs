//! One plugin instance: a thread with a Luau state, a job queue in front of
//! it, budgets on every call and a fault count behind it.
//!
//! Callers (the server) talk to a [`PluginHandle`], which is `Send + Sync`.
//! Everything `!Send` lives on the plugin's own thread.

use std::cell::RefCell;
use std::fmt;
use std::io::Read;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use futures_util::future::LocalBoxFuture;
use h7_protocol::event::AgentEvent;
use h7_protocol::input::CompletionItem;
use h7_protocol::plugin::{
    CommandInfo, KeyBinding, PermissionSet, SettingInfo, ToolCallResult, ToolInfo,
};
use h7_protocol::ui::{Block, UiEvent};
use h7_server::bus::{AfterRecord, ServerTopic};
use h7_server::plugins::{CommandArgs, Origin, StatusCx};
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Value};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::api::ctx::{command_ctx, hook_ctx, status_ctx, tool_ctx, ui_ctx};
use crate::api::peers::PeerError;
use crate::api::system::SystemState;
use crate::api::task::{TaskBoard, Tasks};
use crate::api::ui::UiCx;
use crate::api::{self, ApiContext, LogLevel};
use crate::check::{may_drop, refuse_change};
use crate::convert::{from_lua, to_lua};
use crate::error::HandlerError;
use crate::gate::{Gate, WatchGuard, Watchdog};
use crate::limits::{
    CALL_IO_BYTES, COMMAND_BUDGET, COMPLETION_BUDGET, DEFAULT_MEMORY_BYTES, FAULT_LIMIT,
    FORMAT_BUDGET, HOOK_BUDGET, JOB_QUEUE, LOAD_BUDGET, MAX_COMPLETIONS, MAX_EVENT_BYTES,
    MAX_MODULE_BYTES, PLUGIN_EVENT_BUDGET, STATUS_BUDGET, STATUS_CHARS, STOP_GRACE, TOOL_BUDGET,
    TOOL_IO_BYTES, UI_BUDGET, UNRESPONSIVE_AFTER,
};
use crate::link::SessionLink;
use crate::permissions::Grants;
use crate::prelude::{self, Prelude};
use crate::registry::{Registry, mask_of};
use crate::sandbox::{self, MemoryLimit};
use crate::thread::spawn_plugin_thread;
use crate::ui_spec;

/// How long each kind of call may take, and how a stuck thread is judged.
#[derive(Debug, Clone)]
pub struct Budgets {
    pub load: Duration,
    pub hook: Duration,
    pub status: Duration,
    pub command: Duration,
    pub tool: Duration,
    pub ui: Duration,
    pub format: Duration,
    pub stop_grace: Duration,
    pub unresponsive_after: Duration,
}

impl Default for Budgets {
    fn default() -> Self {
        Budgets {
            load: LOAD_BUDGET,
            hook: HOOK_BUDGET,
            status: STATUS_BUDGET,
            command: COMMAND_BUDGET,
            tool: TOOL_BUDGET,
            ui: UI_BUDGET,
            format: FORMAT_BUDGET,
            stop_grace: STOP_GRACE,
            unresponsive_after: UNRESPONSIVE_AFTER,
        }
    }
}

/// A job made outside this file (input hooks, plugin calls, plugin events): it runs on the plugin
/// thread as its own local task and gets the thread's `Shared`.
pub(crate) type ExtRun = Box<dyn FnOnce(Rc<Shared>) -> LocalBoxFuture<'static, ()> + Send>;

/// Where a plugin's log lines also go, besides the server log (Task 4's log book).
pub type LogSink = Arc<dyn Fn(LogLevel, &str) + Send + Sync>;

pub struct InstanceConfig {
    pub name: String,
    /// Holds `init.luau`.
    pub dir: PathBuf,
    /// `DEFAULT_MEMORY_BYTES` unless a test says otherwise.
    pub memory_bytes: usize,
    pub budgets: Budgets,
    pub link: Option<SessionLink>,
    /// What the plugin may use; the manager sets what the user approved.
    pub grants: Grants,
    /// What `h7.status_changed()` calls: the manager bumps the watch the status drivers follow.
    pub status_dirty: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Tests only: runs after the API is installed, before the sandbox closes.
    #[doc(hidden)]
    pub test_globals: Option<fn(&Lua) -> mlua::Result<()>>,
    /// The parsed `plugin.toml`, if there is one (version, api, dependencies).
    pub manifest: Option<crate::permissions::Manifest>,
    /// Library plugins this one may `require("@name")`, with their directories (Task 17).
    pub libraries: Vec<(String, PathBuf)>,
    /// The other plugins, for calls and events (Task 18).
    pub peers: Option<Arc<dyn crate::api::peers::Peers>>,
    /// Gets every log line too (Task 4).
    pub log_sink: Option<LogSink>,
}

impl InstanceConfig {
    pub fn new(name: impl Into<String>, dir: PathBuf, link: Option<SessionLink>) -> Self {
        let name = name.into();
        InstanceConfig {
            grants: Grants::none(&name, &dir),
            name,
            dir,
            memory_bytes: DEFAULT_MEMORY_BYTES,
            budgets: Budgets::default(),
            link,
            status_dirty: None,
            test_globals: None,
            manifest: None,
            libraries: Vec::new(),
            peers: None,
            log_sink: None,
        }
    }
}

/// What a plugin registered while it loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub hooks: u32,
    /// What each command declared; `plugin` is empty here (the manager knows it).
    pub commands: Vec<CommandInfo>,
    /// The `h7.key` bindings.
    pub keys: Vec<KeyBinding>,
    pub tools: Vec<ToolInfo>,
    /// The `timeout_ms` of each tool, in the order of `tools`.
    pub tool_timeouts: Vec<Option<Duration>>,
    pub status: bool,
    /// The server topics (`memory_changed`) some handler takes, each once.
    pub topics: Vec<String>,
    /// The settings the plugin declared.
    pub settings: Vec<SettingInfo>,
    /// The local ids of the panels `init.luau` made, sorted: what a reload
    /// keeps of the panels the version before showed.
    pub panels: Vec<String>,
    /// `h7.export` names (Task 18).
    pub exports: Vec<String>,
    /// `h7.mention` providers: name and description (Task 14).
    pub mentions: Vec<(String, String)>,
    /// Whether `h7.input.on_submit` is set (Task 14).
    pub on_submit: bool,
    /// The full `plugin:event` names some handler takes, each once (Task 19).
    pub plugin_events: Vec<String>,
}

impl From<&Registry> for Loaded {
    fn from(registry: &Registry) -> Self {
        Loaded {
            hooks: registry.hooks.len() as u32,
            commands: registry
                .commands
                .iter()
                .map(|c| CommandInfo {
                    name: c.name.clone(),
                    description: c.description.clone(),
                    plugin: String::new(),
                    args: c.args.clone(),
                })
                .collect(),
            tools: registry.tools.iter().map(|t| t.info.clone()).collect(),
            tool_timeouts: registry.tools.iter().map(|t| t.timeout).collect(),
            status: registry.status.is_some(),
            settings: registry.settings.clone(),
            keys: registry.keys.clone(),
            panels: {
                let mut ids: Vec<String> = registry.ui.keys().cloned().collect();
                ids.sort();
                ids
            },
            exports: registry.exports.iter().map(|e| e.name.clone()).collect(),
            mentions: registry
                .mentions
                .iter()
                .map(|m| (m.name.clone(), m.description.clone()))
                .collect(),
            on_submit: registry.on_submit.is_some(),
            plugin_events: {
                let mut names: Vec<String> = Vec::new();
                for hook in &registry.plugin_events {
                    if !names.contains(&hook.name) {
                        names.push(hook.name.clone());
                    }
                }
                names
            },
            topics: {
                let mut names: Vec<String> = Vec::new();
                for topic in &registry.topics {
                    if !names.contains(&topic.name) {
                        names.push(topic.name.clone());
                    }
                }
                names
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Running,
    Stopped(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    /// `None`: the hook dropped the event.
    pub event: Option<AgentEvent>,
    pub after: AfterRecord,
}

/// Why a call of a plugin function did not give an answer.
#[derive(Debug)]
pub(crate) enum Fault {
    Timeout,
    Raised {
        message: String,
        traceback: String,
    },
    Invalid(String),
    Memory,
    QueueFull,
    /// The plugin is stopped, or stopped while this call was in flight: not the call's fault, not counted.
    Stopped,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Timeout => f.write_str("timeout"),
            Fault::Raised { message, .. } => f.write_str(message),
            Fault::Invalid(message) => f.write_str(message),
            Fault::Memory => f.write_str("out of memory"),
            Fault::QueueFull => f.write_str("job queue full"),
            Fault::Stopped => f.write_str("the plugin has stopped"),
        }
    }
}

impl From<HandlerError> for Fault {
    fn from(error: HandlerError) -> Self {
        match error {
            HandlerError::Raised {
                message, traceback, ..
            } => Fault::Raised { message, traceback },
            HandlerError::Budget => Fault::Timeout,
            HandlerError::Memory => Fault::Memory,
            HandlerError::Poisoned => Fault::Stopped,
        }
    }
}

/// `init.luau:7: boom` is `boom`: a caller of another plugin's export sees what it raised, not
/// where (the callee's log has the traceback).
fn without_position(message: &str) -> &str {
    let Some((chunk, rest)) = message.split_once(':') else {
        return message;
    };
    let Some((line, text)) = rest.split_once(": ") else {
        return message;
    };
    let positioned = !chunk.is_empty()
        && !chunk.contains(char::is_whitespace)
        && !line.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit());
    if positioned { text } else { message }
}

fn lua_fault(error: mlua::Error) -> Fault {
    match error {
        mlua::Error::MemoryError(_) => Fault::Memory,
        other => Fault::Invalid(other.to_string()),
    }
}

pub(crate) enum Job {
    /// A bus event for the plugin's hooks. The caller waits until `deadline` and then goes on
    /// without the plugin; `started` says whether the job got to run before that, so time spent
    /// queued behind the plugin's other work is not counted as an overrun.
    Hook {
        session_id: String,
        event: AgentEvent,
        deadline: Instant,
        started: Arc<AtomicBool>,
        reply: oneshot::Sender<Result<HookResult, Fault>>,
    },
    Command {
        session_id: String,
        name: String,
        args: CommandArgs,
        client: Option<u64>,
        deadline: Instant,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// The candidates of a plugin's `complete` function.
    Complete {
        session_id: String,
        command: String,
        arg: String,
        prefix: String,
        deadline: Instant,
        reply: oneshot::Sender<Vec<CompletionItem>>,
    },
    Tool {
        session_id: Option<String>,
        name: String,
        input: serde_json::Value,
        deadline: Instant,
        reply: oneshot::Sender<ToolCallResult>,
    },
    Status {
        cx: StatusCx,
        deadline: Instant,
        reply: oneshot::Sender<Result<Option<String>, Fault>>,
    },
    /// A server topic for the handlers that hooked it; nothing is returned. A raise or an
    /// overrun is a fault, counted in `faults`. Nobody waits for the answer, so `budget` starts
    /// when the job does: time spent queued behind the plugin's other work is not an overrun.
    Topic {
        value: serde_json::Value,
        budget: Duration,
        faults: Arc<FaultCounter>,
    },
    /// A widget event for one of the plugin's panels or overlays.
    Ui {
        /// The local id of a panel; the full id of an overlay (one per window).
        key: String,
        overlay: bool,
        event: UiEvent,
        origin: Origin,
        deadline: Instant,
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// The formatter of a custom event.
    Format {
        name: String,
        data: serde_json::Value,
        deadline: Instant,
        reply: oneshot::Sender<Result<Option<Block>, Fault>>,
    },
    /// A job made outside this file (input hooks, plugin calls, plugin events).
    #[allow(
        dead_code,
        reason = "made by input hooks, plugin calls and plugin events (Tasks 14, 18, 19)"
    )]
    Ext(ExtRun),
    Stop,
}

/// The health of a plugin, and the way to make its thread leave.
pub(crate) struct HealthTx {
    tx: watch::Sender<Health>,
    stop_now: Notify,
}

impl HealthTx {
    /// Stops the plugin (the first reason stays) and wakes its thread.
    fn stop(&self, reason: impl Into<String>) {
        let reason = reason.into();
        self.tx.send_if_modified(|health| {
            if matches!(health, Health::Running) {
                *health = Health::Stopped(reason);
                true
            } else {
                false
            }
        });
        self.stop_now.notify_one();
    }
}

/// Faults of one plugin, counted by the caller side (hooks, status, topics) and by the
/// plugin thread (timers). Reaching `FAULT_LIMIT` stops the plugin.
pub struct FaultCounter {
    count: AtomicU32,
    health: Arc<HealthTx>,
}

impl FaultCounter {
    fn new(health: Arc<HealthTx>) -> Self {
        FaultCounter {
            count: AtomicU32::new(0),
            health,
        }
    }

    /// Logs a fault and counts it; the plugin is stopped at `FAULT_LIMIT`.
    pub(crate) fn fault(&self, plugin: &str, fault: &Fault) {
        if matches!(fault, Fault::Stopped) {
            return;
        }
        let traceback = match fault {
            Fault::Raised { traceback, .. } => traceback.as_str(),
            _ => "",
        };
        tracing::warn!(plugin = %plugin, fault = %fault, traceback, "plugin fault");
        let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        if count >= FAULT_LIMIT {
            self.health
                .stop(format!("disabled after {FAULT_LIMIT} faults: {fault}"));
        }
    }

    /// Stops the plugin for a reason that is not a count of faults.
    pub(crate) fn stop(&self, reason: impl Into<String>) {
        self.health.stop(reason);
    }

    pub(crate) fn count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }
}

pub struct PluginHandle {
    name: String,
    loaded: Loaded,
    /// What the user approved for it, when that is anything.
    permissions: Option<PermissionSet>,
    /// The event types some hook takes.
    mask: u32,
    jobs: mpsc::Sender<Job>,
    health: Arc<HealthTx>,
    faults: Arc<FaultCounter>,
    budgets: Budgets,
    /// False once the thread has ended.
    running: watch::Receiver<bool>,
    queued: AtomicUsize,
    /// Its `plugin.toml`, when it has one: the version and `[dependencies]`.
    manifest: Option<crate::permissions::Manifest>,
    /// Its running tasks and in-flight commands and tool calls (the reload guard).
    board: TaskBoard,
}

impl PluginHandle {
    /// Starts the thread, builds the state, runs init.luau under the load budget. `Err` is the load error.
    pub async fn start(config: InstanceConfig) -> Result<PluginHandle, String> {
        let (jobs_tx, jobs_rx) = mpsc::channel(JOB_QUEUE);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (health_tx, _) = watch::channel(Health::Running);
        let health = Arc::new(HealthTx {
            tx: health_tx,
            stop_now: Notify::new(),
        });
        let (running_tx, running_rx) = watch::channel(true);
        let faults = Arc::new(FaultCounter::new(Arc::clone(&health)));
        let name = config.name.clone();
        let budgets = config.budgets.clone();
        let permissions = (!config.grants.set().is_empty()).then(|| config.grants.set().clone());
        let manifest = config.manifest.clone();
        let board = TaskBoard::default();
        let args = ThreadArgs {
            config,
            board: board.clone(),
            // So that `h7.log` lines of the plugin thread reach the server's log.
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            jobs: jobs_rx,
            ready: ready_tx,
            health: Arc::clone(&health),
            faults: Arc::clone(&faults),
            running: running_tx,
        };
        // The thread is detached: `stop` waits on `running`, not on a join.
        spawn_plugin_thread(&name, move || plugin_main(args))
            .map_err(|error| format!("starting the plugin thread: {error}"))?;
        let (loaded, mask) = match ready_rx.await {
            Ok(Ok(ready)) => ready,
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err("the plugin thread ended while loading".to_owned()),
        };
        Ok(PluginHandle {
            name,
            loaded,
            permissions,
            mask,
            jobs: jobs_tx,
            health,
            faults,
            budgets,
            running: running_rx,
            queued: AtomicUsize::new(0),
            manifest,
            board,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the plugin is busy with: running tasks, in-flight commands and tool calls.
    pub fn board(&self) -> &TaskBoard {
        &self.board
    }

    /// `[plugin] version`, `0.0.0` when absent.
    pub fn version(&self) -> h7_protocol::version::Version {
        self.manifest
            .as_ref()
            .and_then(|m| m.version)
            .unwrap_or(h7_protocol::version::Version::ZERO)
    }

    /// The names under `[dependencies]`.
    pub fn dependencies(&self) -> Vec<String> {
        self.manifest
            .as_ref()
            .map(|m| m.permissions.dependencies.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The permissions it holds; `None` for a plugin with none.
    pub fn permissions(&self) -> Option<&PermissionSet> {
        self.permissions.as_ref()
    }

    pub fn loaded(&self) -> &Loaded {
        &self.loaded
    }

    /// Whether some hook of this plugin takes events of this type.
    pub fn hooks(&self, type_name: &str) -> bool {
        self.mask & mask_of(type_name) != 0
    }

    pub fn health(&self) -> watch::Receiver<Health> {
        self.health.tx.subscribe()
    }

    pub fn faults(&self) -> u32 {
        self.faults.count()
    }

    /// How many jobs were ever queued for the thread.
    #[doc(hidden)]
    pub fn queued_jobs(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(*self.health.tx.borrow(), Health::Running)
    }

    /// Queues a job and waits for its answer until `deadline`.
    async fn submit<T>(
        &self,
        deadline: Instant,
        make: impl FnOnce(oneshot::Sender<T>) -> Job,
    ) -> Result<T, Fault> {
        let (reply, answer) = oneshot::channel();
        match self.jobs.try_send(make(reply)) {
            Ok(()) => {
                self.queued.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) => return Err(Fault::QueueFull),
            Err(TrySendError::Closed(_)) => return Err(Fault::Stopped),
        }
        match tokio::time::timeout_at(deadline.into(), answer).await {
            Err(_) => Err(Fault::Timeout),
            // The thread dropped the job: it stopped, or a sibling job panicked.
            Ok(Err(_)) => Err(Fault::Stopped),
            Ok(Ok(value)) => Ok(value),
        }
    }

    /// Logs a fault and counts it; the plugin is stopped at `FAULT_LIMIT`.
    pub(crate) fn note_fault(&self, fault: &Fault) {
        self.faults.fault(&self.name, fault);
    }

    /// Queues a job built outside this file and waits for its answer until `deadline`.
    pub(crate) async fn submit_ext<T>(
        &self,
        deadline: Instant,
        make: impl FnOnce(oneshot::Sender<T>) -> ExtRun,
    ) -> Result<T, Fault> {
        if !self.is_running() {
            return Err(Fault::Stopped);
        }
        self.submit(deadline, |reply| Job::Ext(make(reply))).await
    }

    /// Queues a job nobody waits for.
    pub(crate) fn post_ext(&self, run: ExtRun) -> Result<(), Fault> {
        if !self.is_running() {
            return Err(Fault::Stopped);
        }
        match self.jobs.try_send(Job::Ext(run)) {
            Ok(()) => {
                self.queued.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(Fault::QueueFull),
            Err(TrySendError::Closed(_)) => Err(Fault::Stopped),
        }
    }

    /// Runs this plugin's export `export` for plugin `from`, as a job with the callee's grants.
    /// A raise is the caller's `Failed` (message only; the traceback is logged here): an answer,
    /// not a fault. An overrun counts a fault on this plugin, which held its thread. The job counts
    /// it itself, so a caller that stops waiting does not let the callee off; the job ends at
    /// `deadline` either way.
    pub(crate) async fn call_export(
        &self,
        from: &str,
        export: &str,
        args: serde_json::Value,
        depth: u32,
        deadline: Instant,
    ) -> Result<serde_json::Value, PeerError> {
        if !self.loaded.exports.iter().any(|e| e == export) {
            return Err(PeerError::NotFound(format!(
                "plugin {} exports no function {export}",
                self.name
            )));
        }
        let (from, export_name) = (from.to_owned(), export.to_owned());
        let (faults, name) = (Arc::clone(&self.faults), self.name.clone());
        let answer = self
            .submit_ext(deadline, move |reply| -> ExtRun {
                Box::new(move |shared: Rc<Shared>| {
                    Box::pin(async move {
                        let result = shared
                            .export(&from, &export_name, args, depth, deadline)
                            .await;
                        // The handler ran past its budget: it held this plugin's thread.
                        if matches!(result, Err(PeerError::Timeout)) {
                            faults.fault(&name, &Fault::Timeout);
                        }
                        let _ = reply.send(result);
                    })
                })
            })
            .await;
        match answer {
            // Not answered by the deadline: the job, still running, counts its own fault.
            Err(Fault::Timeout) => Err(PeerError::Timeout),
            Ok(result) => result,
            Err(Fault::QueueFull) => Err(PeerError::Busy),
            Err(_) => Err(PeerError::Stopped),
        }
    }

    /// Hands a plugin event to this plugin's handlers for `name` without waiting. A raise or an
    /// overrun counts a fault here; a full queue drops the event for this listener (logged).
    pub(crate) fn plugin_event(&self, from: &str, name: &str, data: serde_json::Value) {
        let deadline = Instant::now() + PLUGIN_EVENT_BUDGET;
        let faults = Arc::clone(&self.faults);
        let (from, name_owned) = (from.to_owned(), name.to_owned());
        let run: ExtRun = Box::new(move |shared: Rc<Shared>| {
            Box::pin(async move {
                if let Err(fault) = shared
                    .plugin_event(&from, &name_owned, &data, deadline)
                    .await
                {
                    faults.fault(&shared.name, &fault);
                }
            })
        });
        match self.post_ext(run) {
            Ok(()) => {}
            Err(Fault::QueueFull) => {
                tracing::warn!(plugin = %self.name, event = name, "job queue full; plugin event dropped");
            }
            Err(_) => {}
        }
    }

    /// Whether some handler of this plugin takes the server topic `name`.
    pub fn wants_topic(&self, name: &str) -> bool {
        self.loaded.topics.iter().any(|t| t == name)
    }

    /// Hands a server topic to the handlers that hooked it, without waiting for them. A full
    /// queue is a fault.
    pub fn topic(&self, topic: &ServerTopic) {
        let Ok(value) = serde_json::to_value(topic) else {
            return;
        };
        let name = value["type"].as_str().unwrap_or_default();
        if !self.wants_topic(name) || !self.is_running() {
            return;
        }
        let job = Job::Topic {
            value,
            budget: self.budgets.hook,
            faults: Arc::clone(&self.faults),
        };
        match self.jobs.try_send(job) {
            Ok(()) => {
                self.queued.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) => self.note_fault(&Fault::QueueFull),
            Err(TrySendError::Closed(_)) => {}
        }
    }

    /// Never longer than the hook budget. On a fault (counted) or a refusal (logged): the event unchanged.
    pub async fn hook(&self, session_id: &str, event: AgentEvent) -> HookResult {
        let unchanged = |event| HookResult {
            event: Some(event),
            after: AfterRecord::default(),
        };
        if !self.hooks(event.type_name()) || !self.is_running() {
            return unchanged(event);
        }
        // Checked before the budget starts: an oversized event costs the
        // plugin nothing and must not time out on a slow machine.
        if serde_json::to_vec(&event).is_ok_and(|json| json.len() > MAX_EVENT_BYTES) {
            return unchanged(event);
        }
        let deadline = Instant::now() + self.budgets.hook;
        let started = Arc::new(AtomicBool::new(false));
        let answer = self
            .submit(deadline, |reply| Job::Hook {
                session_id: session_id.to_owned(),
                event: event.clone(),
                deadline,
                started: Arc::clone(&started),
                reply,
            })
            .await
            .and_then(|result| result);
        match answer {
            Ok(result) => result,
            // The bus keeps its time limit, so the hook is skipped; but it never ran, so it
            // waited behind the plugin's other jobs and did not overrun.
            Err(Fault::Timeout) if !started.load(Ordering::SeqCst) => {
                tracing::warn!(plugin = %self.name, event = event.type_name(),
                    "hook skipped: still queued behind the plugin's other jobs at its deadline");
                unchanged(event)
            }
            Err(fault) => {
                self.note_fault(&fault);
                unchanged(event)
            }
        }
    }

    /// An error or an overrun is `Err(message)`; neither counts as a fault.
    pub async fn command(&self, session_id: &str, name: &str, args: &str) -> Result<(), String> {
        self.command_with(session_id, name, CommandArgs::Text(args.to_owned()), None)
            .await
    }

    /// Like `command`, with the arguments the core parsed for a command that declares some.
    pub async fn command_with(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        client: Option<u64>,
    ) -> Result<(), String> {
        if !self.is_running() {
            return Err(Fault::Stopped.to_string());
        }
        let _in_flight = self.board.in_flight();
        let deadline = Instant::now() + self.budgets.command;
        let answer = self
            .submit(deadline, |reply| Job::Command {
                session_id: session_id.to_owned(),
                name: name.to_owned(),
                args,
                client,
                deadline,
                reply,
            })
            .await;
        match answer {
            Ok(result) => result,
            Err(Fault::Timeout) => Err(command_timeout()),
            Err(Fault::QueueFull) => Err("the plugin is busy".to_owned()),
            Err(other) => Err(other.to_string()),
        }
    }

    /// Runs the panel's handler for `event`; no handler is `Ok`. Errors and overruns are
    /// `Err(message)`; neither counts as a fault. `key`: the local id of a panel, the full id
    /// (`<plugin>/<local>@<client>`) of an overlay.
    pub async fn ui_event(
        &self,
        key: &str,
        overlay: bool,
        event: UiEvent,
        origin: Origin,
    ) -> Result<(), String> {
        if !self.is_running() {
            return Err(Fault::Stopped.to_string());
        }
        let deadline = Instant::now() + self.budgets.ui;
        let answer = self
            .submit(deadline, |reply| Job::Ui {
                key: key.to_owned(),
                overlay,
                event,
                origin,
                deadline,
                reply,
            })
            .await;
        match answer {
            Ok(result) => result,
            Err(Fault::Timeout) => Err(ui_timeout()),
            Err(Fault::QueueFull) => Err("the plugin is busy".to_owned()),
            Err(other) => Err(other.to_string()),
        }
    }

    /// The formatter's block; `None` without a formatter or on a fault (counted, as for hooks).
    pub async fn format(&self, name: &str, data: &serde_json::Value) -> Option<Block> {
        if !self.is_running() {
            return None;
        }
        let deadline = Instant::now() + self.budgets.format;
        let answer = self
            .submit(deadline, |reply| Job::Format {
                name: name.to_owned(),
                data: data.clone(),
                deadline,
                reply,
            })
            .await
            .and_then(|result| result);
        match answer {
            Ok(block) => block,
            Err(fault) => {
                self.note_fault(&fault);
                None
            }
        }
    }

    /// The candidates of the `complete` function of a command's argument, filtered by `prefix`.
    /// An error, an overrun or a bad return is an empty list, logged and not a fault: the user
    /// asked for it.
    pub async fn complete(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
    ) -> Vec<String> {
        self.complete_items(session_id, command, arg, prefix)
            .await
            .into_iter()
            .map(|item| item.value)
            .collect()
    }

    /// The candidates of the `complete` function of a command's argument, with labels and details.
    /// An error, an overrun or a bad return is an empty list, logged and not a fault.
    pub async fn complete_items(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
    ) -> Vec<CompletionItem> {
        if !self.is_running() {
            return Vec::new();
        }
        let deadline = Instant::now() + COMPLETION_BUDGET;
        let answer = self
            .submit(deadline, |reply| Job::Complete {
                session_id: session_id.to_owned(),
                command: command.to_owned(),
                arg: arg.to_owned(),
                prefix: prefix.to_owned(),
                deadline,
                reply,
            })
            .await;
        match answer {
            Ok(list) => list,
            Err(fault) => {
                tracing::warn!(plugin = %self.name, command, arg, %fault, "completion failed");
                Vec::new()
            }
        }
    }

    pub async fn tool(&self, name: &str, input: serde_json::Value) -> ToolCallResult {
        self.tool_for(None, name, input).await
    }

    /// `session_id`: the session whose agent made the call, when known.
    pub async fn tool_for(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: serde_json::Value,
    ) -> ToolCallResult {
        let Some(index) = self.loaded.tools.iter().position(|tool| tool.name == name) else {
            return tool_error(format!("unknown tool: {name}"));
        };
        let budget = self.loaded.tool_timeouts[index].unwrap_or(self.budgets.tool);
        if !self.is_running() {
            return tool_error(Fault::Stopped.to_string());
        }
        match serde_json::to_vec(&input) {
            Ok(bytes) if bytes.len() <= TOOL_IO_BYTES => {}
            _ => return tool_error("the tool input is too large"),
        }
        let _in_flight = self.board.in_flight();
        let deadline = Instant::now() + budget;
        let answer = self
            .submit(deadline, |reply| Job::Tool {
                session_id: session_id.map(str::to_owned),
                name: name.to_owned(),
                input,
                deadline,
                reply,
            })
            .await;
        match answer {
            Ok(result) => result,
            Err(Fault::Timeout) => tool_timeout(),
            Err(Fault::QueueFull) => tool_error("the plugin is busy"),
            Err(other) => tool_error(other.to_string()),
        }
    }

    /// None when the plugin has no status function, it returned nil, or it faulted (counted).
    pub async fn status(&self, cx: &StatusCx) -> Option<String> {
        if !self.loaded.status || !self.is_running() {
            return None;
        }
        let deadline = Instant::now() + self.budgets.status;
        let answer = self
            .submit(deadline, |reply| Job::Status {
                cx: cx.clone(),
                deadline,
                reply,
            })
            .await
            .and_then(|result| result);
        match answer {
            Ok(text) => text,
            Err(fault) => {
                self.note_fault(&fault);
                None
            }
        }
    }

    /// Asks the thread to stop; returns when it has, or after `stop_grace` (the thread is then abandoned).
    pub async fn stop(&self) {
        self.health.stop("stopped");
        // `stop_now` is already signalled; the job is for a thread that is between two jobs.
        let _ = self.jobs.try_send(Job::Stop);
        let mut running = self.running.clone();
        let _ = tokio::time::timeout(self.budgets.stop_grace, running.wait_for(|up| !*up)).await;
    }
}

/// What a widget event that overran its budget reports.
fn ui_timeout() -> String {
    "the UI handler exceeded its time budget".to_owned()
}

fn command_timeout() -> String {
    "the command exceeded its time budget".to_owned()
}

fn tool_error(text: impl Into<String>) -> ToolCallResult {
    ToolCallResult {
        text: text.into(),
        is_error: true,
    }
}

fn tool_timeout() -> ToolCallResult {
    tool_error("plugin tool timed out")
}

// ---- the plugin thread ----------------------------------------------------

struct ThreadArgs {
    config: InstanceConfig,
    board: TaskBoard,
    dispatch: tracing::Dispatch,
    jobs: mpsc::Receiver<Job>,
    ready: oneshot::Sender<Result<(Loaded, u32), String>>,
    health: Arc<HealthTx>,
    faults: Arc<FaultCounter>,
    running: watch::Sender<bool>,
}

/// Tells `stop` that the thread has ended, whichever way it ends.
struct RunningGuard(watch::Sender<bool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

/// What the jobs of one plugin share. Lives on the plugin thread.
pub(crate) struct Shared {
    pub(crate) name: String,
    pub(crate) lua: Lua,
    pub(crate) gate: Arc<Gate>,
    pub(crate) shim: Function,
    pub(crate) wrap: Function,
    pub(crate) memory_for: Function,
    pub(crate) registry: Rc<RefCell<Registry>>,
    pub(crate) link: Option<SessionLink>,
    pub(crate) ui: Rc<UiCx>,
    pub(crate) health: Arc<HealthTx>,
}

fn log_line(plugin: &str, level: LogLevel, line: String) {
    match level {
        LogLevel::Debug => tracing::debug!(plugin, "{line}"),
        LogLevel::Info => tracing::info!(plugin, "{line}"),
        LogLevel::Warn => tracing::warn!(plugin, "{line}"),
        LogLevel::Error => tracing::error!(plugin, "{line}"),
    }
}

pub(crate) fn panic_reason(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "a host function failed".to_owned()
    }
}

/// `init.luau`, at most `MAX_MODULE_BYTES` of a regular file.
fn read_init(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    let path = dir.join("init.luau");
    let file = std::fs::File::open(&path).map_err(|error| format!("init.luau: {error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("init.luau: {error}"))?;
    if !metadata.is_file() {
        return Err("init.luau: not a regular file".to_owned());
    }
    let mut source = Vec::new();
    file.take(MAX_MODULE_BYTES + 1)
        .read_to_end(&mut source)
        .map_err(|error| format!("init.luau: {error}"))?;
    if source.len() as u64 > MAX_MODULE_BYTES {
        return Err(format!(
            "init.luau: too large (more than {MAX_MODULE_BYTES} bytes)"
        ));
    }
    Ok(source)
}

/// What a successful load leaves on the thread.
struct Ready {
    shared: Rc<Shared>,
    loaded: Loaded,
    mask: u32,
    /// Unregisters from the watchdog when the thread ends.
    watch: WatchGuard,
}

/// Builds the state and runs `init.luau`.
async fn load(
    config: InstanceConfig,
    board: TaskBoard,
    health: &Arc<HealthTx>,
    faults: Arc<FaultCounter>,
) -> Result<Ready, String> {
    let InstanceConfig {
        name,
        dir,
        memory_bytes,
        budgets,
        link,
        grants,
        status_dirty,
        test_globals,
        manifest,
        libraries,
        peers,
        log_sink,
    } = config;
    let registry = Rc::new(RefCell::new(Registry {
        open: true,
        ..Registry::default()
    }));
    let plugin = name.clone();
    let cx = Rc::new(ApiContext {
        name: name.clone(),
        version: manifest
            .as_ref()
            .and_then(|m| m.version)
            .map_or_else(String::new, |v| v.to_string()),
        dir: dir.clone(),
        registry: Rc::clone(&registry),
        link: link.clone(),
        sends: Default::default(),
        tasks: RefCell::new(Tasks::with_board(board)),
        ext: Default::default(),
        peers,
        grants: Rc::new(grants),
        log: Box::new(move |level, line| {
            if let Some(sink) = &log_sink {
                sink(level, &line);
            }
            log_line(&plugin, level, line)
        }),
        system: SystemState::new(faults, status_dirty),
    });
    let timers = Rc::clone(&cx);
    let mut prelude = None;
    let (lua, gate) = sandbox::build(&dir, &libraries, memory_bytes, |lua| {
        let built = api::install(lua, cx)?;
        if let Some(extra) = test_globals {
            extra(lua)?;
        }
        let h7 = built.h7.clone();
        prelude = Some(built);
        Ok(h7)
    })
    .map_err(|error| error.to_string())?;
    let Prelude {
        invoke: shim,
        wrap,
        memory_for,
        ..
    } = prelude.ok_or("the plugin API was not installed")?;
    let on_stuck = Arc::clone(health);
    let watch = Watchdog::global()
        .watch_with(
            &gate,
            budgets.unresponsive_after,
            Box::new(move || on_stuck.stop("unresponsive")),
        )
        .map_err(|error| format!("watching the plugin: {error}"))?;
    let source = read_init(&dir)?;
    let main =
        sandbox::load_text(&lua, &source, "@init.luau").map_err(|error| error.to_string())?;
    let run = prelude::invoke(&lua, &gate, &shim, &main, (), Instant::now() + budgets.load);
    match AssertUnwindSafe(run).catch_unwind().await {
        Err(payload) => return Err(format!("panicked: {}", panic_reason(&*payload))),
        Ok(Ok(_)) => {}
        Ok(Err(HandlerError::Raised { message, .. })) => return Err(message),
        Ok(Err(HandlerError::Budget)) => {
            return Err("init.luau did not finish within its time budget".to_owned());
        }
        Ok(Err(HandlerError::Memory)) => return Err("init.luau ran out of memory".to_owned()),
        Ok(Err(HandlerError::Poisoned)) => return Err("a host function failed".to_owned()),
    }
    let (loaded, mask) = {
        let mut registry = registry.borrow_mut();
        registry.open = false;
        // Unfinished jobs nobody defined this time can never resume.
        api::job::after_load(&name, &registry.jobs);
        let mask = registry.hooks.iter().fold(0, |mask, hook| mask | hook.mask);
        (Loaded::from(&*registry), mask)
    };
    // Timers made while `init.luau` ran start now, on this thread.
    api::system::start_pending(&timers, &lua);
    let ui = Rc::new(UiCx {
        name: name.clone(),
        registry: Rc::clone(&registry),
        link: link.clone(),
    });
    let shared = Rc::new(Shared {
        name,
        lua,
        gate,
        shim,
        wrap,
        memory_for,
        registry,
        link,
        ui,
        health: Arc::clone(health),
    });
    Ok(Ready {
        shared,
        loaded,
        mask,
        watch,
    })
}

async fn plugin_main(args: ThreadArgs) {
    let ThreadArgs {
        config,
        board,
        dispatch,
        mut jobs,
        ready,
        health,
        faults,
        running,
    } = args;
    // Declared first, so dropped last: `stop` returns once everything else of this function is gone.
    let _running = RunningGuard(running);
    let _dispatch = tracing::dispatcher::set_default(&dispatch);
    let Ready {
        shared,
        loaded,
        mask,
        watch: _watch,
    } = match load(config, board, &health, faults).await {
        Ok(ready) => ready,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok((loaded, mask))).is_err() {
        return;
    }
    loop {
        tokio::select! {
            job = jobs.recv() => match job {
                None | Some(Job::Stop) => break,
                Some(_) if shared.gate.is_poisoned() => break,
                // One task per job: jobs interleave at awaits and time slices.
                Some(job) => {
                    tokio::task::spawn_local(run_guarded(Rc::clone(&shared), job));
                }
            },
            // A job that panicked stopped the plugin: leave at once. Returning drops the LocalSet,
            // which drops every job still running, and with them their server-side tasks (AbortOnDrop).
            () = health.stop_now.notified() => break,
        }
    }
    // Whatever is still queued is dropped with `jobs`: its callers see a stopped plugin.
    health.stop("stopped");
}

async fn run_guarded(shared: Rc<Shared>, job: Job) {
    let work = async {
        match job {
            Job::Ext(run) => run(Rc::clone(&shared)).await,
            job => shared.run(job).await,
        }
    };
    if let Err(payload) = AssertUnwindSafe(work).catch_unwind().await {
        let reason = panic_reason(&*payload);
        tracing::error!(plugin = %shared.name, %reason, "a plugin job panicked; stopping the plugin");
        shared.health.stop(format!("panicked: {reason}"));
        // Leaked, not dropped: a payload whose drop panics would end the thread in the middle of this.
        std::mem::forget(payload);
    }
}

impl Shared {
    async fn run(&self, job: Job) {
        match job {
            Job::Hook {
                session_id,
                event,
                deadline,
                started,
                reply,
            } => {
                if Instant::now() < deadline {
                    started.store(true, Ordering::SeqCst);
                }
                let _ = reply.send(self.hook(&session_id, event, deadline).await);
            }
            Job::Command {
                session_id,
                name,
                args,
                client,
                deadline,
                reply,
            } => {
                let _ = reply.send(
                    self.command(&session_id, &name, args, client, deadline)
                        .await,
                );
            }
            Job::Ui {
                key,
                overlay,
                event,
                origin,
                deadline,
                reply,
            } => {
                let _ = reply.send(self.ui_event(&key, overlay, event, origin, deadline).await);
            }
            Job::Format {
                name,
                data,
                deadline,
                reply,
            } => {
                let _ = reply.send(self.format(&name, &data, deadline).await);
            }
            Job::Complete {
                session_id,
                command,
                arg,
                prefix,
                deadline,
                reply,
            } => {
                let list = self
                    .complete(&session_id, &command, &arg, &prefix, deadline)
                    .await;
                let _ = reply.send(list);
            }
            Job::Tool {
                session_id,
                name,
                input,
                deadline,
                reply,
            } => {
                let _ = reply.send(
                    self.tool(session_id.as_deref(), &name, input, deadline)
                        .await,
                );
            }
            Job::Status {
                cx,
                deadline,
                reply,
            } => {
                let _ = reply.send(self.status(&cx, deadline).await);
            }
            Job::Topic {
                value,
                budget,
                faults,
            } => {
                if let Err(fault) = self.topic(&value, Instant::now() + budget).await {
                    faults.fault(&self.name, &fault);
                }
            }
            Job::Ext(_) | Job::Stop => {}
        }
    }

    /// Runs every handler of the topic `value["type"]` with the topic as a table.
    async fn topic(&self, value: &serde_json::Value, deadline: Instant) -> Result<(), Fault> {
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        let name = value["type"].as_str().unwrap_or_default();
        // No borrow of the registry is held across Luau.
        let handlers: Vec<Function> = self
            .registry
            .borrow()
            .topics
            .iter()
            .filter(|topic| topic.name == name)
            .map(|topic| topic.handler.clone())
            .collect();
        for handler in handlers {
            let table = to_lua(&self.lua, value).map_err(lua_fault)?;
            self.call(&handler, (table,), deadline)
                .await
                .map_err(Fault::from)?;
        }
        Ok(())
    }

    /// `prelude::invoke`, plus what the instance does about the state it leaves.
    pub(crate) async fn call(
        &self,
        function: &Function,
        args: impl IntoLuaMulti,
        deadline: Instant,
    ) -> Result<MultiValue, HandlerError> {
        let result =
            prelude::invoke(&self.lua, &self.gate, &self.shim, function, args, deadline).await;
        match &result {
            // `invoke` collected the heap already: if it is still this full, the plugin cannot go on.
            Err(HandlerError::Memory) if self.heap_over_ninety_percent() => {
                self.health.stop("out of memory");
            }
            Err(HandlerError::Poisoned) => self.health.stop("a host function failed"),
            _ => {}
        }
        result
    }

    /// Runs export `name` with `(args, { caller, depth })` and returns its first result as JSON.
    async fn export(
        &self,
        from: &str,
        name: &str,
        args: serde_json::Value,
        depth: u32,
        deadline: Instant,
    ) -> Result<serde_json::Value, PeerError> {
        // No borrow of the registry is held across Luau.
        let handler = self
            .registry
            .borrow()
            .exports
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.handler.clone())
            .ok_or_else(|| {
                PeerError::NotFound(format!("plugin {} exports no function {name}", self.name))
            })?;
        let invalid = |e: String| PeerError::Invalid(format!("{}.{name}: {e}", self.name));
        let args = to_lua(&self.lua, &args).map_err(|e| invalid(e.to_string()))?;
        let ctx = self
            .lua
            .create_table()
            .map_err(|e| invalid(e.to_string()))?;
        ctx.raw_set("caller", from)
            .map_err(|e| invalid(e.to_string()))?;
        ctx.raw_set("depth", depth)
            .map_err(|e| invalid(e.to_string()))?;
        ctx.set_readonly(true);
        // The handler's thread is marked with its depth as it starts; forget it when the call
        // ends, so a handler abandoned at its deadline is not kept alive by the depth table.
        let call = self
            .lua
            .app_data_ref::<Rc<ApiContext>>()
            .map(|cx| cx.ext.peers.arm(&ctx));
        let outcome = self.call(&handler, (args, ctx), deadline).await;
        if let (Some(call), Some(cx)) = (call, self.lua.app_data_ref::<Rc<ApiContext>>()) {
            cx.ext.peers.forget(call);
        }
        match outcome {
            Ok(values) => {
                let first = values.into_iter().next().unwrap_or(Value::Nil);
                let value: serde_json::Value = from_lua(&self.lua, first).map_err(invalid)?;
                if serde_json::to_vec(&value).map_or(true, |b| b.len() > CALL_IO_BYTES) {
                    return Err(invalid(format!(
                        "the result is larger than {CALL_IO_BYTES} bytes"
                    )));
                }
                Ok(value)
            }
            Err(HandlerError::Raised {
                message, traceback, ..
            }) => {
                tracing::warn!(plugin = %self.name, export = name, caller = from, %traceback,
                    "export raised: {message}");
                Err(PeerError::Failed(without_position(&message).to_owned()))
            }
            Err(HandlerError::Budget) => Err(PeerError::Timeout),
            Err(HandlerError::Memory) => Err(PeerError::Failed("out of memory".into())),
            Err(HandlerError::Poisoned) => Err(PeerError::Stopped),
        }
    }

    /// Runs every handler of plugin event `name`, each with `(data, { plugin, name })`. A failing
    /// handler does not stop the ones after it; the first failure is the job's one fault.
    async fn plugin_event(
        &self,
        from: &str,
        name: &str,
        data: &serde_json::Value,
        deadline: Instant,
    ) -> Result<(), Fault> {
        let handlers: Vec<Function> = self
            .registry
            .borrow()
            .plugin_events
            .iter()
            .filter(|h| h.name == name)
            .map(|h| h.handler.clone())
            .collect();
        let short = name.split_once(':').map_or(name, |(_, e)| e);
        let mut first_fault = None;
        for handler in handlers {
            if Instant::now() >= deadline {
                return Err(first_fault.unwrap_or(Fault::Timeout));
            }
            let value = to_lua(&self.lua, data).map_err(lua_fault)?;
            let meta = self.lua.create_table().map_err(lua_fault)?;
            meta.raw_set("plugin", from).map_err(lua_fault)?;
            meta.raw_set("name", short).map_err(lua_fault)?;
            meta.set_readonly(true);
            if let Err(e) = self.call(&handler, (value, meta), deadline).await {
                let fault = Fault::from(e);
                if matches!(fault, Fault::Stopped) {
                    return Err(fault);
                }
                first_fault.get_or_insert(fault);
            }
        }
        first_fault.map_or(Ok(()), Err)
    }

    fn heap_over_ninety_percent(&self) -> bool {
        let Some(limit) = self.lua.app_data_ref::<MemoryLimit>().map(|l| l.0) else {
            return false;
        };
        self.lua.used_memory() as u128 * 10 > limit as u128 * 9
    }

    async fn hook(
        &self,
        session_id: &str,
        event: AgentEvent,
        deadline: Instant,
    ) -> Result<HookResult, Fault> {
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        let unchanged = |event| HookResult {
            event: Some(event),
            after: AfterRecord::default(),
        };
        if serde_json::to_vec(&event).is_ok_and(|json| json.len() > MAX_EVENT_BYTES) {
            return Ok(unchanged(event));
        }
        let kind = mask_of(event.type_name());
        // No borrow of the registry is held across Luau.
        let handlers: Vec<Function> = self
            .registry
            .borrow()
            .hooks
            .iter()
            .filter(|hook| hook.mask & kind != 0)
            .map(|hook| hook.handler.clone())
            .collect();
        let approvals = Rc::new(RefCell::new(Vec::new()));
        let record = |approvals: &RefCell<Vec<(String, bool)>>| AfterRecord {
            approvals: approvals.take(),
        };
        let mut current = event;
        for handler in handlers {
            let ctx = hook_ctx(
                &self.lua,
                &self.wrap,
                &self.memory_for,
                &self.name,
                session_id,
                Rc::clone(&approvals),
                self.link.clone(),
                protected_approvals(&current),
            )
            .map_err(lua_fault)?;
            let value = to_lua(&self.lua, &current).map_err(lua_fault)?;
            let out = self
                .call(&handler, (value, ctx), deadline)
                .await
                .map_err(Fault::from)?;
            match out.into_iter().next().unwrap_or(Value::Nil) {
                Value::Nil => {}
                Value::Boolean(false) if may_drop(&current) => {
                    return Ok(HookResult {
                        event: None,
                        after: record(&approvals),
                    });
                }
                Value::Boolean(false) => self.refused(&current, "this event cannot be dropped"),
                table @ Value::Table(_) => {
                    let proposed: AgentEvent =
                        from_lua(&self.lua, table).map_err(Fault::Invalid)?;
                    if matches!(proposed, AgentEvent::Unknown) {
                        return Err(Fault::Invalid("unknown event type".into()));
                    }
                    if serde_json::to_vec(&proposed).is_ok_and(|json| json.len() > MAX_EVENT_BYTES)
                    {
                        return Err(Fault::Invalid("the changed event is too large".into()));
                    }
                    match refuse_change(&current, &proposed) {
                        None => current = proposed,
                        Some(why) => self.refused(&current, &why),
                    }
                }
                other => {
                    return Err(Fault::Invalid(format!(
                        "a hook returned a {}",
                        other.type_name()
                    )));
                }
            }
        }
        Ok(HookResult {
            event: Some(current),
            after: record(&approvals),
        })
    }

    /// A change that is not allowed is not a fault: it is logged and ignored.
    fn refused(&self, event: &AgentEvent, why: &str) {
        tracing::warn!(plugin = %self.name, event = event.type_name(), why, "a hook's change was refused");
    }

    async fn command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        client: Option<u64>,
        deadline: Instant,
    ) -> Result<(), String> {
        if Instant::now() >= deadline {
            return Err(command_timeout());
        }
        let handler = self
            .registry
            .borrow()
            .commands
            .iter()
            .find(|command| command.name == name)
            .map(|command| command.handler.clone())
            .ok_or_else(|| format!("unknown command: /{name}"))?;
        let origin = Origin {
            client,
            session: Some(session_id.to_owned()),
        };
        let ctx = ui_ctx(&self.lua, &self.wrap, &self.memory_for, &self.ui, &origin)
            .map_err(|error| error.to_string())?;
        let args = match args {
            CommandArgs::Text(text) => Value::String(
                self.lua
                    .create_string(&text)
                    .map_err(|error| error.to_string())?,
            ),
            CommandArgs::Declared(map) => to_lua(&self.lua, &serde_json::Value::Object(map))
                .map_err(|error| error.to_string())?,
        };
        match self.call(&handler, (args, ctx), deadline).await {
            Ok(_) => Ok(()),
            Err(HandlerError::Raised { message, .. }) => Err(message),
            Err(HandlerError::Budget) => Err(command_timeout()),
            Err(HandlerError::Memory) => Err("the command ran out of memory".to_owned()),
            Err(HandlerError::Poisoned) => Err(Fault::Stopped.to_string()),
        }
    }

    async fn ui_event(
        &self,
        key: &str,
        overlay: bool,
        event: UiEvent,
        origin: Origin,
        deadline: Instant,
    ) -> Result<(), String> {
        if Instant::now() >= deadline {
            return Err(ui_timeout());
        }
        // An overlay that closes takes its handlers with it. No borrow is held across Luau.
        let handler = {
            let mut registry = self.registry.borrow_mut();
            let closes = overlay && matches!(event, UiEvent::Submit { .. } | UiEvent::Cancel);
            let map = if overlay {
                &mut registry.overlays
            } else {
                &mut registry.ui
            };
            let handlers = if closes {
                map.remove(key)
            } else {
                map.get(key).cloned()
            };
            handlers.and_then(|h| h.for_event(&event))
        };
        let Some(handler) = handler else {
            return Ok(());
        };
        let ctx = ui_ctx(&self.lua, &self.wrap, &self.memory_for, &self.ui, &origin)
            .map_err(|error| error.to_string())?;
        let result = match &event {
            UiEvent::Cancel => self.call(&handler, (ctx,), deadline).await,
            UiEvent::Submit {
                item: None,
                text: Some(text),
            } => {
                let text = self
                    .lua
                    .create_string(text)
                    .map_err(|error| error.to_string())?;
                self.call(&handler, (Value::Nil, ctx, text), deadline).await
            }
            UiEvent::Submit { item: None, .. } => {
                self.call(&handler, (Value::Nil, ctx), deadline).await
            }
            UiEvent::Select { item }
            | UiEvent::Submit {
                item: Some(item), ..
            } => {
                let item = self
                    .lua
                    .create_string(item)
                    .map_err(|error| error.to_string())?;
                self.call(&handler, (item, ctx), deadline).await
            }
        };
        match result {
            Ok(_) => Ok(()),
            Err(HandlerError::Raised { message, .. }) => Err(message),
            Err(HandlerError::Budget) => Err(ui_timeout()),
            Err(HandlerError::Memory) => Err("the UI handler ran out of memory".to_owned()),
            Err(HandlerError::Poisoned) => Err(Fault::Stopped.to_string()),
        }
    }

    async fn format(
        &self,
        name: &str,
        data: &serde_json::Value,
        deadline: Instant,
    ) -> Result<Option<Block>, Fault> {
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        let Some(handler) = self.registry.borrow().formatters.get(name).cloned() else {
            return Ok(None);
        };
        let value = to_lua(&self.lua, data).map_err(lua_fault)?;
        let mut out = self
            .call(&handler, (value,), deadline)
            .await
            .map_err(Fault::from)?;
        match out.pop_front().unwrap_or(Value::Nil) {
            Value::Nil => Ok(None),
            value => {
                let json: serde_json::Value = from_lua(&self.lua, value).map_err(Fault::Invalid)?;
                ui_spec::block(&json).map(Some).map_err(Fault::Invalid)
            }
        }
    }

    async fn complete(
        &self,
        session_id: &str,
        command: &str,
        arg: &str,
        prefix: &str,
        deadline: Instant,
    ) -> Vec<CompletionItem> {
        let found = {
            let registry = self.registry.borrow();
            registry
                .commands
                .iter()
                .find(|c| c.name == command)
                .and_then(|c| c.completers.iter().find(|(name, _)| name == arg))
                .map(|(_, function)| function.clone())
        };
        let Some(handler) = found else {
            return Vec::new();
        };
        let mut items = match self
            .complete_call(&handler, session_id, prefix, deadline)
            .await
        {
            Ok(items) => items,
            Err(why) => {
                tracing::warn!(plugin = %self.name, command, arg, why, "completion failed");
                return Vec::new();
            }
        };
        items.retain(|item| item.value.starts_with(prefix));
        items.sort_by(|a, b| a.value.cmp(&b.value));
        items.dedup_by(|a, b| a.value == b.value);
        items.truncate(MAX_COMPLETIONS);
        items
    }

    async fn complete_call(
        &self,
        handler: &Function,
        session_id: &str,
        prefix: &str,
        deadline: Instant,
    ) -> Result<Vec<CompletionItem>, String> {
        if Instant::now() >= deadline {
            return Err("over its time budget".to_owned());
        }
        let ctx = command_ctx(
            &self.lua,
            &self.wrap,
            &self.memory_for,
            &self.name,
            session_id,
            self.link.clone(),
        )
        .map_err(|error| error.to_string())?;
        let prefix = self
            .lua
            .create_string(prefix)
            .map_err(|error| error.to_string())?;
        let mut out = match self.call(handler, (prefix, ctx), deadline).await {
            Ok(out) => out,
            Err(HandlerError::Raised { message, .. }) => return Err(message),
            Err(HandlerError::Budget) => return Err("over its time budget".to_owned()),
            Err(HandlerError::Memory) => return Err("out of memory".to_owned()),
            Err(HandlerError::Poisoned) => return Err(Fault::Stopped.to_string()),
        };
        let value = out.pop_front().unwrap_or(Value::Nil);
        crate::api::input::items_from_lua(value)
    }

    async fn tool(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: serde_json::Value,
        deadline: Instant,
    ) -> ToolCallResult {
        if Instant::now() >= deadline {
            return tool_timeout();
        }
        let Some(handler) = self
            .registry
            .borrow()
            .tools
            .iter()
            .find(|tool| tool.info.name == name)
            .map(|tool| tool.handler.clone())
        else {
            return tool_error(format!("unknown tool: {name}"));
        };
        let value = match to_lua(&self.lua, &input) {
            Ok(value) => value,
            Err(error) => return tool_error(error.to_string()),
        };
        let ctx = match tool_ctx(
            &self.lua,
            &self.wrap,
            &self.memory_for,
            &self.name,
            session_id,
            self.link.clone(),
        ) {
            Ok(ctx) => ctx,
            Err(error) => return tool_error(error.to_string()),
        };
        match self.call(&handler, (value, ctx), deadline).await {
            Ok(mut values) => self.tool_output(values.pop_front().unwrap_or(Value::Nil)),
            Err(HandlerError::Raised { message, .. }) => tool_error(message),
            Err(HandlerError::Budget) => tool_timeout(),
            Err(HandlerError::Memory) => tool_error("plugin tool ran out of memory"),
            Err(HandlerError::Poisoned) => tool_error(Fault::Stopped.to_string()),
        }
    }

    /// A string is the text, a table becomes JSON text, nil is empty.
    fn tool_output(&self, value: Value) -> ToolCallResult {
        let text = match value {
            Value::Nil => String::new(),
            Value::String(text) => match text.to_str() {
                Ok(text) => text.to_string(),
                Err(_) => return tool_error("the tool returned text that is not UTF-8"),
            },
            table @ Value::Table(_) => match from_lua::<serde_json::Value>(&self.lua, table) {
                Ok(json) => json.to_string(),
                Err(error) => return tool_error(format!("the tool's result: {error}")),
            },
            other => {
                return tool_error(format!("the tool returned a {}", other.type_name()));
            }
        };
        if text.len() > TOOL_IO_BYTES {
            return tool_error("the tool's result is too large");
        }
        ToolCallResult {
            text,
            is_error: false,
        }
    }

    async fn status(&self, cx: &StatusCx, deadline: Instant) -> Result<Option<String>, Fault> {
        if Instant::now() >= deadline {
            return Err(Fault::Timeout);
        }
        let Some(handler) = self.registry.borrow().status.clone() else {
            return Ok(None);
        };
        let ctx = status_ctx(&self.lua, cx).map_err(lua_fault)?;
        let mut out = self
            .call(&handler, (ctx,), deadline)
            .await
            .map_err(Fault::from)?;
        match out.pop_front().unwrap_or(Value::Nil) {
            Value::Nil => Ok(None),
            Value::String(text) => {
                let text = text.to_string_lossy();
                let line: String = text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(STATUS_CHARS)
                    .collect();
                Ok(Some(line))
            }
            other => Err(Fault::Invalid(format!(
                "a status function returned a {}",
                other.type_name()
            ))),
        }
    }
}

/// The approvals in `event` a hook may deny but never allow: a tunnel tool's
/// request (kind `tunnel`) and a held tunnel message (`h7-msg-*`).
fn protected_approvals(event: &AgentEvent) -> Vec<String> {
    match event {
        AgentEvent::ApprovalRequested { id, kind, .. }
            if *kind == h7_protocol::event::ToolKind::Tunnel || id.starts_with("h7-msg-") =>
        {
            vec![id.clone()]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Mutex;

    use h7_protocol::event::NoticeLevel;
    use h7_server::plugins::SessionActions;
    use h7_server::session::SessionError;

    use super::*;
    use crate::api::host_fn;

    fn text(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: false,
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// `test_block(ms)` blocks the plugin thread (a poll that does not return); `test_panic()` panics.
    fn test_globals(lua: &Lua) -> mlua::Result<()> {
        let globals = lua.globals();
        globals.set(
            "test_block",
            host_fn(lua, |_, millis: u64| {
                std::thread::sleep(Duration::from_millis(millis));
                Ok(())
            })?,
        )?;
        globals.set(
            "test_panic",
            host_fn(lua, |_, (): ()| -> mlua::Result<()> { panic!("boom") })?,
        )
    }

    struct Started {
        handle: Arc<PluginHandle>,
        _dir: tempfile::TempDir,
    }

    async fn start(
        source: &str,
        link: Option<SessionLink>,
        tweak: impl FnOnce(&mut InstanceConfig),
    ) -> Started {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("init.luau"), source).unwrap();
        let mut config = InstanceConfig::new("t", dir.path().to_path_buf(), link);
        config.test_globals = Some(test_globals);
        tweak(&mut config);
        let handle = PluginHandle::start(config).await.unwrap();
        Started {
            handle: Arc::new(handle),
            _dir: dir,
        }
    }

    #[tokio::test]
    async fn ext_jobs_run_on_the_plugin_thread_and_stop_with_it() {
        let p = start("function double(n) return n * 2 end", None, |_| {}).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let doubled = p
            .handle
            .submit_ext(deadline, |reply| {
                Box::new(move |shared: Rc<Shared>| {
                    Box::pin(async move {
                        let double: Function = shared.lua.globals().get("double").unwrap();
                        let out = shared.call(&double, (21,), deadline).await.unwrap();
                        let _ = reply.send(out.into_iter().next().and_then(|v| v.as_i64()));
                    })
                })
            })
            .await
            .unwrap();
        assert_eq!(doubled, Some(42));

        let (seen_tx, seen_rx) = oneshot::channel();
        p.handle
            .post_ext(Box::new(move |shared: Rc<Shared>| {
                Box::pin(async move {
                    let _ = seen_tx.send(shared.name.clone());
                })
            }))
            .unwrap();
        assert_eq!(seen_rx.await.unwrap(), "t");

        p.handle.stop().await;
        assert!(matches!(
            p.handle.post_ext(Box::new(|_| Box::pin(async {}))),
            Err(Fault::Stopped)
        ));
        let stopped = p
            .handle
            .submit_ext(deadline, |reply: oneshot::Sender<()>| {
                Box::new(move |_| {
                    Box::pin(async move {
                        let _ = reply.send(());
                    })
                })
            })
            .await;
        assert!(matches!(stopped, Err(Fault::Stopped)));
    }

    #[tokio::test]
    async fn the_manifest_gives_the_version_and_log_lines_reach_the_sink() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink_lines = Arc::clone(&lines);
        let p = start(
            "h7.log.warn('version ' .. h7.plugin.version)",
            None,
            move |config| {
                config.manifest = Some(crate::permissions::Manifest {
                    description: None,
                    permissions: Default::default(),
                    api: 2,
                    version: Some(h7_protocol::version::Version {
                        major: 1,
                        minor: 4,
                        patch: 0,
                    }),
                });
                config.log_sink = Some(Arc::new(move |level, line: &str| {
                    sink_lines.lock().unwrap().push((level, line.to_owned()));
                }));
            },
        )
        .await;
        assert_eq!(
            *lines.lock().unwrap(),
            [(LogLevel::Warn, "version 1.4.0".to_owned())]
        );
        p.handle.stop().await;
    }

    #[tokio::test]
    async fn a_job_past_its_deadline_runs_nothing() {
        let p = start(
            r#"local n = 0
               h7.on("assistant_text", function() n = n + 1 end)
               h7.tool({ name = "n", description = "n", input_schema = { type = "object" } },
                       function() return tostring(n) end)"#,
            None,
            |_| {},
        )
        .await;
        let past = Instant::now() - ms(1);
        let (reply, answer) = oneshot::channel();
        p.handle
            .jobs
            .try_send(Job::Hook {
                session_id: "s".into(),
                event: text("a"),
                deadline: past,
                started: Arc::default(),
                reply,
            })
            .unwrap();
        assert!(matches!(answer.await.unwrap(), Err(Fault::Timeout)));
        let (reply, answer) = oneshot::channel();
        p.handle
            .jobs
            .try_send(Job::Tool {
                session_id: None,
                name: "n".into(),
                input: serde_json::json!({}),
                deadline: past,
                reply,
            })
            .unwrap();
        assert_eq!(answer.await.unwrap(), tool_timeout());
        assert_eq!(p.handle.tool("n", serde_json::json!({})).await.text, "0");
    }

    #[tokio::test]
    async fn a_full_queue_is_a_fault() {
        let p = start(
            r#"h7.on("assistant_text", function() end)
               h7.command("block", function() test_block(400) end)"#,
            None,
            |_| {},
        )
        .await;
        let blocker = Arc::clone(&p.handle);
        tokio::spawn(async move { blocker.command("s", "block", "").await });
        // The thread is now inside a poll that does not return: nothing leaves the queue.
        tokio::time::sleep(ms(100)).await;
        let mut replies = Vec::new();
        for _ in 0..JOB_QUEUE {
            let (reply, answer) = oneshot::channel();
            let job = Job::Hook {
                session_id: "s".into(),
                event: text("a"),
                deadline: Instant::now() + Duration::from_secs(30),
                started: Arc::default(),
                reply,
            };
            p.handle.jobs.try_send(job).unwrap();
            replies.push(answer);
        }
        let result = p.handle.hook("s", text("a")).await;
        assert_eq!(result.event, Some(text("a")));
        assert_eq!(p.handle.faults(), 1);
        // Once the thread is back, the queued jobs are answered.
        for answer in replies {
            assert!(answer.await.is_ok());
        }
    }

    #[tokio::test]
    async fn a_hook_queued_behind_a_busy_thread_is_skipped_but_no_fault() {
        let p = start(
            r#"local seen = 0
               h7.on("assistant_text", function() seen = seen + 1 end)
               h7.command("block", function() test_block(300) end)
               h7.tool({ name = "seen", description = "seen", input_schema = { type = "object" } },
                       function() return tostring(seen) end)"#,
            None,
            |_| {},
        )
        .await;
        let blocker = Arc::clone(&p.handle);
        let blocked = tokio::spawn(async move { blocker.command("s", "block", "").await });
        // The thread is now inside a poll that does not return: the hooks wait in the queue for
        // longer than the hook budget, and the bus goes on without them.
        tokio::time::sleep(ms(50)).await;
        let hooks = (0..FAULT_LIMIT).map(|_| p.handle.hook("s", text("a")));
        for result in futures_util::future::join_all(hooks).await {
            assert_eq!(result.event, Some(text("a")));
        }
        blocked.await.unwrap().unwrap();
        // They never ran (a job past its deadline runs nothing), and none counted as a fault.
        assert_eq!(p.handle.tool("seen", serde_json::json!({})).await.text, "0");
        assert_eq!(p.handle.faults(), 0);
        assert!(p.handle.is_running());
        // A hook that starts and overruns still counts.
        let slow = start(
            r#"h7.on("assistant_text", function() test_block(300) end)"#,
            None,
            |_| {},
        )
        .await;
        let result = slow.handle.hook("s", text("a")).await;
        assert_eq!(result.event, Some(text("a")));
        assert_eq!(slow.handle.faults(), 1);
    }

    #[tokio::test]
    async fn a_topic_queued_behind_a_busy_thread_is_no_fault() {
        let p = start(
            r#"local seen = 0
               h7.on("memory_changed", function() seen = seen + 1 end)
               h7.command("block", function() test_block(300) end)
               h7.tool({ name = "seen", description = "seen", input_schema = { type = "object" } },
                       function() return tostring(seen) end)"#,
            None,
            |config| {
                config.grants = Grants::new(
                    "t",
                    &config.dir,
                    h7_protocol::plugin::PermissionSet {
                        memory: vec![h7_protocol::plugin::MemoryScope::Global],
                        ..Default::default()
                    },
                );
            },
        )
        .await;
        let blocker = Arc::clone(&p.handle);
        let blocked = tokio::spawn(async move { blocker.command("s", "block", "").await });
        // The thread is now inside a poll that does not return: the topics wait in the queue
        // for longer than the hook budget.
        tokio::time::sleep(ms(50)).await;
        let topic = ServerTopic::MemoryChanged(h7_server::memory::MemoryChange {
            scope: h7_protocol::plugin::MemoryScope::Global,
            project: None,
            session: None,
            key: "k".into(),
            deleted: false,
            by: None,
        });
        for _ in 0..FAULT_LIMIT {
            p.handle.topic(&topic);
        }
        blocked.await.unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let seen = p.handle.tool("seen", serde_json::json!({})).await.text;
            if seen == FAULT_LIMIT.to_string() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the topics did not all run: {seen}"
            );
            tokio::time::sleep(ms(10)).await;
        }
        assert_eq!(p.handle.faults(), 0);
        assert!(p.handle.is_running());
    }

    #[tokio::test]
    async fn the_watchdog_stops_an_unresponsive_plugin() {
        let p = start(
            r#"h7.command("block", function() test_block(300) end)"#,
            None,
            |c| c.budgets.unresponsive_after = ms(100),
        )
        .await;
        let _ = p.handle.command("s", "block", "").await;
        let mut health = p.handle.health();
        let stopped = tokio::time::timeout(
            Duration::from_secs(1),
            health.wait_for(|h| matches!(h, Health::Stopped(_))),
        )
        .await
        .expect("the watchdog fired")
        .unwrap()
        .clone();
        assert_eq!(stopped, Health::Stopped("unresponsive".into()));
    }

    #[derive(Default)]
    struct Hanging {
        dropped: Arc<AtomicBool>,
        calls: Mutex<Vec<String>>,
    }

    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl SessionActions for Hanging {
        async fn send(&self, _session_id: &str, text: String) -> Result<u64, SessionError> {
            self.calls.lock().unwrap().push(text);
            let _flag = SetOnDrop(Arc::clone(&self.dropped));
            std::future::pending::<()>().await;
            Ok(0)
        }

        fn notice(&self, _: &str, _: NoticeLevel, _: String) -> Result<(), SessionError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_host_panic_stops_the_plugin_and_drops_its_siblings() {
        let actions = Arc::new(Hanging::default());
        let dropped = Arc::clone(&actions.dropped);
        let link = SessionLink {
            runtime: tokio::runtime::Handle::current(),
            actions: actions.clone(),
        };
        let p = start(
            r#"h7.command("a", function(_, ctx) ctx.send("hang") end)
               h7.command("b", function() pcall(test_panic) end)"#,
            Some(link),
            |_| {},
        )
        .await;
        let a = Arc::clone(&p.handle);
        let a = tokio::spawn(async move { a.command("s", "a", "").await });
        // A is waiting on the server runtime.
        let started = Instant::now();
        while actions.calls.lock().unwrap().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(1));
            tokio::time::sleep(ms(10)).await;
        }
        let b = p.handle.command("s", "b", "").await;
        assert!(b.is_err(), "{b:?}");
        let mut health = p.handle.health();
        let stopped = tokio::time::timeout(
            Duration::from_secs(1),
            health.wait_for(|h| matches!(h, Health::Stopped(_))),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        let Health::Stopped(why) = stopped else {
            unreachable!()
        };
        assert!(why.starts_with("panicked: "), "{why}");
        assert!(a.await.unwrap().is_err());
        let started = Instant::now();
        while !dropped.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "the server-side task was not aborted"
            );
            tokio::time::sleep(ms(10)).await;
        }
    }
    static BUMPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// `test_globals` plus `test_bump()`, which counts in `BUMPS`.
    fn bump_globals(lua: &Lua) -> mlua::Result<()> {
        test_globals(lua)?;
        lua.globals().set(
            "test_bump",
            host_fn(lua, |_, (): ()| {
                BUMPS.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })?,
        )
    }

    const READ_N: &str = r#"h7.tool({ name = "n", description = "n", input_schema = { type = "object" } },
        function() return tostring(n) end)"#;

    async fn n_of(p: &Started) -> String {
        p.handle.tool("n", serde_json::json!({})).await.text
    }

    #[tokio::test]
    async fn timers_fire_and_cancel() {
        // Taken before the timer exists, so it bounds the ticks from above.
        let started = std::time::Instant::now();
        let p = start(
            &format!(
                r#"n = 0
                fired = 0
                local timer = h7.every(100, function() n = n + 1 end)
                h7.after(20, function() fired = 1 end)
                h7.command("cancel", function() timer:cancel() timer:cancel() end)
                h7.tool({{ name = "fired", description = "f", input_schema = {{ type = "object" }} }},
                    function() return tostring(fired) end)
                {READ_N}"#
            ),
            None,
            |_| {},
        )
        .await;
        // `n` is a global of the plugin's state: the tool reads it. A loaded
        // runner may fire late, never early: wait for three ticks, then check
        // that there were no more than the time allows.
        let count = loop {
            let count: u32 = n_of(&p).await.parse().unwrap();
            if count >= 3 {
                break count;
            }
            assert!(
                started.elapsed() < ms(10_000),
                "the timer fired {count} times"
            );
            tokio::time::sleep(ms(20)).await;
        };
        let most = started.elapsed().as_millis() / 100 + 1;
        assert!(u128::from(count) <= most, "{count} ticks, at most {most}");
        p.handle.command("s", "cancel", "").await.unwrap();
        let stopped = n_of(&p).await;
        tokio::time::sleep(ms(300)).await;
        assert_eq!(n_of(&p).await, stopped);
        assert_eq!(
            p.handle.tool("fired", serde_json::json!({})).await.text,
            "1"
        );
    }

    #[tokio::test]
    async fn timer_arguments_and_limit() {
        let p = start(
            r#"h7.tool({ name = "t", description = "t", input_schema = { type = "object" } }, function()
                    local out = {}
                    local function code(...) local ok, e = pcall(...) return ok and "ok" or e.code end
                    table.insert(out, code(h7.after, 0, function() end))
                    table.insert(out, code(h7.every, 50, function() end))
                    table.insert(out, code(h7.after, 10, "no"))
                    -- the one-shot above that fired is gone; fill up the rest
                    local made = 0
                    for _ = 1, 100 do
                        local ok = pcall(h7.every, 100000, function() end)
                        if not ok then break end
                        made += 1
                    end
                    table.insert(out, tostring(made))
                    table.insert(out, code(h7.every, 100000, function() end))
                    return table.concat(out, ",")
                end)"#,
            None,
            |_| {},
        )
        .await;
        let out = p.handle.tool("t", serde_json::json!({})).await.text;
        assert_eq!(
            out,
            "invalid_argument,invalid_argument,invalid_argument,64,limit"
        );
    }

    #[tokio::test]
    async fn a_raising_timer_counts_faults_and_stops_the_plugin() {
        let p = start(r#"h7.every(100, function() error("x") end)"#, None, |_| {}).await;
        let mut health = p.handle.health();
        let stopped = tokio::time::timeout(
            Duration::from_millis(1500),
            health.wait_for(|h| matches!(h, Health::Stopped(_))),
        )
        .await
        .expect("the plugin was stopped")
        .unwrap()
        .clone();
        let Health::Stopped(why) = stopped else {
            unreachable!()
        };
        assert!(why.starts_with("disabled after 5 faults: "), "{why}");
        assert_eq!(p.handle.faults(), 5);
    }

    #[tokio::test]
    async fn timers_end_with_the_plugin() {
        let p = start("h7.every(100, function() test_bump() end)", None, |c| {
            c.test_globals = Some(bump_globals)
        })
        .await;
        // However slow the machine, the timer ticks at least twice before the plugin stops.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while BUMPS.load(Ordering::SeqCst) < 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the timer never ticked twice"
            );
            tokio::time::sleep(ms(20)).await;
        }
        p.handle.stop().await;
        // `stop` gives up after `stop_grace`, and a starved thread may take longer to end:
        // count from when the thread has gone, not from when `stop` returned.
        let mut running = p.handle.running.clone();
        assert!(
            tokio::time::timeout(Duration::from_secs(10), running.wait_for(|up| !*up))
                .await
                .is_ok(),
            "the plugin thread never ended"
        );
        let at_stop = BUMPS.load(Ordering::SeqCst);
        tokio::time::sleep(ms(400)).await;
        assert_eq!(BUMPS.load(Ordering::SeqCst), at_stop);
    }

    #[tokio::test]
    async fn status_changed_calls_the_hook() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let p = start(
            r#"h7.command("go", function() h7.status_changed() h7.status_changed() end)"#,
            None,
            move |c| {
                c.status_dirty = Some(Arc::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                }));
            },
        )
        .await;
        p.handle.command("s", "go", "").await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
