//! `h7-server wire dump`: ProtoWire frames from a capture file (or
//! stdin), one canonical JSON line per envelope on stdout (spec 5, 10.3).
//!
//! Each line is Plan 1A's canonical JSON of the envelope plus a `payload`
//! key with the typed form of an `h7.svc.common` payload (Plan 5's
//! framing; `null` for link control and payloads it cannot read). Four
//! things never print by default:
//!
//! - grant tokens are bearer credentials: `{"token":"<hex>"}` becomes
//!   `{"token_hidden":"<len> bytes, blake3 <8 hex>"}` unless `--show-grants`;
//! - the gateway hands a client its grant token inside a payload (the
//!   `attach` stream's `AttachInfo` and the `grant` call's reply, Plan 8
//!   decision 9): their `payload_hex` becomes `"hidden: grant, <len>
//!   bytes"` and, in the typed body, only the token field ([`GRANT_FIELDS`])
//!   prints as `"[secret]"`, unless `--show-grants`. The rest of the attach
//!   stream prints: its info, intents and failures (contract spec 8.5). A
//!   gateway stream item is read to tell: only one that is plainly not
//!   `AttachInfo` keeps its hex, so a stream opened before the dump started
//!   hides its token too. A gateway reply whose call the dump never saw may
//!   be a renewal: its hex is hidden and its body is `null`;
//! - a field the schema marks secret (`SECRET_FIELDS`) prints as
//!   `"[secret]"` wherever it is, always;
//! - the args of a `vault = true` call hold a secret (spec 8): its
//!   `payload_hex` becomes `"hidden: vault call, <len> bytes"` and its
//!   typed body is `null`, always.
//!
//! A dumped line is for reading, not for replay: `h7_wire::json::undump`
//! reads only canonical JSON, so it rejects the `payload` key (drop it with
//! `--raw`) and hidden tokens or payloads (keep them with `--show-grants`).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};

use bytes::Bytes;
use h7_errors::{H7Error, codes};
use h7_kernel::{Address, Envelope, Grant, Kind, MsgId};
use h7_services_api::json::Json;
use h7_services_api::{pb, registry, rt};
use h7_wire::{WireConfig, WireError};
use prost::Message;

use crate::error::ServerError;

/// `wire dump` options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpOptions {
    /// Print grant tokens in full (`--show-grants`).
    pub show_grants: bool,
    /// Add the typed `payload` (default; `--raw` turns it off).
    pub typed: bool,
    /// Largest frame accepted (`--max-frame`); the wire's default.
    pub max_frame: usize,
}

impl Default for DumpOptions {
    fn default() -> DumpOptions {
        DumpOptions {
            show_grants: false,
            typed: true,
            max_frame: WireConfig::default().max_frame,
        }
    }
}

/// How many open calls the dump remembers to type their replies.
pub const CALLS_KEPT: usize = 4096;

/// The gateway calls whose replies or stream items carry the client's grant
/// token (Plan 8 decision 9): `attach` (its first item, `AttachInfo`) and
/// `grant` (the renewal). Their raw bytes are hidden.
pub const GRANT_CALLS: &[&str] = &["attach", "grant"];

/// The fields that hold the client's grant token, as (message, field): the
/// only part of those answers the typed body hides.
pub const GRANT_FIELDS: &[(&str, &str)] = &[
    ("h7.svc.gateway.AttachInfo", "grant"),
    ("h7.svc.gateway.GrantReply", "grant"),
];

/// What every gateway stream item's `ok` is, whichever stream it is on
/// (`codec::item` in the gateway). The schema's `<Call>Reply` wraps it in
/// a field, but the wire does not.
pub const SERVER_EVENT: &str = "h7.svc.gateway.ServerEvent";

