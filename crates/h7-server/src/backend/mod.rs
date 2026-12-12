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
mod tree;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::AgentEvent;
use tokio::sync::mpsc;

/// The name H7's own MCP server (the plugin bridge) goes by in an agent's
/// configuration; tool names and kinds derive from it.
pub const H7_MCP_SERVER: &str = "h7";

/// What a backend needs to start a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub cwd: PathBuf,
    pub permission_mode: Option<String>,
}

/// What a session asks of its backend; defined in `h7-protocol` so that the
/// plugin host can name it too.
pub use h7_protocol::command::AgentCommand;

/// How the agent CLI starts `h7 mcp-bridge`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLaunch {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// What a backend can do, beyond running a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendInfo {
    pub name: &'static str,
    /// Whether the backend's agent can be given extra tools over MCP (used
    /// for plugin tools from Milestone 4).
    pub tool_injection: bool,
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
        }
    }

    /// How long the backend's process may take to exit after `Shutdown`
    /// before it is killed. A session waits this long, plus a margin, when
    /// it is closed.
    fn shutdown_grace(&self) -> Duration {
        process::DEFAULT_SHUTDOWN_GRACE
    }

    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle>;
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

#[cfg(test)]
mod tests {
    use super::*;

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
            }
        );
        assert_eq!(
            codex::CodexBackend::new().describe(),
            BackendInfo {
                name: "codex",
                tool_injection: true,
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
            }
        );
        assert_eq!(
            Plain.describe(),
            BackendInfo {
                name: "plain",
                tool_injection: false,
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
