//! The client protocol (spec 9.4) over Plan 5's frozen `h7.svc.common`
//! framing: conversions from the tree and subscriptions, open and call
//! decoding, and the Warden classifier.
//!
//! Wire rules (Plan 8 decision 7): a client opens a subscription with a
//! `stream_open` to the gateway carrying `common.Call { method, args }`;
//! the gateway answers with `stream_chunk`s of `common.Reply { ok =
//! ServerEvent }` and ends with `stream_close` (`common.StreamClose`). A
//! remote function is a `call` with `common.Call { remote }`. A remote
//! event rides the attach stream as `common.Event { remote, body }`.
//! Remote names sent to the gateway are qualified, `"<key>.<remote>"`; a
//! bare name means the `gateway` service.

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{AddrPattern, Address, Envelope, Hash, Kind};
use h7_services_api::problem::{self, Caller};
use h7_services_api::registry;
use h7_services_api::rt::{self, RemoteInfo, Visibility};
use h7_statetree::Value;
use h7_statetree::image::Mark;
use h7_statetree::schema::NodeTypes;
use h7_statetree::summary::Summary;
use h7_statetree::tree::Change;
use h7_warden::{Action, Classify, Paths};
use prost::Message;

pub use h7_services_api::pb;

use crate::GatewayError;
use crate::config::GatewayConfig;
use crate::kinds::value_to_pb;
use crate::logsub::LogPage;
use crate::remotes::remote_id;
use crate::treesub::{TreeBatch, TreeOpen};

use pb::common as c;
use pb::gateway as g;

/// A message's protobuf bytes.
pub fn encode<M: Message>(m: &M) -> Bytes {
    Bytes::from(m.encode_to_vec())
}

/// Most marks one `tree` open may carry. A resume names one mark per
/// thread it saw, so this is far above any real client; it only bounds
/// what a single open can make the gateway decode and hold.
pub const MAX_OPEN_MARKS: usize = 4096;

fn bad(e: impl std::fmt::Display) -> GatewayError {
    GatewayError::BadRequest(e.to_string())
}

pub fn mark_to_pb(thread: &Address, m: &Mark) -> g::Mark {
    g::Mark {
        thread: thread.to_string(),
        seq: m.seq,
        hash: m.hash.as_bytes().to_vec(),
    }
}

pub fn mark_from_pb(m: &g::Mark) -> Result<(Address, Mark), GatewayError> {
    let thread: Address = m.thread.parse().map_err(bad)?;
    let hash = Hash::from_slice(&m.hash).map_err(bad)?;
    Ok((thread, Mark { seq: m.seq, hash }))
}

/// One tree change. `prop` is the property's schema field number, kept
/// stable by fields.lock (review I4).
pub fn change_to_pb(change: &Change, types: &NodeTypes) -> g::Delta {
    match change {
        Change::Set {
            addr,
            ty,
            prop,
            value,
            src,
            ..
        } => g::Delta {
            set: Some(g::PropDelta {
                node: addr.to_string(),
                node_type: (*ty).to_owned(),
                prop: prop_number(types, ty, prop),
                value: (!matches!(value, Value::Null)).then(|| value_to_pb(value)),
                src_thread: src.as_ref().map(|s| s.thread.to_string()),
                src_seq: src.as_ref().map_or(0, |s| s.seq),
            }),
            removed: None,
        },
        Change::Removed { addr, ty, .. } => g::Delta {
            set: None,
            removed: Some(g::Removed {
                node: addr.to_string(),
                node_type: (*ty).to_owned(),
            }),
        },
    }
}

/// The schema field number of `ty.prop`. Treesub only emits schema
/// props, so a miss means the schema and the tree drifted apart: say so
/// in the trace rather than send field 0 without a word.
fn prop_number(types: &NodeTypes, ty: &str, prop: &str) -> u32 {
    match types.for_name(ty).and_then(|t| t.prop(prop)) {
        Some(p) => p.n,
        None => {
            tracing::warn!(
                node_type = ty,
                prop,
                "tree prop is not in the schema; sent as field 0"
            );
            0
        }
    }
}

