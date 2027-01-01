//! The TS SDK surface (spec 9.1, 9.4): one client class per service over
//! protobuf-es types, the Transport the SDK implements, the error table
//! and an index. protobuf-es writes the message types from the same
//! `.proto` files; Plan 12 adds the replica layer and the real transport.

use std::fmt::Write as _;

use heck::{ToLowerCamelCase, ToShoutySnakeCase, ToUpperCamelCase};

use h7_errors_model::{Class, Fixer, Link, Retry, Severity, Show, Word};

use crate::emit::json_errors::{JSON, Row, codes, renamed, retired};
use crate::emit::rust_errors::{classified, const_name, is_code};
use crate::emit::{HEADER_LINE, OutFile, first_line, log_kind, summary};
use crate::errlock::release;
use crate::ir::{Event, Ir, Node, Requires, Service};
use crate::model::{Combine, Direction, Isolation, RemoteKind, Visibility, WorkspaceAccess};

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

/// What every enum decoder shares (contract spec 6.1): clients never see a
/// raw number.
pub const ENUMS: &str = r#"/**
 * Where the enum decoders report a value this client does not know. The
 * SDK's `Warnings` is one.
 */
export interface EnumWarnings {
  warn(w: { readonly kind: "unknown_enum"; readonly address?: string; readonly detail: string }): void;
}

/**
 * An enum value as its name. A number or a name this client does not know
 * is "unknown" and raises an `unknown_enum` warning, whose detail is
 * `<Enum>:<value>`. Unset (undefined, 0 or "") is "unknown" with no warning.
 * A string is read as a name, the way the older string props hold it.
 */
export function decodeEnum<N extends string>(
  enumName: string,
  names: Readonly<Record<number, N>>,
  raw: number | string | undefined,
  warnings: EnumWarnings,
  address?: string,
): N | "unknown" {
  if (raw === undefined || raw === 0 || raw === "") return "unknown";
  if (typeof raw === "number") {
    const name = names[raw];
    if (name !== undefined) return name;
  } else {
    const name = Object.values(names).find((n) => n === raw);
    if (name !== undefined) return name;
  }
  const detail = `${enumName}:${raw}`;
  warnings.warn(address === undefined ? { kind: "unknown_enum", detail } : { kind: "unknown_enum", address, detail });
  return "unknown";
}
"#;

pub fn emit(ir: &Ir) -> Vec<OutFile> {
    // Local services are not on the wire.
    let ir = &ir.wire();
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
        OutFile {
            path: "ts/actions.ts".to_string(),
            contents: actions(ir),
        },
        OutFile {
            path: "ts/capabilities.ts".to_string(),
            contents: capabilities(ir),
        },
        OutFile {
            path: "ts/enums.ts".to_string(),
            contents: format!("{head}{ENUMS}"),
        },
        OutFile {
            path: "ts/kinds.ts".to_string(),
            contents: kinds(ir),
        },
    ];
    let mut index = format!(
        "{head}export * from \"./transport.js\";\nexport * from \"./errors.js\";\nexport * from \"./actions.js\";\nexport * from \"./capabilities.js\";\nexport * from \"./enums.js\";\nexport * from \"./kinds.js\";\n"
    );
    let mut aliases: Vec<String> = Vec::new();
    for s in ir.services.iter().filter(|s| has_client(s)) {
        let stem = file_stem(&s.key);
        out.push(OutFile {
            path: format!("ts/{stem}.ts"),
            contents: service(ir, s),
        });
        let alias = namespace_alias(&s.key, &aliases);
        let _ = writeln!(index, "export * as {alias} from \"./{stem}.js\";");
        aliases.push(alias);
    }
    out.push(OutFile {
        path: "ts/index.ts".to_string(),
        contents: index,
    });
    out
}

/// The fixed SDK files next to the service files (without `.ts`).
pub const FIXED_FILES: &[&str] = &[
    "transport",
    "errors",
    "actions",
    "capabilities",
    "enums",
    "kinds",
    "index",
];

