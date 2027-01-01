//! Backend sessions for thread actors (spec 7.3 hot tier; Decision 14):
//! a Plan 6B `BackendSession` per hot thread, a pooled CLI process when
//! one fits, and a one-time version check per CLI backend (spec 11).
//!
//! A backend that takes plugin tools over MCP (`[tools] plugin_tools =
//! "mcp"`) gets a session on H7's MCP endpoint at each start, a swap's new
//! session included ([`McpSessions`]). The session ends with the backend
//! session. Such a start is never served by a pooled process: the pool
//! starts its processes before any thread, with no endpoint.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use h7_accounts::{AccountsError, PaidBy, Shield, is_main};
use h7_backend_contract::{
    BackendKind, BackendManifest, EffortWhen, EnvChanges, EventBody, PluginTools, Reach,
};
use h7_backend_runtime::codec::{CodecError, EntryCodec};
use h7_backend_runtime::hot::{BackendSession, SessionParts};
use h7_backend_runtime::login::SignedIn;
use h7_backend_runtime::mirror::RecordBody;
use h7_backend_runtime::process::{CliEngine, ProcessOptions};
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{
    BoxFuture, CliBackend, EngineError, Input, Life, McpServer, SessionStart, TaintPolicy, launch,
};
use h7_kernel::store::ActorStore;
use h7_kernel::{Address, MsgId};
use h7_warden::Vault;
use tokio::sync::OnceCell;

use crate::ThreadError;
use crate::codes;
use crate::logins::{AccountFactory, Login, Logins};
use crate::payers::Payer;
use crate::pool::{PoolKey, Prestart, Prestarted, ProcessPool};
use crate::session::{BackendState, HeatRequest, HotSession, SessionHost};

/// How long the version check of a CLI may run.
pub const DETECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a CLI may take to say who is signed in before a move.
const SIGNED_IN_LIMIT: Duration = Duration::from_secs(5);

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
    /// The manifest with the program a start runs: `config.toml` can name
    /// another one than the backend's own.
    fn installed(&self) -> BackendManifest {
        self.manifest().clone()
    }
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
pub(crate) fn host_addr() -> Address {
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

    fn installed(&self) -> BackendManifest {
        let mut manifest = self.backend.manifest().clone();
        let named = self.program_for.as_ref();
        if let Some(program) = named.and_then(|named| named(&manifest.backend.id))
            && let Some(install) = &mut manifest.install
        {
            install.program = program.to_string_lossy().into_owned();
        }
        manifest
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
        // Here, and not in each driver: every start of a CLI passes this one,
        // the version check, the pool's and the model probe's included.
        start.env = backend.manifest().without_nested(&start.env);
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
                paid_by: Vec::new(),
            })
        })
    }
}

type Factories = Arc<BTreeMap<String, Arc<dyn EngineFactory>>>;

/// What a process of a thread's backend starts with.
pub struct Resolved {
    pub factory: Arc<dyn EngineFactory>,
    /// The login the process gets.
    pub login: Login,
}

/// The one place that turns the id a thread names into a factory: a
/// backend's own id into its factory, an added account's into the same
/// program in the account's folder. Everything that starts a process for a
/// thread asks it at each start, so a new account needs no restart, and a
/// login that cannot be used starts nothing.
#[derive(Clone, Default)]
pub struct Resolver {
    factories: Factories,
    /// Backends turned off, each with how to turn it on.
    off: Arc<BTreeMap<String, String>>,
    logins: Option<Arc<Logins>>,
}

impl Resolver {
    /// The backend's own factory, for a backend or an account of one. Says
    /// nothing about whether the account exists.
    fn base(&self, id: &str) -> Option<&Arc<dyn EngineFactory>> {
        if let Some(factory) = self.factories.get(id) {
            return Some(factory);
        }
        self.logins.as_ref()?;
        let (backend, _) = id.split_once('.')?;
        let factory = self.factories.get(backend)?;
        factory.manifest().accounts.as_ref().map(|_| factory)
    }

    /// Why the backend of `id` is off, if it is.
    fn off(&self, id: &str) -> Option<&String> {
        self.off.get(crate::account::provider(id))
    }

