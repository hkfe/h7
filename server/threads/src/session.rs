//! The seam between a thread actor and its backend session (spec 7.1:
//! "Thread actor (one per thread, owns one backend session)"). Task 17's
//! `BackendHost` is the real host over Plan 6B's `BackendSession`; tests
//! use a fake.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_accounts::Shield;
use h7_backend_contract::BackendManifest;
use h7_backend_runtime::hot::Children;
use h7_backend_runtime::login::SignedIn;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{BoxFuture, EngineError, Input, Life, SessionEvent, SessionStart};
use h7_kernel::{Address, MsgId};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::ThreadError;
use crate::codes;
use crate::grants::IssuedGrant;
use crate::logins::{Login, Logins};
use crate::payers::Payer;

pub const TAP_TICK: Duration = Duration::from_millis(50);
pub const TAP_CAPACITY: usize = 1024;

pub struct HeatRequest {
    pub thread: Address,
    pub start: SessionStart,
    pub warm: Option<WarmState>,
    /// No resume and no fork: a pooled process may serve it.
    pub fresh: bool,
    pub children: Arc<dyn Children>,
    pub tap: mpsc::Sender<SessionEvent>,
    /// Keeps the folders of the user's logins out of its notices.
    pub shield: Option<Arc<Shield>>,
}

pub trait HotSession: Send + Sync + 'static {
    fn pid(&self) -> Option<u32>;
    fn send(&self, input: Input, cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>>;
    /// Sends `input` as [`HotSession::send`] does, a user message's entry
    /// marked with `taint` (bits): a message a plugin rewrote. A session
    /// that cannot mark it sends it unmarked.
    fn send_marked(
        &self,
        input: Input,
        cause: Option<MsgId>,
        taint: u32,
    ) -> BoxFuture<'_, Result<(), EngineError>> {
        let _ = taint;
        self.send(input, cause)
    }
    /// Sends H7's prompt for a summary turn (routes spec 8.2): the prompt
    /// is not logged as the person's message, the turn's start is logged
    /// with purpose `summary`, and the agent's text in it is not logged.
    /// A session that cannot do so refuses, and the thread asks the next
    /// maker.
    fn send_summary(&self, prompt: String) -> BoxFuture<'_, Result<(), EngineError>> {
        let _ = prompt;
        Box::pin(async { Err(EngineError::Gone) })
    }
    /// Its process, to know when it is gone; `None` without one.
    fn life(&self) -> Option<Life> {
        None
    }
    /// The login it started on.
    fn login(&self) -> Login {
        Login::default()
    }
    /// Stops it within a fixed time after `grace`. An error means that the
    /// end of what it said is not in the log.
    fn stop(self: Box<Self>, grace: Duration)
    -> BoxFuture<'static, Result<WarmState, ThreadError>>;
}

/// Whether a thread can move to a backend (`swap_backend`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendState {
    /// The server runs it (or the host cannot tell: the start will).
    On,
    /// The server has it but `config.toml` leaves it off: how to turn it on.
    Off(String),
    /// The server has no backend by that name.
    Missing,
}

