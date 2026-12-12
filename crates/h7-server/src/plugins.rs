//! The plugin host extension point. The server knows nothing of Luau: it
//! drives whatever implements [`PluginHost`] (the `h7-plugin` crate in the
//! `h7` binary, a stub in tests).

use std::sync::Arc;

use h7_protocol::event::{NoticeLevel, SessionState};
use h7_protocol::plugin::{
    CommandInfo, KeyBinding, PluginInfo, StatusSegment, ToolCallResult, ToolInfo,
};

use crate::bus::Interceptor;
use crate::session::SessionError;
use crate::state::WeakState;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("unknown command: /{0}")]
    UnknownCommand(String),
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Failed(String),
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
    /// An unknown name is an `is_error` result.
    async fn call_tool(&self, name: &str, input: serde_json::Value) -> ToolCallResult;
    /// The segments of every plugin with `h7.status`, in load order; a plugin returning nil has none.
    async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment>;
    fn list(&self) -> Vec<PluginInfo>;
    /// One plugin, or (None) every plugin, picking up new and removed directories.
    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError>;
    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError>;
    /// Changes value whenever commands, tools or status functions may have changed.
    fn changes(&self) -> tokio::sync::watch::Receiver<u64>;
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
}
