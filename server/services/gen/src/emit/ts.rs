//! The TS SDK surface (spec 9.1, 9.4): one client class per service over
//! protobuf-es types, the Transport the SDK implements, the error table
//! and an index. protobuf-es writes the message types from the same
//! `.proto` files; Plan 12 adds the replica layer and the real transport.

use std::fmt::Write as _;

use heck::{ToLowerCamelCase, ToUpperCamelCase};

use crate::emit::{HEADER_LINE, OutFile, first_line};
use crate::ir::{BUILTIN_ERRORS, Ir, Node, Service};
use crate::model::{Direction, RemoteKind, Visibility};

pub const TRANSPORT: &str = r#"/**
 * How the generated clients reach the server. The SDK implements it over
 * ProtoWire (Plan 12), framing every payload as h7.svc.common says: call and
 * stream wrap the request as Call { method, args } and unwrap Reply (ok, or
 * reject with its ServiceError) and StreamClose; invoke sends Call { remote,
 * args }; fire, subscribe and listen carry Event { event or remote, body }.
 */
export interface Transport {
  /** One call: request bytes in, reply bytes out. Rejects with the server's ServiceError. */
  call(service: string, method: string, request: Uint8Array): Promise<Uint8Array>;
  /** A stream call: one item per reply. */
  stream(service: string, method: string, request: Uint8Array): AsyncIterable<Uint8Array>;
  /** Subscribes to a replicated event; returns the unsubscribe function. */
  subscribe(service: string, event: string, fn: (payload: Uint8Array) => void): () => void;
  /** Sends a remote event to the server; an unreliable one may be dropped or coalesced. */
  fire(service: string, remote: string, payload: Uint8Array, unreliable: boolean): void;
  /** Asks a remote function. */
  invoke(service: string, remote: string, payload: Uint8Array): Promise<Uint8Array>;
  /** Listens for a remote event from the server; returns the stop function. */
  listen(service: string, remote: string, fn: (payload: Uint8Array) => void): () => void;
}
"#;

pub fn emit(ir: &Ir) -> Vec<OutFile> {
    let head = format!("// {HEADER_LINE}\n");
    let mut out = vec![
        OutFile {
            path: "ts/transport.ts".to_string(),
            contents: format!("{head}{TRANSPORT}"),
        },
        OutFile {
            path: "ts/errors.ts".to_string(),
            contents: errors(ir),
        },
    ];
    let mut index =
        format!("{head}export * from \"./transport.js\";\nexport * from \"./errors.js\";\n");
    for s in ir.services.iter().filter(|s| has_client(s)) {
        out.push(OutFile {
            path: format!("ts/{}.ts", s.key),
            contents: service(s),
        });
        let _ = writeln!(
            index,
            "export * as {} from \"./{}.js\";",
            s.key.to_lower_camel_case(),
            s.key
        );
    }
    out.push(OutFile {
        path: "ts/index.ts".to_string(),
        contents: index,
    });
    out
}

fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn has_client(s: &Service) -> bool {
    !s.calls.is_empty()
        || !s.remotes.is_empty()
        || s.events
            .iter()
            .any(|e| e.visibility == Visibility::Replicated)
        || s.nodes.iter().any(|n| n.view.is_some())
}

fn comment(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace("*/", "* /")
}

fn errors(ir: &Ir) -> String {
    let mut rows: Vec<(String, String, String)> = BUILTIN_ERRORS
        .iter()
        .map(|(c, m, n)| (c.to_string(), m.to_string(), n.to_string()))
        .collect();
    rows.extend(
        ir.errors
            .iter()
            .map(|e| (e.code.clone(), e.message.clone(), e.next.clone())),
    );
    rows.sort();
    let mut o = format!(
        "// {HEADER_LINE}\n/** Every error code, built in and declared, with its message and next step (spec 10.2). */\nexport const ERRORS = {{\n"
    );
    for (code, message, next) in rows {
        let _ = writeln!(
            o,
            "  {}: {{ message: {}, next: {} }},",
            js(&code),
            js(&message),
            js(&next)
        );
    }
    o.push_str("} as const;\n\nexport type ErrorCode = keyof typeof ERRORS;\n");
    o
}

