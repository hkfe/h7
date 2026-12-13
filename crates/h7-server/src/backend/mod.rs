//! The backend contract: an agent CLI driven through a command channel whose
//! output arrives as `AgentEvent`s, plus the registry of available backends.

pub mod claude;
pub mod codex;
pub mod conform;
pub mod fake;
#[cfg(test)]
mod kit;
pub mod process;
#[cfg(test)]
pub(crate) mod testing;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::AgentEvent;
use h7_protocol::paths;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber;

/// The name H7's own MCP server (the plugin bridge) goes by in an agent's
/// configuration; tool names and kinds derive from it.
pub const H7_MCP_SERVER: &str = "h7";

/// The environment variable that names a bridge's session.
pub const SESSION_ENV: &str = "H7_SESSION";
/// The environment variable that holds a bridge's token: the secret the
/// server takes the session of each `tool.call` from (see "Plugin tool gate"
/// in `session.rs`).
pub const BRIDGE_TOKEN_ENV: &str = "H7_BRIDGE_TOKEN";

use crate::plugins::PluginHost;
#[cfg(test)]
use crate::{
    bus::{AfterRecord, Interceptor},
    plugins::{CommandArgs, PluginError, SessionActions, StatusCx},
};
use h7_protocol::plugin::ToolCallResult;
#[cfg(test)]
use h7_protocol::plugin::{CommandInfo, PluginInfo, StatusSegment, ToolInfo};

/// What a backend needs to start a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// The id H7 gave the session; chosen before the spawn.
    pub session_id: String,
    pub cwd: PathBuf,
    pub permission_mode: Option<String>,
    /// The model to start with (a resumed session's saved model); `None`:
    /// the agent's default.
    pub model: Option<String>,
    /// The tools the session's agent is given; `None`: none.
    pub tools: Option<PluginTools>,
    /// A short instruction for the agent: who it is inside H7 and how to
    /// talk to other sessions (Claude: `--append-system-prompt`, Codex:
    /// `developerInstructions`).
    pub instructions: Option<String>,
}

/// The tools of a session: how its agent reaches them (`launch`, for a
/// backend that starts `h7 mcp-bridge` itself) and what runs them (for a
/// backend that is not a separate process, like the fake): the plugin host
/// for plugin tools, `builtins` for H7's own `h7_*` tools.
#[derive(Clone)]
pub struct PluginTools {
    pub launch: Option<McpLaunch>,
    pub host: Option<Arc<dyn PluginHost>>,
    pub builtins: Option<Arc<dyn ToolRunner>>,
}

/// Runs H7's built-in tools (AgentTunnel's `h7_*`) for a session's agent.
#[async_trait::async_trait]
pub trait ToolRunner: Send + Sync {
    async fn call_tool(&self, session_id: &str, name: &str, input: Value) -> ToolCallResult;
}

impl PluginTools {
    /// Runs tool `name` for session `session_id`: a built-in by `builtins`,
    /// anything else by the plugin host.
    pub async fn call(&self, session_id: &str, name: &str, input: Value) -> ToolCallResult {
        if crate::tunnel::tools::is_builtin(name) {
            if let Some(builtins) = &self.builtins {
                return builtins.call_tool(session_id, name, input).await;
            }
        } else if let Some(host) = &self.host {
            return host.call_tool(Some(session_id), name, input).await;
        }
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }
}

/// How long an agent CLI waits for one call to H7's bridge: an `h7_ask` or
/// `h7_wait` may hold a call for up to 30 minutes, plus a margin.
pub const BRIDGE_TOOL_TIMEOUT: Duration = Duration::from_secs(1900);

impl std::fmt::Debug for PluginTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginTools")
            .field("launch", &self.launch)
            .finish_non_exhaustive()
    }
}

/// What a session asks of its backend; defined in `h7-protocol` so that the
/// plugin host can name it too.
pub use h7_protocol::command::AgentCommand;

/// How the agent CLI starts `h7 mcp-bridge`.
#[derive(Clone, PartialEq, Eq)]
pub struct McpLaunch {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Leaves out the bridge token, so that it never reaches a log.
impl std::fmt::Debug for McpLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: Vec<(&str, &str)> = self
            .env
            .iter()
            .map(|(k, v)| {
                let v = if k == BRIDGE_TOKEN_ENV {
                    "<redacted>"
                } else {
                    v
                };
                (k.as_str(), v)
            })
            .collect();
        f.debug_struct("McpLaunch")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &env)
            .finish()
    }
}

impl McpLaunch {
    /// `<exe> mcp-bridge`, told which H7 home to connect to.
    pub fn bridge(exe: PathBuf) -> Self {
        McpLaunch {
            command: exe,
            args: vec!["mcp-bridge".into()],
            env: vec![("H7_HOME".into(), paths::home_dir().display().to_string())],
        }
    }

