//! The plugin host extension point. The server knows nothing of Luau: it
//! drives whatever implements [`PluginHost`] (the `h7-plugin` crate in the
//! `h7` binary, a stub in tests).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState};
use h7_protocol::methods::{SessionCreateParams, SessionInfo};
use h7_protocol::plugin::{
    ALLOW_MODES, CommandInfo, KeyBinding, PermissionSet, PluginInfo, SettingInfo, StatusSegment,
    ToolCallResult, ToolInfo,
};
use h7_protocol::ui::{Block, PanelSpec, UiEvent};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use crate::backend::BackendInfo;
use crate::bus::{Interceptor, ServerTopic};
use crate::memory::{MemoryError, MemoryStore};
use crate::session::{LabelChanges, SessionError, WaitFor, WaitOutcome};
use crate::state::WeakState;
use crate::ui::UiHub;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("unknown command: /{0}")]
    UnknownCommand(String),
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Failed(String),
    /// An approval for permissions that differ from the plugin's manifest now.
    #[error("{0}")]
    Stale(String),
    /// A reload without `force` of a plugin that is busy: what it is busy with.
    #[error("plugin {plugin} is busy: {} (reload with --force to cancel and reload now)", .running.join(", "))]
    Busy {
        plugin: String,
        running: Vec<String>,
    },
}

/// How a reload treats a plugin that has running tasks or in-flight calls (the reload guard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadMode {
    /// Reload now, cancelling the tasks (`--force`, installs, removals).
    Force,
    /// Refuse with [`PluginError::Busy`] (`h7 plugin reload` without `--force`).
    Refuse,
    /// Wait for the tasks to end, at most 10 minutes, then reload (a file changed).
    WhenIdle,
}

/// Why a core action a plugin asked for failed.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Memory(#[from] MemoryError),
    #[error("{0}")]
    Invalid(String),
    /// Something plugins may never do, whatever their grants.
    #[error("{0}")]
    Denied(String),
    #[error("not available in this server")]
    Unavailable,
}

/// The modes whose agents never ask, by backend: Claude Code's and Codex's
/// names for the same thing. A grant of one is a grant of the other.
const BYPASS_MODES: [&str; 2] = ["bypassPermissions", "full-access"];

/// Whether `mode` is open to a plugin whose user granted it `granted`
/// (`[plugins.<name>] allow_modes` in `config.toml`, see
/// [`SessionActions::allowed_modes`]).
fn granted_mode(granted: &[String], mode: &str) -> bool {
    granted.iter().any(|g| g == mode)
        || (BYPASS_MODES.contains(&mode)
            && granted.iter().any(|g| BYPASS_MODES.contains(&g.as_str())))
}

/// Whether a plugin may use `mode` only through the user's grant: it is not
/// one of `backend`'s asking modes but `granted` lists it. The caller says
/// so (see [`granted_notice`]).
pub fn needs_grant(backend: &BackendInfo, mode: Option<&str>, granted: &[String]) -> bool {
    let mode = mode.unwrap_or("default");
    !backend.asking_modes.contains(&mode) && granted_mode(granted, mode)
}

/// The notice for a session `plugin` started in `mode` through the user's
/// grant: `dispatch started a session in bypass (granted in config.toml)`.
pub fn granted_notice(plugin: &str, mode: &str) -> String {
    let mode = if BYPASS_MODES.contains(&mode) {
        "bypass".to_owned()
    } else {
        format!("permission mode `{mode}`")
    };
    format!("{plugin} started a session in {mode} (granted in config.toml)")
}

/// Refuses `mode` (`None`: the session's default) unless `backend` lists it
/// among its [`BackendInfo::asking_modes`], or the user granted it to the
/// plugin (`granted`, from [`SessionActions::allowed_modes`]). A plugin can neither start a
/// session in another mode nor switch one to it: with `send` it could then
/// have the agent edit files or run commands without the user's approval,
/// beyond its own grants. Only the user picks those modes, with `/permissions` or
/// `--permission-mode`. An allow-list, compared exactly: a mode a backend adds
/// later stays closed to plugins until the backend says it asks.
pub fn refuse_unasked_mode(
    backend: &BackendInfo,
    mode: Option<&str>,
    granted: &[String],
) -> Result<(), CoreError> {
    let mode = mode.unwrap_or("default");
    if backend.asking_modes.contains(&mode) || granted_mode(granted, mode) {
        return Ok(());
    }
    Err(CoreError::Denied(format!(
        "in permission mode `{mode}` {} does not ask before it acts: only the user can pick it \
         (/permissions or --permission-mode), not a plugin (plugins may use: {})",
        backend.name,
        list_or_none(backend.asking_modes)
    )))
}

