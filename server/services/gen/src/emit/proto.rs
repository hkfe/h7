//! The `.proto` files: the single wire description. prost (Task 12) and
//! protobuf-es (Task 14) both compile from them.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use heck::{ToShoutySnakeCase, ToUpperCamelCase};

use crate::emit::{HEADER_LINE, OutFile};
use crate::ir::{Enum, Ir, Message, Service, package};
use crate::types::{Scalar, TypeRef};

pub fn emit(ir: &Ir) -> Vec<OutFile> {
    // Local services are not on the wire.
    let ir = &ir.wire();
    let mut out = vec![OutFile {
        path: "proto/h7/svc/common.proto".to_string(),
        contents: common_with(has_problems(ir)),
    }];
    for s in &ir.services {
        out.push(OutFile {
            path: format!("proto/h7/svc/{}.proto", s.key),
            contents: service(ir, s),
        });
    }
    out
}

const FRAMING: &str = r#"
// How service traffic rides the frozen envelope (h7.protowire.v1.Envelope.payload).
// The envelope's `to` names the service actor, so a payload names only the
// method, event or remote. KIND_CALL and KIND_STREAM_OPEN carry a Call;
// KIND_REPLY carries a Reply (cause = the call's id); KIND_STREAM_CHUNK carries
// a Reply with ok set; KIND_STREAM_CLOSE carries a StreamClose; KIND_EVENT
// carries an Event.
message Call {
  oneof target {
    // A call's schema name, for example "get".
    string method = 1;
    // A RemoteFunction's schema name, for example "measure".
    string remote = 3;
  }
  // The encoded <Call>Request or <Remote>Remote.
  bytes args = 2;
}

message Reply {
  oneof result {
    // The encoded <Call>Reply or <Remote>RemoteReply.
    bytes ok = 1;
    // The call failed.
    ServiceError error = 2;
  }
  // What the answer carries, as h7_warden::Taint bits (spec 8; 0 is clean).
  uint32 taint = 3;
}

message StreamClose {
  // Unset when the stream ended cleanly.
  ServiceError error = 1;
  // What the whole stream carried, as h7_warden::Taint bits.
  uint32 taint = 2;
}

message Event {
  oneof name {
    // A service event's schema name, for example "renamed".
    string event = 1;
    // A one-way remote's schema name (RemoteEvent or Unreliable), for example "typing".
    string remote = 3;
  }
  // The encoded <Event>Event or <Remote>Remote.
  bytes body = 2;
}
"#;

/// The service that owns the error envelope (error codes spec 9.1).
pub const PROBLEMS: &str = "problems";

/// `common.ServiceError`'s fields as `fields.lock` keeps them: name,
/// number and type. `problem` joins them when the schema has [`PROBLEMS`].
pub const SERVICE_ERROR_FIELDS: &[(&str, u32, &str)] = &[
    ("code", 1, "string"),
    ("message", 2, "string"),
    ("next", 3, "string"),
    ("cause", 4, "string"),
    ("details", 5, "bytes"),
];

/// `common.ServiceError.problem` (error codes spec 9.2).
pub const SERVICE_ERROR_PROBLEM: (&str, u32, &str) = ("problem", 6, "problems.Problem?");

/// `common.ServiceError` in `fields.lock`.
pub const SERVICE_ERROR: &str = "h7.svc.common.ServiceError";

/// Whether the schema declares the `problems` service on the wire, so
/// `ServiceError` carries a `Problem`.
pub fn has_problems(ir: &Ir) -> bool {
    ir.service(PROBLEMS).is_some_and(|s| !s.local)
}

/// `common.proto` for a schema without the `problems` service.
pub fn common() -> String {
    common_with(false)
}

/// `common.proto`; with `problem`, `ServiceError` carries the error codes
/// envelope and the file imports `h7/svc/problems.proto`.
pub fn common_with(problem: bool) -> String {
    let (import, field) = if problem {
        (
            "import \"h7/svc/problems.proto\";\n\n",
            "  // The error codes envelope (error codes spec 9.2). The fields above stay\n  \
             // filled through 0.6.x; code holds a renamed code's old name until its\n  \
             // alias ends.\n  h7.svc.problems.Problem problem = 6;\n",
        )
    } else {
        ("", "")
    };
    format!(
        "// {HEADER_LINE}\nsyntax = \"proto3\";\npackage h7.svc.common;\n\n{import}\
         // The error every call, stream and remote can answer with (spec 10.2).\n\
         message ServiceError {{\n  // \"h7/<name>\".\n  string code = 1;\n  string message = 2;\n  \
         // The next step for the person.\n  string next = 3;\n  // What went wrong underneath, if known.\n  string cause = 4;\n  \
         // The error's details message, encoded.\n  bytes details = 5;\n{field}}}\n{FRAMING}"
    )
}

