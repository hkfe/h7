//! Backend sessions for thread actors (spec 7.3 hot tier; Decision 14):
//! a Plan 6B `BackendSession` per hot thread, a pooled CLI process when
//! one fits, and a one-time version check per CLI backend (spec 11).
//!
//! A backend that takes plugin tools over MCP (`[tools] plugin_tools =
//! "mcp"`) gets a session on H7's MCP endpoint at each start, a swap's new
//! session included ([`McpSessions`]). The session ends with the backend
//! session. Such a start is never served by a pooled process: the pool
//! starts its processes before any thread, with no endpoint.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::{BackendKind, BackendManifest, EffortWhen, PluginTools, Reach};
use h7_backend_runtime::codec::EntryCodec;
use h7_backend_runtime::hot::{BackendSession, SessionParts};
use h7_backend_runtime::process::{CliEngine, ProcessOptions};
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{
    BoxFuture, CliBackend, EngineError, Input, McpServer, SessionStart, TaintPolicy, launch,
};
use h7_kernel::store::ActorStore;
use h7_kernel::{Address, MsgId};
use h7_warden::Vault;
use tokio::sync::OnceCell;

use crate::ThreadError;
use crate::codes;
use crate::pool::{PoolKey, Prestart, Prestarted, ProcessPool};
use crate::session::{BackendState, HeatRequest, HotSession, SessionHost};

/// How long the version check of a CLI may run.
pub const DETECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Grace for stopping a pooled process the host throws away.
const DISCARD_GRACE: Duration = Duration::from_secs(2);

/// How long a pooled process may take to accept one live setting before
/// the host throws it away and starts its own (a live but wedged process
/// must not hold the thread's wake).
pub const ADOPT_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// H7's MCP endpoint, as the host opens a session on it for each backend
/// session (plugin API v3 14.1). The server's is its `mcp::Endpoint`.
pub trait McpSessions: Send + Sync + 'static {
    /// A session for a backend session of `thread`, on a backend whose
    /// `tool_check` coverage is `reach`: the thread's URL and a new token.
    /// `None` when the endpoint is not running or could not make one; the
    /// session then starts without plugin tools.
    fn open(&self, thread: &Address, reach: Reach) -> Option<McpServer>;
    /// Ends the session holding `token`.
    fn close(&self, token: &str);
}

/// One backend session's MCP session: it ends when this drops.
struct McpLease {
    sessions: Arc<dyn McpSessions>,
    server: McpServer,
}

impl Drop for McpLease {
    fn drop(&mut self) {
        self.sessions.close(&self.server.token);
    }
}

/// An MCP session for a start on a backend described by `manifest`, when
/// it takes plugin tools over MCP and the endpoint gives one.
fn open_mcp(
    sessions: Option<&Arc<dyn McpSessions>>,
    thread: &Address,
    manifest: &BackendManifest,
) -> Option<McpLease> {
    let sessions = sessions?;
    if manifest.tools.plugin_tools != PluginTools::Mcp {
        return None;
    }
    let server = sessions.open(thread, manifest.hooks.tool_check)?;
    Some(McpLease {
        sessions: sessions.clone(),
        server,
    })
}

/// Starts engines for one backend (a CLI here; the server binary adds an
/// API factory over `h7-backend-api`).
pub trait EngineFactory: Send + Sync + 'static {
    fn manifest(&self) -> &BackendManifest;
    fn taint(&self) -> Arc<dyn TaintPolicy>;
    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>>;
}

fn failed(
    addr: &Address,
    code: &'static str,
    source: impl std::error::Error + Send + Sync + 'static,
) -> ThreadError {
    ThreadError::Session {
        addr: addr.clone(),
        code,
        source: ThreadError::source_of(source),
    }
}

/// A thread named a backend this server has no factory for.
#[derive(Debug, thiserror::Error)]
#[error("no backend named {0} is installed on this server")]
pub struct UnknownBackend(pub String);

/// A thread named a backend this server has but `config.toml` leaves off;
/// the message is the switch to turn it on (as in 0.5).
#[derive(Debug, thiserror::Error)]
#[error("{why}")]
pub struct BackendOff {
    pub backend: String,
    pub why: String,
}

/// The pool asked for a backend that runs no process (spec 7.3: light
/// agents on the `api` backend need no process, so only CLI backends are
/// pooled).
#[derive(Debug, thiserror::Error)]
#[error("backend {0} runs no process, so it is not pooled")]
pub struct NotPooled(pub String);

