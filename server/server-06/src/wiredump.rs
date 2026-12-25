//! `h7-server-06 wire dump`: ProtoWire frames on stdin, one canonical JSON
//! line per envelope on stdout (spec 5, 10.3).
//!
//! Each line is Plan 1A's canonical JSON of the envelope plus a `payload`
//! key with the typed form of an `h7.svc.common` payload (Plan 5's
//! framing; `null` for link control and payloads it cannot read). Two
//! things never print by default:
//!
//! - grant tokens are bearer credentials: `{"token":"<hex>"}` becomes
//!   `{"token_hidden":"<len> bytes, blake3 <8 hex>"}` unless `--show-grants`;
//! - the args of a `vault = true` call hold a secret (spec 8): its
//!   `payload_hex` becomes `"hidden: vault call, <len> bytes"` and its
//!   typed body is `null`, always.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};

use h7_kernel::{Envelope, Grant, Kind, MsgId};
use h7_services_api::json::Json;
use h7_services_api::{pb, registry, rt};
use h7_wire::{WireConfig, WireError};
use prost::Message;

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

/// The renderer: remembers open calls (bounded) so replies are typed.
pub struct Dumper {
    opts: DumpOptions,
    json: Option<Json>,
    asked: HashMap<MsgId, Asked>,
    order: VecDeque<MsgId>,
    is_vault: fn(&str, &str) -> bool,
}

/// The schema's answer: is `service.method` a `vault = true` call?
fn registry_vault(service: &str, method: &str) -> bool {
    registry::method(service, method).is_some_and(|m| m.vault)
}

impl Dumper {
    /// A dumper; typed rendering needs the generated descriptors, and is
    /// skipped (payload `null`) if they cannot be read.
    pub fn new(opts: DumpOptions) -> Dumper {
        let json = if opts.typed {
            Json::services().ok()
        } else {
            None
        };
        Dumper {
            opts,
            json,
            asked: HashMap::new(),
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
        let mut line = env.to_canonical_json();
        if !self.opts.show_grants
            && let Grant::Token(token) = &env.grant
        {
            line = line.replacen(
                &format!("{{\"token\":\"{}\"}}", hex::encode(token)),
                &format!("{{\"token_hidden\":\"{}\"}}", hidden_token(token)),
                1,
            );
        }
        if vault {
            line = line.replacen(
                &format!("\"payload_hex\":\"{}\"", hex::encode(&env.payload)),
                &format!(
                    "\"payload_hex\":\"hidden: vault call, {} bytes\"",
                    env.payload.len()
                ),
                1,
            );
        }
        if self.opts.typed {
            let typed = if vault { None } else { self.typed(env) };
            line.pop(); // the closing brace
            line.push_str(",\"payload\":");
            line.push_str(typed.as_deref().unwrap_or("null"));
            line.push('}');
        }
        line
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
        service_key(env).is_some_and(|svc| (self.is_vault)(svc, &method))
    }

    fn remember(&mut self, id: MsgId, asked: Asked) {
        if self.asked.insert(id, asked).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > CALLS_KEPT {
            if let Some(old) = self.order.pop_front() {
                self.asked.remove(&old);
            }
        }
    }

    fn typed(&mut self, env: &Envelope) -> Option<String> {
        let json = self.json.as_ref()?;
        let bytes = env.payload.as_ref();
        match env.kind {
            Kind::Call | Kind::StreamOpen => {
                let call = pb::common::Call::decode(bytes).ok()?;
                let svc = service_key(env);
                let (target, asked) = match &call.target {
                    Some(pb::common::call::Target::Method(m)) => (
                        m.clone(),
                        svc.and_then(|s| registry::method(s, m)).map(Asked::Method),
                    ),
                    Some(pb::common::call::Target::Remote(r)) => {
                        let (s, name) = qualified(svc, r);
                        (
                            r.clone(),
                            s.and_then(|s| registry::remote(s, name)).map(Asked::Remote),
                        )
                    }
                    None => (String::new(), None),
                };
                let body = match asked {
                    Some(Asked::Method(m)) => json.message(m.request, &call.args).ok(),
                    Some(Asked::Remote(r)) => json.message(r.args, &call.args).ok(),
                    None => None,
                };
                if let Some(asked) = asked {
                    self.remember(env.id, asked);
                }
                Some(object("h7.svc.common.Call", &target, body))
            }
            Kind::Reply | Kind::StreamChunk => {
                let reply = pb::common::Reply::decode(bytes).ok()?;
                let asked = env.cause.and_then(|c| self.asked.get(&c).copied());
                if env.kind == Kind::Reply
                    && let Some(cause) = env.cause
                {
                    self.asked.remove(&cause);
                }
                let body = match (&reply.result, asked.and_then(Asked::reply)) {
                    (Some(pb::common::reply::Result::Ok(ok)), Some(name)) => {
                        json.message(name, ok).ok()
                    }
                    (Some(pb::common::reply::Result::Error(e)), _) => json
                        .message("h7.svc.common.ServiceError", &e.encode_to_vec())
                        .ok(),
                    _ => None,
                };
                Some(object("h7.svc.common.Reply", "", body))
            }
            Kind::StreamClose => {
                if let Some(cause) = env.cause {
                    self.asked.remove(&cause);
                }
                let frame = json.message("h7.svc.common.StreamClose", bytes).ok()?;
                Some(object("h7.svc.common.StreamClose", "", Some(frame)))
            }
            Kind::Event => {
                let event = pb::common::Event::decode(bytes).ok()?;
                let svc = service_of(&env.from).or_else(|| service_key(env));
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
                let body = message.and_then(|m| json.message(m, &event.body).ok());
                Some(object("h7.svc.common.Event", &name, body))
            }
            Kind::Ack | Kind::Busy | Kind::Cancel => None,
        }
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
/// apart, never enough to replay one.
pub fn hidden_token(token: &[u8]) -> String {
    let hash = blake3::hash(token);
    format!("{} bytes, blake3 {}", token.len(), &hash.to_hex()[..8])
}

/// The service key a call is for: the id of the last `svc` pair of `to`
/// (`h7://o/n/svc/files` gives `files`).
fn service_key(env: &Envelope) -> Option<&str> {
    service_of(&env.to)
}

fn service_of(addr: &h7_kernel::Address) -> Option<&str> {
    addr.pairs()
        .filter(|(kind, _)| *kind == "svc")
        .map(|(_, id)| id)
        .last()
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
