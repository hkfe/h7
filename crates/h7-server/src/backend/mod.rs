//! The backend contract: an agent CLI driven through a command channel whose
//! output arrives as `AgentEvent`s, plus the registry of available backends.

pub mod claude;
pub mod fake;
pub mod process;
mod tree;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use h7_protocol::event::AgentEvent;
use tokio::sync::mpsc;

/// What a backend needs to start a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub cwd: PathBuf,
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendCommand {
    UserMessage(String),
    Interrupt,
    /// A client's answer to the backend's `ApprovalRequested { id, .. }`.
    Approval {
        id: String,
        approved: bool,
    },
    Shutdown,
}

/// A running backend session. Its `events` stream ends with `SessionExited`,
/// after which the backend closes the channel.
pub struct BackendHandle {
    pub commands: mpsc::Sender<BackendCommand>,
    pub events: mpsc::Receiver<AgentEvent>,
}

#[async_trait::async_trait]
pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;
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
