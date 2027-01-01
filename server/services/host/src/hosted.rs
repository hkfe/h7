//! What a service crate implements for the host, and the grant facts the
//! host checks itself (the Warden's `Action` has no slot for them).

use std::sync::Arc;

use h7_identity::{Level, Limits, NAMED_ONLY_TOOLS, VerifiedGrant};
use h7_kernel::Letter;
use h7_services_api::registry;
use h7_services_api::rt::{self, Dispatched, ServiceError};
use h7_warden::{Origin, Paths, Refusal, Warden};

use crate::ctx::CallCtx;
use crate::error::{denied, refused};
use crate::subscribe;

pub trait Hosted: Send + Sync + 'static {
    /// The schema key: `files`.
    fn key(&self) -> &'static str;
    /// The generated `dispatch` of the service's trait.
    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<Dispatched<'a>, ServiceError>;
    /// The paths a call touches, for the gate (only asked for calls whose
    /// `requires.workspace` is not `none`): `Paths::Unknown` when the args
    /// do not decode.
    fn paths(&self, _method: &str, _args: &[u8]) -> Paths {
        Paths::None
    }
    /// Whether a call reads the web (taint `WEB`).
    fn web(&self, _method: &str) -> bool {
        false
    }
}

fn isolation_rank(i: rt::Isolation) -> u8 {
    match i {
        rt::Isolation::I0 => 0,
        rt::Isolation::I1 => 1,
        rt::Isolation::I2 => 2,
        rt::Isolation::I3 => 3,
        rt::Isolation::I4 => 4,
    }
}

/// The tool (also for spawns, which reach the Warden without one), the
/// call's isolation ceiling, and its workspace access.
pub fn check_requires(
    req: &rt::Requires,
    limits: &Limits,
    runs_as: Level,
) -> Result<(), ServiceError> {
    if !limits.tools.allows(req.tool) {
        return Err(refused(&Refusal::ToolNotGranted(req.tool.to_owned())));
    }
    let ceiling = isolation_rank(req.isolation);
    if runs_as.level() > ceiling {
        return Err(denied(format!(
            "{} is for callers at I{ceiling} or more trusted; this caller runs at {runs_as}",
            req.tool
        )));
    }
    match req.workspace {
        rt::Workspace::None => {}
        rt::Workspace::Read | rt::Workspace::Write => {
            if runs_as >= Level::I1 && limits.workspace.is_none() {
                return Err(refused(&Refusal::NoWorkspace));
            }
            let read_only = limits.workspace.as_ref().is_some_and(|w| w.read_only);
            if matches!(req.workspace, rt::Workspace::Write) && read_only {
                return Err(refused(&Refusal::ReadOnly(req.tool.to_owned())));
            }
        }
    }
    Ok(())
}

/// The consent tool that lets a plugin make `key.method` at I1, if any
/// (owner decision, 28 Dec), from the schema's `GRANTS`: the call's schema
/// is I0, and the scope that holds it is grantable and asks for consent
/// (`consent = "install"` or `"first_use"`). The tool is
/// `consent:<service>` of the scope's service, and only one that `*`
/// never covers counts (`h7_identity::NAMED_ONLY_TOOLS`): `consent:exec`
/// and `consent:git`. So a plugin holds a consented scope only when the
/// person said yes, at install or at first use. Only a caller at a
/// plugin's address (`h7://.../plugin/<name>` or below) gets this: the
/// user's own threads and clients keep the schema's ceiling. The call
/// still checks its own tool and workspace, and its paths stay in the
/// grant's workspace.
pub fn consent_tool(key: &str, method: &str) -> Option<&'static str> {
    let info = registry::method(key, method)?;
    if info.requires.isolation != rt::Isolation::I0 {
        return None;
    }
    let (service, scope) = info.requires.tool.split_once(':')?;
    let scope = registry::grant(service)?.scope(scope)?;
    let held = scope.methods.iter().any(|m| {
        m.split_once('.')
            .is_some_and(|(k, name)| k == key && name == method)
    });
    if !held || !scope.grantable || matches!(scope.consent, rt::Consent::None) {
        return None;
    }
    let tool = format!("consent:{service}");
    NAMED_ONLY_TOOLS.iter().copied().find(|t| *t == tool)
}

/// What [`check_requires`] holds `key.method` to for this caller: the
/// schema's, with the ceiling at I1 for a plugin at I1 whose grant names
/// the call's [`consent_tool`].
pub fn requires_for(
    key: &str,
    method: &str,
    req: &rt::Requires,
    caller: &h7_kernel::Address,
    limits: &Limits,
    runs_as: Level,
) -> rt::Requires {
    let mut req = *req;
    let plugin = matches!(caller.pairs().next(), Some(("plugin", _)));
    let consented = consent_tool(key, method).is_some_and(|t| limits.tools.allows(t));
    if plugin && consented && runs_as == Level::I1 && req.isolation == rt::Isolation::I0 {
        req.isolation = rt::Isolation::I1;
    }
    req
}

/// Everything the host checks before a call runs. `ServiceBehaviour` uses
/// it, and so must any actor that serves a schema service itself: Plan 9's
/// thread actor serves `thread.toml`, and the gate alone cannot see
/// `requires.isolation` (`thread.init` is I0) or the tool of a spawn
/// (`thread.spawn_agent` reaches the gate as `Action::Spawn`).
pub fn admit_call(
    warden: &Warden,
    letter: &Letter,
    key: &str,
    method: &str,
    stream: bool,
    now_ms: u64,
) -> Result<(Arc<VerifiedGrant>, Level), ServiceError> {
    let info =
        registry::method(key, method).ok_or_else(|| ServiceError::unknown_method(key, method))?;
    if info.stream != stream {
        let why = if info.stream {
            format!("{key}.{method} streams: open it with stream_open")
        } else {
            format!("{key}.{method} answers once: send it as a call")
        };
        return Err(ServiceError::bad_request(why));
    }
    let grant = warden
        .caller(
            Origin::Local,
            &letter.from,
            &letter.to,
            &letter.grant,
            now_ms,
        )
        .map_err(|r| refused(&r))?;
    let runs_as = Warden::runs_as(&grant).map_err(|r| refused(&r))?;
    let req = requires_for(
        key,
        method,
        &info.requires,
        &letter.from,
        &grant.effective,
        runs_as,
    );
    check_requires(&req, &grant.effective, runs_as)?;
    Ok((grant, runs_as))
}

/// What the host checks before it keeps a subscription (Plan 10 decision
/// 10): the caller's grant again, its `<key>:subscribe` tool, and that the
/// schema declares the event. The answer is the event name.
pub fn admit_subscribe(
    warden: &Warden,
    letter: &Letter,
    key: &str,
    args: &[u8],
    now_ms: u64,
) -> Result<String, ServiceError> {
    let grant = warden
        .caller(
            Origin::Local,
            &letter.from,
            &letter.to,
            &letter.grant,
            now_ms,
        )
        .map_err(|r| refused(&r))?;
    let tool = subscribe::tool(key);
    if !grant.effective.tools.allows(&tool) {
        return Err(refused(&Refusal::ToolNotGranted(tool)));
    }
    let event = std::str::from_utf8(args)
        .map_err(|_| ServiceError::bad_request("a subscription names its event in UTF-8"))?;
    if registry::event(key, event).is_none() {
        return Err(subscribe::unknown_event(key, event));
    }
    Ok(event.to_owned())
}