/// What a call or stream asked for, to type the replies and chunks that
/// name it as their cause.
#[derive(Clone, Copy, Debug)]
enum Asked {
    Method(&'static rt::MethodInfo),
    Remote(&'static rt::RemoteInfo),
}

impl Asked {
    fn reply(self) -> Option<&'static str> {
        match self {
            Asked::Method(m) => Some(m.reply),
            Asked::Remote(r) => r.reply,
        }
    }
}

/// An open call or stream the dump remembers.
#[derive(Clone, Copy, Debug)]
struct Open {
    /// Its schema entry, if the registry knows it.
    asked: Option<Asked>,
    /// Its answers carry a grant token (a gateway `attach` or `grant`).
    grant: bool,
}

/// The renderer: remembers open calls (bounded) so replies are typed.
pub struct Dumper {
    opts: DumpOptions,
    json: Option<Json>,
    open: HashMap<MsgId, Open>,
    order: VecDeque<MsgId>,
    is_vault: fn(&str, &str) -> bool,
}

/// The schema's answer: is `service.method` a `vault = true` call?
fn registry_vault(service: &str, method: &str) -> bool {
    registry::method(service, method).is_some_and(|m| m.vault)
}

impl Dumper {
    /// A dumper; typed rendering needs the generated descriptors. If they
    /// cannot be read it says so once on stderr and prints `payload: null`.
    pub fn new(opts: DumpOptions) -> Dumper {
        let json = if opts.typed {
            match Json::services() {
                Ok(json) => Some(json),
                Err(e) => {
                    eprintln!(
                        "h7-server wire dump: cannot read the service descriptors ({e}); every payload prints as null"
                    );
                    None
                }
            }
        } else {
            None
        };
        Dumper {
            opts,
            json,
            open: HashMap::new(),
            order: VecDeque::new(),
            is_vault: registry_vault,
        }
    }

    /// Replaces how vault calls are recognised (tests use a synthetic one).
    pub fn with_vault(mut self, is_vault: fn(&str, &str) -> bool) -> Dumper {
        self.is_vault = is_vault;
        self
    }

    /// One output line for `env`.
    pub fn line(&mut self, env: &Envelope) -> String {
        let vault = self.vault_call(env);
        let cause = self.cause(env);
        let grant_payload = !self.opts.show_grants && may_carry_grant(env, cause);
        let mut line = env.to_canonical_json();
        let hide_token = !self.opts.show_grants && matches!(env.grant, Grant::Token(_));
        if hide_token || vault || grant_payload {
            line = self.redact(env, &line, hide_token, vault, grant_payload);
        }
        if self.opts.typed {
            let typed = if vault { None } else { self.typed(env, cause) };
            line.pop(); // the closing brace
            line.push_str(",\"payload\":");
            line.push_str(typed.as_deref().unwrap_or("null"));
            line.push('}');
        }
        self.track(env);
        line
    }

    /// Edits the canonical JSON by key, so a change to its layout cannot
    /// let a token or a secret through.
    fn redact(
        &self,
        env: &Envelope,
        line: &str,
        hide_token: bool,
        vault: bool,
        grant_payload: bool,
    ) -> String {
        let Ok(serde_json::Value::Object(mut map)) = serde_json::from_str(line) else {
            // Canonical JSON always parses; if it ever does not, print
            // nothing secret rather than the line.
            return format!(
                "{{\"kind\":\"{}\",\"error\":\"unprintable envelope\"}}",
                env.kind.as_str()
            );
        };
        if hide_token && let Grant::Token(token) = &env.grant {
            let mut hidden = serde_json::Map::new();
            hidden.insert(
                "token_hidden".into(),
                serde_json::Value::String(hidden_token(token)),
            );
            map.insert("grant".into(), serde_json::Value::Object(hidden));
        }
        let why = if vault {
            Some("vault call")
        } else if grant_payload {
            Some("grant")
        } else {
            None
        };
        if let Some(why) = why {
            map.insert(
                "payload_hex".into(),
                serde_json::Value::String(format!("hidden: {why}, {} bytes", env.payload.len())),
            );
        }
        serde_json::Value::Object(map).to_string()
    }

    /// Whether a field prints as `"[secret]"`: one the schema marks
    /// secret, and a grant token unless `--show-grants`.
    fn secret(&self, message: &str, field: &str) -> bool {
        let named = |list: &[(&str, &str)]| list.iter().any(|&(m, f)| m == message && f == field);
        named(registry::SECRET_FIELDS) || (!self.opts.show_grants && named(GRANT_FIELDS))
    }