fn service(s: &Service) -> String {
    let mut o = format!(
        "// {HEADER_LINE}\n// {} {}: {}\n",
        s.name,
        s.version,
        first_line(&s.doc)
    );
    o.push_str("import { create, fromBinary, toBinary, type MessageInitShape } from \"@bufbuild/protobuf\";\n");
    o.push_str("import type { Transport } from \"./transport.js\";\n");
    let _ = writeln!(o, "import * as pb from \"./pb/h7/svc/{}_pb.js\";\n", s.key);
    let _ = writeln!(o, "export const SERVICE = {};\n", js(&s.key));
    let nodes: Vec<&Node> = s.nodes.iter().filter(|n| n.view.is_some()).collect();
    if !nodes.is_empty() {
        o.push_str("/** Replicated state-tree nodes: path patterns and child node types. */\nexport const NODES = {\n");
        for n in &nodes {
            let children = n
                .children
                .iter()
                .map(|c| js(c))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                o,
                "  {}: {{ path: {}, children: [{children}] }},",
                n.name,
                js(&n.path)
            );
        }
        o.push_str("} as const;\n\n");
        for v in nodes.iter().filter_map(|n| n.view.as_ref()) {
            let _ = writeln!(
                o,
                "export type {v} = pb.{v};\nexport const {v}Schema = pb.{v}Schema;"
            );
        }
        o.push('\n');
    }
    let _ = writeln!(
        o,
        "/** {} */\nexport class {}Client {{",
        comment(&s.doc),
        s.name
    );
    o.push_str("  private readonly transport: Transport;\n\n  constructor(transport: Transport) {\n    this.transport = transport;\n  }\n");
    let enc = |schema: &str, v: &str| {
        format!("toBinary(pb.{schema}Schema, create(pb.{schema}Schema, {v}))")
    };
    for c in &s.calls {
        let m = c.name.to_lower_camel_case();
        let (req, rep) = (&c.request, &c.reply);
        let mut about = comment(&c.doc);
        let _ = write!(about, " Needs `{}`.", c.requires.tool);
        if !c.errors.is_empty() {
            let _ = write!(about, " Errors: {}.", c.errors.join(", "));
        }
        let _ = writeln!(o, "\n  /** {} */", about.trim());
        if c.stream {
            let _ = writeln!(
                o,
                "  async *{m}(request: MessageInitShape<typeof pb.{req}Schema>): AsyncIterable<pb.{rep}> {{"
            );
            let _ = writeln!(
                o,
                "    for await (const reply of this.transport.stream(SERVICE, {}, {})) {{",
                js(&c.name),
                enc(req, "request")
            );
            let _ = writeln!(
                o,
                "      yield fromBinary(pb.{rep}Schema, reply);\n    }}\n  }}"
            );
        } else {
            let _ = writeln!(
                o,
                "  async {m}(request: MessageInitShape<typeof pb.{req}Schema>): Promise<pb.{rep}> {{"
            );
            let _ = writeln!(
                o,
                "    const reply = await this.transport.call(SERVICE, {}, {});",
                js(&c.name),
                enc(req, "request")
            );
            let _ = writeln!(o, "    return fromBinary(pb.{rep}Schema, reply);\n  }}");
        }
    }
    for e in s
        .events
        .iter()
        .filter(|e| e.visibility == Visibility::Replicated)
    {
        let (p, m) = (e.name.to_upper_camel_case(), &e.message);
        let _ = writeln!(o, "\n  /** {} */", comment(&e.doc));
        let _ = writeln!(o, "  on{p}(fn: (event: pb.{m}) => void): () => void {{");
        let _ = writeln!(
            o,
            "    return this.transport.subscribe(SERVICE, {}, (payload) => fn(fromBinary(pb.{m}Schema, payload)));\n  }}",
            js(&e.name)
        );
    }
    for r in &s.remotes {
        let (p, a) = (r.name.to_upper_camel_case(), &r.args);
        let about = comment(&r.doc);
        if r.kind == RemoteKind::Function {
            let rep = r.reply.clone().unwrap_or_default();
            let _ = writeln!(o, "\n  /** {about} */");
            let _ = writeln!(
                o,
                "  async invoke{p}(args: MessageInitShape<typeof pb.{a}Schema>): Promise<pb.{rep}> {{"
            );
            let _ = writeln!(
                o,
                "    const reply = await this.transport.invoke(SERVICE, {}, {});",
                js(&r.name),
                enc(a, "args")
            );
            let _ = writeln!(o, "    return fromBinary(pb.{rep}Schema, reply);\n  }}");
            continue;
        }
        let unreliable = r.kind == RemoteKind::Unreliable;
        if matches!(r.direction, Direction::ClientToServer | Direction::Both) {
            let _ = writeln!(o, "\n  /** {about} */");
            let _ = writeln!(
                o,
                "  fire{p}(args: MessageInitShape<typeof pb.{a}Schema>): void {{"
            );
            let _ = writeln!(
                o,
                "    this.transport.fire(SERVICE, {}, {}, {unreliable});\n  }}",
                js(&r.name),
                enc(a, "args")
            );
        }
        if matches!(r.direction, Direction::ServerToClient | Direction::Both) {
            let _ = writeln!(o, "\n  /** {about} */");
            let _ = writeln!(o, "  listen{p}(fn: (args: pb.{a}) => void): () => void {{");
            let _ = writeln!(
                o,
                "    return this.transport.listen(SERVICE, {}, (payload) => fn(fromBinary(pb.{a}Schema, payload)));\n  }}",
                js(&r.name)
            );
        }
    }
    o.push_str("}\n");
    o
}
