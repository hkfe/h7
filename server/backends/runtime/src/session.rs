//! The session vocabulary shared by every backend: how a session starts,
//! what H7 sends it, what it reports, and the traits backends implement.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{
    AccountEnvError, Approval, Backend, BackendEvent, BackendManifest, EventBody, Image, Limits,
    Precheck,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::codes;
use crate::launch::LaunchSpec;
use crate::rpc::{RpcOutbox, Sent};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A secret the child gets in its environment: the variable and the vault
/// name. Never the value (spec 8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretEnv {
    pub env: String,
    pub secret: String,
}

/// The variable the child reads its MCP session token from. The token
/// never goes on its command line, where other local users could read it.
pub const MCP_TOKEN_ENV: &str = "H7_MCP_TOKEN";

/// H7's MCP endpoint for one backend session (plugin API v3 14.1): the
/// thread's URL and the session's own bearer token. No `Debug` of the
/// token: it is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct McpServer {
    pub url: String,
    pub token: String,
}

impl McpServer {
    /// The name the agent gives the server: its tools are
    /// `mcp__h7__<plugin>_<tool>`.
    pub const NAME: &'static str = "h7";
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("url", &self.url)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// Everything needed to start (or resume) one backend session. Holds no
/// stored secret: `env` is for plain settings, `secrets` names vault
/// entries. `mcp` holds a token that lives only as long as the session, so
/// it is never written: the host opens a new session at each start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionStart {
    pub backend: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub program: Option<PathBuf>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// The login to run as, named in the H7 config. Unset: the backend's
    /// default login. Its variables come in `env`.
    #[serde(default)]
    pub account: Option<String>,
    /// The backend's own session id to resume.
    #[serde(default)]
    pub resume: Option<String>,
    /// Resume as a new session that starts from `resume` (a fork).
    #[serde(default)]
    pub fork: bool,
    /// How full the resumed chat's context was.
    #[serde(default)]
    pub context_tokens: u64,
    /// Extra arguments (an ACP agent's own command line).
    #[serde(default)]
    pub args: Vec<String>,
    /// Variables to set (`Some`) or remove (`None`) in the child.
    #[serde(default)]
    pub env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub secrets: Vec<SecretEnv>,
    /// H7's MCP endpoint, for a backend that takes plugin tools over MCP.
    /// The child gets the token in [`MCP_TOKEN_ENV`].
    #[serde(skip)]
    pub mcp: Option<McpServer>,
}

impl SessionStart {
    pub fn new(backend: impl Into<String>, cwd: impl Into<PathBuf>) -> SessionStart {
        SessionStart {
            backend: backend.into(),
            cwd: cwd.into(),
            program: None,
            model: None,
            mode: None,
            effort: None,
            account: None,
            resume: None,
            fork: false,
            context_tokens: 0,
            args: Vec::new(),
            env: BTreeMap::new(),
            secrets: Vec::new(),
            mcp: None,
        }
    }

    /// This start on the added account that lives in `folder`, and the names
    /// of the variables it goes without: `BackendManifest::account_env`, and
    /// no vault secret in a variable that belongs to the account. `inherited`
    /// are the names in the server's environment.
    pub fn on_account<N: AsRef<OsStr>>(
        &self,
        manifest: &BackendManifest,
        folder: &Path,
        inherited: impl IntoIterator<Item = N>,
    ) -> Result<(SessionStart, Vec<String>), AccountEnvError> {
        let made = manifest.account_env(folder, inherited, &self.env)?;
        let mut left_out = made.left_out;
        let mut start = self.clone();
        start.env = made.env;
        // Secrets are put in last, so one of these would win over the folder.
        start.secrets.retain(|secret| {
            let taken = manifest
                .accounts
                .as_ref()
                .is_some_and(|a| a.governs(&secret.env));
            if taken {
                left_out.push(secret.env.clone());
            }
            !taken
        });
        left_out.sort();
        left_out.dedup();
        Ok((start, left_out))
    }

    /// The route this session runs: its backend, model and account.
    pub fn route(&self) -> SessionRoute {
        // An added account's id is `<backend>.<account>`.
        let (backend, account) = match self.backend.split_once('.') {
            Some((backend, account)) => (backend, Some(account.to_owned())),
            None => (self.backend.as_str(), self.account.clone()),
        };
        SessionRoute {
            backend: backend.to_owned(),
            model: self.model.clone(),
            account,
        }
    }
}

/// What runs a session's turns: the backend, the model (unset: the
/// backend's default) and the account (unset: the default login). The
/// codec stamps it on the entries the session writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRoute {
    pub backend: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub account: Option<String>,
}