    fn vault_call(&self, env: &Envelope) -> bool {
        if !matches!(env.kind, Kind::Call | Kind::StreamOpen) {
            return false;
        }
        let Ok(call) = pb::common::Call::decode(env.payload.as_ref()) else {
            return false;
        };
        let Some(pb::common::call::Target::Method(method)) = call.target else {
            return false;
        };
        service_of(&env.to).is_some_and(|svc| (self.is_vault)(svc, &method))
    }

    /// The open call `env` answers, if it answers one the dump remembers.
    fn cause(&self, env: &Envelope) -> Option<Open> {
        match env.kind {
            Kind::Reply | Kind::StreamChunk | Kind::StreamClose => {
                env.cause.and_then(|c| self.open.get(&c).copied())
            }
            _ => None,
        }
    }

    /// Remembers what a call or stream asked for; forgets a call once it is
    /// answered and a stream once it closes.
    fn track(&mut self, env: &Envelope) {
        match env.kind {
            Kind::Call | Kind::StreamOpen => {
                if let Some(open) = opened(env) {
                    self.remember(env.id, open);
                }
            }
            Kind::Reply | Kind::StreamClose => {
                if let Some(cause) = env.cause {
                    self.open.remove(&cause);
                }
            }
            _ => {}
        }
    }

    fn remember(&mut self, id: MsgId, open: Open) {
        if self.open.insert(id, open).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > CALLS_KEPT {
            if let Some(old) = self.order.pop_front() {
                self.open.remove(&old);
            }
        }
    }

    fn typed(&self, env: &Envelope, cause: Option<Open>) -> Option<String> {
        let json = self.json.as_ref()?;
        let secret = |m: &str, f: &str| self.secret(m, f);
        let read = |name: &str, bytes: &[u8]| json.redacted(name, bytes, &secret).ok();
        let bytes = env.payload.as_ref();
        match env.kind {
            Kind::Call | Kind::StreamOpen => {
                let call = pb::common::Call::decode(bytes).ok()?;
                let (target, asked) = match &call.target {
                    Some(pb::common::call::Target::Method(m)) => (m.clone(), lookup(env, &call)),
                    Some(pb::common::call::Target::Remote(r)) => (r.clone(), lookup(env, &call)),
                    None => (String::new(), None),
                };
                let body = match asked {
                    Some(Asked::Method(m)) => read(m.request, call.args.as_slice()),
                    Some(Asked::Remote(r)) => read(r.args, call.args.as_slice()),
                    None => None,
                };
                Some(object("h7.svc.common.Call", &target, body))
            }
            // A client's chunk on its attach stream is a one-way remote,
            // `common.Event` (Plan 8 decision 7), not a `common.Reply`.
            Kind::StreamChunk if is_client(&env.from) => self.event(json, env),
            // A gateway stream item is a `ServerEvent` whatever its stream,
            // so it is typed even when the dump missed the stream's open.
            Kind::StreamChunk if service_of(&env.from) == Some("gateway") => {
                let reply = pb::common::Reply::decode(bytes).ok()?;
                let body = match &reply.result {
                    Some(pb::common::reply::Result::Ok(ok)) => read(SERVER_EVENT, ok.as_slice()),
                    Some(pb::common::reply::Result::Error(e)) => {
                        read("h7.svc.common.ServiceError", e.encode_to_vec().as_slice())
                    }
                    None => None,
                };
                Some(object("h7.svc.common.Reply", "", body))
            }
            Kind::Reply | Kind::StreamChunk => {
                let reply = pb::common::Reply::decode(bytes).ok()?;
                let asked = cause.and_then(|o| o.asked);
                let body = match (&reply.result, asked.and_then(Asked::reply)) {
                    (Some(pb::common::reply::Result::Ok(ok)), Some(name)) => {
                        read(name, ok.as_slice())
                    }
                    (Some(pb::common::reply::Result::Error(e)), _) => {
                        read("h7.svc.common.ServiceError", e.encode_to_vec().as_slice())
                    }
                    _ => None,
                };
                Some(object("h7.svc.common.Reply", "", body))
            }
            Kind::StreamClose => {
                let frame = json.message("h7.svc.common.StreamClose", bytes).ok()?;
                Some(object("h7.svc.common.StreamClose", "", Some(frame)))
            }
            Kind::Event => self.event(json, env),
            Kind::Ack | Kind::Busy | Kind::Cancel => None,
        }
    }