pub trait SessionHost: Send + Sync + 'static {
    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>>;

    /// Whether `backend` can start a session as a fork of another (its
    /// manifest's `capabilities.fork`). A host that does not know says no.
    fn can_fork(&self, backend: &str) -> bool {
        let _ = backend;
        false
    }

    /// The manifest of `backend` (or of the provider of an account, with
    /// the account in its name): which modes and efforts it takes, and
    /// what a running session can change live. `None` when the host does
    /// not know it; the thread then checks nothing and lets the session
    /// answer.
    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        let _ = backend;
        None
    }

    /// Whether `backend` runs here, is off, or is missing. A host that
    /// does not know says `On`, and the next start tells.
    fn backend_state(&self, backend: &str) -> BackendState {
        let _ = backend;
        BackendState::On
    }

    /// The login of `backend` (a backend's own id, or an added account's) a
    /// process would start on now, or why none may: its folder is gone, its
    /// login is not finished, the main login is another one. Asked before
    /// every message; answers within a few seconds.
    fn login(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Result<Login, ThreadError>> {
        let _ = (thread, backend);
        Box::pin(async { Ok(Login::default()) })
    }

    /// After a process or a turn failed: why nothing can be written in the
    /// login folder of `backend`, if that is so.
    fn not_writable(
        &self,
        thread: &Address,
        backend: &str,
    ) -> BoxFuture<'static, Option<ThreadError>> {
        let _ = (thread, backend);
        Box::pin(async { None })
    }

    /// Whether a process that started on `login` may go on, as far as is
    /// known without looking at a disk. Asked all the time while one runs.
    fn holds(&self, backend: &str, login: Login) -> bool {
        let _ = (backend, login);
        true
    }

    /// Whether the user removed the account `backend`: then nothing may go
    /// on there, a running turn included. As cheap as [`Self::holds`].
    fn removed(&self, backend: &str) -> bool {
        let _ = backend;
        false
    }

    /// How often another person or folder took over the login `backend`: a
    /// chat goes on only where it was made. `None` when nobody knows.
    fn person(&self, backend: &str) -> Option<u32> {
        self.logins()?.person(backend)
    }

    /// The accounts of the backends, for what the user agreed to and which
    /// one new threads start on. `None`: each backend has its one login.
    fn logins(&self) -> Option<Arc<Logins>> {
        None
    }

    /// Whether `backend` can have several logins.
    fn has_accounts(&self, backend: &str) -> bool {
        let _ = backend;
        false
    }

    /// What the program of `backend` says of its login. Answers within a
    /// few seconds; `Unknown` when it does not say clearly.
    fn signed_in(&self, backend: &str) -> BoxFuture<'static, SignedIn> {
        let _ = backend;
        Box::pin(async { SignedIn::Unknown })
    }

    /// The settings for a process of `backend` in `cwd` that can make
    /// somebody else pay and that the user has not accepted. `None`: a disk
    /// did not answer.
    fn payers(
        &self,
        thread: &Address,
        backend: &str,
        cwd: &Path,
    ) -> BoxFuture<'static, Result<Option<Vec<Payer>>, ThreadError>> {
        let _ = (thread, backend, cwd);
        Box::pin(async { Ok(Some(Vec::new())) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRefusal {
    pub code: &'static str,
    pub reason: String,
}

/// Asks whether a tool the CLI wants to run fits the thread's grant
/// (Decision 8). Task 14's `WardenTools` asks the Warden; `GrantTools`
/// checks the grant's tool list only.
pub trait ToolCheck: Send + Sync + 'static {
    fn check_tool(
        &self,
        thread: &Address,
        grant: Option<&IssuedGrant>,
        tool: &str,
        input: &Value,
        now_ms: u64,
    ) -> Result<(), ToolRefusal>;

    /// The backend is about to decide on `tool` with `input`, or the
    /// thread saw the call: a precheck (Claude's `PreToolUse`), an
    /// approval request, or the call itself, so each call comes here at
    /// least once and maybe more. The server marks the agent-written
    /// plugins a call may change here (plugin API v3 17.5). Nothing by
    /// default.
    fn will_run(&self, _thread: &Address, _tool: &str, _input: &Value) {}
}

pub struct GrantTools;

impl ToolCheck for GrantTools {
    fn check_tool(
        &self,
        _thread: &Address,
        grant: Option<&IssuedGrant>,
        tool: &str,
        _input: &Value,
        _now_ms: u64,
    ) -> Result<(), ToolRefusal> {
        let Some(grant) = grant else {
            return Err(ToolRefusal {
                code: codes::THREAD_GRANT_FAILED,
                reason: "the thread has no grant".into(),
            });
        };
        if grant.verified.effective.tools.allows(tool) {
            Ok(())
        } else {
            Err(ToolRefusal {
                code: codes::APPROVAL_DENIED,
                reason: format!("the grant does not allow {tool}"),
            })
        }
    }
}
