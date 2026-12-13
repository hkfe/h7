//! The plugin host extension point. The server knows nothing of Luau: it
//! drives whatever implements [`PluginHost`] (the `h7-plugin` crate in the
//! `h7` binary, a stub in tests).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState};
use h7_protocol::methods::{Origin as Actor, SessionCreateParams, SessionInfo};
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

/// Why a turn message into a session that does not ask waits for the user
/// (see [`send_gate`]); snapshots keep it with the held turn.
pub use crate::snapshot::SendGate;

/// What [`send_gate`] decides for a turn message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// The target asks before it acts (or the user sent it): nothing to say.
    Open,
    /// Delivered without asking although the target does not ask; the
    /// session says so once per sender and mode, with this reason.
    Unasked(String),
    /// Held for the user's approval.
    Held(SendGate),
}

/// The provenance facts [`send_gate`] reads about a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub creator: Actor,
    pub mode_origin: Actor,
}

/// Rule P2 of the non-asking-mode policy: may a turn message from `sender`
/// run in a session whose agent, in `mode` (`None`: `default`), may not ask
/// first? Pure: the caller evaluates it at dispatch, with the mode of that
/// moment. `target` is the session's provenance; `sender_creator` the
/// creator of a sending session; `allowed` the user's `allow_modes` of a
/// plugin; `trust_unasked` the user's `[tunnel] trust_unasked`.
///
/// A plugin's message runs without asking if the plugin created the session
/// and the user set the mode, if the plugin set the mode under its grant, or
/// if the user granted the plugin the mode. A session's message runs if both
/// sessions were created by one plugin whose message would run, or if the
/// user trusts sessions with each other. The user's own message always runs.
pub fn send_gate(
    backend: &BackendInfo,
    mode: Option<&str>,
    target: &Provenance,
    sender: &Actor,
    sender_creator: Option<&Actor>,
    allowed: &dyn Fn(&str) -> Vec<String>,
    trust_unasked: bool,
) -> Gate {
    let mode = mode.unwrap_or("default");
    if backend.asking_modes.contains(&mode) {
        return Gate::Open;
    }
    let plugin_row = |plugin: &str| -> Option<String> {
        let own = matches!(&target.creator, Actor::Plugin(p) if p == plugin);
        if own && target.mode_origin.is_user() {
            return Some("you chose this mode".to_owned());
        }
        if granted_mode(&allowed(plugin), mode) {
            return Some("granted in config.toml".to_owned());
        }
        None
    };
    let why = match sender {
        Actor::User => return Gate::Open,
        Actor::Plugin(plugin) => plugin_row(plugin),
        Actor::Session(_) if trust_unasked => Some("[tunnel] trust_unasked is set".to_owned()),
        Actor::Session(_) => match (sender_creator, &target.creator) {
            (Some(Actor::Plugin(a)), Actor::Plugin(b)) if a == b => plugin_row(a),
            _ => None,
        },
    };
    match why {
        Some(why) => Gate::Unasked(why),
        None => Gate::Held(SendGate {
            origin: sender.clone(),
            reason: format!(
                "{} does not ask before it acts in permission mode `{mode}`",
                backend.name
            ),
        }),
    }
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

    /// [`Self::send`] of `plugin`'s message: into a session whose agent does
    /// not ask, it may be held for the user (see [`send_gate`]).
    async fn send_from(
        &self,
        _plugin: &str,
        session_id: &str,
        text: String,
    ) -> Result<u64, SessionError> {
        self.send(session_id, text).await
    }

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
    /// AgentTunnel's router (`h7.tunnel.*`), when the server has one.
    fn tunnel(&self) -> Option<Arc<crate::tunnel::Tunnel>> {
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
    /// The theme `config.toml` picks, if it names one.
    fn theme(&self) -> Option<String> {
        None
    }
    /// Writes `theme = "<name>"` into `config.toml`; every window redraws with it.
    fn set_theme(&self, _name: &str) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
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

    async fn send_from(
        &self,
        plugin: &str,
        session_id: &str,
        text: String,
    ) -> Result<u64, SessionError> {
        let state = self.0.upgrade().ok_or(SessionError::ShuttingDown)?;
        state
            .sessions()
            .send_as(session_id, text, Actor::Plugin(plugin.to_owned()))
            .await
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
            .create_by(params, Actor::Plugin(plugin.to_owned()))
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
        Ok(self
            .state()?
            .sessions()
            .relay_as(from, to, text, Actor::Plugin(plugin.to_owned()))
            .await?)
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

    fn tunnel(&self) -> Option<Arc<crate::tunnel::Tunnel>> {
        let state = self.0.upgrade()?;
        Some(Arc::clone(state.sessions().tunnel()))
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

    fn theme(&self) -> Option<String> {
        self.0.upgrade()?.config().theme()
    }

    fn set_theme(&self, name: &str) -> Result<(), CoreError> {
        self.state()?
            .config()
            .set_theme(name)
            .map_err(|e| CoreError::Invalid(e.to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;

    const ASKS: &[&str] = &["default", "plan"];

    fn backend() -> BackendInfo {
        BackendInfo {
            name: "claude",
            tool_injection: true,
            gate_tools: false,
            models: &[],
            modes: &[],
            asking_modes: ASKS,
            resumable: false,
        }
    }

    fn plugin(name: &str) -> Actor {
        Actor::Plugin(name.to_owned())
    }

    fn session(id: &str) -> Actor {
        Actor::Session(id.to_owned())
    }

    fn made(creator: Actor, mode_origin: Actor) -> Provenance {
        Provenance {
            creator,
            mode_origin,
        }
    }

    fn gate(
        mode: &str,
        target: &Provenance,
        sender: &Actor,
        sender_creator: Option<&Actor>,
        granted: &[&str],
        trust: bool,
    ) -> Gate {
        let granted: Vec<String> = granted.iter().map(|g| (*g).to_owned()).collect();
        let allowed = move |_: &str| granted.clone();
        send_gate(
            &backend(),
            Some(mode),
            target,
            sender,
            sender_creator,
            &allowed,
            trust,
        )
    }

    fn held(gate: &Gate) -> bool {
        matches!(gate, Gate::Held(_))
    }

    #[test]
    fn a_mode_that_asks_never_holds() {
        let user_made = made(Actor::User, Actor::User);
        for sender in [plugin("p"), session("s")] {
            assert_eq!(
                gate("plan", &user_made, &sender, None, &[], false),
                Gate::Open
            );
        }
        assert_eq!(
            send_gate(
                &backend(),
                None,
                &user_made,
                &plugin("p"),
                None,
                &|_| Vec::new(),
                false
            ),
            Gate::Open,
            "no mode is the default"
        );
    }

    #[test]
    fn the_users_own_message_always_runs() {
        let user_made = made(Actor::User, Actor::User);
        assert_eq!(
            gate(
                "bypassPermissions",
                &user_made,
                &Actor::User,
                None,
                &[],
                false
            ),
            Gate::Open
        );
    }

    #[test]
    fn a_plugin_runs_unasked_in_its_own_session_whose_mode_the_user_set() {
        let mode = "bypassPermissions";
        let own = made(plugin("p"), Actor::User);
        assert_eq!(
            gate(mode, &own, &plugin("p"), None, &[], false),
            Gate::Unasked("you chose this mode".into())
        );
        // Another plugin's session, or a session the user made: held.
        assert!(held(&gate(mode, &own, &plugin("q"), None, &[], false)));
        let user_made = made(Actor::User, Actor::User);
        let Gate::Held(why) = gate(mode, &user_made, &plugin("p"), None, &[], false) else {
            panic!("not held");
        };
        assert_eq!(why.origin, plugin("p"));
        assert!(why.reason.contains("bypassPermissions"), "{}", why.reason);
    }

    #[test]
    fn a_plugin_granted_the_mode_runs_unasked() {
        let user_made = made(Actor::User, Actor::User);
        assert_eq!(
            gate(
                "acceptEdits",
                &user_made,
                &plugin("p"),
                None,
                &["acceptEdits"],
                false
            ),
            Gate::Unasked("granted in config.toml".into())
        );
        // A bypass grant counts for the other backend's bypass name.
        assert!(!held(&gate(
            "full-access",
            &user_made,
            &plugin("p"),
            None,
            &["bypassPermissions"],
            false
        )));
        // The plugin set the mode itself under its grant.
        let set_by_plugin = made(plugin("p"), plugin("p"));
        assert!(!held(&gate(
            "acceptEdits",
            &set_by_plugin,
            &plugin("p"),
            None,
            &["acceptEdits"],
            false
        )));
        // The grant was taken back since: held.
        assert!(held(&gate(
            "acceptEdits",
            &set_by_plugin,
            &plugin("p"),
            None,
            &[],
            false
        )));
    }

    #[test]
    fn sessions_of_one_plugin_talk_unasked_when_the_plugin_would() {
        let mode = "bypassPermissions";
        let target = made(plugin("p"), Actor::User);
        let p = plugin("p");
        assert!(!held(&gate(
            mode,
            &target,
            &session("s"),
            Some(&p),
            &[],
            false
        )));
        // A session another plugin made, or the user made, does not.
        assert!(held(&gate(
            mode,
            &target,
            &session("s"),
            Some(&plugin("q")),
            &[],
            false
        )));
        assert!(held(&gate(
            mode,
            &target,
            &session("s"),
            Some(&Actor::User),
            &[],
            false
        )));
        // Two sessions the user made: the user did not pair them.
        let user_made = made(Actor::User, Actor::User);
        assert!(held(&gate(
            mode,
            &user_made,
            &session("s"),
            Some(&Actor::User),
            &[],
            false
        )));
        // Unless the user trusts sessions with each other.
        assert_eq!(
            gate(
                mode,
                &user_made,
                &session("s"),
                Some(&Actor::User),
                &[],
                true
            ),
            Gate::Unasked("[tunnel] trust_unasked is set".into())
        );
    }
}