/// A CLI that is missing, too old or unreadable, with the manifest's
/// install hint as the next step (spec 11). The detect error is shown in
/// the message, not chained, so it is printed once.
#[derive(Debug, thiserror::Error)]
#[error("{cause}{}", next_hint(.hint))]
pub struct CliNotReady {
    pub hint: String,
    pub cause: launch::DetectError,
}

fn next_hint(hint: &str) -> String {
    if hint.trim().is_empty() {
        String::new()
    } else {
        format!("; next: {hint}")
    }
}

fn pooled_kind(manifest: &BackendManifest) -> bool {
    manifest.backend.kind == BackendKind::Cli
}

/// Names errors raised before a thread is known (the pool's starts); the
/// actor reports them under its own address.
fn host_addr() -> Address {
    Address::new("h7", "host").unwrap_or_else(|_| unreachable!("a constant, valid address"))
}

/// Starts CLI processes for one CLI backend.
pub struct CliFactory {
    backend: Arc<dyn CliBackend>,
    vault: Arc<Vault>,
    options: ProcessOptions,
    /// Set once a detect succeeded. A failed detect is not cached, so a
    /// person who installs or upgrades the CLI does not restart the server.
    /// The check runs once per factory, not per program: a start that
    /// names another `program` (a dev or test path) skips it.
    detected: Arc<OnceCell<()>>,
    /// The program a start runs when it names none (see [`ProgramFor`]).
    program_for: Option<ProgramFor>,
}

/// The program the person configured for a backend id (`config.toml`'s
/// `[backends.<id>] program`), asked at each start; `None` runs the
/// manifest's own.
pub type ProgramFor = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

impl CliFactory {
    pub fn new(backend: Arc<dyn CliBackend>, vault: Arc<Vault>) -> CliFactory {
        CliFactory {
            backend,
            vault,
            options: ProcessOptions::default(),
            detected: Arc::new(OnceCell::new()),
            program_for: None,
        }
    }

    /// Each start that names no `program` runs what `program_for` gives
    /// for this backend's id, if anything.
    pub fn with_program_for(mut self, program_for: ProgramFor) -> Self {
        self.program_for = Some(program_for);
        self
    }

    pub fn with_options(mut self, options: ProcessOptions) -> CliFactory {
        self.options = options;
        self
    }
}

async fn detect(backend: &dyn CliBackend, start: &SessionStart) -> Result<(), CliNotReady> {
    let Some(install) = backend.manifest().install.as_ref() else {
        return Ok(());
    };
    let program = start
        .program
        .clone()
        .unwrap_or_else(|| install.program.clone().into());
    let found = launch::detect(&program, install, &start.env, DETECT_TIMEOUT)
        .await
        .map_err(|cause| CliNotReady {
            hint: install.hint.clone(),
            cause,
        })?;
    if found.drifted {
        tracing::warn!(
            backend = %backend.id(),
            version = %found.version,
            "backend newer than the version H7 was checked against"
        );
    }
    Ok(())
}

impl EngineFactory for CliFactory {
    fn manifest(&self) -> &BackendManifest {
        self.backend.manifest()
    }

    fn taint(&self) -> Arc<dyn TaintPolicy> {
        self.backend.taint()
    }

    fn start(&self, start: &SessionStart) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let backend = self.backend.clone();
        let vault = self.vault.clone();
        let options = self.options;
        let detected = self.detected.clone();
        let mut start = start.clone();
        if start.program.is_none()
            && let Some(program_for) = &self.program_for
        {
            start.program = program_for(&backend.manifest().backend.id);
        }
        Box::pin(async move {
            let start = backend.prepare(start).await;
            detected
                .get_or_try_init(|| detect(backend.as_ref(), &start))
                .await
                .map_err(|e| failed(&host_addr(), e.cause.code(), e))?;
            let driver = backend
                .driver(&start)
                .map_err(|e| failed(&host_addr(), e.code(), e))?;
            let (engine, events) = CliEngine::spawn(driver, &start, &vault, options)
                .map_err(|e| failed(&host_addr(), e.code(), e))?;
            let pid = engine.pid();
            Ok(Prestarted {
                engine: Box::new(engine),
                events,
                pid,
            })
        })
    }
}

type Factories = Arc<BTreeMap<String, Arc<dyn EngineFactory>>>;

/// The real `SessionHost`: one factory per installed backend, and the
/// process pool when the server runs one.
pub struct BackendHost {
    store: Arc<dyn ActorStore>,
    codec: Arc<dyn EntryCodec>,
    factories: Factories,
    /// Backends turned off, each with how to turn it on.
    off: Arc<BTreeMap<String, String>>,
    pool: Option<Arc<ProcessPool>>,
    /// H7's MCP endpoint, for backends that take plugin tools over MCP.
    mcp: Option<Arc<dyn McpSessions>>,
}