    /// The launch for one session: `H7_BRIDGE_TOKEN` is the secret the
    /// server knows the session's calls by, so it can gate them there;
    /// `H7_SESSION` names the session, for information only.
    pub fn for_session(&self, session_id: &str, token: &str) -> McpLaunch {
        let mut launch = self.clone();
        launch.env.push((SESSION_ENV.into(), session_id.into()));
        launch.env.push((BRIDGE_TOKEN_ENV.into(), token.into()));
        launch
    }

    /// The JSON Claude Code takes for `--mcp-config` (inline: no file to
    /// write or clean up).
    pub fn config_json(&self) -> String {
        let env: serde_json::Map<String, Value> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        json!({"mcpServers": {"h7": {
            "type": "stdio",
            "command": self.command.display().to_string(),
            "args": self.args,
            "env": env,
        }}})
        .to_string()
    }
}

/// What a backend can do, beyond running a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendInfo {
    pub name: &'static str,
    /// Whether the backend's agent can be given extra tools over MCP (used
    /// for plugin tools from Milestone 4).
    pub tool_injection: bool,
    /// Whether H7 itself asks for approval (an `ApprovalRequested` of kind
    /// `plugin` in the session) before it runs each plugin tool call the
    /// agent makes, instead of relying on the agent to ask first. True for
    /// an agent that may call an MCP tool without asking (Codex); false for
    /// one whose own permission prompt already reaches H7 as an approval
    /// (Claude Code's `can_use_tool`), where a second prompt would ask twice.
    pub gate_tools: bool,
    /// The model names the backend can switch to (empty: it cannot switch).
    pub models: &'static [&'static str],
    /// The mode names the backend can switch to (empty: it cannot switch).
    pub modes: &'static [&'static str],
    /// The permission modes in which the agent asks the user before it edits
    /// a file or runs a command. `default` stands for a session started with
    /// no mode. These are the only modes a plugin may start a session in,
    /// switch one to, or send a message into: in any other the agent would act
    /// on the plugin's words without asking anyone (empty: none).
    pub asking_modes: &'static [&'static str],
    /// Whether [`Backend::resume`] can bring a session back from its token.
    pub resumable: bool,
}

/// A running backend session. Its `events` stream ends with `SessionExited`,
/// after which the backend closes the channel.
pub struct BackendHandle {
    pub commands: mpsc::Sender<AgentCommand>,
    pub events: mpsc::Receiver<AgentEvent>,
}

#[async_trait::async_trait]
pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;

    /// What the backend can do. By default: its name, and no tool injection.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: self.name(),
            tool_injection: false,
            gate_tools: false,
            models: &[],
            modes: &[],
            asking_modes: &[],
            resumable: false,
        }
    }

    /// How long the backend's process may take to exit after `Shutdown`
    /// before it is killed. A session waits this long, plus a margin, when
    /// it is closed.
    fn shutdown_grace(&self) -> Duration {
        process::DEFAULT_SHUTDOWN_GRACE
    }

    /// Whether the backend's partial `AssistantText` (text deltas) are live
    /// only (never recorded, see `SessionUpdate::Live`). False by default:
    /// Codex's deltas have always been recorded and older clients stream
    /// from them. `ToolProgress` and partial `Reasoning` are live for every
    /// backend.
    fn live_text(&self) -> bool {
        false
    }

    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle>;

    /// Starts the agent again on the conversation named by `token` (the
    /// `backend_session_id` of its `SessionStarted`), with `config` as for
    /// `spawn`. Its `SessionStarted` carries the (possibly new) token. Startup
    /// events (`Raw`, notices) may come before it, and it may come only with
    /// the first turn (Claude Code announces its session then; see
    /// [`probe_resume`]).
    /// `Err(ResumeError::Lost)`: the agent no longer has that conversation,
    /// or the process ended before it could say; the caller starts the
    /// session fresh instead.
    async fn resume(
        &self,
        config: SessionConfig,
        token: &str,
    ) -> Result<BackendHandle, ResumeError> {
        let _ = (config, token);
        Err(ResumeError::Unsupported)
    }
}

/// Why [`Backend::resume`] did not bring a conversation back.
#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    #[error("this backend cannot resume sessions")]
    Unsupported,
    #[error("the agent no longer has conversation {0}")]
    Lost(String),
    #[error(transparent)]
    Spawn(#[from] anyhow::Error),
}

/// How long [`probe_resume`] watches a resumed agent before it takes the
/// resume to have worked.
pub const RESUME_PROBE: Duration = Duration::from_millis(1500);