pub fn batch_to_pb(b: &TreeBatch, types: &NodeTypes) -> g::TreeBatch {
    g::TreeBatch {
        full: b.full,
        reset_ephemeral: b.reset_ephemeral,
        resets: b.resets.iter().map(ToString::to_string).collect(),
        deltas: b.changes.iter().map(|ch| change_to_pb(ch, types)).collect(),
        marks: b.marks.iter().map(|(t, m)| mark_to_pb(t, m)).collect(),
        live: b.live,
    }
}

fn counts(m: &BTreeMap<String, u64>) -> Vec<g::Count> {
    m.iter()
        .map(|(name, count)| g::Count {
            name: name.clone(),
            count: *count,
        })
        .collect()
}

pub fn summary_to_pb(s: &Summary) -> g::SummaryUpdate {
    g::SummaryUpdate {
        nodes: s.nodes,
        statuses: counts(&s.by_status),
        types: counts(&s.by_type),
        tokens: s.tokens,
        phases_done: s.phases_done,
        phases_total: s.phases_total,
    }
}

pub fn log_to_pb(p: &LogPage) -> g::LogBatch {
    g::LogBatch {
        thread: p.thread.to_string(),
        entries: p.entries.iter().map(|b| b.to_vec()).collect(),
        head: Some(mark_to_pb(&p.thread, &p.head)),
        reset: p.reset,
        live: p.live,
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The error as it travels. `h7/busy` carries `gateway.Busy` in `details`.
pub fn service_error(e: &GatewayError) -> rt::ServiceError {
    let mut err = rt::ServiceError::new(e.code(), e.to_string(), e.next_step());
    if let Some(wait) = e.retry_after() {
        err.details = g::Busy {
            retry_after_ms: millis(wait),
        }
        .encode_to_vec();
    }
    err
}

/// The wait an `h7/busy` error asks for; `None` for any other code.
pub fn busy_of(code: &str, details: &[u8]) -> Option<Duration> {
    if code != h7_errors::codes::BUSY.as_str() {
        return None;
    }
    g::Busy::decode(details)
        .ok()
        .map(|b| Duration::from_millis(b.retry_after_ms))
}

/// A `KIND_REPLY` payload.
pub fn reply(result: Result<Vec<u8>, &GatewayError>) -> c::Reply {
    service_reply(result.map_err(service_error))
}

/// A call's `KIND_REPLY` payload for a window: an error goes as
/// [`window_error`] does.
pub fn service_reply(result: Result<Vec<u8>, rt::ServiceError>) -> c::Reply {
    service_reply_for(result, Caller::Client)
}

/// [`service_reply`] for a call `caller` made ([`caller_of`]).
pub fn service_reply_for(
    result: Result<Vec<u8>, rt::ServiceError>,
    caller: Caller<'_>,
) -> c::Reply {
    let result = match result {
        Ok(bytes) => c::reply::Result::Ok(bytes),
        Err(e) => c::reply::Result::Error(window_error_for(e, caller)),
    };
    c::Reply {
        result: Some(result),
        taint: 0,
    }
}

/// Who made a client's call to `service.remote` (error codes spec 6.4):
/// the person for `commands.run`, whose line they typed as a `/command`;
/// the client itself for any other call.
pub fn caller_of(service: &str, remote: &str) -> Caller<'static> {
    if service == "commands" && remote == "run" {
        Caller::Person
    } else {
        Caller::Client
    }
}

/// A failed call as the window that made it gets it (error codes spec
/// 9.4): the caller is a client, so a `caller_fault` code is H7's to fix,
/// and `show` is applied to the envelope and the old fields alike. What
/// `show` keeps back goes to server.log.
pub fn window_error(e: rt::ServiceError) -> c::ServiceError {
    window_error_for(e, Caller::Client)
}

/// [`window_error`] for a call `caller` made: a `caller_fault` code is
/// the person's to fix when they typed it.
pub fn window_error_for(e: rt::ServiceError, caller: Caller<'_>) -> c::ServiceError {
    if let Some(text) = problem::withheld(&e) {
        let code = e.code.as_str();
        // server.log uses the severity's level (error codes spec 6.3).
        match problem::level_of(problem::problem_of(&e).severity) {
            "info" => tracing::info!(code, "a failed call's text, kept from the window: {text}"),
            "warn" => tracing::warn!(code, "a failed call's text, kept from the window: {text}"),
            _ => tracing::error!(code, "a failed call's text, kept from the window: {text}"),
        }
    }
    problem::to_window(e, caller)
}

/// A `KIND_STREAM_CHUNK` payload: `Reply { ok = ServerEvent }`.
pub fn item(ev: g::ServerEvent) -> c::Reply {
    rt::reply(Ok(ev.encode_to_vec()))
}

/// A `KIND_STREAM_CLOSE` payload.
pub fn close(e: Option<&GatewayError>) -> c::StreamClose {
    c::StreamClose {
        error: e.map(|e| window_error(service_error(e))),
        taint: 0,
    }
}

/// An in-stream refusal on the attach stream.
pub fn failure(e: &GatewayError) -> g::Failure {
    failure_of(service_error(e))
}

/// A failed call as an in-stream refusal: `problem` set as for
/// [`window_error`], the old fields filled from it (error codes spec 9.3).
pub fn failure_of(e: rt::ServiceError) -> g::Failure {
    failure_for(e, Caller::Client)
}

/// [`failure_of`] for a call `caller` made ([`caller_of`]).
pub fn failure_for(e: rt::ServiceError, caller: Caller<'_>) -> g::Failure {
    let e = window_error_for(e, caller);
    let problem = e.problem.map(|p| *p).unwrap_or_default();
    g::Failure {
        code: e.code,
        message: e.message,
        next: e.next,
        retry_after_ms: problem.retry_after_ms.unwrap_or(0),
        problem: Some(problem),
    }
}

/// A subscription a client opens.
#[derive(Debug)]
pub enum Open {
    Attach(g::AttachRequest),
    Tree(TreeOpen),
    Summary {
        pattern: AddrPattern,
        every: Duration,
    },
    Log {
        thread: Address,
        from: Option<Mark>,
    },
}

/// Decodes a `stream_open` payload: `common.Call { method: attach | tree |
/// summary | log }`. Short patterns resolve against `client`.
pub fn decode_open(
    payload: &[u8],
    client: &Address,
    cfg: &GatewayConfig,
) -> Result<Open, GatewayError> {
    let call = c::Call::decode(payload).map_err(bad)?;
    let Some(c::call::Target::Method(method)) = call.target else {
        return Err(GatewayError::BadRequest(
            "a stream_open to the gateway names a method".into(),
        ));
    };
    let args = call.args.as_slice();
    match method.as_str() {
        "attach" => Ok(Open::Attach(g::AttachRequest::decode(args).map_err(bad)?)),
        "tree" => {
            let t = g::TreeRequest::decode(args).map_err(bad)?;
            if t.marks.len() > MAX_OPEN_MARKS {
                return Err(GatewayError::BadRequest(format!(
                    "a tree open carries at most {MAX_OPEN_MARKS} marks, not {}",
                    t.marks.len()
                )));
            }
            let pattern = AddrPattern::parse(&t.pattern, client).map_err(bad)?;
            let marks = t
                .marks
                .iter()
                .map(mark_from_pb)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Open::Tree(TreeOpen {
                pattern,
                rules: t.rules,
                marks,
                resume: t.resume,
            }))
        }
        "summary" => {
            let s = g::SummaryRequest::decode(args).map_err(bad)?;
            let pattern = AddrPattern::parse(&s.pattern, client).map_err(bad)?;
            let every = if s.every_ms == 0 {
                cfg.summary_default
            } else {
                Duration::from_millis(u64::from(s.every_ms)).max(cfg.summary_min)
            };
            Ok(Open::Summary { pattern, every })
        }
        "log" => {
            let l = g::LogRequest::decode(args).map_err(bad)?;
            let thread: Address = l.thread.parse().map_err(bad)?;
            let from = match &l.from {
                Some(m) => {
                    let (on, mark) = mark_from_pb(m)?;
                    if on != thread {
                        return Err(GatewayError::BadRequest(format!(
                            "the mark is for {on}, not {thread}"
                        )));
                    }
                    Some(mark)
                }
                None => None,
            };
            Ok(Open::Log { thread, from })
        }
        other => Err(GatewayError::BadRequest(format!(
            "the gateway has no stream method {other}"
        ))),
    }
}

