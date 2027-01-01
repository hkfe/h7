//! The `.d.luau` files: plugin API v2 types for every service (spec 12).
//! Plugins are server-side, so they see calls and every event (validation
//! keeps secrets out of events); remotes and nodes are for clients and are
//! not shown here.

use std::fmt::Write as _;

use heck::ToUpperCamelCase;

use h7_errors_model::Class;

use crate::emit::rust_errors::classified;
use crate::emit::{HEADER_LINE, OutFile, first_line, log_kind};
use crate::ir::{CONTEXT_CHIP, Event, Hook, Ir, Message, Origin, Service, Stability};
use crate::model::{CallStatus, Isolation, Level, WorkspaceAccess};
use crate::types::{FieldType, Scalar, TypeRef};

const LUAU_KEYWORDS: &[&str] = &[
    "and", "break", "continue", "do", "else", "elseif", "end", "export", "false", "for",
    "function", "if", "in", "local", "nil", "not", "or", "repeat", "return", "then", "true",
    "type", "typeof", "until", "while",
];

pub fn emit(ir: &Ir) -> Vec<OutFile> {
    let head = format!("--!strict\n-- {HEADER_LINE}\n");
    let mut bundle = format!("{head}-- Every service, for luau-lsp --definitions.\n\n");
    let mut out = Vec::new();
    let mut global = format!(
        "{head}-- The h7:GetService overloads for the generated services. Plan 10 merges\n-- these lines into the plugin API's hand-written Global.d.luau.\n\ndeclare extern type H7 with\n"
    );
    let mut overloads = 0;
    for s in &ir.services {
        let body = body(ir, s);
        bundle.push_str(&body);
        out.push(OutFile {
            path: format!("luau/{}.d.luau", s.name),
            contents: format!("{head}\n{body}"),
        });
        if !s.calls.is_empty() || !plugin_events(ir, s).is_empty() {
            if overloads == 0 {
                global.push_str("\t--- The service named.\n");
            }
            overloads += 1;
            let _ = writeln!(
                global,
                "\tfunction GetService(self, name: \"{0}\"): {0}",
                s.name
            );
        }
    }
    global.push_str("end\n\ndeclare h7: H7\n");
    out.push(OutFile {
        path: "luau/h7-services.d.luau".to_string(),
        contents: bundle,
    });
    out.push(OutFile {
        path: "luau/Global.d.luau".to_string(),
        contents: global,
    });
    out
}

/// Where `Errors.d.luau` goes, from the repository root, beside the
/// service types (error codes spec 7.3).
pub const ERRORS_PATH: &str = "devtools/docs/types/services/Errors.d.luau";

/// Where the committed service types go, from the repository root.
pub const SERVICES_DIR: &str = "devtools/docs/types/services";

/// One committed `<Name>.d.luau` per service, local ones too, under
/// [`SERVICES_DIR`] (contract spec 7.2): what `plugin check` runs
/// `luau-analyze` against. Each is the same file as `luau/<Name>.d.luau`.
pub fn services(ir: &Ir) -> Vec<OutFile> {
    let head = format!("--!strict\n-- {HEADER_LINE}\n");
    ir.services
        .iter()
        .map(|s| OutFile {
            path: format!("{SERVICES_DIR}/{}.d.luau", s.name),
            contents: format!("{head}\n{}", body(ir, s)),
        })
        .collect()
}

/// `Errors.d.luau`: `ErrorCode`, a string union of every live `h7/` code,
/// and `ErrorClass`, for plugin authors and `luau-analyze`.
pub fn errors(ir: &Ir) -> String {
    let mut o = format!(
        "--!strict\n-- {HEADER_LINE}\n-- Every H7 error code and class (error codes spec 7.3).\n\n--- Every live H7 error code.\nexport type ErrorCode =\n"
    );
    for (n, e) in classified(ir).iter().enumerate() {
        let bar = if n == 0 { "" } else { "| " };
        let _ = writeln!(o, "\t{bar}\"{}\"", e.code);
    }
    let classes: Vec<String> = Class::ALL
        .iter()
        .map(|c| format!("\"{}\"", c.as_str()))
        .collect();
    let _ = writeln!(
        o,
        "\n--- What kind of failure a code is.\nexport type ErrorClass = {}",
        classes.join(" | ")
    );
    o
}

