//! One Rust trait per service with calls, and its `dispatch`: decode the
//! request, call the trait, encode the reply or the stream of replies. Per
//! service with remotes: a `<Name>Remotes` trait and `dispatch_remote` for
//! what clients send, and a `send_<remote>` framer for what the server sends.

use std::fmt::Write as _;

use crate::emit::{error_enum, first_line, rust_ident, service_trait};
use crate::ir::{Ir, Remote, Service};
use crate::model::{Direction, RemoteKind};

pub fn emit(ir: &Ir) -> String {
    let mut o = String::new();
    for s in ir
        .services
        .iter()
        .filter(|s| !s.calls.is_empty() || !s.remotes.is_empty())
    {
        service(&mut o, s);
    }
    o
}

/// The client sends it: a function, or an event or unreliable remote going client-to-server or both ways.
fn from_client(r: &Remote) -> bool {
    r.kind == RemoteKind::Function
        || matches!(r.direction, Direction::ClientToServer | Direction::Both)
}

/// The server sends it: an event or unreliable remote going server-to-client or both ways.
fn to_client(r: &Remote) -> bool {
    r.kind != RemoteKind::Function
        && matches!(r.direction, Direction::ServerToClient | Direction::Both)
}

fn doc(o: &mut String, indent: &str, text: &str) {
    for line in text.lines() {
        let _ = writeln!(o, "{indent}/// {line}");
    }
}

fn service(o: &mut String, s: &Service) {
    let _ = writeln!(
        o,
        "#[allow(dead_code, unused_imports, clippy::all)]\npub mod {} {{",
        s.key
    );
    let _ = writeln!(
        o,
        "    //! {} {}: {}",
        s.name,
        s.version,
        first_line(&s.doc)
    );
    o.push_str("    use super::errors::*;\n    use super::{pb, rt};\n\n");
    if !s.calls.is_empty() {
        calls(o, s);
    }
    remotes(o, s);
    o.push_str("}\n\n");
}

fn calls(o: &mut String, s: &Service) {
    let (key, tr, en) = (&s.key, service_trait(&s.name), error_enum(&s.name));
    doc(o, "    ", &s.doc);
    o.push_str("    ///\n    /// `Ctx` is what the service host passes with each call (the caller, its grant).\n");
    let _ = writeln!(o, "    pub trait {tr}<Ctx: ?Sized + Sync>: Send + Sync {{");
    for c in &s.calls {
        doc(o, "        ", &c.doc);
        let ret = if c.stream {
            "rt::BoxStream"
        } else {
            "rt::BoxFuture"
        };
        let _ = writeln!(
            o,
            "        fn {}<'a>(&'a self, ctx: &'a Ctx, req: pb::{key}::{}) -> {ret}<'a, Result<pb::{key}::{}, {en}>>;",
            rust_ident(&c.name),
            c.request,
            c.reply
        );
    }
    o.push_str("    }\n\n");
    o.push_str(
        "    /// Decodes `payload` as `method`'s request, calls `svc` and encodes the reply.\n",
    );
    o.push_str(
        "    /// The service host passes `Call.method` and `Call.args` after the Warden has\n",
    );
    o.push_str("    /// checked the call against `registry::method`, and frames the result with\n");
    o.push_str("    /// `rt::reply` and `rt::stream_close`.\n");
    let _ = writeln!(
        o,
        "    pub fn dispatch<'a, Ctx: ?Sized + Sync>(svc: &'a dyn {tr}<Ctx>, ctx: &'a Ctx, method: &str, payload: &[u8]) -> Result<rt::Dispatched<'a>, rt::ServiceError> {{"
    );
    o.push_str("        match method {\n");
    for c in &s.calls {
        let m = rust_ident(&c.name);
        let _ = writeln!(o, "            {:?} => {{", c.name);
        let _ = writeln!(
            o,
            "                let req = <pb::{key}::{} as prost::Message>::decode(payload).map_err(rt::ServiceError::bad_request)?;",
            c.request
        );
        if c.stream {
            let _ = writeln!(
                o,
                "                Ok(rt::Dispatched::Stream(rt::encode_stream(svc.{m}(ctx, req))))"
            );
        } else {
            let _ = writeln!(o, "                let fut = svc.{m}(ctx, req);");
            o.push_str("                Ok(rt::Dispatched::Unary(Box::pin(async move { fut.await.map(|r| prost::Message::encode_to_vec(&r)).map_err(rt::ServiceError::from) })))\n");
        }
        o.push_str("            }\n");
    }
    let _ = writeln!(
        o,
        "            _ => Err(rt::ServiceError::unknown_method({key:?}, method)),"
    );
    o.push_str("        }\n    }\n\n");
}