/// `"key.name"`, or a bare name for the gateway's own remotes.
fn find_remote(name: &str) -> Result<&'static RemoteInfo, GatewayError> {
    let (service, remote) = name.split_once('.').unwrap_or(("gateway", name));
    registry::remote(service, remote)
        .ok_or_else(|| GatewayError::UnknownRemote(format!("{service}.{remote}")))
}

/// A `call` to the gateway.
#[derive(Debug)]
pub enum Inbound {
    Remote {
        info: &'static RemoteInfo,
        args: Bytes,
    },
    Method {
        method: String,
        args: Bytes,
    },
}

/// Decodes a `call` payload: `common.Call` naming a remote or a method.
pub fn decode_call(payload: &[u8]) -> Result<Inbound, GatewayError> {
    let call = c::Call::decode(payload).map_err(bad)?;
    let args = Bytes::from(call.args);
    match call.target {
        Some(c::call::Target::Remote(name)) => Ok(Inbound::Remote {
            info: find_remote(&name)?,
            args,
        }),
        Some(c::call::Target::Method(method)) => Ok(Inbound::Method { method, args }),
        None => Err(GatewayError::BadRequest(
            "a call names a method or a remote".into(),
        )),
    }
}

/// Decodes a client's one-way remote on the attach stream:
/// `common.Event { remote, body }`.
pub fn decode_remote_event(payload: &[u8]) -> Result<(&'static RemoteInfo, Bytes), GatewayError> {
    let ev = c::Event::decode(payload).map_err(bad)?;
    match ev.name {
        Some(c::event::Name::Remote(name)) => Ok((find_remote(&name)?, Bytes::from(ev.body))),
        _ => Err(GatewayError::BadRequest(
            "a client event on the attach stream names a remote".into(),
        )),
    }
}