impl BackendHost {
    pub fn new(store: Arc<dyn ActorStore>, codec: Arc<dyn EntryCodec>) -> BackendHost {
        BackendHost {
            store,
            codec,
            factories: Arc::new(BTreeMap::new()),
            off: Arc::new(BTreeMap::new()),
            pool: None,
            mcp: None,
        }
    }

    /// Adds a backend. A second factory with the same id replaces the
    /// first (logged as a warning).
    pub fn with_backend(mut self, factory: Arc<dyn EngineFactory>) -> BackendHost {
        let mut map = (*self.factories).clone();
        let id = factory.manifest().backend.id.clone();
        if map.insert(id.clone(), factory).is_some() {
            tracing::warn!(backend = %id, "a backend with this id was added twice; the last one is used");
        }
        self.factories = Arc::new(map);
        self
    }

    /// Names a backend this server has but runs no thread on: a start on
    /// it fails with `why` (how to turn it on) rather than "not installed".
    pub fn with_off_backend(
        mut self,
        id: impl Into<String>,
        why: impl Into<String>,
    ) -> BackendHost {
        let mut map = (*self.off).clone();
        map.insert(id.into(), why.into());
        self.off = Arc::new(map);
        self
    }

    pub fn with_pool(mut self, pool: Arc<ProcessPool>) -> BackendHost {
        self.pool = Some(pool);
        self
    }

    /// Each start on a backend with `plugin_tools = "mcp"` gets a session
    /// on `mcp`.
    pub fn with_mcp(mut self, mcp: Arc<dyn McpSessions>) -> BackendHost {
        self.mcp = Some(mcp);
        self
    }

    pub fn backends(&self) -> Vec<String> {
        self.factories.keys().cloned().collect()
    }

    /// The pool's starter: a fresh session of the key's backend in its
    /// folder. It holds the backends added so far, so add every backend
    /// before calling this.
    pub fn prestarter(&self) -> Arc<dyn Prestart> {
        Arc::new(HostPrestart(self.factories.clone()))
    }
}

struct HostPrestart(Factories);

impl Prestart for HostPrestart {
    fn prestart(&self, key: &PoolKey) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let e = match self.0.get(&key.backend) {
            Some(f) if pooled_kind(f.manifest()) => {
                return f.start(&SessionStart::new(key.backend.clone(), key.cwd.clone()));
            }
            Some(_) => failed(
                &host_addr(),
                codes::THREAD_SESSION_FAILED,
                NotPooled(key.backend.clone()),
            ),
            None => failed(
                &host_addr(),
                codes::THREAD_SESSION_FAILED,
                UnknownBackend(key.backend.clone()),
            ),
        };
        Box::pin(async move { Err(e) })
    }
}

/// Whether a pooled process (started from `SessionStart::new(backend,
/// cwd)`) can serve `start`: a CLI backend only, and it must differ from
/// that only in what can be set live after the start.
fn poolable(start: &SessionStart, fresh: bool, manifest: &BackendManifest) -> bool {
    let caps = &manifest.capabilities;
    let mut bare = start.clone();
    bare.model = None;
    bare.mode = None;
    bare.effort = None;
    fresh
        && pooled_kind(manifest)
        && bare == SessionStart::new(start.backend.clone(), start.cwd.clone())
        && (start.model.is_none() || caps.model_live)
        && (start.mode.is_none() || caps.mode_live)
        && (start.effort.is_none() || caps.effort == EffortWhen::PerTurn)
}

/// The inputs that give a pooled process what `start` names.
fn live_settings(start: &SessionStart) -> Vec<Input> {
    let model = start.model.clone().map(|model| Input::SetModel { model });
    let mode = start.mode.clone().map(|mode| Input::SetMode { mode });
    let effort = start
        .effort
        .clone()
        .map(|effort| Input::SetEffort { effort });
    [model, mode, effort].into_iter().flatten().collect()
}

/// Stops a pooled process the host does not use, off the caller's path.
fn discard(pre: Prestarted) {
    tokio::spawn(pre.engine.stop(DISCARD_GRACE));
}

/// A pooled process ready for `start`, its live settings sent; `None` when
/// it died while idle, refused a setting or did not take one within
/// [`ADOPT_SEND_TIMEOUT`] (the caller starts its own).
///
/// Limit: only refusals the engine returns from `send` are caught. A CLI
/// that turns a setting into a control request and refuses it later (as
/// an event) runs the session with its own default model or mode; the
/// refusal is recorded as a notice like any other.
async fn adopt(pre: Prestarted, start: &SessionStart) -> Option<Prestarted> {
    if pre.events.is_closed() {
        discard(pre);
        return None;
    }
    for input in live_settings(start) {
        let sent = tokio::time::timeout(ADOPT_SEND_TIMEOUT, pre.engine.send(input)).await;
        if !matches!(sent, Ok(Ok(()))) {
            discard(pre);
            return None;
        }
    }
    Some(pre)
}