/// The file stem for a service: its key, or `<key>.svc` when the key names
/// a fixed SDK file. Keys are snake_case and never hold a dot, so the two
/// forms cannot collide with each other or with another key.
fn file_stem(key: &str) -> String {
    if FIXED_FILES.contains(&key) {
        format!("{key}.svc")
    } else {
        key.to_string()
    }
}

/// The index's namespace name for a service: its key in lowerCamel, with a
/// trailing `_` while it is `default` (which would become the module's
/// default export) or already taken (`get2` and `get_2` both give `get2`).
fn namespace_alias(key: &str, taken: &[String]) -> String {
    let mut alias = key.to_lower_camel_case();
    while alias == "default" || taken.contains(&alias) {
        alias.push('_');
    }
    alias
}

/// The grant facts a call or remote needs (spec 9.1), as one sentence.
fn needs(r: &Requires) -> String {
    let mut v = vec![format!("`{}`", r.tool)];
    match r.workspace {
        WorkspaceAccess::None => {}
        WorkspaceAccess::Read => v.push("workspace read".to_string()),
        WorkspaceAccess::Write => v.push("workspace write".to_string()),
    }
    if r.tokens {
        v.push("tokens".to_string());
    }
    if r.wall_clock {
        v.push("wall clock".to_string());
    }
    if r.spawns {
        v.push("spawns".to_string());
    }
    if r.isolation != Isolation::I4 {
        v.push(format!("isolation up to {:?}", r.isolation));
    }
    format!("Needs {}.", v.join(", "))
}

fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// Every member name `service` gives its client class, with the schema path
/// that makes it, in the order the class declares them. Validation uses it to
/// refuse two members with one name (a TS duplicate-member error).
pub fn members(s: &Service) -> Vec<(String, String)> {
    let mut out = vec![
        ("transport".to_string(), "service".to_string()),
        ("constructor".to_string(), "service".to_string()),
    ];
    for c in &s.calls {
        out.push((c.name.to_lower_camel_case(), format!("calls.{}", c.name)));
    }
    for e in s
        .events
        .iter()
        .filter(|e| e.visibility == Visibility::Replicated)
    {
        let p = e.name.to_upper_camel_case();
        out.push((format!("on{p}"), format!("events.{}", e.name)));
    }
    for r in &s.remotes {
        let p = r.name.to_upper_camel_case();
        let at = format!("remotes.{}", r.name);
        if r.kind == RemoteKind::Function {
            out.push((format!("invoke{p}"), at));
            continue;
        }
        if matches!(r.direction, Direction::ClientToServer | Direction::Both) {
            out.push((format!("fire{p}"), at.clone()));
        }
        if matches!(r.direction, Direction::ServerToClient | Direction::Both) {
            out.push((format!("listen{p}"), at));
        }
    }
    out
}