/// Every event whose message holds no secret (validation already refuses
/// secrets in events). Task 11's Luau bindings must use the same filter.
pub fn plugin_events<'a>(ir: &Ir, s: &'a Service) -> Vec<&'a Event> {
    s.events
        .iter()
        .filter(|e| !ir.message_has_secret(&s.key, &e.message))
        .collect()
}

pub fn luau_type(ir: &Ir, ft: &FieldType) -> String {
    let mut t = base(ir, &ft.ty);
    if ft.optional {
        t.push('?');
    }
    t
}

fn base(ir: &Ir, t: &TypeRef) -> String {
    match t {
        TypeRef::Scalar(Scalar::Bool) => "boolean".to_string(),
        TypeRef::Scalar(Scalar::String | Scalar::Address) => "string".to_string(),
        TypeRef::Scalar(Scalar::Bytes) => "buffer".to_string(),
        TypeRef::Scalar(_) => "number".to_string(),
        TypeRef::Named { service, name } => {
            let k = service.as_deref().unwrap_or_default();
            let svc = ir.service(k).map(|s| s.name.as_str()).unwrap_or(k);
            format!("{svc}{name}")
        }
        TypeRef::List(i) => format!("{{ {} }}", base(ir, i)),
        TypeRef::Map(i) => format!("{{ [string]: {} }}", base(ir, i)),
    }
}

/// `nil` for an empty reply, the one field's type, or `<Service><Reply>`.
pub fn reply_type(ir: &Ir, s: &Service, reply: &Message) -> String {
    match reply.fields.as_slice() {
        [] => "nil".to_string(),
        [f] => luau_type(ir, &f.ty),
        _ => format!("{}{}", s.name, reply.name),
    }
}