/// Watches the first events of an agent started on conversation `token` for
/// at most `window`: if it exits before it announces its session, the resume
/// failed (`Lost`, with what it said logged); a `SessionStarted`, or silence
/// for the whole window, means it is running. The events seen are passed on,
/// in order, ahead of the rest.
///
/// For a CLI that only announces its session once it gets its first message
/// (Claude Code in streaming-input mode), the window is the only signal; a
/// CLI that rejects an unknown conversation does so at startup.
pub async fn probe_resume(
    handle: BackendHandle,
    token: &str,
    window: Duration,
) -> Result<BackendHandle, ResumeError> {
    let BackendHandle {
        commands,
        mut events,
    } = handle;
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + window;
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            // Quiet for the whole window: running.
            Err(_) => break,
            Ok(None) | Ok(Some(AgentEvent::SessionExited { .. })) => {
                let said: Vec<String> = seen
                    .iter()
                    .filter_map(|e| match e {
                        AgentEvent::BackendError { message } => Some(message.clone()),
                        _ => None,
                    })
                    .collect();
                tracing::info!(token, said = %said.join(" | "), "the agent could not resume");
                return Err(ResumeError::Lost(token.to_owned()));
            }
            Ok(Some(event)) => {
                let started = matches!(event, AgentEvent::SessionStarted { .. });
                seen.push(event);
                if started {
                    break;
                }
            }
        }
    }
    if seen.is_empty() {
        return Ok(BackendHandle { commands, events });
    }
    // Replays what was seen, then forwards the rest, through a channel of
    // the same capacity as the agent's own.
    let (tx, rx) = mpsc::channel(events.max_capacity().max(seen.len()));
    tokio::spawn(
        async move {
            for event in seen {
                if tx.send(event).await.is_err() {
                    return;
                }
            }
            while let Some(event) = events.recv().await {
                if tx.send(event).await.is_err() {
                    return;
                }
            }
        }
        .with_current_subscriber(),
    );
    Ok(BackendHandle {
        commands,
        events: rx,
    })
}

/// Backends by name.
#[derive(Default)]
pub struct BackendRegistry {
    backends: HashMap<String, Arc<dyn Backend>>,
}

impl BackendRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `backend` under its name, replacing any backend of the same name.
    pub fn register(&mut self, backend: Arc<dyn Backend>) {
        self.backends.insert(backend.name().to_string(), backend);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Backend>> {
        self.backends.get(name).cloned()
    }
}

/// A plugin host for backend and session tests: it offers the tools given
/// (`stub_host`: `echo` and `whoami`) and answers calls to `echo` (the input's
/// `text`), `whoami` (the session id the call carried) and `fail` (an error
/// result); nothing else.
#[cfg(test)]
pub(crate) fn stub_host_with(tools: Vec<ToolInfo>) -> Arc<dyn PluginHost> {
    Arc::new(StubHost {
        tools,
        changes: tokio::sync::watch::channel(0).0,
    })
}