impl SessionHost for BackendHost {
    fn can_fork(&self, backend: &str) -> bool {
        self.factories
            .get(backend)
            .is_some_and(|f| f.manifest().capabilities.fork)
    }

    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        self.factories.get(backend).map(|f| f.manifest().clone())
    }

    fn backend_state(&self, backend: &str) -> BackendState {
        if self.factories.contains_key(backend) {
            BackendState::On
        } else if let Some(why) = self.off.get(backend) {
            BackendState::Off(why.clone())
        } else {
            BackendState::Missing
        }
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        let factory = self.factories.get(&req.start.backend).cloned();
        let off = self.off.get(&req.start.backend).cloned();
        let store = self.store.clone();
        let codec = self.codec.clone();
        let pool = self.pool.clone();
        let mcp = self.mcp.clone();
        Box::pin(async move {
            let HeatRequest {
                thread,
                mut start,
                warm,
                fresh,
                children,
                tap,
            } = req;
            let Some(factory) = factory else {
                return Err(match off {
                    Some(why) => failed(
                        &thread,
                        codes::THREAD_SESSION_FAILED,
                        BackendOff {
                            backend: start.backend.clone(),
                            why,
                        },
                    ),
                    None => failed(
                        &thread,
                        codes::THREAD_SESSION_FAILED,
                        UnknownBackend(start.backend.clone()),
                    ),
                });
            };
            // A new session on the endpoint each start: a warm state never
            // holds one.
            let lease = open_mcp(mcp.as_ref(), &thread, factory.manifest());
            start.mcp = lease.as_ref().map(|l| l.server.clone());
            // A pooled process has no endpoint, so it cannot serve a start
            // that has one, nor is another wanted for it.
            let pooled = start.mcp.is_none();
            let key = PoolKey {
                backend: start.backend.clone(),
                cwd: start.cwd.clone(),
            };
            let taken = match &pool {
                Some(p) if pooled && poolable(&start, fresh, factory.manifest()) => p.take(&key),
                _ => None,
            };
            let adopted = match taken {
                Some(pre) => adopt(pre, &start).await,
                None => None,
            };
            let pre = match adopted {
                Some(pre) => pre,
                None => factory.start(&start).await.map_err(|e| match e {
                    ThreadError::Session { code, source, .. } => ThreadError::Session {
                        addr: thread.clone(),
                        code,
                        source,
                    },
                    other => other,
                })?,
            };
            if fresh
                && pooled
                && pooled_kind(factory.manifest())
                && let Some(p) = &pool
            {
                p.want(&key);
            }
            let mut parts = SessionParts::new(thread.clone(), store, codec);
            parts.taint = factory.taint();
            parts.support = factory.manifest().capabilities.subagents;
            parts.children = children;
            parts.tap = Some(tap);
            parts.mirror = warm.map(|w: WarmState| w.mirror);
            let session = BackendSession::start(pre.engine, pre.events, start, parts);
            Ok(Box::new(LiveSession {
                thread,
                session,
                pid: pre.pid,
                mcp: lease,
            }) as Box<dyn HotSession>)
        })
    }
}

struct LiveSession {
    thread: Address,
    session: BackendSession,
    /// The pid at the start, for an engine that does not say its own.
    pid: Option<u32>,
    /// Its session on H7's MCP endpoint: it ends with this session.
    mcp: Option<McpLease>,
}

impl HotSession for LiveSession {
    fn pid(&self) -> Option<u32> {
        self.session.pid().or(self.pid)
    }

    fn send(&self, input: Input, cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(self.session.send(input, cause))
    }

    fn send_marked(
        &self,
        input: Input,
        cause: Option<MsgId>,
        taint: u32,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(self.session.send_marked(input, cause, taint))
    }

    fn send_summary(&self, prompt: String) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(self.session.send_summary(prompt))
    }

    fn stop(
        self: Box<Self>,
        grace: Duration,
    ) -> BoxFuture<'static, Result<WarmState, ThreadError>> {
        let LiveSession {
            thread,
            session,
            mcp,
            ..
        } = *self;
        Box::pin(async move {
            let stopped = session.stop(grace).await;
            // The endpoint refuses the agent's calls from here on.
            drop(mcp);
            stopped.map_err(|e| failed(&thread, e.code(), e))
        })
    }
}