pub fn service(ir: &Ir, s: &Service) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "// {HEADER_LINE}");
    let summary = crate::emit::first_line(&s.doc);
    if summary.is_empty() {
        let _ = writeln!(o, "// {} {}", s.name, s.version);
    } else {
        let _ = writeln!(o, "// {} {}: {summary}", s.name, s.version);
    }
    o.push_str("syntax = \"proto3\";\n");
    let _ = writeln!(o, "package {};\n", package(&s.key));
    let imports = imports(s);
    for k in &imports {
        let _ = writeln!(o, "import \"h7/svc/{k}.proto\";");
    }
    if !imports.is_empty() {
        o.push('\n');
    }
    for e in &s.enums {
        enum_(&mut o, e);
    }
    for m in &s.messages {
        message(&mut o, ir, s, m);
    }
    if !s.calls.is_empty() {
        doc(&mut o, "", &s.doc);
        let _ = writeln!(o, "service {} {{", s.name);
        for c in &s.calls {
            doc(&mut o, "  ", &c.doc);
            let stream = if c.stream { "stream " } else { "" };
            let _ = writeln!(
                o,
                "  rpc {}({}) returns ({stream}{});",
                c.name.to_upper_camel_case(),
                c.request,
                c.reply
            );
        }
        o.push_str("}\n");
    }
    o
}

fn imports(s: &Service) -> BTreeSet<String> {
    fn collect(t: &TypeRef, own: &str, out: &mut BTreeSet<String>) {
        match t {
            TypeRef::Named {
                service: Some(k), ..
            } if k != own => {
                out.insert(k.clone());
            }
            TypeRef::List(i) | TypeRef::Map(i) => collect(i, own, out),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for m in &s.messages {
        for f in &m.fields {
            collect(&f.ty.ty, &s.key, &mut out);
        }
    }
    out
}

fn doc(o: &mut String, indent: &str, text: &str) {
    for line in text.lines() {
        if line.is_empty() {
            let _ = writeln!(o, "{indent}//");
        } else {
            let _ = writeln!(o, "{indent}// {line}");
        }
    }
}

fn join(ns: &[u32]) -> String {
    ns.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")
}

fn enum_(o: &mut String, e: &Enum) {
    doc(o, "", &e.doc);
    let _ = writeln!(o, "enum {} {{", e.name);
    let prefix = e.name.to_shouty_snake_case();
    let _ = writeln!(o, "  {prefix}_UNSPECIFIED = 0;");
    for v in &e.values {
        let _ = writeln!(o, "  {prefix}_{} = {};", v.name.to_shouty_snake_case(), v.n);
    }
    if !e.reserved.is_empty() {
        let _ = writeln!(o, "  reserved {};", join(&e.reserved));
    }
    o.push_str("}\n\n");
}

fn is_message(ir: &Ir, t: &TypeRef) -> bool {
    matches!(t, TypeRef::Named { service, name } if ir.message(service.as_deref().unwrap_or_default(), name).is_some())
}

fn message(o: &mut String, ir: &Ir, s: &Service, m: &Message) {
    doc(o, "", &m.doc);
    let _ = writeln!(o, "message {} {{", m.name);
    for f in &m.fields {
        doc(o, "  ", &f.doc);
        let label = if f.ty.optional && !is_message(ir, &f.ty.ty) {
            "optional "
        } else {
            ""
        };
        let secret = if f.secret { " // secret" } else { "" };
        let _ = writeln!(
            o,
            "  {label}{} {} = {};{secret}",
            proto_type(ir, s, &f.ty.ty),
            f.name,
            f.n
        );
    }
    if !m.reserved.is_empty() {
        let _ = writeln!(o, "  reserved {};", join(&m.reserved));
    }
    o.push_str("}\n\n");
}

// `ir` stays for the shared emitter signature (later tasks resolve names through it).
#[expect(clippy::only_used_in_recursion)]
pub fn proto_type(ir: &Ir, s: &Service, t: &TypeRef) -> String {
    match t {
        TypeRef::Scalar(sc) => scalar(*sc).to_string(),
        TypeRef::Named { service, name } => match service.as_deref() {
            Some(k) if k != s.key => format!("{}.{name}", package(k)),
            _ => name.clone(),
        },
        TypeRef::List(i) => format!("repeated {}", proto_type(ir, s, i)),
        TypeRef::Map(i) => format!("map<string, {}>", proto_type(ir, s, i)),
    }
}

fn scalar(s: Scalar) -> &'static str {
    match s {
        Scalar::Bool => "bool",
        Scalar::I32 => "int32",
        Scalar::I64 => "int64",
        Scalar::U32 => "uint32",
        Scalar::U64 | Scalar::Time => "uint64",
        Scalar::F64 => "double",
        Scalar::String | Scalar::Address => "string",
        Scalar::Bytes => "bytes",
    }
}