    /// The factory for a process of `thread` on `id`, once its login was
    /// checked. The error is final: no other login may stand in.
    pub fn resolve(
        &self,
        thread: &Address,
        id: &str,
    ) -> BoxFuture<'static, Result<Resolved, ThreadError>> {
        let base = self.base(id).cloned();
        let off = self.off(id).cloned();
        let logins = self.logins.clone();
        let (thread, id) = (thread.clone(), id.to_owned());
        Box::pin(async move {
            let Some(base) = base else {
                let code = codes::THREAD_SESSION_FAILED;
                return Err(match off {
                    Some(why) => failed(&thread, code, BackendOff { backend: id, why }),
                    None => failed(&thread, code, UnknownBackend(id)),
                });
            };
            let account = match &logins {
                Some(logins) => logins
                    .check(base.manifest(), &id)
                    .await
                    .map_err(|why| ThreadError::login(&thread, why))?,
                None => None,
            };
            Ok(match (account, logins) {
                (Some(account), Some(logins)) => Resolved {
                    login: Login::of(&account),
                    factory: Arc::new(AccountFactory::new(logins, base, &account)),
                },
                (_, logins) => Resolved {
                    factory: base,
                    login: logins.map_or_else(Login::default, |l| l.main(&id)),
                },
            })
        })
    }

    /// Why nothing can be written in the folder of the account `id`.
    fn not_writable(&self, thread: &Address, id: &str) -> BoxFuture<'static, Option<ThreadError>> {
        let (logins, thread, id) = (self.logins.clone(), thread.clone(), id.to_owned());
        Box::pin(async move {
            let why = logins?.not_writable(&id).await?;
            Some(ThreadError::login(&thread, why))
        })
    }

    /// What a process on `id` that starts in `cwd` now reads of settings that
    /// can make somebody else pay. `None`: nobody can say.
    async fn paid_by(&self, id: &str, cwd: &Path) -> Option<Vec<PaidBy>> {
        let (Some(base), Some(logins)) = (self.base(id), &self.logins) else {
            return Some(Vec::new());
        };
        let found = logins.all_payers(base.manifest(), id, cwd).await;
        Some(found.ok()??.into_iter().map(|p| p.key).collect())
    }

    fn holds(&self, id: &str, login: Login) -> bool {
        self.logins.as_ref().is_none_or(|l| l.holds(id, login))
    }

    fn removed(&self, id: &str) -> bool {
        self.logins.as_ref().is_some_and(|l| l.removed(id))
    }
}

/// The real `SessionHost`: one factory per installed backend, their added
/// accounts, and the process pool when the server runs one.
pub struct BackendHost {
    store: Arc<dyn ActorStore>,
    codec: Arc<dyn EntryCodec>,
    resolver: Resolver,
    pool: Option<Arc<ProcessPool>>,
    /// H7's MCP endpoint, for backends that take plugin tools over MCP.
    mcp: Option<Arc<dyn McpSessions>>,
}

impl BackendHost {
    pub fn new(store: Arc<dyn ActorStore>, codec: Arc<dyn EntryCodec>) -> BackendHost {
        BackendHost {
            store,
            codec,
            resolver: Resolver::default(),
            pool: None,
            mcp: None,
        }
    }

    /// Adds a backend. A second factory with the same id replaces the
    /// first (logged as a warning).
    pub fn with_backend(mut self, factory: Arc<dyn EngineFactory>) -> BackendHost {
        let mut map = (*self.resolver.factories).clone();
        let id = factory.manifest().backend.id.clone();
        if map.insert(id.clone(), factory).is_some() {
            tracing::warn!(backend = %id, "a backend with this id was added twice; the last one is used");
        }
        self.resolver.factories = Arc::new(map);
        self
    }

    /// Adds the accounts. Without them each backend has its one login, and
    /// an account's id is an unknown backend.
    pub fn with_logins(mut self, logins: Arc<Logins>) -> BackendHost {
        self.resolver.logins = Some(logins);
        self
    }