/// What the thread sends its backend session.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    User {
        text: String,
        images: Vec<Image>,
    },
    /// The answer to an `ApprovalNeeded`; `mode` switches the session's mode
    /// when it allows (leaving plan mode).
    Approval {
        request_id: String,
        approval: Approval,
        mode: Option<String>,
    },
    /// The answer to a `ToolPrecheck`.
    Precheck {
        request_id: String,
        precheck: Precheck,
    },
    /// The answers to a `Question`: question text to the chosen label.
    Answer {
        request_id: String,
        answers: BTreeMap<String, String>,
    },
    /// The result of a tool H7 ran for the agent (API backend only).
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    Interrupt,
    SetModel {
        model: String,
    },
    SetMode {
        mode: String,
    },
    SetEffort {
        effort: String,
    },
}

/// What a running session reports.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Backend(BackendEvent),
    /// The engine ended; `expected` when H7 stopped it.
    Exited {
        code: Option<i32>,
        expected: bool,
        stderr_tail: String,
    },
}

/// What a driver wants done: events to report, lines to write to stdin.
#[derive(Debug, Default, PartialEq)]
pub struct Reaction {
    pub events: Vec<BackendEvent>,
    pub lines: Vec<String>,
}

impl Reaction {
    pub fn lines(lines: Vec<String>) -> Reaction {
        Reaction {
            events: Vec::new(),
            lines,
        }
    }

    pub fn events(events: Vec<BackendEvent>) -> Reaction {
        Reaction {
            events,
            lines: Vec::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("{backend} has no mode {mode}")]
    UnknownMode { backend: String, mode: String },
    #[error("{0} is not supported by this backend")]
    Unsupported(&'static str),
    #[error("there is no open request {0}")]
    NoRequest(String),
    #[error("setting {name}: {why}")]
    Setting { name: String, why: String },
}

impl DriverError {
    pub fn code(&self) -> &'static str {
        codes::INPUT_REFUSED
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("the backend session has ended")]
    Gone,
    #[error(transparent)]
    Driver(#[from] DriverError),
    /// The session could not record the input, so it was not sent: a tool
    /// never runs on an approval or answer that is not durable.
    #[error("the input was not sent: the session could not record it")]
    Unrecorded,
}

impl EngineError {
    pub fn code(&self) -> &'static str {
        match self {
            EngineError::Unrecorded => codes::RECORD_FAILED,
            EngineError::Gone | EngineError::Driver(_) => codes::INPUT_REFUSED,
        }
    }
}

/// Which taint bits a tool's result carries (spec 8), by tool name. The
/// backend crate knows its tools; the runtime does not.
pub trait TaintPolicy: Send + Sync {
    fn tool_result(&self, tool: &str) -> u32;
}

/// Taints nothing.
pub struct NoTaint;

impl TaintPolicy for NoTaint {
    fn tool_result(&self, _tool: &str) -> u32 {
        h7_kernel::taint::CLEAN
    }
}

/// One CLI backend session's protocol: launch, handshake, parsing and inputs.
/// Owned by one process engine task; it never does I/O itself.
pub trait CliDriver: Send + 'static {
    /// The process to start.
    fn launch(&self) -> Result<LaunchSpec, DriverError>;
    /// Whether H7's JSON-RPC lines carry `"jsonrpc":"2.0"`.
    fn jsonrpc_version(&self) -> bool {
        false
    }
    /// The first stdin lines.
    fn hello(&mut self, rpc: &mut RpcOutbox) -> Vec<String>;
    /// Stdout bytes in, events out.
    fn feed(&mut self, bytes: &[u8]) -> Vec<BackendEvent>;
    /// Stdout ended.
    fn finish(&mut self) -> Vec<BackendEvent>;
    /// The process ended, with the end of its stderr. Events come after
    /// `finish`'s; one with `SESSION_NOT_FOUND` tells why it ended.
    fn exited(&mut self, stderr_tail: &str) -> Vec<BackendEvent> {
        let _ = stderr_tail;
        Vec::new()
    }
    /// The session failed to start and takes no more input: the engine ends
    /// the process, so the next message starts over.
    fn refused(&self) -> bool {
        false
    }
    /// The parser's own answers to the CLI's requests, to write to stdin.
    fn take_lines(&mut self) -> Vec<String>;
    /// Replies to H7's own requests, for [`RpcOutbox::resolve`].
    fn take_responses(&mut self) -> Vec<RpcResponse>;
    /// A reply to the request `sent`.
    fn on_response(&mut self, sent: Sent, response: RpcResponse, rpc: &mut RpcOutbox) -> Reaction;
    /// An input from the thread.
    fn input(&mut self, input: Input, rpc: &mut RpcOutbox) -> Result<Reaction, DriverError>;
    /// A launch to run once in place of this one, when
    /// [`relaunch_due`](CliDriver::relaunch_due) says so: a new session
    /// for a chat to resume that is gone. Asked once, at spawn. Most
    /// drivers have none.
    fn fallback(&self) -> Option<LaunchSpec> {
        None
    }
    /// Whether the process is to be replaced by the fallback launch. Asked
    /// after each output and when the process ends; a running process is
    /// ended first.
    fn relaunch_due(&self) -> bool {
        false
    }
    /// The fallback launch started: the driver starts over for it, and
    /// `hello` comes next.
    fn relaunched(&mut self) {}
}

