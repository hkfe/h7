//! The plugin host extension point. The server knows nothing of Luau: it
//! drives whatever implements [`PluginHost`] (the `h7-plugin` crate in the
//! `h7` binary, a stub in tests).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState};
use h7_protocol::methods::{SessionCreateParams, SessionInfo};
use h7_protocol::plugin::{
    CommandInfo, KeyBinding, PermissionSet, PluginInfo, SettingInfo, StatusSegment, ToolCallResult,
    ToolInfo,
};
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use crate::backend::BackendInfo;
use crate::bus::{Interceptor, ServerTopic};
use crate::memory::{MemoryError, MemoryStore};
use crate::session::{SessionError, WaitFor, WaitOutcome};
use crate::state::WeakState;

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

/// Permission modes in which a backend never asks for approval: Claude Code's
/// `bypassPermissions` and `dontAsk`, Codex's `full-access` (approval policy
/// `never`). A plugin can neither switch a session to one nor start a session
/// in one: with `send` it could then have the agent run anything without the
/// user's approval, beyond its own `exec` grant. Only the user picks them, with
/// `/mode` or `--permission-mode`.
pub const UNPROMPTED_MODES: &[&str] = &["bypassPermissions", "dontAsk", "full-access"];

/// Refuses `mode` if it is one of [`UNPROMPTED_MODES`] (compared ignoring case).
pub fn refuse_unprompted_mode(mode: &str) -> Result<(), CoreError> {
    if UNPROMPTED_MODES
        .iter()
        .any(|m| m.eq_ignore_ascii_case(mode))
    {
        return Err(CoreError::Denied(format!(
            "permission mode `{mode}` never asks for approval: only the user can pick it \
             (/mode or --permission-mode), not a plugin"
        )));
    }
    Ok(())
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

    /// Starts a session; returns its id.
    async fn create(&self, _params: SessionCreateParams) -> Result<String, CoreError> {
        Err(CoreError::Unavailable)
    }
    fn list(&self) -> Vec<SessionInfo> {
        Vec::new()
    }
    fn backend_info(&self, _id: &str) -> Result<BackendInfo, CoreError> {
        Err(CoreError::Unavailable)
    }
    /// Delivers `text` from session `from` to session `to`; returns the turn it starts.
    async fn relay(&self, _from: &str, _to: &str, _text: String) -> Result<u64, CoreError> {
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
    async fn set_mode(&self, _id: &str, _mode: String) -> Result<(), CoreError> {
        Err(CoreError::Unavailable)
    }
    fn project_root(&self, _id: &str) -> Result<PathBuf, CoreError> {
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
    ) -> Result<(), PluginError>;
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
    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError>;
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

    async fn create(&self, params: SessionCreateParams) -> Result<String, CoreError> {
        if let Some(mode) = &params.permission_mode {
            refuse_unprompted_mode(mode)?;
        }
        let state = self.state()?;
        Ok(state.sessions().create(params).await?.session_id)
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

    async fn relay(&self, from: &str, to: &str, text: String) -> Result<u64, CoreError> {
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

    async fn set_mode(&self, id: &str, mode: String) -> Result<(), CoreError> {
        refuse_unprompted_mode(&mode)?;
        Ok(self.state()?.sessions().set_mode(id, mode).await?)
    }

    fn project_root(&self, id: &str) -> Result<PathBuf, CoreError> {
        Ok(self.state()?.sessions().project_root(id)?)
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
}

impl ServerActions {
    fn state(&self) -> Result<crate::state::ServerState, SessionError> {
        self.0.upgrade().ok_or(SessionError::ShuttingDown)
    }
}