fn remotes(o: &mut String, s: &Service) {
    let key = &s.key;
    let incoming: Vec<&Remote> = s.remotes.iter().filter(|r| from_client(r)).collect();
    if !incoming.is_empty() {
        let tr = format!("{}Remotes", s.name);
        let _ = writeln!(
            o,
            "    /// The server side of {}'s remotes that clients send (spec 9.3).",
            s.name
        );
        let _ = writeln!(o, "    pub trait {tr}<Ctx: ?Sized + Sync>: Send + Sync {{");
        for r in &incoming {
            doc(o, "        ", &r.doc);
            let m = rust_ident(&r.name);
            match (&r.reply, r.kind) {
                (Some(reply), RemoteKind::Function) => {
                    let _ = writeln!(
                        o,
                        "        fn {m}<'a>(&'a self, ctx: &'a Ctx, args: pb::{key}::{}) -> rt::BoxFuture<'a, Result<pb::{key}::{reply}, rt::ServiceError>>;",
                        r.args
                    );
                }
                _ => {
                    let _ = writeln!(
                        o,
                        "        fn {m}<'a>(&'a self, ctx: &'a Ctx, args: pb::{key}::{}) -> rt::BoxFuture<'a, ()>;",
                        r.args
                    );
                }
            }
        }
        o.push_str("    }\n\n");
        o.push_str("    /// Decodes `payload` as `remote`'s args and calls `svc`. The gateway passes the\n");
        o.push_str(
            "    /// `Call.remote` or `Event.remote` name after checking the remote's grant and\n",
        );
        o.push_str("    /// rate against `registry::remote`.\n");
        let _ = writeln!(
            o,
            "    pub fn dispatch_remote<'a, Ctx: ?Sized + Sync>(svc: &'a dyn {tr}<Ctx>, ctx: &'a Ctx, remote: &str, payload: &[u8]) -> Result<rt::Dispatched<'a>, rt::ServiceError> {{"
        );
        o.push_str("        match remote {\n");
        for r in &incoming {
            let m = rust_ident(&r.name);
            let _ = writeln!(o, "            {:?} => {{", r.name);
            let _ = writeln!(
                o,
                "                let args = <pb::{key}::{} as prost::Message>::decode(payload).map_err(rt::ServiceError::bad_request)?;",
                r.args
            );
            if r.kind == RemoteKind::Function {
                let _ = writeln!(o, "                let fut = svc.{m}(ctx, args);");
                o.push_str("                Ok(rt::Dispatched::Unary(Box::pin(async move { fut.await.map(|r| prost::Message::encode_to_vec(&r)) })))\n");
            } else {
                let _ = writeln!(
                    o,
                    "                Ok(rt::Dispatched::OneWay(svc.{m}(ctx, args)))"
                );
            }
            o.push_str("            }\n");
        }
        let _ = writeln!(
            o,
            "            _ => Err(rt::ServiceError::unknown_remote({key:?}, remote)),"
        );
        o.push_str("        }\n    }\n\n");
    }
    for r in s.remotes.iter().filter(|r| to_client(r)) {
        doc(o, "    ", &r.doc);
        o.push_str("    ///\n    /// Frames it as the `KIND_EVENT` payload the gateway sends to clients.\n");
        let _ = writeln!(
            o,
            "    pub fn send_{}(args: &pb::{key}::{}) -> pb::common::Event {{",
            r.name, r.args
        );
        let _ = writeln!(
            o,
            "        pb::common::Event {{ name: Some(pb::common::event::Name::Remote({:?}.to_string())), body: prost::Message::encode_to_vec(args) }}",
            r.name
        );
        o.push_str("    }\n\n");
    }
}