/// Refuses to send a plugin's message into session `id` if it runs in a mode
/// in which its agent does not ask (see [`refuse_unasked_mode`]): the user
/// chose that mode for their own messages, not for a plugin's, unless they
/// granted it to the plugin (`granted`).
pub fn refuse_unasked_session(
    actions: &dyn SessionActions,
    id: &str,
    granted: &[String],
) -> Result<(), CoreError> {
    let backend = actions.backend_info(id)?;
    let mode = actions
        .list()
        .into_iter()
        .find(|s| s.id == id)
        .and_then(|s| s.mode);
    let mode = mode.as_deref().unwrap_or("default");
    if backend.asking_modes.contains(&mode) || granted_mode(granted, mode) {
        return Ok(());
    }
    Err(CoreError::Denied(format!(
        "session {id} runs in permission mode `{mode}`, in which {} does not ask before \
         it acts: plugins cannot send to it",
        backend.name
    )))
}

fn list_or_none(modes: &[&str]) -> String {
    if modes.is_empty() {
        "none".into()
    } else {
        modes.join(", ")
    }
}

/// The argument of `h7.status` functions.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct StatusCx {
    pub session: String,
    pub state: SessionState,
    pub model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
    /// The session's working directory.
    pub cwd: PathBuf,
}

/// What plugins may do to sessions. Implemented by the server over a weak `ServerState`.
#[async_trait::async_trait]
pub trait SessionActions: Send + Sync {
    async fn send(&self, session_id: &str, text: String) -> Result<u64, SessionError>;
    fn notice(
        &self,
        session_id: &str,
        level: NoticeLevel,
        text: String,
    ) -> Result<(), SessionError>;

    // The core actions below default to "not available", so a host that does
    // not need them (or a test double) implements only `send` and `notice`.

    /// Starts a session for `plugin`; returns its id.
    async fn create(
        &self,
        _plugin: &str,
        _params: SessionCreateParams,
    ) -> Result<String, CoreError> {
        Err(CoreError::Unavailable)
    }
    fn list(&self) -> Vec<SessionInfo> {
        Vec::new()
    }
    fn backend_info(&self, _id: &str) -> Result<BackendInfo, CoreError> {
        Err(CoreError::Unavailable)
    }
    /// What backend `name` can do, if the server has it.
    fn backend(&self, _name: &str) -> Option<BackendInfo> {
        None
    }
    /// Delivers `text` from session `from` to session `to` for `plugin`;
    /// returns the turn it starts.
    async fn relay(
        &self,
        _plugin: &str,
        _from: &str,
        _to: &str,
        _text: String,
    ) -> Result<u64, CoreError> {
        Err(CoreError::Unavailable)
    }
    async fn interrupt(&self, _id: &str) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
    }
    async fn close(&self, _id: &str) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
    }
    fn history(
        &self,
        _id: &str,
        _from_seq: u64,
        _limit: usize,
    ) -> Result<Vec<(u64, AgentEvent)>, CoreError> {
        Err(CoreError::Unavailable)
    }
    async fn wait(
        &self,
        _id: &str,
        _until: WaitFor,
        _timeout: Duration,
    ) -> Result<WaitOutcome, CoreError> {
        Err(CoreError::Unavailable)
    }
    /// Queues `text` as context for the session's next user message.
    fn attach(&self, _id: &str, _from: &str, _text: String) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
    }
    async fn set_model(&self, _id: &str, _model: String) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
    }
    fn project_root(&self, _id: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unavailable)
    }
    /// Sets (`Some`) and removes (`None`) labels of a session, all or nothing;
    /// returns all its labels after the change.
    fn label(
        &self,
        _id: &str,
        _changes: LabelChanges,
    ) -> Result<BTreeMap<String, String>, CoreError> {
        Err(CoreError::Unavailable)
    }
    fn memory(&self) -> Option<Arc<MemoryStore>> {
        None
    }
    fn topics(&self) -> Option<broadcast::Receiver<ServerTopic>> {
        None
    }
    /// The configured value of a plugin setting, if one is set.
    fn setting(&self, _plugin: &str, _key: &str) -> Option<Value> {
        None
    }
    /// The permission modes that never ask which the user lets `plugin`
    /// use anyway: `allow_modes = ["bypassPermissions"]` in its
    /// `[plugins.<name>]` table of `config.toml`. Only the user writes it:
    /// no plugin can declare or set that key (`ALLOW_MODES`).
    fn allowed_modes(&self, plugin: &str) -> Vec<String> {
        match self.setting(plugin, ALLOW_MODES) {
            Some(Value::Array(modes)) => modes
                .into_iter()
                .filter_map(|mode| mode.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }
    /// The UI hub, when the server has one.
    fn ui(&self) -> Option<UiHub> {
        None
    }
    /// Records `AgentEvent::Custom` from `plugin` in the session; returns its seq.
    async fn emit(
        &self,
        _session_id: &str,
        _plugin: &str,
        _name: &str,
        _data: Value,
    ) -> Result<u64, SessionError> {
        Err(SessionError::ShuttingDown)
    }
    /// Does an OS action for `plugin` (`h7.os`) where the user is; see `os_bridge`.
    async fn os(&self, _plugin: &str, _op: h7_protocol::os::OsOp) -> h7_protocol::os::OsResult {
        h7_protocol::os::OsResult::fail(h7_protocol::os::reason::UNSUPPORTED)
    }
}

/// Who acted: the window (when the request came from one) and its session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    pub client: Option<u64>,
    pub session: Option<String>,
}