    fn event(&self, json: &Json, env: &Envelope) -> Option<String> {
        let event = pb::common::Event::decode(env.payload.as_ref()).ok()?;
        let svc = service_of(&env.from).or_else(|| service_of(&env.to));
        let (name, message) = match &event.name {
            Some(pb::common::event::Name::Event(e)) => (
                e.clone(),
                svc.and_then(|s| registry::event(s, e)).map(|i| i.message),
            ),
            Some(pb::common::event::Name::Remote(r)) => {
                let (s, n) = qualified(svc, r);
                (
                    r.clone(),
                    s.and_then(|s| registry::remote(s, n)).map(|i| i.args),
                )
            }
            None => (String::new(), None),
        };
        let secret = |m: &str, f: &str| self.secret(m, f);
        let body = message.and_then(|m| json.redacted(m, &event.body, &secret).ok());
        Some(object("h7.svc.common.Event", &name, body))
    }
}

/// A reply or a server's stream item: what answers a call. A client's own
/// chunks on the stream are its events, not answers.
fn carries_answer(env: &Envelope) -> bool {
    match env.kind {
        Kind::Reply => true,
        Kind::StreamChunk => !is_client(&env.from),
        _ => false,
    }
}

/// Whether an answer may hold a grant token: the reply to a gateway
/// `attach` or `grant`, and a gateway reply whose call the dump never saw
/// unless it is an error. A gateway stream item is read instead: it holds
/// none when it is an error or a `ServerEvent` that is not `attach`.
fn may_carry_grant(env: &Envelope, cause: Option<Open>) -> bool {
    if !carries_answer(env) {
        return false;
    }
    let gateway = service_of(&env.from) == Some("gateway");
    if gateway && env.kind == Kind::StreamChunk {
        return !grantless_item(env);
    }
    match cause {
        Some(open) => open.grant,
        None => gateway && !is_error(env),
    }
}

/// Whether an answer reads as an error reply. An error holds no grant.
fn is_error(env: &Envelope) -> bool {
    pb::common::Reply::decode(env.payload.as_ref())
        .is_ok_and(|r| matches!(r.result, Some(pb::common::reply::Result::Error(_))))
}

/// A gateway stream item that cannot hold a grant token: an error, or a
/// `ServerEvent` with exactly one field set and that field not `attach`
/// (a tree batch, summary, log page, failure or intent).
fn grantless_item(env: &Envelope) -> bool {
    let Ok(reply) = pb::common::Reply::decode(env.payload.as_ref()) else {
        return false;
    };
    match reply.result {
        Some(pb::common::reply::Result::Error(_)) => true,
        Some(pb::common::reply::Result::Ok(ok)) => pb::gateway::ServerEvent::decode(ok.as_slice())
            .is_ok_and(|e| {
                let others = [
                    e.tree.is_some(),
                    e.summary.is_some(),
                    e.log.is_some(),
                    e.failure.is_some(),
                    e.intent.is_some(),
                ];
                e.attach.is_none() && others.iter().filter(|s| **s).count() == 1
            }),
        None => false,
    }
}

/// The `ServerEvent` a gateway stream item carries, if `env` is one and it
/// reads as one.
pub(crate) fn server_event(env: &Envelope) -> Option<pb::gateway::ServerEvent> {
    if env.kind != Kind::StreamChunk || service_of(&env.from) != Some("gateway") {
        return None;
    }
    match pb::common::Reply::decode(env.payload.as_ref())
        .ok()?
        .result?
    {
        pb::common::reply::Result::Ok(ok) => pb::gateway::ServerEvent::decode(ok.as_slice()).ok(),
        pb::common::reply::Result::Error(_) => None,
    }
}

/// What a call or stream asks for, if the dump needs to remember it.
fn opened(env: &Envelope) -> Option<Open> {
    let call = pb::common::Call::decode(env.payload.as_ref()).ok()?;
    let grant = matches!(
        &call.target,
        Some(pb::common::call::Target::Method(m))
            if service_of(&env.to) == Some("gateway") && GRANT_CALLS.contains(&m.as_str())
    );
    let asked = lookup(env, &call);
    (asked.is_some() || grant).then_some(Open { asked, grant })
}

/// The schema entry a call names.
fn lookup(env: &Envelope, call: &pb::common::Call) -> Option<Asked> {
    let svc = service_of(&env.to);
    match &call.target {
        Some(pb::common::call::Target::Method(m)) => {
            svc.and_then(|s| registry::method(s, m)).map(Asked::Method)
        }
        Some(pb::common::call::Target::Remote(r)) => {
            let (s, name) = qualified(svc, r);
            s.and_then(|s| registry::remote(s, name)).map(Asked::Remote)
        }
        None => None,
    }
}

/// `{"frame":"<message>","target":"<name>"|null,"body":<typed>|null}`.
fn object(frame: &str, target: &str, body: Option<String>) -> String {
    let target = if target.is_empty() {
        "null".to_string()
    } else {
        serde_json::Value::String(target.to_string()).to_string()
    };
    format!(
        "{{\"frame\":\"{frame}\",\"target\":{target},\"body\":{}}}",
        body.as_deref().unwrap_or("null")
    )
}

/// `<len> bytes, blake3 <first 8 hex digits>`: enough to tell two tokens
/// apart, never enough to replay one. The kernel's `Debug for Grant` is the
/// one source, so the two never drift.
pub fn hidden_token(token: &[u8]) -> String {
    let debug = format!("{:?}", Grant::Token(Bytes::copy_from_slice(token)));
    debug
        .strip_prefix("Token(")
        .and_then(|s| s.strip_suffix(')'))
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} bytes", token.len()))
}