/// A CLI backend: a driver per session. Its manifest is `Backend::manifest`
/// (Plan 6A), so a backend has exactly one.
pub trait CliBackend: Backend + Send + Sync {
    /// Fills in what a start needs from this machine before [`driver`]
    /// runs, such as an agent's launch flags read from its `--help`. Most
    /// backends need nothing: the start is returned as it came.
    ///
    /// [`driver`]: CliBackend::driver
    fn prepare(&self, start: SessionStart) -> BoxFuture<'static, SessionStart> {
        Box::pin(std::future::ready(start))
    }
    fn driver(&self, start: &SessionStart) -> Result<Box<dyn CliDriver>, DriverError>;
    fn taint(&self) -> Arc<dyn TaintPolicy> {
        Arc::new(NoTaint)
    }
}

/// How a stop went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stopped {
    /// It ended by itself within the grace.
    #[default]
    Ended,
    /// It was killed, and is gone.
    Killed,
    /// It was killed but still there when the wait was over. The engine's
    /// [`Life`] tells when it is gone.
    NotConfirmed,
}

/// Whether an engine's process still runs. Outlives the engine, so whoever
/// keeps it never starts a second process beside the first.
#[derive(Clone, Debug)]
pub struct Life(watch::Receiver<bool>);

impl Life {
    /// A running process; send `true` once it is gone.
    pub fn new() -> (watch::Sender<bool>, Life) {
        let (tx, rx) = watch::channel(false);
        (tx, Life(rx))
    }

    pub fn over(&self) -> bool {
        *self.0.borrow()
    }

    /// Waits until the process is gone, at most `limit`; whether it is.
    pub async fn wait_over(&self, limit: Duration) -> bool {
        let mut rx = self.0.clone();
        let over = tokio::time::timeout(limit, rx.wait_for(|over| *over)).await;
        matches!(over, Ok(Ok(_)))
    }
}

/// What a stopped engine leaves for the warm tier.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunEnd {
    pub stopped: Stopped,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub limits: Option<Limits>,
    /// Engine-specific state (the API backend's conversation). No secret.
    pub engine_state: Option<serde_json::Value>,
}

/// A running session: a CLI process (Task 12) or an API conversation (Task 14).
pub trait Engine: Send + Sync {
    fn send(&self, input: Input) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Its process; `None` for an engine without one.
    fn life(&self) -> Option<Life> {
        None
    }
    /// Stops it: waits up to `grace`, then ends it by force. Answers within
    /// a fixed time after that, also when the process is still there.
    fn stop(self: Box<Self>, grace: Duration) -> BoxFuture<'static, RunEnd>;
    /// The process it runs now, if any. A fallback launch has a new one.
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// The session facts the main agent's events report.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Observed {
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub limits: Option<Limits>,
    pub turn_open: bool,
    /// Whether the session resumed the one the start asked for, once the
    /// driver says. Unset until then, or when it cannot tell.
    pub resumed: Option<bool>,
}

impl Observed {
    /// Seeds the facts from the launch. A fork never inherits the parent's
    /// session id: until its own `Started`, a forked session has none, so a
    /// fork that ends early can never resume (and write into) the parent.
    pub fn new(start: &SessionStart) -> Observed {
        Observed {
            session_id: if start.fork {
                None
            } else {
                start.resume.clone()
            },
            model: start.model.clone(),
            mode: start.mode.clone(),
            limits: None,
            turn_open: false,
            resumed: None,
        }
    }

    pub fn observe(&mut self, event: &BackendEvent) {
        if event.agent.is_some() {
            return;
        }
        match &event.body {
            EventBody::Started {
                session_id,
                model,
                mode,
                resumed,
                ..
            } => {
                self.session_id = Some(session_id.clone());
                if resumed.is_some() {
                    self.resumed = *resumed;
                }
                if !model.is_empty() {
                    self.model = Some(model.clone());
                }
                if !mode.is_empty() {
                    self.mode = Some(mode.clone());
                }
            }
            EventBody::ModelChanged { model } => self.model = Some(model.clone()),
            EventBody::ModeChanged { mode } => self.mode = Some(mode.clone()),
            EventBody::Limits(limits) => self.limits = Some(limits.clone()),
            EventBody::TurnStarted => self.turn_open = true,
            EventBody::TurnEnded { .. } => self.turn_open = false,
            _ => {}
        }
    }

    pub fn run_end(&self, engine_state: Option<serde_json::Value>) -> RunEnd {
        RunEnd {
            stopped: Stopped::Ended,
            session_id: self.session_id.clone(),
            model: self.model.clone(),
            mode: self.mode.clone(),
            limits: self.limits.clone(),
            engine_state,
        }
    }
}