    /// Names a backend this server has but runs no thread on: a start on
    /// it fails with `why` (how to turn it on) rather than "not installed".
    pub fn with_off_backend(
        mut self,
        id: impl Into<String>,
        why: impl Into<String>,
    ) -> BackendHost {
        let mut map = (*self.resolver.off).clone();
        map.insert(id.into(), why.into());
        self.resolver.off = Arc::new(map);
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

    /// The backends, without the accounts of any.
    pub fn backends(&self) -> Vec<String> {
        self.resolver.factories.keys().cloned().collect()
    }

    /// What turns an id into a factory. It holds the backends and accounts
    /// added so far, so add all of them before calling this.
    pub fn resolver(&self) -> Resolver {
        self.resolver.clone()
    }

    /// The pool's starter: a fresh session of the key's backend in its
    /// folder. As for [`Self::resolver`], add every backend first.
    pub fn prestarter(&self) -> Arc<dyn Prestart> {
        Arc::new(HostPrestart(self.resolver()))
    }
}

struct HostPrestart(Resolver);

impl Prestart for HostPrestart {
    fn prestart(&self, key: &PoolKey) -> BoxFuture<'static, Result<Prestarted, ThreadError>> {
        let resolver = self.0.clone();
        let start = SessionStart::new(key.backend.clone(), key.cwd.clone());
        Box::pin(async move {
            let resolved = resolver.resolve(&host_addr(), &start.backend);
            let factory = resolved.await?.factory;
            if !pooled_kind(factory.manifest()) {
                return Err(failed(
                    &host_addr(),
                    codes::THREAD_SESSION_FAILED,
                    NotPooled(start.backend),
                ));
            }
            // Before the start: a setting that comes in between makes the two
            // differ, and the process is not used.
            let paid_by = resolver.paid_by(&start.backend, &start.cwd).await;
            let paid_by = paid_by.ok_or_else(|| {
                let (name, folder) = ("This project".to_owned(), start.cwd.clone());
                ThreadError::login(&host_addr(), AccountsError::NoAnswer { name, folder })
            })?;
            let mut pre = factory.start(&start).await?;
            pre.paid_by = paid_by;
            Ok(pre)
        })
    }

    fn current(&self, key: &PoolKey) -> bool {
        self.0.holds(&key.backend, key.login)
    }
}

/// Whether a process on the login `id` must know at its start that a model
/// was chosen: only then does it say that the login's plan lacks the model,
/// and does not go on with another one.
pub(crate) fn model_at_start(manifest: &BackendManifest, id: &str) -> bool {
    let table = manifest.accounts.as_ref();
    !is_main(id) && table.is_some_and(|t| !t.model_env.is_empty())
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
        && (start.model.is_none() || caps.model_live && !model_at_start(manifest, &start.backend))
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
        self.resolver
            .base(backend)
            .is_some_and(|f| f.manifest().capabilities.fork)
    }

    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        let mut manifest = self.resolver.base(backend)?.manifest().clone();
        if let Some(logins) = &self.resolver.logins {
            manifest.backend.name = logins.shown(&manifest.backend.name, backend);
        }
        Some(manifest)
    }

    fn backend_state(&self, backend: &str) -> BackendState {
        if self.resolver.base(backend).is_some() {
            BackendState::On
        } else if let Some(why) = self.resolver.off(backend) {
            BackendState::Off(why.clone())
        } else {
            BackendState::Missing
        }
    }

    fn login(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Result<Login, ThreadError>> {
        let resolved = self.resolver.resolve(thread, backend);
        Box::pin(async move { Ok(resolved.await?.login) })
    }

    fn not_writable(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Option<ThreadError>> {
        self.resolver.not_writable(thread, backend)
    }

    fn holds(&self, backend: &str, login: Login) -> bool {
        self.resolver.holds(backend, login)
    }

    fn removed(&self, backend: &str) -> bool {
        self.resolver.removed(backend)
    }

    fn logins(&self) -> Option<Arc<Logins>> {
        self.resolver.logins.clone()
    }

    fn has_accounts(&self, backend: &str) -> bool {
        let base = self.resolver.base(backend);
        base.is_some_and(|b| b.manifest().accounts.is_some())
    }

    fn signed_in(&self, backend: &str) -> BoxFuture<'static, SignedIn> {
        let base = self.resolver.base(backend).cloned();
        let logins = self.resolver.logins.clone();
        let id = backend.to_owned();
        Box::pin(async move {
            let (Some(base), Some(logins)) = (base, logins) else {
                return SignedIn::Unknown;
            };
            // The program that a session there runs is the one to ask.
            let manifest = base.installed();
            let folder = match is_main(&id) {
                true => None,
                false => match logins.check(&manifest, &id).await {
                    Ok(Some(account)) => Some(account.folder),
                    // The caller asks for the reason itself.
                    _ => return SignedIn::Unknown,
                },
            };
            let own = EnvChanges::new();
            let said = logins.status(&manifest, folder.as_deref(), &own, SIGNED_IN_LIMIT);
            said.await.map_or(SignedIn::Unknown, |s| s.signed_in)
        })
    }

    fn payers(
        &self,
        thread: &Address,
        backend: &str,
        cwd: &Path,
    ) -> BoxFuture<'static, Result<Option<Vec<Payer>>, ThreadError>> {
        let base = self.resolver.base(backend).cloned();
        let logins = self.resolver.logins.clone();
        let (thread, id, cwd) = (thread.clone(), backend.to_owned(), cwd.to_owned());
        Box::pin(async move {
            let (Some(base), Some(logins)) = (base, logins) else {
                return Ok(Some(Vec::new()));
            };
            let found = logins.payers(base.manifest(), &id, &cwd).await;
            found.map_err(|why| ThreadError::login(&thread, why))
        })
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        let resolved = self.resolver.resolve(&req.thread, &req.start.backend);
        let not_writable = self.resolver.not_writable(&req.thread, &req.start.backend);
        let resolver = self.resolver.clone();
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
                shield,
            } = req;
            let Resolved { factory, login } = resolved.await?;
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
                login,
            };
            let taken = match &pool {
                Some(p) if pooled && poolable(&start, fresh, factory.manifest()) => p.take(&key),
                _ => None,
            };
            let adopted = match taken {
                Some(pre) => {
                    let now = resolver.paid_by(&start.backend, &start.cwd).await;
                    if now.as_ref() == Some(&pre.paid_by) {
                        adopt(pre, &start).await
                    } else {
                        discard(pre);
                        None
                    }
                }
                None => None,
            };
            let pre = match adopted {
                Some(pre) => pre,
                None => match factory.start(&start).await {
                    Ok(pre) => pre,
                    Err(e) => {
                        return Err(match (not_writable.await, e) {
                            (Some(why), _) => why,
                            (None, ThreadError::Session { code, source, .. }) => {
                                ThreadError::Session {
                                    addr: thread,
                                    code,
                                    source,
                                }
                            }
                            (None, other) => other,
                        });
                    }
                },
            };
            if fresh
                && pooled
                && pooled_kind(factory.manifest())
                && let Some(p) = &pool
            {
                p.want(&key);
            }
            let codec = match shield {
                Some(shield) => Arc::new(NoFolders { codec, shield }),
                None => codec,
            };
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
                login,
                mcp: lease,
            }) as Box<dyn HotSession>)
        })
    }
}