/// A call argument's name in Luau: a keyword gets a trailing `_`.
pub fn param(name: &str) -> String {
    if LUAU_KEYWORDS.contains(&name) {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

fn doc(o: &mut String, indent: &str, text: &str) {
    for line in text.lines() {
        let line = format!("{indent}--- {line}");
        let _ = writeln!(o, "{}", line.trim_end());
    }
}

fn since(s: &Service) -> String {
    semver::Version::parse(&s.version)
        .map(|v| format!("{}.{}", v.major, v.minor))
        .unwrap_or_else(|_| s.version.clone())
}

/// The doc tags of a call, signal or hook point (plugin API v3 spec 16.5):
/// `@proposed` or `@internal for <plugins>`, `@since` (the schema's own,
/// else the service's version) and `@deprecated` with its release, what to
/// use instead and the release that removes it.
fn stability_tags(o: &mut String, indent: &str, s: &Service, st: &Stability) {
    match st.level {
        Level::Stable => {}
        Level::Proposed => {
            let _ = writeln!(o, "{indent}--- @proposed");
        }
        Level::Internal => {
            let _ = writeln!(
                o,
                "{indent}--- @internal for {}",
                st.internal_for.join(", ")
            );
        }
    }
    let since = st.since.clone().unwrap_or_else(|| since(s));
    let _ = writeln!(o, "{indent}--- @since {since}");
    if let Some(d) = &st.deprecated {
        let instead = d
            .use_
            .as_ref()
            .map(|u| format!(", use {u}"))
            .unwrap_or_default();
        let _ = writeln!(
            o,
            "{indent}--- @deprecated since {}{instead}; removed in {}",
            d.since, d.removal
        );
    }
}

fn isolation(i: Isolation) -> &'static str {
    match i {
        Isolation::I0 => "I0",
        Isolation::I1 => "I1",
        Isolation::I2 => "I2",
        Isolation::I3 => "I3",
        Isolation::I4 => "I4",
    }
}

/// A hook point's verdicts as one Luau union (plugin API v3 spec 8.4):
/// `"pass"`, `"ask"` or `{ Ask = reason }`, an `add_context` chip, and a
/// reason or text for every other verdict.
pub fn verdict_union(s: &Service, h: &Hook) -> String {
    let mut arms = Vec::new();
    for v in &h.verdicts {
        let tag = v.to_upper_camel_case();
        match v.as_str() {
            "pass" => arms.push("\"pass\"".to_string()),
            "ask" => {
                arms.push("\"ask\"".to_string());
                arms.push(format!("{{ {tag}: string }}"));
            }
            "add_context" => arms.push(format!("{{ {tag}: {}{CONTEXT_CHIP} }}", s.name)),
            _ => arms.push(format!("{{ {tag}: string }}")),
        }
    }
    arms.join(" | ")
}

/// The service and type of the thread event envelope (plugin API v3 8.5).
/// Its service's file also declares `Events`, the typed stream the plugin
/// runtime adds to that service's table (`Threads.Events`).
pub const THREAD_EVENTS: (&str, &str) = ("threads", "ThreadEvent");

/// `<Service>Event`, one arm per log kind a plugin may see, its `Body`
/// typed as that kind's message; `<Service>EventFilter`; and the
/// `<Service>Events` type with `Connect`.
fn thread_event_types(o: &mut String, ir: &Ir, s: &Service) {
    let n = &s.name;
    let mut kinds: Vec<(String, String)> = Vec::new();
    // Local services are not on the wire: no thread log holds their events.
    let wire = ir.wire();
    for svc in &wire.services {
        for e in plugin_events(ir, svc).into_iter().filter(|e| e.log) {
            let Some(m) = svc.message(&e.message) else {
                continue;
            };
            let fields = m
                .fields
                .iter()
                .map(|f| format!("{}: {}", f.name.to_upper_camel_case(), luau_type(ir, &f.ty)))
                .collect::<Vec<_>>()
                .join(", ");
            let body = if fields.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {fields} }}")
            };
            kinds.push((log_kind(svc, e), body));
        }
    }
    kinds.sort();
    let _ = writeln!(
        o,
        "--- One thread event as Threads.Events hands it: the {n}{} envelope with\n--- Body decoded. Kind is the log kind (thread.tool_result); Turn and Backend\n--- are stamped from the Thread node as the event is delivered.",
        THREAD_EVENTS.1
    );
    let _ = writeln!(
        o,
        "export type {n}EventOf<K, B> = {{\n\tThread: string,\n\tSeq: number,\n\tTurn: number?,\n\tKind: K,\n\tAtMs: number,\n\tBackend: string?,\n\tBody: B,\n}}\n"
    );
    o.push_str("--- A typed thread event: one arm per log kind.\n");
    let _ = writeln!(o, "export type {n}Event =");
    for (kind, body) in &kinds {
        let _ = writeln!(o, "\t| {n}EventOf<\"{kind}\", {body}>");
    }
    if kinds.is_empty() {
        let _ = writeln!(o, "\t{n}EventOf<string, {{}}>");
    }
    o.push('\n');
    o.push_str("--- What Events:Connect delivers. Kinds: log kinds (a name without a dot\n--- means thread.<name>); nil means every kind. Thread: one thread's address;\n--- nil means every thread.\n");
    let _ = writeln!(
        o,
        "export type {n}EventFilter = {{\n\tKinds: {{ string }}?,\n\tThread: string?,\n}}\n"
    );
    let _ = writeln!(o, "declare extern type {n}Events with");
    o.push_str("\t--- Calls fn with each event that matches filter, until disconnected. A\n\t--- connection that falls 1,000 events behind is closed with h7/svc_busy;\n\t--- onError gets the code, the last seq fn was given and why, and the plugin may\n\t--- connect again and read what it missed with Transcript. Without\n\t--- threads:read it is closed at once with the code that names the scope.\n");
    let _ = writeln!(
        o,
        "\tfunction Connect(self, filter: {n}EventFilter, fn: ({n}Event) -> (), onError: ((code: string, lastSeq: number, message: string) -> ())?): Connection"
    );
    o.push_str("end\n\n");
}

