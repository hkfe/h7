//! What a service method gets with each call.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use h7_identity::{Level, Limits, VerifiedGrant};
use h7_kernel::{Address, MsgId};
use h7_services_api::rt::{BoxFuture, ServiceError};
use h7_warden::{PathAccess, Refusal, Taint, Warden};

use crate::error::{codes, refused};

/// Another actor's answer, and the taint its reply frame carried (spec 8:
/// what a callee read reaches the caller's own answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    pub result: Result<Vec<u8>, ServiceError>,
    pub taint: Taint,
}

impl Answered {
    /// An answer that carries nothing (a failure on this side, or a fake).
    pub fn clean(result: Result<Vec<u8>, ServiceError>) -> Answered {
        Answered {
            result,
            taint: Taint::NONE,
        }
    }
}

/// Calls to other actors, through the router (whose gate is the Warden).
/// `cause` is the request the call is part of (contract spec 8.5).
pub trait Outbound: Send + Sync + 'static {
    fn call<'a>(
        &'a self,
        to: Address,
        method: &'a str,
        args: Vec<u8>,
        cause: Option<MsgId>,
    ) -> BoxFuture<'a, Answered>;
}

/// For a service run without a kernel: every call fails with a code.
pub struct NoOutbound;

impl Outbound for NoOutbound {
    fn call<'a>(
        &'a self,
        to: Address,
        _method: &'a str,
        _args: Vec<u8>,
        _cause: Option<MsgId>,
    ) -> BoxFuture<'a, Answered> {
        Box::pin(async move {
            Answered::clean(Err(ServiceError::new(
                codes::NO_OUTBOUND,
                format!("this service cannot call {to} here"),
                "run it under the kernel",
            )))
        })
    }
}

/// The caller, its verified grant and the level it runs at, and the way to
/// files (through the Warden) and to other actors (through the router).
#[derive(Clone)]
pub struct CallCtx {
    caller: Address,
    service: Address,
    grant: Arc<VerifiedGrant>,
    runs_as: Level,
    msg_id: MsgId,
    /// The request this call is part of (`Letter::trace`): the cause of
    /// the entries it appends and of the calls it makes.
    trace: MsgId,
    now_ms: u64,
    warden: Arc<Warden>,
    outbound: Arc<dyn Outbound>,
    /// This call's taint bits (spec 8: written in 0.6.0, not enforced).
    /// Owned by the one call; the host puts it on the reply frame.
    taint: Arc<AtomicU32>,
}

impl CallCtx {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        caller: Address,
        service: Address,
        grant: Arc<VerifiedGrant>,
        runs_as: Level,
        msg_id: MsgId,
        now_ms: u64,
        warden: Arc<Warden>,
        outbound: Arc<dyn Outbound>,
    ) -> CallCtx {
        let from_plugin = matches!(caller.pairs().next(), Some(("plugin", _)));
        let taint = Arc::new(AtomicU32::new(if from_plugin {
            Taint::PLUGIN.bits()
        } else {
            Taint::NONE.bits()
        }));
        CallCtx {
            caller,
            service,
            grant,
            runs_as,
            msg_id,
            trace: msg_id,
            now_ms,
            warden,
            outbound,
            taint,
        }
    }

    /// Adds to what this call's answer carries.
    pub fn mark(&self, taint: Taint) {
        self.taint.fetch_or(taint.bits(), Ordering::Relaxed);
    }

    /// What this call's answer carries: PLUGIN for a plugin caller, WEB for a
    /// call the service's `Hosted::web` names, OUTSIDE_WORKSPACE for a path
    /// `resolve` let through outside the workspace (I0), and whatever the
    /// answers of its own `call`s carried.
    pub fn taint(&self) -> Taint {
        Taint(self.taint.load(Ordering::Relaxed))
    }

    pub fn caller(&self) -> &Address {
        &self.caller
    }

    pub fn service(&self) -> &Address {
        &self.service
    }

    /// The node the service runs on: `h7://<owner>/<node>`.
    pub fn node(&self) -> Address {
        self.service.node_address()
    }

    pub fn grant(&self) -> &Arc<VerifiedGrant> {
        &self.grant
    }

    pub fn limits(&self) -> &Limits {
        &self.grant.effective
    }

    pub fn runs_as(&self) -> Level {
        self.runs_as
    }

    pub fn msg_id(&self) -> MsgId {
        self.msg_id
    }

    /// The request this call is part of; the call's own id when it starts one.
    pub fn trace(&self) -> MsgId {
        self.trace
    }

    /// Sets the request this call is part of (the host sets it from the letter).
    pub fn with_trace(mut self, trace: MsgId) -> CallCtx {
        self.trace = trace;
        self
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn allows(&self, tool: &str) -> bool {
        self.grant.effective.tools.allows(tool)
    }

    /// `notes` for a caller at `h7://o/n/plugin/notes` or below it.
    pub fn plugin_name(&self) -> Option<&str> {
        match self.caller.pairs().next() {
            Some(("plugin", name)) => Some(name),
            _ => None,
        }
    }

    /// Paths resolved by the Warden (spec 8: I1's folder jail). A path that
    /// stays relative (I0 with no workspace) is refused: there is no folder
    /// to resolve it against.
    pub fn resolve(&self, wanted: &[PathAccess]) -> Result<(Vec<PathBuf>, Taint), ServiceError> {
        let (paths, taint) = self
            .warden
            .resolve_paths(&self.grant, wanted)
            .map_err(|r| refused(&r))?;
        if paths.iter().any(|p| !p.is_absolute()) {
            return Err(refused(&Refusal::NoWorkspace));
        }
        self.mark(taint);
        Ok((paths, taint))
    }

    pub fn resolve_one(&self, path: &str, write: bool) -> Result<PathBuf, ServiceError> {
        let access = if write {
            PathAccess::write(path)
        } else {
            PathAccess::read(path)
        };
        let (mut paths, _) = self.resolve(&[access])?;
        paths.pop().ok_or_else(|| refused(&Refusal::NoWorkspace))
    }

    /// The grant's workspace folder (with its subdir).
    pub fn workspace_root(&self) -> Result<PathBuf, ServiceError> {
        self.resolve_one(".", false)
    }

    /// Calls a method of the actor at `to` with the service's own grant,
    /// as part of this call's request. The answer's taint is added to this call's (a failed answer too: it
    /// may quote what the callee read).
    pub async fn call(
        &self,
        to: Address,
        method: &str,
        args: Vec<u8>,
    ) -> Result<Vec<u8>, ServiceError> {
        let answered = self.outbound.call(to, method, args, Some(self.trace)).await;
        self.mark(answered.taint);
        answered.result
    }
}