fn has_client(s: &Service) -> bool {
    !s.calls.is_empty()
        || !s.enums.is_empty()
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

/// A TS type's name, its doc comment, and its values.
type TsType = (&'static str, &'static str, fn() -> Vec<&'static str>);

/// The values of each classification key, for the TS types.
const TS_TYPES: &[TsType] = &[
    (
        "ErrorClass",
        "What kind of failure a code is (error codes spec 6.2).",
        words::<Class>,
    ),
    (
        "Severity",
        "How bad a problem is (error codes spec 6.3).",
        words::<Severity>,
    ),
    (
        "Fixer",
        "Who can fix a problem (error codes spec 6.4).",
        words::<Fixer>,
    ),
    (
        "Retry",
        "Whether the same request may succeed later (error codes spec 6.5).",
        words::<Retry>,
    ),
    (
        "Show",
        "What of a problem may reach a window (error codes spec 6.6).",
        words::<Show>,
    ),
    (
        "Link",
        "How the SDK's link and attach loops treat a code (error codes spec 6.5).",
        words::<Link>,
    ),
];

fn words<W: Word>() -> Vec<&'static str> {
    W::all().iter().map(|w| w.word()).collect()
}

const CODE_SPEC: &str = "/** A code's entry in CODES: the keys of error codes spec 6.1. */
export interface CodeSpec {
  readonly area: string;
  readonly title: string;
  readonly message: string;
  readonly next: string;
  readonly fix: string;
  readonly doc: string;
  readonly class: ErrorClass;
  readonly severity: Severity;
  readonly fixer: Fixer;
  readonly retry: Retry;
  readonly show: Show;
  readonly caller_fault: boolean;
  readonly link: Link | null;
  readonly once: readonly string[];
  readonly fields: readonly string[];
  readonly since: string;
  readonly deprecated: string | null;
  readonly replaces: readonly string[];
}
";

/// `export const NAME = { ... } as const satisfies TYPE;`, one key a line
/// and each record on one line.
fn ts_table(o: &mut String, doc: &str, name: &str, rows: &[Row<'_>], ty: &str) {
    let _ = writeln!(o, "\n/** {doc} */\nexport const {name} = {{");
    for (key, record) in rows {
        let fields: Vec<String> = record
            .iter()
            .map(|(k, v)| format!("{k}: {}", v.render(&JSON)))
            .collect();
        let _ = writeln!(o, "  {}: {{ {} }},", js(key), fields.join(", "));
    }
    let _ = writeln!(o, "}} as const satisfies {ty};");
}

fn errors(ir: &Ir) -> String {
    let release = release();
    let mut o = format!("// {HEADER_LINE}\n");
    for (name, doc, values) in TS_TYPES {
        let values: Vec<String> = values().iter().map(|v| js(v)).collect();
        let _ = writeln!(
            o,
            "/** {doc} */\nexport type {name} = {};\n",
            values.join(" | ")
        );
    }
    o.push_str(CODE_SPEC);
    ts_table(
        &mut o,
        "Every live code, service codes included, sorted by code (error codes spec 7.3).",
        "CODES",
        &codes(ir, &release),
        "Record<string, CodeSpec>",
    );
    o.push_str("\n/** Every live code. */\nexport type ErrorCode = keyof typeof CODES;\n");
    ts_table(
        &mut o,
        "Every name another code took over, by the old name. It resolves to the new code until `alias_until`.",
        "RENAMED",
        &renamed(ir),
        "Record<string, { readonly new: ErrorCode; readonly since: string; readonly alias_until: string }>",
    );
    ts_table(
        &mut o,
        "Every code that is gone. A name in it is never used again.",
        "RETIRED",
        &retired(ir),
        "Record<string, { readonly release: string; readonly replaced_by: string | null; readonly doc: string }>",
    );
    o.push_str("\n/** One constant per code: `Codes.WIRE_BUSY`. An old name is an alias of the code that took it over. */\nexport const Codes = {\n");
    for e in classified(ir) {
        let _ = writeln!(o, "  {}: {},", const_name(&e.code), js(&e.code));
    }
    for (old, entry) in &ir.errors_lock {
        let Some(new) = &entry.renamed else {
            continue;
        };
        if !is_code(old) {
            continue;
        }
        let _ = writeln!(
            o,
            "  /** @deprecated `{old}` was renamed to `{new}`. */\n  {}: {},",
            const_name(old),
            js(new)
        );
    }
    o.push_str("} as const satisfies Record<string, ErrorCode>;\n");
    o
}

fn actions(ir: &Ir) -> String {
    let mut o = format!(
        "// {HEADER_LINE}\n/** Every client action that keys bind to, by id (`<service key>.<name>`), with the server's label and help. Keys stay local to each client. */\nexport const ACTIONS = {{\n"
    );
    for (s, a) in ir.actions() {
        let _ = writeln!(
            o,
            "  {}: {{ service: {}, label: {}, doc: {} }},",
            js(&a.id),
            js(&s.key),
            js(a.label.trim()),
            js(a.doc.trim())
        );
    }
    o.push_str("} as const;\n\nexport type ActionId = keyof typeof ACTIONS;\n");
    o.push_str("\n/** The `/` commands a window runs itself, by name (no slash), with the action each runs. Every other `/` line goes to the server. */\nexport const CLIENT_COMMANDS = {\n");
    for (s, c) in ir.client_commands() {
        let _ = writeln!(
            o,
            "  {}: {{ service: {}, label: {}, doc: {}, action: {} }},",
            js(&c.name),
            js(&s.key),
            js(c.label.trim()),
            js(c.doc.trim()),
            js(&c.action)
        );
    }
    o.push_str("} as const satisfies Record<string, { service: string; label: string; doc: string; action: ActionId }>;\n\nexport type ClientCommand = keyof typeof CLIENT_COMMANDS;\n");
    let (core, input) = ir.reserved().map_or((Vec::new(), Vec::new()), |(_, r)| {
        (r.core.clone(), r.input.clone())
    });
    let list = |keys: &[String]| {
        keys.iter()
            .map(String::as_str)
            .map(js)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = write!(
        o,
        "\n/**\n * The keys H7 keeps for itself (`[reserved]`): `core` in every mode, `input`\n * (with any plain character) outside a plugin's own surface. No action takes one.\n */\nexport const RESERVED_KEYS = {{\n  core: [{}],\n  input: [{}],\n}} as const satisfies {{ core: readonly string[]; input: readonly string[] }};\n",
        list(&core),
        list(&input)
    );
    o
}

fn capabilities(ir: &Ir) -> String {
    let mut o = format!(
        "// {HEADER_LINE}\n/** Every capability this schema can give, one `<service key>.v<major>` per service. A server lists only those of the services it runs in its hello reply, and clients show only listed features. */\nexport const CAPABILITIES = [\n"
    );
    for c in ir.capabilities() {
        let _ = writeln!(o, "  {},", js(&c));
    }
    o.push_str("] as const;\n\nexport type Capability = (typeof CAPABILITIES)[number];\n");
    o
}

fn kinds(ir: &Ir) -> String {
    let mut o =
        format!("// {HEADER_LINE}\nimport type {{ DescMessage }} from \"@bufbuild/protobuf\";\n");
    // Server-only kinds never reach a client.
    let mut rows: Vec<(String, &Service, &Event)> = ir
        .services
        .iter()
        .flat_map(|s| {
            s.events
                .iter()
                .filter(|e| e.log && e.visibility == Visibility::Replicated)
                .map(move |e| (log_kind(s, e), s, e))
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut keys: Vec<&str> = rows.iter().map(|(_, s, _)| s.key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    for k in &keys {
        let _ = writeln!(o, "import * as pb_{k} from \"./pb/h7/svc/{k}_pb.js\";");
    }
    o.push_str(KIND_SPEC);
    o.push_str("\n/** Every log kind a client can see, by `LogEntry.kind` (`<key>.<event>`). */\nexport const KINDS = {\n");
    for (kind, s, e) in &rows {
        let _ = writeln!(
            o,
            "  {}: {{ service: {}, event: {}, schema: pb_{}.{}Schema, summary: {} }},",
            js(kind),
            js(&s.key),
            js(&e.name),
            s.key,
            e.message,
            js(&summary(ir, s, e))
        );
    }
    o.push_str("} as const satisfies Record<string, KindSpec>;\n\nexport type LogKind = keyof typeof KINDS;\n");
    o
}

const KIND_SPEC: &str = "
/** A log kind (contract spec 6.4): the logged event a `LogEntry` of this kind holds. */
export interface KindSpec {
  /** The service key. */
  readonly service: string;
  readonly event: string;
  /** The event message: `fromBinary(schema, entry.payload)`. */
  readonly schema: DescMessage;
  /** The one line a client shows for it. `{field}` stands for that field's value. */
  readonly summary: string;
}
";

/// The service's hook points (plugin API v3 spec 8.1), by dotted name, so
/// a client can word a `thread.hooked` row. Nothing for a service with none.
fn hooks(o: &mut String, s: &Service) {
    if s.hooks.is_empty() {
        return;
    }
    o.push_str("/** Hook points, by dotted name: the key a manifest names, the scope, the verdicts and the fault rule. */\nexport const HOOKS = {\n");
    let list = |items: &[String]| items.iter().map(|i| js(i)).collect::<Vec<_>>().join(", ");
    for h in &s.hooks {
        let combine = match h.combine {
            Combine::Strictest => "strictest",
            Combine::Sequence => "sequence",
            Combine::First => "first",
        };
        let _ = writeln!(
            o,
            "  {}: {{ key: {}, scope: {}, verdicts: [{}], combine: {}, deadline_ms: {}, fail: {}, fail_choices: [{}] }},",
            js(&h.name),
            js(&h.key),
            js(&h.scope),
            list(h.verdicts.as_slice()),
            js(combine),
            h.deadline_ms,
            js(&h.fail),
            list(h.fail_choices.as_slice())
        );
    }
    o.push_str("} as const;\n\nexport type HookPoint = keyof typeof HOOKS;\n\n");
}

/// Each enum's name type and decoder (contract spec 6.1).
fn decoders(o: &mut String, s: &Service) {
    for e in &s.enums {
        let names: Vec<String> = e.values.iter().map(|v| js(&v.name)).collect();
        let table = format!("{}_NAMES", e.name.to_shouty_snake_case());
        let _ = writeln!(
            o,
            "/** {} */\nexport type {}Name = {};",
            comment(&format!("{}: the names of its values.", e.name)),
            e.name,
            if names.is_empty() {
                "never".to_string()
            } else {
                names.join(" | ")
            }
        );
        let entries: Vec<String> = e
            .values
            .iter()
            .map(|v| format!("{}: {}", v.n, js(&v.name)))
            .collect();
        let _ = writeln!(
            o,
            "const {table}: Readonly<Record<number, {}Name>> = {{ {} }};",
            e.name,
            entries.join(", ")
        );
        let about = comment(&e.doc);
        let _ = writeln!(
            o,
            "/** {}{}A number or name this client does not know is \"unknown\" and warns. */",
            about,
            if about.is_empty() { "" } else { " " }
        );
        let _ = writeln!(
            o,
            "export function decode{n}(raw: number | string | undefined, warnings: EnumWarnings, address?: string): {n}Name | \"unknown\" {{\n  return decodeEnum({}, {table}, raw, warnings, address);\n}}\n",
            js(&e.name),
            n = e.name
        );
    }
}

fn service(ir: &Ir, s: &Service) -> String {
    let mut o = format!(
        "// {HEADER_LINE}\n// {} {}: {}\n",
        s.name,
        s.version,
        first_line(&s.doc)
    );
    o.push_str("import { create, fromBinary, toBinary, type MessageInitShape } from \"@bufbuild/protobuf\";\n");
    o.push_str("import type { Transport } from \"./transport.js\";\n");
    if !s.enums.is_empty() {
        o.push_str("import { decodeEnum, type EnumWarnings } from \"./enums.js\";\n");
    }
    let _ = writeln!(o, "import * as pb from \"./pb/h7/svc/{}_pb.js\";\n", s.key);
    let _ = writeln!(o, "export const SERVICE = {};\n", js(&s.key));
    decoders(&mut o, s);
    let nodes: Vec<&Node> = s.nodes.iter().filter(|n| n.view.is_some()).collect();
    if !nodes.is_empty() {
        // Clients never see server-only nodes, not even as a child type. A
        // child of another service keeps its `key.Name` form.
        o.push_str("/** Replicated state-tree nodes: path patterns and child node types. */\nexport const NODES = {\n");
        for n in &nodes {
            let children = n
                .children
                .iter()
                .filter(|c| ir.child(s, c).is_some_and(|(_, n)| n.view.is_some()))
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
    hooks(&mut o, s);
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
        let _ = write!(about, " {}", needs(&c.requires));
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
        let about = format!("{} {}", comment(&r.doc), needs(&r.requires));
        let about = about.trim();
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