fn body(ir: &Ir, s: &Service) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "-- {} {}: {}\n", s.name, s.version, first_line(&s.doc));
    for e in &s.enums {
        doc(&mut o, "", &e.doc);
        let values = e
            .values
            .iter()
            .map(|v| format!("\"{}\"", v.name))
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(o, "export type {}{} = {values}\n", s.name, e.name);
    }
    for m in s
        .messages
        .iter()
        .filter(|m| m.origin == Origin::Type || (m.origin == Origin::Reply && m.fields.len() > 1))
    {
        doc(&mut o, "", &m.doc);
        let _ = writeln!(o, "export type {}{} = {{", s.name, m.name);
        for f in &m.fields {
            doc(&mut o, "\t", &f.doc);
            let _ = writeln!(
                o,
                "\t{}: {},",
                f.name.to_upper_camel_case(),
                luau_type(ir, &f.ty)
            );
        }
        o.push_str("}\n\n");
    }
    for h in &s.hooks {
        let _ = writeln!(o, "--- What a `{}` handler may answer.", h.name);
        stability_tags(&mut o, "", s, &h.stability);
        let _ = writeln!(
            o,
            "export type {}{} = {}\n",
            s.name,
            h.verdict_type(),
            verdict_union(s, h)
        );
    }
    let events = plugin_events(ir, s);
    if s.calls.is_empty() && events.is_empty() {
        return o;
    }
    let thread_events = s.key == THREAD_EVENTS.0 && s.message(THREAD_EVENTS.1).is_some();
    if thread_events {
        thread_event_types(&mut o, ir, s);
    }
    let _ = writeln!(o, "declare extern type {} with", s.name);
    if thread_events {
        o.push_str("\t--- Typed thread events (plugin API v3 8.5). Bodies need threads:read.\n");
        let _ = writeln!(o, "\tEvents: {}Events", s.name);
    }
    for c in &s.calls {
        let (Some(req), Some(rep)) = (s.message(&c.request), s.message(&c.reply)) else {
            continue;
        };
        doc(&mut o, "\t", &c.doc);
        let _ = writeln!(o, "\t--- @tool {}", c.requires.tool);
        match c.requires.workspace {
            WorkspaceAccess::None => {}
            WorkspaceAccess::Read => o.push_str("\t--- @workspace read\n"),
            WorkspaceAccess::Write => o.push_str("\t--- @workspace write\n"),
        }
        if c.requires.tokens {
            o.push_str("\t--- @tokens\n");
        }
        if c.requires.wall_clock {
            o.push_str("\t--- @wall_clock\n");
        }
        if c.requires.spawns {
            o.push_str("\t--- @spawns\n");
        }
        if c.requires.isolation != Isolation::I4 {
            let _ = writeln!(o, "\t--- @isolation {}", isolation(c.requires.isolation));
        }
        if c.vault {
            o.push_str("\t--- @vault\n");
        }
        for code in &c.errors {
            let _ = writeln!(o, "\t--- @error {code}");
        }
        if c.stream {
            o.push_str("\t--- @stream\n");
        }
        if c.status == CallStatus::Parked {
            o.push_str("\t--- @parked\n");
        }
        stability_tags(&mut o, "\t", s, &c.stability);
        let params: String = req
            .fields
            .iter()
            .map(|f| format!(", {}: {}", param(&f.name), luau_type(ir, &f.ty)))
            .collect();
        let wrap = if c.stream { "Stream" } else { "Future" };
        let _ = writeln!(
            o,
            "\tfunction {}(self{params}): {wrap}<{}>",
            c.name.to_upper_camel_case(),
            reply_type(ir, s, rep)
        );
    }
    for e in events {
        let Some(m) = s.message(&e.message) else {
            continue;
        };
        doc(&mut o, "\t", &e.doc);
        o.push_str("\t--- @signal\n");
        stability_tags(&mut o, "\t", s, &e.stability);
        let types = if m.fields.is_empty() {
            "()".to_string()
        } else {
            m.fields
                .iter()
                .map(|f| luau_type(ir, &f.ty))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = writeln!(o, "\t{}: Signal<{types}>", e.name.to_upper_camel_case());
    }
    o.push_str("end\n\n");
    o
}