/// Writes a program's notices without the folders of the user's logins: its
/// last error line can name a file there.
struct NoFolders {
    codec: Arc<dyn EntryCodec>,
    shield: Arc<Shield>,
}

impl NoFolders {
    fn cut<'a>(&self, body: &'a RecordBody) -> Cow<'a, RecordBody> {
        let mut body = Cow::Borrowed(body);
        if matches!(*body, RecordBody::Event(EventBody::Notice { .. }))
            && let RecordBody::Event(EventBody::Notice {
                text, cause, next, ..
            }) = body.to_mut()
        {
            for text in [Some(text), cause.as_mut(), next.as_mut()] {
                let Some(text) = text else { continue };
                *text = self.shield.without_folders(text).into_owned();
            }
        }
        body
    }
}

impl EntryCodec for NoFolders {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError> {
        self.codec.encode(&self.cut(body))
    }

    fn kind(&self, record_kind: &'static str) -> String {
        self.codec.kind(record_kind)
    }

    fn encode_as(&self, record_kind: &'static str, body: &RecordBody) -> Result<Bytes, CodecError> {
        self.codec.encode_as(record_kind, &self.cut(body))
    }

    fn encode_in(
        &self,
        record_kind: &'static str,
        body: &RecordBody,
        cwd: &Path,
    ) -> Result<Bytes, CodecError> {
        self.codec.encode_in(record_kind, &self.cut(body), cwd)
    }
}

struct LiveSession {
    thread: Address,
    session: BackendSession,
    /// The pid at the start, for an engine that does not say its own.
    pid: Option<u32>,
    login: Login,
    /// Its session on H7's MCP endpoint: it ends with this session.
    mcp: Option<McpLease>,
}

impl HotSession for LiveSession {
    fn pid(&self) -> Option<u32> {
        self.session.pid().or(self.pid)
    }

    fn life(&self) -> Option<Life> {
        self.session.life()
    }

    fn login(&self) -> Login {
        self.login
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