/// The arguments of a plugin command: the raw text for plain commands, the
/// parsed table for commands with declared arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandArgs {
    Text(String),
    Declared(serde_json::Map<String, serde_json::Value>),
}

#[async_trait::async_trait]
pub trait PluginHost: Send + Sync {
    /// Loads every enabled plugin; returns when each has loaded or failed. Called once.
    async fn start(&self, actions: Arc<dyn SessionActions>);
    /// Stops every plugin. Called once, after the sessions are closed.
    async fn stop(&self);
    /// The chain of `h7.on` hooks, added to the bus once at server start.
    fn interceptor(&self) -> Arc<dyn Interceptor>;
    fn commands(&self) -> Vec<CommandInfo>;
    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        client: Option<u64>,
    ) -> Result<(), PluginError>;
    /// A widget event for `panel`, run by its owning plugin.
    async fn ui_event(
        &self,
        _origin: &Origin,
        panel: &PanelSpec,
        _event: UiEvent,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotFound(panel.plugin.clone()))
    }
    /// The plugin's formatter for its custom event `name`; None without one, or when it failed.
    async fn format(&self, _plugin: &str, _name: &str, _data: &Value) -> Option<Block> {
        None
    }
    /// Key bindings declared by plugins.
    fn keys(&self) -> Vec<KeyBinding> {
        Vec::new()
    }
    /// Candidates for a `string` or `rest` argument, asked of the command's plugin.
    async fn complete(
        &self,
        _session_id: &str,
        _command: &str,
        _arg: &str,
        _prefix: &str,
    ) -> Vec<String> {
        Vec::new()
    }
    fn tools(&self) -> Vec<ToolInfo>;
    /// `session_id` is the session whose agent made the call, when known.
    /// An unknown name is an `is_error` result.
    async fn call_tool(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: serde_json::Value,
    ) -> ToolCallResult;
    /// The segments of every plugin with `h7.status`, in load order; a plugin returning nil has none.
    async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment>;
    fn list(&self) -> Vec<PluginInfo>;
    /// One plugin, or (None) every plugin, picking up new and removed directories.
    /// Running tasks are cancelled ([`ReloadMode::Force`]).
    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError>;
    /// [`reload`](Self::reload), with `mode` saying what happens to a busy plugin. A host
    /// without tasks reloads at once.
    async fn reload_with(
        &self,
        name: Option<&str>,
        _mode: ReloadMode,
    ) -> Result<Vec<PluginInfo>, PluginError> {
        self.reload(name).await
    }
    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError>;
    /// Changes value whenever commands, tools or status functions may have changed.
    fn changes(&self) -> watch::Receiver<u64>;
    /// Settings declared by plugins.
    fn settings(&self) -> Vec<SettingInfo> {
        Vec::new()
    }
    /// Grants or refuses the permissions a plugin asked for.
    async fn approve(
        &self,
        name: &str,
        _permissions: &PermissionSet,
        _approved: bool,
    ) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.to_string()))
    }
    /// Moves when a plugin asks for its status segments to be recomputed.
    fn status_dirty(&self) -> watch::Receiver<u64> {
        // A sender dropped at once: `changed()` fails, which the status driver treats as "never".
        watch::channel(0).1
    }
    /// The input-box hooks of the plugins (Task 14); `None`: no hooks.
    fn input_hooks(&self) -> Option<Arc<dyn crate::input::InputHooks>> {
        None
    }
    /// Plugin logs and dev mode (Tasks 4 and 5); `None`: not available.
    fn devtools(&self) -> Option<Arc<dyn crate::devtools::DevTools>> {
        None
    }
}

/// `SessionActions` over the server's state. Weak: the plugin host lives in
/// the state, so a strong reference would keep it alive for ever.
pub(crate) struct ServerActions(pub(crate) WeakState);

#[async_trait::async_trait]
impl SessionActions for ServerActions {
    async fn send(&self, session_id: &str, text: String) -> Result<u64, SessionError> {
        let state = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        state.sessions().send(session_id, text).await
    }