/// A server-to-client remote, its name qualified.
pub fn remote_event(info: &RemoteInfo, body: Vec<u8>) -> c::Event {
    c::Event {
        name: Some(c::event::Name::Remote(remote_id(info))),
        body,
    }
}

/// Log kinds of logged server-only events: never sent to clients
/// (decision 14).
pub fn server_only_kinds() -> Vec<&'static str> {
    registry::EVENTS
        .iter()
        .filter(|e| e.visibility == Visibility::ServerOnly)
        .filter_map(|e| e.log_kind)
        .collect()
}

/// Tells the Warden which tool a call or stream open to the gateway uses.
///
/// "To the gateway" means any address within it, the same test
/// `Gateway::deliver` uses, so a sub-address cannot skip the tool check.
///
/// The Warden classifies only first envelopes. Remote events a client
/// fires on the attach stream (`stream_chunk`, for example
/// `gateway.presence` with `requires.tool = "gateway:presence"`) are never
/// seen here: the session must check each remote's `requires.tool`
/// against the attach grant itself (Plan 8 decision 10).
pub struct GatewayClassify {
    gateway: Address,
}

impl GatewayClassify {
    pub fn new(gateway: Address) -> GatewayClassify {
        GatewayClassify { gateway }
    }
}

impl Classify<Bytes> for GatewayClassify {
    /// A `call` or `stream_open` to the gateway is the remote's or the
    /// method's `requires.tool`. Anything else, or a payload that names
    /// nothing known, is a plain call: the session refuses it with a code.
    fn action(&self, env: &Envelope<Bytes>) -> Action {
        if !matches!(env.kind, Kind::Call | Kind::StreamOpen) || !env.to.is_within(&self.gateway) {
            return Action::Call;
        }
        let tool = match decode_call(&env.payload) {
            Ok(Inbound::Remote { info, .. }) => Some(info.requires.tool),
            Ok(Inbound::Method { method, .. }) => {
                registry::method("gateway", &method).map(|m| m.requires.tool)
            }
            Err(_) => None,
        };
        match tool {
            Some(name) if !name.is_empty() => Action::Tool {
                name: name.to_owned(),
                paths: Paths::None,
                web: false,
            },
            _ => Action::Call,
        }
    }
}