#[cfg(test)]
pub(crate) fn stub_host() -> Arc<dyn PluginHost> {
    stub_host_with(vec![
        ToolInfo {
            name: "echo".into(),
            description: "Echoes its text".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
        ToolInfo {
            name: "whoami".into(),
            description: "Answers the session it was called from".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
    ])
}

#[cfg(test)]
struct StubHost {
    tools: Vec<ToolInfo>,
    changes: tokio::sync::watch::Sender<u64>,
}

#[cfg(test)]
struct PassThrough;

#[cfg(test)]
#[async_trait::async_trait]
impl Interceptor for PassThrough {
    async fn intercept(&self, _: &str, event: AgentEvent, _: &mut AfterRecord) -> Vec<AgentEvent> {
        vec![event]
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl PluginHost for StubHost {
    async fn start(&self, _: Arc<dyn SessionActions>) {}
    async fn stop(&self) {}
    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(PassThrough)
    }
    fn commands(&self) -> Vec<CommandInfo> {
        Vec::new()
    }
    async fn run_command(
        &self,
        _: &str,
        name: &str,
        _: CommandArgs,
        _: Option<u64>,
    ) -> Result<(), PluginError> {
        Err(PluginError::UnknownCommand(name.into()))
    }
    fn tools(&self) -> Vec<ToolInfo> {
        self.tools.clone()
    }
    async fn call_tool(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: serde_json::Value,
    ) -> ToolCallResult {
        match name {
            "whoami" => ToolCallResult {
                text: session_id.unwrap_or("none").into(),
                is_error: false,
            },
            "echo" => ToolCallResult {
                text: input["text"].as_str().unwrap_or("").into(),
                is_error: false,
            },
            "fail" => ToolCallResult {
                text: "nope".into(),
                is_error: true,
            },
            other => ToolCallResult {
                text: format!("unknown tool: {other}"),
                is_error: true,
            },
        }
    }
    async fn status(&self, _: &StatusCx) -> Vec<StatusSegment> {
        Vec::new()
    }
    fn list(&self) -> Vec<PluginInfo> {
        Vec::new()
    }
    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        match name {
            Some(name) => Err(PluginError::NotFound(name.into())),
            None => Ok(Vec::new()),
        }
    }
    async fn set_enabled(&self, name: &str, _: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.into()))
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::test_support::TempHome;

    #[test]
    fn the_bridge_launch_names_the_exe_and_the_home() {
        let _home = TempHome::new();
        let launch = McpLaunch::bridge(PathBuf::from("/bin/h7"));
        assert_eq!(launch.args, ["mcp-bridge"]);
        assert_eq!(
            launch.env,
            [(
                "H7_HOME".to_string(),
                paths::home_dir().display().to_string()
            )]
        );
        let config: Value = serde_json::from_str(&launch.config_json()).unwrap();
        assert_eq!(
            config,
            json!({"mcpServers": {"h7": {
                "type": "stdio", "command": "/bin/h7", "args": ["mcp-bridge"],
                "env": {"H7_HOME": paths::home_dir().display().to_string()}}}})
        );
    }

    #[test]
    fn a_session_launch_names_its_session() {
        let _home = TempHome::new();
        let base = McpLaunch::bridge(PathBuf::from("/bin/h7"));
        let launch = base.for_session("s1", "k1");
        assert_eq!(launch.command, base.command);
        assert_eq!(launch.args, base.args);
        assert_eq!(launch.env[..1], base.env[..]);
        assert_eq!(launch.env[1], ("H7_SESSION".to_string(), "s1".to_string()));
        assert_eq!(
            launch.env[2],
            ("H7_BRIDGE_TOKEN".to_string(), "k1".to_string())
        );
        let config: Value = serde_json::from_str(&launch.config_json()).unwrap();
        assert_eq!(config["mcpServers"]["h7"]["env"]["H7_SESSION"], "s1");
        assert_eq!(config["mcpServers"]["h7"]["env"]["H7_BRIDGE_TOKEN"], "k1");
    }

    #[test]
    fn a_launch_never_shows_its_token_in_debug_output() {
        let _home = TempHome::new();
        let launch = McpLaunch::bridge(PathBuf::from("/bin/h7")).for_session("s1", "secret-k1");
        let shown = format!("{launch:?}");
        assert!(!shown.contains("secret-k1"), "{shown}");
        assert!(
            shown.contains("H7_BRIDGE_TOKEN") && shown.contains("s1"),
            "{shown}"
        );
    }

    /// A backend that keeps the default description.
    struct Plain;

    #[async_trait::async_trait]
    impl Backend for Plain {
        fn name(&self) -> &'static str {
            "plain"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            anyhow::bail!("never spawned")
        }
    }

    #[test]
    fn backends_describe_themselves() {
        assert_eq!(
            claude::ClaudeBackend.describe(),
            BackendInfo {
                name: "claude",
                tool_injection: true,
                // Claude Code asks itself (`can_use_tool`); H7 asking too
                // would prompt twice.
                gate_tools: false,
                models: claude::MODELS,
                modes: claude::MODES,
                asking_modes: &["default", "plan"],
                resumable: true,
            }
        );
        assert_eq!(
            codex::CodexBackend::new().describe(),
            BackendInfo {
                name: "codex",
                tool_injection: true,
                // Codex may call an MCP tool without asking: H7 asks itself.
                gate_tools: true,
                // Nothing until Codex answers `model/list`.
                models: &[],
                modes: codex::MODES,
                // `default` is Codex's workspace-write sandbox, where it edits
                // and runs commands in its folder without asking.
                asking_modes: &["read-only", "plan"],
                // Persistent threads, resumed with `thread/resume`.
                resumable: true,
            }
        );
        assert_eq!(
            codex::CodexBackend::new().shutdown_grace(),
            Duration::from_secs(10)
        );
        assert_eq!(
            fake::FakeBackend.describe(),
            BackendInfo {
                name: "fake",
                tool_injection: true,
                gate_tools: false,
                models: &["fake-1", "fake-2"],
                modes: &["default", "plan"],
                asking_modes: &["default", "plan"],
                resumable: true,
            }
        );
        assert_eq!(
            Plain.describe(),
            BackendInfo {
                name: "plain",
                tool_injection: false,
                gate_tools: false,
                models: &[],
                modes: &[],
                asking_modes: &[],
                resumable: false,
            }
        );
        for grace in [
            claude::ClaudeBackend.shutdown_grace(),
            fake::FakeBackend.shutdown_grace(),
            Plain.shutdown_grace(),
        ] {
            assert_eq!(grace, process::DEFAULT_SHUTDOWN_GRACE);
        }
    }
}