    fn notice(
        &self,
        session_id: &str,
        level: NoticeLevel,
        text: String,
    ) -> Result<(), SessionError> {
        let state = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        state.sessions().notice(session_id, level, text)
    }

    async fn create(&self, plugin: &str, params: SessionCreateParams) -> Result<String, CoreError> {
        let state = self.state()?;
        let granted = self.allowed_modes(plugin);
        let mode = params.permission_mode.clone();
        // An unknown backend is left to `create`, which names it.
        let backend = state.sessions().describe_backend(&params.backend);
        if let Some(backend) = &backend {
            refuse_unasked_mode(backend, mode.as_deref(), &granted)?;
        }
        let id = state
            .sessions()
            .create_by(
                params,
                h7_protocol::methods::Origin::Plugin(plugin.to_owned()),
            )
            .await?
            .session_id;
        if backend.is_some_and(|b| needs_grant(&b, mode.as_deref(), &granted)) {
            let text = granted_notice(plugin, mode.as_deref().unwrap_or("default"));
            tracing::warn!(plugin, session = %id, "{text}");
            // Said in the session too, where the user looks.
            let _ = state.sessions().notice(&id, NoticeLevel::Warn, text);
        }
        Ok(id)
    }

    fn list(&self) -> Vec<SessionInfo> {
        self.0
            .upgrade()
            .map(|state| state.sessions().list())
            .unwrap_or_default()
    }

    fn backend_info(&self, id: &str) -> Result<BackendInfo, CoreError> {
        Ok(self.state()?.sessions().backend_info(id)?)
    }

    fn backend(&self, name: &str) -> Option<BackendInfo> {
        self.0.upgrade()?.sessions().describe_backend(name)
    }

    async fn relay(
        &self,
        plugin: &str,
        from: &str,
        to: &str,
        text: String,
    ) -> Result<u64, CoreError> {
        refuse_unasked_session(self, to, &self.allowed_modes(plugin))?;
        Ok(self.state()?.sessions().relay(from, to, text).await?)
    }

    async fn interrupt(&self, id: &str) -> Result<(), CoreError> {
        Ok(self.state()?.sessions().interrupt(id).await?)
    }

    async fn close(&self, id: &str) -> Result<(), CoreError> {
        Ok(self.state()?.sessions().close(id).await?)
    }

    fn history(
        &self,
        id: &str,
        from_seq: u64,
        limit: usize,
    ) -> Result<Vec<(u64, AgentEvent)>, CoreError> {
        Ok(self.state()?.sessions().history(id, from_seq, limit)?)
    }

    async fn wait(
        &self,
        id: &str,
        until: WaitFor,
        timeout: Duration,
    ) -> Result<WaitOutcome, CoreError> {
        Ok(self.state()?.sessions().wait(id, until, timeout).await?)
    }

    fn attach(&self, id: &str, from: &str, text: String) -> Result<(), CoreError> {
        Ok(self.state()?.sessions().attach(id, from, text)?)
    }

    async fn set_model(&self, id: &str, model: String) -> Result<(), CoreError> {
        Ok(self.state()?.sessions().set_model(id, model).await?)
    }

    fn project_root(&self, id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.state()?.sessions().project_root(id)?)
    }

    fn label(
        &self,
        id: &str,
        changes: LabelChanges,
    ) -> Result<BTreeMap<String, String>, CoreError> {
        Ok(self.state()?.sessions().label(id, changes)?)
    }

    fn memory(&self) -> Option<Arc<MemoryStore>> {
        let state = self.0.upgrade()?;
        Some(Arc::clone(state.sessions().memory()))
    }

    fn topics(&self) -> Option<broadcast::Receiver<ServerTopic>> {
        let state = self.0.upgrade()?;
        Some(state.sessions().topics().subscribe())
    }

    fn setting(&self, plugin: &str, key: &str) -> Option<Value> {
        self.0.upgrade()?.config().plugin_value(plugin, key)
    }

    fn ui(&self) -> Option<UiHub> {
        self.0.upgrade().map(|state| state.ui().clone())
    }

    async fn emit(
        &self,
        session_id: &str,
        plugin: &str,
        name: &str,
        data: Value,
    ) -> Result<u64, SessionError> {
        let state = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        state
            .sessions()
            .emit_custom(session_id, plugin, name, data)
            .await
    }

    async fn os(&self, plugin: &str, op: h7_protocol::os::OsOp) -> h7_protocol::os::OsResult {
        match self.0.upgrade() {
            Some(state) => state.os().request(&state, plugin, op).await,
            None => h7_protocol::os::OsResult::fail(h7_protocol::os::reason::UNSUPPORTED),
        }
    }
}

impl ServerActions {
    fn state(&self) -> Result<crate::state::ServerState, SessionError> {
        self.0.upgrade().ok_or(SessionError::ShuttingDown)
    }
}
