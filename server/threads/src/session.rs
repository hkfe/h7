//! The seam between a thread actor and its backend session (spec 7.1:
//! "Thread actor (one per thread, owns one backend session)"). Task 17's
//! `BackendHost` is the real host over Plan 6B's `BackendSession`; tests
//! use a fake.

use std::sync::Arc;
use std::time::Duration;

use h7_backend_contract::BackendManifest;
use h7_backend_runtime::hot::Children;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{BoxFuture, EngineError, Input, SessionEvent, SessionStart};
use h7_kernel::{Address, MsgId};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::ThreadError;
use crate::codes;
use crate::grants::IssuedGrant;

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

    /// The manifest of `backend`: which modes and efforts it takes, and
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