/// The service an address names: the id of its last `svc` pair
/// (`h7://o/n/svc/files` gives `files`), or `gateway` for the gateway
/// (`h7://o/n/gateway/main`, Plan 8).
pub(crate) fn service_of(addr: &Address) -> Option<&str> {
    addr.pairs()
        .filter(|(kind, _)| *kind == "svc")
        .map(|(_, id)| id)
        .last()
        .or_else(|| {
            addr.pairs()
                .any(|(kind, _)| kind == "gateway")
                .then_some("gateway")
        })
}

/// Is `addr` a client (`h7://o/n/client/tui-1`)?
fn is_client(addr: &Address) -> bool {
    addr.pairs().any(|(kind, _)| kind == "client")
}

/// A remote name sent to the gateway is `<key>.<remote>` (Plan 8); a bare
/// name belongs to the service the envelope names.
fn qualified<'a>(svc: Option<&'a str>, name: &'a str) -> (Option<&'a str>, &'a str) {
    match name.split_once('.') {
        Some((key, remote)) => (Some(key), remote),
        None => (svc.or(Some("gateway")), name),
    }
}

/// Reads frames from `input` until it ends, writes one line per envelope
/// to `out`, and returns how many it wrote.
pub fn dump<R: Read, W: Write>(input: R, out: W, opts: DumpOptions) -> Result<u64, WireError> {
    let max = opts.max_frame;
    let mut dumper = Dumper::new(opts);
    h7_wire::json::dump_with(input, out, max, |env| dumper.line(env))
}

/// A dump failure keeps the wire's own code (`h7/wire_frame_too_large`,
/// `h7/wire_bad_frame`, ...) and next step; I/O names the capture.
pub fn dump_error(e: WireError) -> ServerError {
    let next = match &e {
        WireError::Io(_) => "check that the capture can be read and stdout written",
        other => other.next_step(),
    };
    H7Error::new(e.code(), format!("wire dump stopped: {e}"))
        .with_next(next)
        .with_source(e)
        .into()
}

/// The capture file cannot be opened.
pub fn open_error(path: &std::path::Path, e: std::io::Error) -> ServerError {
    H7Error::new(codes::WIRE_IO, format!("cannot read {}", path.display()))
        .with_next("check the capture file's path and that H7 can read it")
        .with_source(e)
        .into()
}
