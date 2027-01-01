//! Every schema rule the lowering does not already enforce. Each problem
//! names its file and key path, so `h7-services-gen` can list them all.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors_model::{ErrorDecl, Fixer, rules};
use heck::ToUpperCamelCase;

use crate::emit::{
    event_static, method_static, node_static, remote_static, rust_ident, shows_as_one, ts,
};
use crate::error::Diag;
use crate::ir::{
    BACKENDS_KEY, CONTEXT_CHIP, ErrorInfo, Event, HOOK_VERDICT_ENUM, HOOK_VERDICTS, Hook, Ir,
    LEGACY_TOOLS, MAX_HOOK_DEADLINE_MS, Message, NOT_VERDICTS, Node, Origin, STRICTEST_VERDICTS,
    Service, Stability, raise_site_fields,
};
use crate::model::{
    Combine, Consent, Isolation, Level, ParamKind, RemoteKind, Visibility, WorkspaceAccess,
};
use crate::types::{Scalar, TypeRef};

const MAX_FIELD: u32 = 536_870_911;
/// Protobuf enum numbers are int32.
const MAX_ENUM_VALUE: u32 = 2_147_483_647;
const PROTOBUF_RESERVED: std::ops::RangeInclusive<u32> = 19_000..=19_999;
const RESERVED_FIELD_NAMES: &[&str] = &["self", "super", "crate", "Self"];
const ERROR_FIELD_BANNED: &[&str] = &["source", "backtrace"];
/// Service keys that name a module of `services.rs` (each service is a
/// sibling `pub mod <key>`), or that prost and Rust paths cannot use.
const RESERVED_KEYS: &[&str] = &[
    "pb", "rt", "registry", "errors", "luau", "self", "super", "crate",
];
/// The server's built-in commands (`server/commands`, contract spec 6.5).
/// A client command cannot take one of these names, or the window would
/// run it in the server's place. `quit` is left out: it stays a server
/// command for one release beside the client one, and goes at 0.7.
pub const SERVER_COMMANDS: &[&str] = &[
    "backend", "effort", "help", "log", "mode", "model", "plugin", "plugins", "version",
];
/// The registry tiers a scope's `tiers` and a param's `token_tiers` may name.
const TIERS: &[&str] = &["official", "verified", "community", "unverified"];

pub fn validate(ir: &Ir) -> Vec<Diag> {
    let mut d = Vec::new();
    services(ir, &mut d);
    errors(ir, &mut d);
    areas(ir, &mut d);
    for s in &ir.services {
        service(ir, s, &mut d);
    }
    cycles(ir, &mut d);
    import_cycles(ir, &mut d);
    actions(ir, &mut d);
    client_commands(ir, &mut d);
    reserved_keys(ir, &mut d);
    node_paths_unique(ir, &mut d);
    statics_unique(ir, &mut d);
    luau_types_unique(ir, &mut d);
    local_services(ir, &mut d);
    scopes(ir, &mut d);
    tool_scopes(ir, &mut d);
    hooks(ir, &mut d);
    levels(ir, &mut d);
    d
}

/// Names that differ only where heck drops an underscore (`foo_1`, `foo1`)
/// become one generated name (`Foo1`): a Luau key, a prost variant, an error
/// variant. Report each later one against the first.
fn pascal_unique<'a>(
    file: &str,
    names: impl IntoIterator<Item = (&'a str, String)>,
    d: &mut Vec<Diag>,
) {
    let mut made: BTreeMap<String, &str> = BTreeMap::new();
    for (name, at) in names {
        let pascal = name.to_upper_camel_case();
        match made.get(pascal.as_str()) {
            Some(prev) => d.push(Diag::new(
                file,
                at,
                format!(
                    "`{name}` and `{prev}` both become `{pascal}` in generated code; rename one"
                ),
            )),
            None => {
                made.insert(pascal, name);
            }
        }
    }
}

pub fn is_pascal(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.chars().all(|c| c.is_ascii_alphanumeric())
        && s.to_upper_camel_case() == s
}

fn is_luau_global(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

pub fn is_snake(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !s.contains("__")
        && !s.ends_with('_')
}

fn services(ir: &Ir, d: &mut Vec<Diag>) {
    let mut names = BTreeSet::new();
    for s in &ir.services {
        let f = s.file.as_str();
        // A local service has no Rust trait, so its Luau name may be an
        // acronym such as `UI`.
        let named = if s.local {
            is_luau_global(&s.name)
        } else {
            is_pascal(&s.name)
        };
        if !named {
            d.push(Diag::new(
                f,
                "service.name",
                format!("`{}` is not PascalCase", s.name),
            ));
        }
        if !is_snake(&s.key) {
            d.push(Diag::new(
                f,
                "service.key",
                format!("`{}` is not snake_case", s.key),
            ));
        }
        if s.key == "common" {
            d.push(Diag::new(
                f,
                "service.key",
                "`common` is the package of the shared ServiceError",
            ));
        } else if RESERVED_KEYS.contains(&s.key.as_str()) || rust_ident(&s.key) != s.key {
            d.push(Diag::new(
                f,
                "service.key",
                format!(
                    "`{}` is a Rust keyword or a module `services.rs` already has (pb, rt, registry, errors, luau); pick another key",
                    s.key
                ),
            ));
        }
        let taken = s
            .messages
            .iter()
            .map(|m| (m.name.as_str(), m.schema_path()))
            .chain(
                s.enums
                    .iter()
                    .map(|e| (e.name.as_str(), format!("enums.{}", e.name))),
            )
            .find(|(n, _)| *n == s.name);
        if let Some((_, at)) = taken {
            d.push(Diag::new(
                f,
                at,
                format!(
                    "`{}` is the service's name, which its Protobuf package already uses; rename one",
                    s.name
                ),
            ));
        }
        if !names.insert(s.name.as_str()) {
            d.push(Diag::new(
                f,
                "service.name",
                format!("`{}` is already another service's name", s.name),
            ));
        }
        if semver::Version::parse(&s.version).is_err() {
            d.push(Diag::new(
                f,
                "service.version",
                format!("`{}` is not a semver version such as 1.0.0", s.version),
            ));
        }
    }
}

/// Why an error message's braces are wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaceholderError {
    #[error("a `}}` without `{{`; braces only wrap a field name")]
    CloseWithoutOpen,
    #[error("a `{{` without `}}`")]
    OpenWithoutClose,
    #[error("`{{{0}}}`: braces only wrap a snake_case field name")]
    NotSnake(String),
}

/// The `{name}` placeholders of an error message; any other brace is an error.
pub fn placeholders(message: &str) -> Result<Vec<String>, PlaceholderError> {
    let mut out = Vec::new();
    let mut rest = message;
    while let Some(i) = rest.find(['{', '}']) {
        if rest[i..].starts_with('}') {
            return Err(PlaceholderError::CloseWithoutOpen);
        }
        let after = &rest[i + 1..];
        let end = after.find('}').ok_or(PlaceholderError::OpenWithoutClose)?;
        let name = &after[..end];
        if !is_snake(name) {
            return Err(PlaceholderError::NotSnake(name.to_string()));
        }
        out.push(name.to_string());
        rest = &after[end + 1..];
    }
    Ok(out)
}

fn errors(ir: &Ir, d: &mut Vec<Diag>) {
    let mut seen = BTreeSet::new();
    for e in ir.codes() {
        let f = e.file.as_str();
        let at = |what: &str| format!("errors.{}.{what}", e.name);
        if !is_snake(&e.name) {
            d.push(Diag::new(
                f,
                format!("errors.{}", e.name),
                "error names are snake_case",
            ));
        }
        if e.name.to_upper_camel_case() == "Self" {
            d.push(Diag::new(
                f,
                format!("errors.{}", e.name),
                "`self` becomes the error variant `Self`, a Rust keyword; pick another name",
            ));
        }
        if e.name.to_upper_camel_case() == "Other" {
            d.push(Diag::new(
                f,
                format!("errors.{}", e.name),
                "`other` is the generated catch-all error variant; pick another name",
            ));
        }
        if !e.code.strip_prefix("h7/").is_some_and(is_snake) {
            d.push(Diag::new(
                f,
                at("code"),
                format!("`{}` is not h7/snake_case", e.code),
            ));
        }
        if !seen.insert(e.code.as_str()) {
            d.push(Diag::new(
                f,
                at("code"),
                format!("`{}` is declared twice", e.code),
            ));
        }
        // An area file's code may leave its message to the raise site, and
        // nobody takes a next step for a code an author or nothing fixes.
        let needs_message = !e.in_area_file();
        let needs_next = !e
            .class
            .is_some_and(|c| matches!(c.fixer, Fixer::Author | Fixer::Nobody));
        if (needs_message && e.message.trim().is_empty())
            || (needs_next && e.next.trim().is_empty())
        {
            d.push(Diag::new(
                f,
                format!("errors.{}", e.name),
                "an error needs a message and a next step",
            ));
        }
        classified(ir, e, d);
        let fields = e
            .details
            .as_deref()
            .and_then(|m| ir.message(e.service.as_deref().unwrap_or_default(), m))
            .map(|m| m.fields.as_slice())
            .unwrap_or_default();
        for fl in fields {
            let fat = format!("errors.{}.fields.{}", e.name, fl.name);
            if !matches!(fl.ty.ty, TypeRef::Scalar(_)) {
                d.push(Diag::new(f, fat.clone(), "error details are scalars"));
            }
            if ERROR_FIELD_BANNED.contains(&fl.name.as_str()) || rust_ident(&fl.name) != fl.name {
                d.push(Diag::new(f, fat, format!("`{}` cannot name an error field (a Rust keyword, or thiserror's source/backtrace)", fl.name)));
            }
        }
        // An area file's holes are the raise site's: the rules check them.
        let typed = if e.in_area_file() {
            ""
        } else {
            e.message.as_str()
        };
        match placeholders(typed) {
            Err(why) => d.push(Diag::new(f, at("message"), why.to_string())),
            Ok(names) => {
                for p in names {
                    match fields.iter().find(|fl| fl.name == p) {
                        None => d.push(Diag::new(
                            f,
                            at("message"),
                            format!("`{{{p}}}` names no field of this error"),
                        )),
                        Some(fl)
                            if fl.ty.optional || fl.ty.ty == TypeRef::Scalar(Scalar::Bytes) =>
                        {
                            d.push(Diag::new(
                                f,
                                at("message"),
                                format!("`{{{p}}}` must name a required field that is not bytes"),
                            ))
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }
}

/// The keys of error codes spec 6.1 beyond a message and a next step: the
/// area exists, the class keys follow the rules of 6.7, `replaces` names
/// only names that are gone, and versions are semver.
fn classified(ir: &Ir, e: &ErrorInfo, d: &mut Vec<Diag>) {
    let f = e.file.as_str();
    let at = |what: &str| format!("errors.{}.{what}", e.name);
    if let Some(area) = &e.area
        && ir.area(area).is_none()
    {
        d.push(Diag::new(
            f,
            at("area"),
            format!("`{area}` is no area: name a service, or declare it in errors/{area}.toml"),
        ));
    }
    for (key, version) in [("since", &e.since), ("deprecated", &e.deprecated)] {
        if let Some(v) = version
            && semver::Version::parse(v).is_err()
        {
            d.push(Diag::new(f, at(key), format!("`{v}` is not semver")));
        }
    }
    for old in &e.replaces {
        if !old.strip_prefix("h7/").is_some_and(is_snake) && !is_second_namespace(old) {
            d.push(Diag::new(
                f,
                at("replaces"),
                format!("`{old}` is not h7/snake_case"),
            ));
        } else if ir.code(old).is_some() {
            d.push(Diag::new(
                f,
                at("replaces"),
                format!("`{old}` is still declared; a code replaces only names that are gone"),
            ));
        }
        let others: Vec<&str> = ir
            .codes()
            .filter(|o| o.code < e.code && o.replaces.contains(old))
            .map(|o| o.code.as_str())
            .collect();
        if let Some(first) = others.first() {
            d.push(Diag::new(
                f,
                at("replaces"),
                format!("`{old}` is already replaced by `{first}`"),
            ));
        }
    }
    let Some(c) = e.class else {
        d.push(Diag::new(
            f,
            format!("errors.{}", e.name),
            "a code needs `class`, `severity`, `fixer` and `retry`",
        ));
        return;
    };
    for (key, text) in [("title", &e.title), ("doc", &e.doc)] {
        if text.trim().is_empty() {
            d.push(Diag::new(
                f,
                at(key),
                format!("a code with class keys needs a `{key}`"),
            ));
        }
    }
    // A service's codes fill their typed fields; any other code, the holes
    // its raise site fills.
    let details: Vec<&str> = match (&e.service, &e.details) {
        (Some(key), Some(m)) => ir
            .message(key, m)
            .map(|m| m.fields.iter().map(|fl| fl.name.as_str()).collect())
            .unwrap_or_default(),
        (Some(_), None) => Vec::new(),
        (None, _) if e.in_area_file() => {
            raise_site_fields(e.area.as_deref().unwrap_or_default()).to_vec()
        }
        (None, _) => Vec::new(),
    };
    let once: Vec<&str> = e.once.iter().map(String::as_str).collect();
    let decl = ErrorDecl {
        code: &e.code,
        area: e.area.as_deref().unwrap_or_default(),
        class: c.class,
        severity: c.severity,
        fixer: c.fixer,
        retry: c.retry,
        show: e.show,
        caller_fault: e.caller_fault,
        link: e.link,
        message: &e.message,
        next: &e.next,
        fix: &e.fix,
        fields: &details,
        once: &once,
    };
    for broken in rules::check(&decl) {
        // A typed message's holes are checked above, with their field types.
        if broken.rule == 6 && broken.key == "message" && !e.in_area_file() {
            continue;
        }
        d.push(Diag::new(
            f,
            at(broken.key),
            format!("{broken} (error codes rule {})", broken.rule),
        ));
    }
}

/// A name of the miette namespace that ended (error codes spec 5.1):
/// `h7::<snake_case>::<snake_case>`. A code may replace one.
fn is_second_namespace(name: &str) -> bool {
    name.strip_prefix("h7::")
        .and_then(|rest| rest.split_once("::"))
        .is_some_and(|(a, b)| is_snake(a) && is_snake(b))
}

/// Each `[area]`: a snake_case name and a prefix that is empty or
/// `<snake_case>_`, with a doc and an owner.
fn areas(ir: &Ir, d: &mut Vec<Diag>) {
    for a in ir.areas.iter().filter(|a| !a.service) {
        let f = a.file.as_str();
        if !is_snake(&a.name) {
            d.push(Diag::new(f, "area.name", "area names are snake_case"));
        }
        if !a.prefix.is_empty() && !a.prefix.strip_suffix('_').is_some_and(is_snake) {
            d.push(Diag::new(
                f,
                "area.prefix",
                format!("`{}` is not empty or a snake_case word and `_`", a.prefix),
            ));
        }
        for (key, text) in [("doc", &a.doc), ("owner", &a.owner)] {
            if text.trim().is_empty() {
                d.push(Diag::new(
                    f,
                    format!("area.{key}"),
                    format!("an area needs a `{key}`"),
                ));
            }
        }
    }
}

fn service(ir: &Ir, s: &Service, d: &mut Vec<Diag>) {
    let f = s.file.as_str();
    for m in s.messages.iter().filter(|m| m.origin == Origin::Type) {
        if !is_pascal(&m.name) {
            d.push(Diag::new(
                f,
                format!("types.{}", m.name),
                "type names are PascalCase",
            ));
        }
        if m.name == "Self" {
            d.push(Diag::new(
                f,
                format!("types.{}", m.name),
                "`Self` is a Rust keyword; pick another name",
            ));
        }
    }
    for e in &s.enums {
        if !is_pascal(&e.name) {
            d.push(Diag::new(
                f,
                format!("enums.{}", e.name),
                "enum names are PascalCase",
            ));
        }
        if e.name == "Self" {
            d.push(Diag::new(
                f,
                format!("enums.{}", e.name),
                "`Self` is a Rust keyword; pick another name",
            ));
        }
        let mut numbers = BTreeSet::new();
        for v in &e.values {
            let at = format!("enums.{}.values.{}", e.name, v.name);
            if !is_snake(&v.name) {
                d.push(Diag::new(f, at.clone(), "enum values are snake_case"));
            }
            if v.n == 0 {
                d.push(Diag::new(
                    f,
                    at.clone(),
                    "0 is reserved for unspecified; start at 1",
                ));
            }
            if v.n > MAX_ENUM_VALUE {
                d.push(Diag::new(
                    f,
                    at.clone(),
                    format!(
                        "number {} is above 2147483647, the largest Protobuf enum number",
                        v.n
                    ),
                ));
            }
            if v.name == "unspecified" {
                d.push(Diag::new(
                    f,
                    at.clone(),
                    "`unspecified` is the generated value 0; pick another name",
                ));
            }
            if !numbers.insert(v.n) {
                d.push(Diag::new(f, at, format!("number {} is used twice", v.n)));
            }
        }
        pascal_unique(
            f,
            e.values.iter().map(|v| {
                (
                    v.name.as_str(),
                    format!("enums.{}.values.{}", e.name, v.name),
                )
            }),
            d,
        );
    }
    for n in &s.nodes {
        if !is_pascal(&n.name) {
            d.push(Diag::new(
                f,
                format!("nodes.{}", n.name),
                "node names are PascalCase",
            ));
        }
    }
    let snake_tables = [
        (
            "calls",
            s.calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ),
        ("events", s.events.iter().map(|e| e.name.as_str()).collect()),
        (
            "remotes",
            s.remotes.iter().map(|r| r.name.as_str()).collect(),
        ),
    ];
    for (table, names) in snake_tables {
        for name in names {
            if !is_snake(name) {
                d.push(Diag::new(
                    f,
                    format!("{table}.{name}"),
                    format!("{table} names are snake_case"),
                ));
            }
            // A method or function name: not even a raw identifier (`r#self`) works.
            if RESERVED_FIELD_NAMES.contains(&name) {
                d.push(Diag::new(
                    f,
                    format!("{table}.{name}"),
                    format!("`{name}` is a Rust keyword with no raw form; pick another name"),
                ));
            }
        }
    }
    let mut made: BTreeMap<&str, &str> = BTreeMap::new();
    for m in &s.messages {
        if let Some(prev) = made.insert(m.name.as_str(), m.owner.as_str()) {
            d.push(Diag::new(
                f,
                m.schema_path(),
                format!(
                    "makes message `{}`, which `{prev}` already makes; rename one",
                    m.name
                ),
            ));
        }
    }
    for e in &s.enums {
        if made.contains_key(e.name.as_str()) {
            d.push(Diag::new(
                f,
                format!("enums.{}", e.name),
                "an enum and a message share this name",
            ));
        }
    }
    for m in s.messages.iter().filter(|m| m.origin != Origin::NodeView) {
        fields(ir, f, m, d);
    }
    for c in &s.calls {
        tool(
            f,
            &format!("calls.{}.requires.tool", c.name),
            &c.requires.tool,
            d,
        );
        let mut seen = BTreeSet::new();
        for code in &c.errors {
            let at = format!("calls.{}.errors", c.name);
            if !seen.insert(code.as_str()) {
                d.push(Diag::new(
                    f,
                    at.clone(),
                    format!("`{code}` is listed twice"),
                ));
            }
            // A call names its service's codes, shared ones and the core
            // area's, which any call can end in.
            if ir.error(code).is_none() && !ir.is_core(code) {
                d.push(Diag::new(
                    f,
                    at,
                    format!("`{code}` is not declared in any schema file"),
                ));
            }
        }
    }
    for e in &s.events {
        summary_rule(ir, s, e, d);
    }
    // Calls and events are members of one Luau service table (and one
    // `.d.luau` type), keyed by PascalCase name.
    pascal_unique(
        f,
        s.calls
            .iter()
            .map(|c| (c.name.as_str(), format!("calls.{}", c.name)))
            .chain(
                s.events
                    .iter()
                    .map(|e| (e.name.as_str(), format!("events.{}", e.name))),
            ),
        d,
    );
    let mut members: BTreeMap<String, String> = BTreeMap::new();
    for (member, at) in ts::members(s) {
        match members.get(&member) {
            Some(prev) => d.push(Diag::new(
                f,
                at,
                format!(
                    "makes TS client member `{member}`, which `{prev}` already makes; rename one"
                ),
            )),
            None => {
                members.insert(member, at);
            }
        }
    }
    pascal_unique(
        f,
        s.errors(ir)
            .into_iter()
            .map(|e| (e.name.as_str(), format!("errors.{}", e.name))),
        d,
    );
    for c in &s.calls {
        if let Some(r) = s.remotes.iter().find(|r| r.name == c.name)
            && c.requires.tool == r.requires.tool
        {
            d.push(Diag::new(
                f,
                format!("remotes.{}.requires.tool", r.name),
                format!(
                    "call `{}` has the same tool `{}`, so a grant for one allows the other; set a tool on one",
                    c.name, r.requires.tool
                ),
            ));
        }
    }
    for m in &s.messages {
        if let Some(why) = secret_rule(s, m) {
            secrets_out(ir, f, m, why, d);
        }
    }
    for r in &s.remotes {
        tool(
            f,
            &format!("remotes.{}.requires.tool", r.name),
            &r.requires.tool,
            d,
        );
        let at = format!("remotes.{}.coalesce", r.name);
        match (r.kind, r.coalesce) {
            (RemoteKind::Unreliable, None) => d.push(Diag::new(
                f,
                at,
                "an unreliable remote needs coalesce: latest or drop",
            )),
            (RemoteKind::Event | RemoteKind::Function, Some(_)) => {
                d.push(Diag::new(f, at, "only an unreliable remote coalesces"))
            }
            _ => {}
        }
    }
    for n in &s.nodes {
        node_path(f, n, d);
        for c in &n.children {
            if ir.child(s, c).is_none() {
                let why = match c.split_once('.') {
                    Some((k, name)) if ir.service(k).is_some() => {
                        format!("`{name}` is not a node of `{k}`")
                    }
                    Some((k, _)) => format!("`{c}` names no service: no service has key `{k}`"),
                    None => format!(
                        "`{c}` is not a node of this service; name another service's node as `key.Name`"
                    ),
                };
                d.push(Diag::new(f, format!("nodes.{}.children", n.name), why));
            }
        }
        if n.visibility == Visibility::ServerOnly {
            for p in s
                .message(&n.message)
                .map(|m| m.fields.as_slice())
                .unwrap_or_default()
            {
                if p.visibility == Some(Visibility::Replicated) {
                    d.push(Diag::new(
                        f,
                        format!("nodes.{}.props.{}", n.name, p.name),
                        "a server-only node has only server-only properties",
                    ));
                }
            }
        }
    }
}

/// An event's `summary`: one line, on a logged event, whose placeholders
/// each name a field that shows as one value.
fn summary_rule(ir: &Ir, s: &Service, e: &Event, d: &mut Vec<Diag>) {
    let Some(t) = &e.summary else {
        return;
    };
    let f = s.file.as_str();
    let at = format!("events.{}.summary", e.name);
    if !e.log {
        d.push(Diag::new(
            f,
            at.clone(),
            "only a logged event has a summary: set log = true or leave summary out",
        ));
    }
    if t.trim().is_empty() || t.contains(['\n', '\r']) {
        d.push(Diag::new(f, at.clone(), "a summary is one line of text"));
    }
    let fields = s
        .message(&e.message)
        .map(|m| m.fields.as_slice())
        .unwrap_or_default();
    match placeholders(t) {
        Err(why) => d.push(Diag::new(f, at, why.to_string())),
        Ok(names) => {
            for p in names {
                match fields.iter().find(|fl| fl.name == p) {
                    None => d.push(Diag::new(
                        f,
                        at.clone(),
                        format!("`{{{p}}}` names no field of this event"),
                    )),
                    Some(fl) if !shows_as_one(ir, &fl.ty) => d.push(Diag::new(
                        f,
                        at.clone(),
                        format!("`{{{p}}}` must name a scalar field that is not bytes, or an enum"),
                    )),
                    Some(_) => {}
                }
            }
        }
    }
}

/// Why a message may not hold a secret, or None where one may sit: a type
/// (checked where it is used), a node view (its node is checked) and the
/// args of a `vault = true` call (spec 8: secrets live in the vault).
fn secret_rule(s: &Service, m: &Message) -> Option<&'static str> {
    match m.origin {
        Origin::Type | Origin::NodeView => None,
        Origin::Request if s.calls.iter().any(|c| c.request == m.name && c.vault) => None,
        Origin::Request => {
            Some("a secret may sit only in the args of a call marked `vault = true`")
        }
        Origin::Reply => Some("a call's reply can never hold a secret"),
        Origin::Event => {
            Some("an event is an envelope and may be logged: it can never hold a secret")
        }
        Origin::RemoteArgs | Origin::RemoteReply => {
            Some("a secret can never cross to a client in a remote")
        }
        Origin::Node => Some(
            "a node property is checkpointed and may be replicated: it can never hold a secret",
        ),
        Origin::ErrorDetails => {
            Some("error details travel in replies: they can never hold a secret")
        }
    }
}

fn secrets_out(ir: &Ir, file: &str, m: &Message, why: &str, d: &mut Vec<Diag>) {
    for fl in &m.fields {
        if fl.secret || ir.type_has_secret(&fl.ty.ty) {
            d.push(Diag::new(
                file,
                format!("{}.{}", m.schema_path(), fl.name),
                why,
            ));
        }
    }
}

fn fields(ir: &Ir, file: &str, m: &Message, d: &mut Vec<Diag>) {
    let mut numbers = BTreeMap::new();
    for fl in &m.fields {
        let at = format!("{}.{}", m.schema_path(), fl.name);
        if !is_snake(&fl.name) || RESERVED_FIELD_NAMES.contains(&fl.name.as_str()) {
            d.push(Diag::new(
                file,
                at.clone(),
                "field names are snake_case, and not self, super or crate",
            ));
        }
        if fl.n == 0 || fl.n > MAX_FIELD || PROTOBUF_RESERVED.contains(&fl.n) {
            d.push(Diag::new(
                file,
                at.clone(),
                format!(
                    "number {} is outside 1..=536870911 or in Protobuf's reserved 19000..=19999",
                    fl.n
                ),
            ));
        }
        if let Some(prev) = numbers.insert(fl.n, fl.name.as_str()) {
            d.push(Diag::new(
                file,
                at.clone(),
                format!("number {} is also `{prev}`", fl.n),
            ));
        }
        resolve(ir, file, &at, &fl.ty.ty, d);
        // prost-derive writes a `get_<name>` accessor for a map of enums and
        // panics on `get_r#type`.
        if let TypeRef::Map(inner) = &fl.ty.ty
            && let TypeRef::Named { service, name } = inner.as_ref()
            && ir
                .enum_(service.as_deref().unwrap_or_default(), name)
                .is_some()
            && rust_ident(&fl.name) != fl.name
        {
            d.push(Diag::new(
                file,
                at.clone(),
                format!(
                    "`{}` is a Rust keyword, and prost cannot name a map of enums with one; pick another name",
                    fl.name
                ),
            ));
        }
    }
    pascal_unique(
        file,
        m.fields
            .iter()
            .map(|fl| (fl.name.as_str(), format!("{}.{}", m.schema_path(), fl.name))),
        d,
    );
}

fn resolve(ir: &Ir, file: &str, at: &str, t: &TypeRef, d: &mut Vec<Diag>) {
    match t {
        TypeRef::Named { service, name } => {
            let k = service.as_deref().unwrap_or_default();
            if ir.service(k).is_none() {
                d.push(Diag::new(file, at, format!("no service has key `{k}`")));
            } else if ir
                .message(k, name)
                .filter(|m| m.origin == Origin::Type)
                .is_none()
                && ir.enum_(k, name).is_none()
            {
                d.push(Diag::new(
                    file,
                    at,
                    format!("`{name}` is not a type or enum of `{k}`"),
                ));
            }
        }
        TypeRef::List(i) | TypeRef::Map(i) => resolve(ir, file, at, i, d),
        TypeRef::Scalar(_) => {}
    }
}

fn tool(file: &str, at: &str, tool: &str, d: &mut Vec<Diag>) {
    let ok = tool
        .split_once(':')
        .is_some_and(|(area, name)| is_snake(area) && name.split('.').all(is_snake));
    if !ok {
        d.push(Diag::new(
            file,
            at,
            format!("`{tool}` is not area:name (snake_case; dots allowed after the colon)"),
        ));
    }
}

fn node_path(file: &str, n: &Node, d: &mut Vec<Diag>) {
    let segs: Vec<&str> = n.path.split('/').collect();
    let id_ok = |id: &str| {
        is_snake(id)
            || (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
            || id
                .strip_prefix('{')
                .and_then(|x| x.strip_suffix('}'))
                .is_some_and(is_snake)
    };
    let ok = segs.len() >= 2
        && segs.len().is_multiple_of(2)
        && segs
            .chunks(2)
            .all(|p| matches!(p, [kind, id] if is_snake(kind) && id_ok(id)));
    if !ok {
        d.push(Diag::new(
            file,
            format!("nodes.{}.path", n.name),
            format!("`{}` is not kind/id pairs (an id may be {{name}})", n.path),
        ));
    }
    if segs.iter().step_by(2).any(|kind| *kind == "node") {
        d.push(Diag::new(
            file,
            format!("nodes.{}.path", n.name),
            "`node` is a reserved address kind (it names a machine, Plan 1A); pick another kind",
        ));
    }
    let mut names = BTreeSet::new();
    for id in segs.iter().skip(1).step_by(2) {
        if let Some(p) = id.strip_prefix('{').and_then(|x| x.strip_suffix('}'))
            && !names.insert(p)
        {
            d.push(Diag::new(
                file,
                format!("nodes.{}.path", n.name),
                format!("`{{{p}}}` appears twice in `{}`", n.path),
            ));
        }
    }
}

/// Actions (`[actions.<name>]`): a snake_case name, a label, and an id
/// `<key>.<name>` no other service's action has.
fn actions(ir: &Ir, d: &mut Vec<Diag>) {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for s in &ir.services {
        for a in &s.actions {
            let at = format!("actions.{}", a.name);
            if !is_snake(&a.name) {
                d.push(Diag::new(
                    &s.file,
                    at.clone(),
                    "action names are snake_case",
                ));
            }
            if a.label.trim().is_empty() {
                d.push(Diag::new(
                    &s.file,
                    format!("{at}.label"),
                    "an action needs a label: what clients show for it",
                ));
            }
            if a.keys.iter().any(|k| k.trim().is_empty()) {
                d.push(Diag::new(
                    &s.file,
                    format!("{at}.keys"),
                    "a default key cannot be blank",
                ));
            }
            match seen.get(a.id.as_str()) {
                Some(prev) => d.push(Diag::new(
                    &s.file,
                    at,
                    format!("action id `{}` is already declared in `{prev}`", a.id),
                )),
                None => {
                    seen.insert(a.id.as_str(), s.file.as_str());
                }
            }
        }
    }
}

/// The reserved keys (`[reserved]`): in one file only, each one key as
/// the keymap writes it (lower case, no spaces, no `<leader>`), listed
/// once in `core` or `input`.
fn reserved_keys(ir: &Ir, d: &mut Vec<Diag>) {
    let mut first: Option<&str> = None;
    for s in ir.services.iter().filter(|s| s.reserved.is_some()) {
        match first {
            Some(prev) => d.push(Diag::new(
                &s.file,
                "reserved",
                format!("[reserved] is already declared in `{prev}`: H7 keeps one list"),
            )),
            None => first = Some(s.file.as_str()),
        }
    }
    let Some((s, r)) = ir.reserved() else {
        return;
    };
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (list, keys) in [("core", &r.core), ("input", &r.input)] {
        for key in keys {
            let at = format!("reserved.{list}");
            if key.is_empty() || key.contains(char::is_whitespace) || key.starts_with('<') {
                d.push(Diag::new(
                    &s.file,
                    at,
                    format!("`{key}` is not one key: write it as the keymap does, such as ctrl+c"),
                ));
            } else if key.chars().count() == 1 {
                d.push(Diag::new(
                    &s.file,
                    at,
                    format!("`{key}` is a plain character: every one is reserved outside a surface already"),
                ));
            } else if *key != key.to_lowercase() {
                d.push(Diag::new(&s.file, at, format!("`{key}` is not lower case")));
            } else if !seen.insert(key.as_str()) {
                d.push(Diag::new(&s.file, at, format!("`{key}` is listed twice")));
            }
        }
    }
}

/// Client commands (`[client_commands.<name>]`): a snake_case name no
/// server built-in and no other service has, a label, and the id of a
/// declared client action.
fn client_commands(ir: &Ir, d: &mut Vec<Diag>) {
    let actions: BTreeSet<&str> = ir.actions().iter().map(|(_, a)| a.id.as_str()).collect();
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for s in &ir.services {
        for c in &s.client_commands {
            let at = format!("client_commands.{}", c.name);
            if !is_snake(&c.name) {
                d.push(Diag::new(
                    &s.file,
                    at.clone(),
                    "client command names are snake_case",
                ));
            }
            if SERVER_COMMANDS.contains(&c.name.as_str()) {
                d.push(Diag::new(
                    &s.file,
                    at.clone(),
                    format!(
                        "/{} is a server built-in command; a client command cannot take its name",
                        c.name
                    ),
                ));
            }
            if c.label.trim().is_empty() {
                d.push(Diag::new(
                    &s.file,
                    format!("{at}.label"),
                    "a client command needs a label: what clients show for it",
                ));
            }
            if c.action.is_empty() {
                d.push(Diag::new(
                    &s.file,
                    format!("{at}.action"),
                    "a client command needs an action: the id of the client action it runs",
                ));
            } else if !actions.contains(c.action.as_str()) {
                d.push(Diag::new(
                    &s.file,
                    format!("{at}.action"),
                    format!("`{}` is not a declared client action", c.action),
                ));
            }
            match seen.get(c.name.as_str()) {
                Some(prev) => d.push(Diag::new(
                    &s.file,
                    at,
                    format!(
                        "client command `/{}` is already declared in `{prev}`",
                        c.name
                    ),
                )),
                None => {
                    seen.insert(c.name.as_str(), s.file.as_str());
                }
            }
        }
    }
}

/// An address maps to one node: no two nodes, in any service, may share a
/// path pattern once placeholder names are ignored (spec 9.2).
fn node_paths_unique(ir: &Ir, d: &mut Vec<Diag>) {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for s in &ir.services {
        for n in &s.nodes {
            let pattern = n
                .path
                .split('/')
                .map(|seg| {
                    if seg.starts_with('{') && seg.ends_with('}') {
                        "{}"
                    } else {
                        seg
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            let here = format!("{}.{}", s.key, n.name);
            if let Some(prev) = seen.get(&pattern) {
                d.push(Diag::new(
                    &s.file,
                    format!("nodes.{}.path", n.name),
                    format!("`{}` matches the same addresses as node `{prev}`", n.path),
                ));
            } else {
                seen.insert(pattern, here);
            }
        }
    }
}

/// The registry statics (`<KEY>_<CALL>`, `<KEY>_EVENT_<E>`, `<KEY>_REMOTE_<R>`,
/// `<KEY>_NODE_<N>`) share one module, so call `event_x` and event `x` (or key
/// `a_event` and key `a`) may not make the same name.
fn statics_unique(ir: &Ir, d: &mut Vec<Diag>) {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for s in &ir.services {
        let names = s
            .calls
            .iter()
            .map(|c| (method_static(&s.key, &c.name), format!("calls.{}", c.name)))
            .chain(
                s.events
                    .iter()
                    .map(|e| (event_static(&s.key, &e.name), format!("events.{}", e.name))),
            )
            .chain(s.remotes.iter().map(|r| {
                (
                    remote_static(&s.key, &r.name),
                    format!("remotes.{}", r.name),
                )
            }))
            .chain(
                s.nodes
                    .iter()
                    .map(|n| (node_static(&s.key, &n.name), format!("nodes.{}", n.name))),
            );
        for (name, at) in names {
            let here = format!("{}.{at}", s.key);
            match seen.get(&name) {
                Some(prev) => d.push(Diag::new(
                    &s.file,
                    at,
                    format!(
                        "makes registry static `{name}`, which `{prev}` already makes; rename one"
                    ),
                )),
                None => {
                    seen.insert(name, here);
                }
            }
        }
    }
}

/// Luau types are flat `<Service><Name>` names in one bundle, so service
/// `Sample` type `ItemX` and service `SampleItem` type `X` would both be
/// `SampleItemX`.
fn luau_types_unique(ir: &Ir, d: &mut Vec<Diag>) {
    // Within one service the generated-name rule already refuses repeats.
    let mut seen: BTreeMap<String, (&str, String)> = BTreeMap::new();
    for s in &ir.services {
        let names = s
            .messages
            .iter()
            .map(|m| (m.name.clone(), m.schema_path()))
            .chain(
                s.enums
                    .iter()
                    .map(|e| (e.name.clone(), format!("enums.{}", e.name))),
            )
            .chain(
                s.hooks
                    .iter()
                    .map(|h| (h.verdict_type(), format!("hooks.{}", h.key))),
            );
        for (name, at) in names {
            let flat = format!("{}{name}", s.name);
            let here = format!("{}.{at}", s.key);
            match seen.get(&flat) {
                Some((key, prev)) if *key != s.key => d.push(Diag::new(
                    &s.file,
                    at,
                    format!("makes Luau type `{flat}`, which `{prev}` already makes; rename one"),
                )),
                Some(_) => {}
                None => {
                    seen.insert(flat, (s.key.as_str(), here));
                }
            }
        }
    }
}

/// The service a field's type names, inside any list or map.
fn named_service(t: &TypeRef) -> Option<&str> {
    match t {
        TypeRef::Named { service, .. } => service.as_deref(),
        TypeRef::List(i) | TypeRef::Map(i) => named_service(i),
        TypeRef::Scalar(_) => None,
    }
}

/// Each service's `.proto` imports every service its fields name, and
/// Protobuf refuses an import cycle. So services may not name each other's
/// types, directly or through others. Each edge on a cycle is reported at
/// the first field that makes it.
fn import_cycles(ir: &Ir, d: &mut Vec<Diag>) {
    let mut edges: BTreeMap<&str, BTreeMap<&str, String>> = BTreeMap::new();
    for s in &ir.services {
        let out = edges.entry(s.key.as_str()).or_default();
        for m in &s.messages {
            for f in &m.fields {
                if let Some(k) = named_service(&f.ty.ty)
                    && k != s.key
                    && ir.service(k).is_some()
                {
                    out.entry(k)
                        .or_insert_with(|| format!("{}.{}", m.schema_path(), f.name));
                }
            }
        }
    }
    let reaches = |from: &str, to: &str| {
        let mut seen = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(k) = stack.pop() {
            if k == to {
                return true;
            }
            if seen.insert(k) {
                stack.extend(edges.get(k).into_iter().flat_map(|e| e.keys().copied()));
            }
        }
        false
    };
    for s in &ir.services {
        for (k, at) in edges.get(s.key.as_str()).into_iter().flatten() {
            if reaches(k, &s.key) {
                d.push(Diag::new(
                    &s.file,
                    at.clone(),
                    format!(
                        "names a type of `{k}`, which names this service's types back (directly or through others); Protobuf imports cannot cycle: move the shared types into one service"
                    ),
                ));
            }
        }
    }
}

/// prost boxes a field that closes a cycle; the Luau and TS emitters do not.
/// So a type may hold itself, directly or through others, only in a list or map.
fn cycles(ir: &Ir, d: &mut Vec<Diag>) {
    for s in &ir.services {
        for m in s.messages.iter().filter(|m| m.origin == Origin::Type) {
            let start = (s.key.clone(), m.name.clone());
            let mut stack = vec![start.clone()];
            let mut seen = BTreeSet::new();
            'walk: while let Some((k, n)) = stack.pop() {
                let Some(msg) = ir.message(&k, &n) else {
                    continue;
                };
                for fl in &msg.fields {
                    let TypeRef::Named {
                        service: Some(fk),
                        name,
                    } = &fl.ty.ty
                    else {
                        continue;
                    };
                    if ir.message(fk, name).is_none() {
                        continue;
                    }
                    let next = (fk.clone(), name.clone());
                    if next == start {
                        d.push(Diag::new(
                            &s.file,
                            format!("types.{}", m.name),
                            format!("holds itself through `{n}.{}` outside a list or map; make that field a list", fl.name),
                        ));
                        break 'walk;
                    }
                    if seen.insert(next.clone()) {
                        stack.push(next);
                    }
                }
            }
        }
    }
}

/// A local service (`[service] local = true`) lives under `local/` and holds
/// only `[service]`, `[scopes]` and `[params]`: nothing on the wire.
fn local_services(ir: &Ir, d: &mut Vec<Diag>) {
    for s in &ir.services {
        let f = s.file.as_str();
        let under_local = f.starts_with("local/");
        if s.local && !under_local {
            d.push(Diag::new(
                f,
                "service.local",
                "a local service's file belongs under local/",
            ));
        }
        if !s.local && under_local {
            d.push(Diag::new(
                f,
                "service.local",
                "a file under local/ is a local service: set local = true",
            ));
        }
        if !s.local {
            continue;
        }
        let has_errors = ir
            .errors
            .iter()
            .any(|e| e.service.as_deref() == Some(s.key.as_str()));
        let tables = [
            ("types", s.messages.iter().any(|m| m.origin == Origin::Type)),
            ("enums", !s.enums.is_empty()),
            ("calls", !s.calls.is_empty()),
            ("events", !s.events.is_empty()),
            ("remotes", !s.remotes.is_empty()),
            ("nodes", !s.nodes.is_empty()),
            ("actions", !s.actions.is_empty()),
            ("client_commands", !s.client_commands.is_empty()),
            ("reserved", s.reserved.is_some()),
            ("errors", has_errors),
            ("hooks", !s.hooks.is_empty()),
        ];
        for (table, used) in tables {
            if used {
                d.push(Diag::new(
                    f,
                    table,
                    "a local service is not on the wire: it holds only [service], [scopes] and [params]",
                ));
            }
        }
    }
}

/// A call or remote, as `<key>.<name>`, with the facts the scope rules read.
struct Held {
    id: String,
    workspace: WorkspaceAccess,
    isolation: Isolation,
}

/// Every call and remote of every service, by the tool it requires.
fn held_by_tool(ir: &Ir) -> BTreeMap<&str, Vec<Held>> {
    let mut out: BTreeMap<&str, Vec<Held>> = BTreeMap::new();
    for s in &ir.services {
        for c in &s.calls {
            out.entry(c.requires.tool.as_str()).or_default().push(Held {
                id: format!("{}.{}", s.key, c.name),
                workspace: c.requires.workspace,
                isolation: c.requires.isolation,
            });
        }
        for r in &s.remotes {
            out.entry(r.requires.tool.as_str()).or_default().push(Held {
                id: format!("remote {}.{}", s.key, r.name),
                workspace: r.requires.workspace,
                isolation: r.requires.isolation,
            });
        }
    }
    out
}

/// `[scopes]` and `[params]`: names, implies, tiers, and what a basic or a
/// writing scope may hold (spec 7.1, 7.4).
fn scopes(ir: &Ir, d: &mut Vec<Diag>) {
    let held = held_by_tool(ir);
    for s in &ir.services {
        let f = s.file.as_str();
        for sc in &s.scopes {
            let at = format!("scopes.{}", sc.name);
            if !is_snake(&sc.name) {
                d.push(Diag::new(f, at.clone(), "scope names are snake_case"));
            }
            if sc.doc.trim().is_empty() {
                d.push(Diag::new(
                    f,
                    format!("{at}.doc"),
                    "a scope needs a doc: what the person is agreeing to",
                ));
            }
            for i in &sc.implies {
                if *i == sc.name {
                    d.push(Diag::new(
                        f,
                        format!("{at}.implies"),
                        "a scope does not imply itself",
                    ));
                } else if s.scope(i).is_none() {
                    d.push(Diag::new(
                        f,
                        format!("{at}.implies"),
                        format!("`{i}` is not a scope of this service"),
                    ));
                }
            }
            for t in &sc.tiers {
                if !TIERS.contains(&t.as_str()) {
                    d.push(Diag::new(
                        f,
                        format!("{at}.tiers"),
                        format!("`{t}` is not a tier: {}", TIERS.join(", ")),
                    ));
                }
            }
            if sc.basic && !sc.grantable {
                d.push(Diag::new(
                    f,
                    format!("{at}.basic"),
                    "a basic scope is granted to every plugin that declares the service, so it must be grantable",
                ));
            }
            let tool = format!("{}:{}", s.key, sc.name);
            let own = held
                .get(tool.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default();
            if sc.consent == Consent::None
                && let Some(w) = own.iter().find(|h| h.workspace == WorkspaceAccess::Write)
            {
                d.push(Diag::new(
                    f,
                    format!("{at}.consent"),
                    format!(
                        "it holds `{}`, which writes to the workspace: set consent = \"install\" or \"first_use\"",
                        w.id
                    ),
                ));
            }
            if sc.basic {
                // A basic scope grants everything it implies too.
                for name in implied(s, &sc.name) {
                    let tool = format!("{}:{name}", s.key);
                    for h in held
                        .get(tool.as_str())
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                    {
                        let why = if h.workspace == WorkspaceAccess::Write {
                            "writes to the workspace"
                        } else if h.isolation < Isolation::I4 {
                            "needs an isolation below I4"
                        } else {
                            continue;
                        };
                        d.push(Diag::new(
                            f,
                            format!("{at}.basic"),
                            format!(
                                "a basic scope holds only calls that change nothing; `{}` (scope `{name}`) {why}",
                                h.id
                            ),
                        ));
                    }
                }
            }
        }
        for p in &s.params {
            let at = format!("params.{}", p.name);
            if !is_snake(&p.name) {
                d.push(Diag::new(f, at.clone(), "param names are snake_case"));
            }
            match (p.kind == ParamKind::EnumList, p.values.is_empty()) {
                (true, true) => d.push(Diag::new(
                    f,
                    format!("{at}.values"),
                    "an enum-list param lists its values",
                )),
                (false, false) => d.push(Diag::new(
                    f,
                    format!("{at}.values"),
                    "only an enum-list param has values",
                )),
                _ => {}
            }
            if p.kind != ParamKind::Paths && !p.token_tiers.is_empty() {
                d.push(Diag::new(
                    f,
                    format!("{at}.token_tiers"),
                    "only a paths param has token_tiers",
                ));
            }
            for (token, tiers) in &p.token_tiers {
                if !token.strip_prefix('$').is_some_and(is_snake) {
                    d.push(Diag::new(
                        f,
                        format!("{at}.token_tiers"),
                        format!("`{token}` is not a token such as $home"),
                    ));
                }
                for t in tiers {
                    if !TIERS.contains(&t.as_str()) {
                        d.push(Diag::new(
                            f,
                            format!("{at}.token_tiers"),
                            format!("`{t}` is not a tier: {}", TIERS.join(", ")),
                        ));
                    }
                }
            }
        }
    }
}

/// The scope and every scope it implies, directly or not, by name.
fn implied<'a>(s: &'a Service, name: &'a str) -> BTreeSet<&'a str> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![name];
    while let Some(n) = todo.pop() {
        if !seen.insert(n) {
            continue;
        }
        if let Some(sc) = s.scope(n) {
            todo.extend(sc.implies.iter().map(String::as_str));
        }
    }
    seen
}

/// Every tool is `<key>:<scope>`: `<key>` a schema service and `<scope>` a
/// scope it declares, or one of [`LEGACY_TOOLS`] (spec 7.1). A call may
/// require another service's scope. A service that declares no scopes yet
/// is not checked for the scope half.
fn tool_scopes(ir: &Ir, d: &mut Vec<Diag>) {
    for s in &ir.services {
        let requires = s
            .calls
            .iter()
            .map(|c| (format!("calls.{}.requires.tool", c.name), &c.requires.tool))
            .chain(s.remotes.iter().map(|r| {
                (
                    format!("remotes.{}.requires.tool", r.name),
                    &r.requires.tool,
                )
            }));
        for (at, tool) in requires {
            if LEGACY_TOOLS.contains(&tool.as_str()) {
                continue;
            }
            // `tool()` already reports a tool that is not area:name.
            let Some((key, scope)) = tool.split_once(':') else {
                continue;
            };
            let Some(owner) = ir.service(key) else {
                d.push(Diag::new(
                    &s.file,
                    at,
                    format!("`{tool}`: `{key}` is not a schema service; a tool is <key>:<scope>"),
                ));
                continue;
            };
            if !owner.scopes.is_empty() && owner.scope(scope).is_none() {
                d.push(Diag::new(
                    &s.file,
                    at,
                    format!(
                        "`{tool}`: `{}` declares no scope `{scope}`; add [scopes.{scope}] there",
                        owner.file
                    ),
                ));
            }
        }
    }
}

/// The refusal for a verdict that would let a request through. Its words
/// are pinned by a test: no hook verdict may ever mean allow.
pub fn not_a_verdict(name: &str) -> String {
    format!(
        "`{name}` may not be a hook verdict: a plugin never answers allow, approve or accept; pass leaves the decision to the gate"
    )
}

/// Hook points (`[hooks.<key>]`, plugin API v3 spec 8.1): a dotted name,
/// verdicts from the file's `HookVerdict`, fault rules that never let a
/// strictest chain through, a deadline, a declared scope and a
/// backend-neutral input. Keys and names are unique across the schema.
fn hooks(ir: &Ir, d: &mut Vec<Diag>) {
    let mut keys: BTreeMap<&str, &str> = BTreeMap::new();
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    for s in &ir.services {
        let f = s.file.as_str();
        let verdict_enum = s.enum_(HOOK_VERDICT_ENUM);
        // Only an enum a hook point uses is a verdict enum.
        if !s.hooks.is_empty()
            && let Some(e) = verdict_enum
        {
            for v in e
                .values
                .iter()
                .filter(|v| NOT_VERDICTS.contains(&v.name.as_str()))
            {
                d.push(Diag::new(
                    f,
                    format!("enums.{HOOK_VERDICT_ENUM}.values.{}", v.name),
                    not_a_verdict(&v.name),
                ));
            }
        }
        for h in &s.hooks {
            let at = format!("hooks.{}", h.key);
            match keys.get(h.key.as_str()) {
                Some(prev) => d.push(Diag::new(
                    f,
                    at.clone(),
                    format!("`{}` is already a hook point of {prev}; a manifest names a point by its key alone", h.key),
                )),
                None => {
                    keys.insert(&h.key, f);
                }
            }
            match names.get(h.name.as_str()) {
                Some(prev) => d.push(Diag::new(
                    f,
                    format!("{at}.name"),
                    format!("`{}` is already the name of {prev}", h.name),
                )),
                None => {
                    names.insert(&h.name, format!("{f} {at}"));
                }
            }
            hook(ir, s, h, verdict_enum.is_some(), d);
        }
    }
}

fn hook(ir: &Ir, s: &Service, h: &Hook, has_enum: bool, d: &mut Vec<Diag>) {
    let f = s.file.as_str();
    let at = format!("hooks.{}", h.key);
    if !is_snake(&h.key) {
        d.push(Diag::new(f, at.clone(), "hook point keys are snake_case"));
    }
    let parts: Vec<&str> = h.name.split('.').collect();
    if parts.len() < 2 || !parts.iter().all(|p| is_snake(p)) {
        d.push(Diag::new(
            f,
            format!("{at}.name"),
            format!(
                "`{}` is not a dotted name of snake_case parts, such as `tool.check`",
                h.name
            ),
        ));
    }
    if h.doc.trim().is_empty() {
        d.push(Diag::new(
            f,
            format!("{at}.doc"),
            "a hook point needs a doc: what a plugin may do there",
        ));
    }
    let verdict_type = h.verdict_type();
    if s.message(&verdict_type).is_some() || s.enum_(&verdict_type).is_some() {
        d.push(Diag::new(
            f,
            at.clone(),
            format!(
                "its verdict type is `{verdict_type}`, which this file already declares; rename one"
            ),
        ));
    }
    // Verdicts: listed once each, values of this file's HookVerdict, and
    // ones H7 runs.
    let vat = format!("{at}.verdicts");
    if h.verdicts.is_empty() {
        d.push(Diag::new(
            f,
            vat.clone(),
            "a hook point lists at least one verdict",
        ));
    }
    if !has_enum {
        d.push(Diag::new(
            f,
            vat.clone(),
            format!("its verdicts are values of this file's `{HOOK_VERDICT_ENUM}`; declare [enums.{HOOK_VERDICT_ENUM}]"),
        ));
    }
    let mut seen = BTreeSet::new();
    for v in &h.verdicts {
        if !seen.insert(v.as_str()) {
            d.push(Diag::new(f, vat.clone(), format!("`{v}` is listed twice")));
            continue;
        }
        if NOT_VERDICTS.contains(&v.as_str()) {
            d.push(Diag::new(f, vat.clone(), not_a_verdict(v)));
            continue;
        }
        let in_enum = s
            .enum_(HOOK_VERDICT_ENUM)
            .is_some_and(|e| e.values.iter().any(|x| x.name == *v));
        if has_enum && !in_enum {
            d.push(Diag::new(
                f,
                vat.clone(),
                format!("`{v}` is not a value of `{HOOK_VERDICT_ENUM}` in this file"),
            ));
        } else if !HOOK_VERDICTS.contains(&v.as_str()) {
            d.push(Diag::new(
                f,
                vat.clone(),
                format!(
                    "`{v}` is not a verdict H7 runs: {}",
                    HOOK_VERDICTS.join(", ")
                ),
            ));
        }
        if h.combine == Combine::Strictest && !STRICTEST_VERDICTS.contains(&v.as_str()) {
            d.push(Diag::new(
                f,
                vat.clone(),
                format!("`{v}`: a strictest point lists only pass, ask and deny"),
            ));
        }
    }
    if h.verdicts.iter().any(|v| v == "add_context")
        && !s
            .message(CONTEXT_CHIP)
            .is_some_and(|m| m.origin == Origin::Type)
    {
        d.push(Diag::new(
            f,
            vat.clone(),
            format!("add_context carries a `{CONTEXT_CHIP}`; declare [types.{CONTEXT_CHIP}] in this file"),
        ));
    }
    // Faults: what they count as is one of the point's verdicts, and on a
    // strictest point never pass, so a fault never lets a request through.
    let choices = std::iter::once((format!("{at}.fail"), &h.fail)).chain(
        h.fail_choices
            .iter()
            .map(|c| (format!("{at}.fail_choices"), c)),
    );
    for (cat, c) in choices {
        if !h.verdicts.contains(c) {
            d.push(Diag::new(
                f,
                cat.clone(),
                format!("`{c}` is not one of this point's verdicts"),
            ));
        }
        if h.combine == Combine::Strictest && c == "pass" {
            d.push(Diag::new(
                f,
                cat,
                "on a strictest point a fault, a timeout or a lost holder never counts as pass",
            ));
        }
    }
    if h.fail_choices.is_empty() {
        d.push(Diag::new(
            f,
            format!("{at}.fail_choices"),
            "list at least one choice a plugin may make for a fault",
        ));
    }
    if h.deadline_ms == 0 || h.deadline_ms > MAX_HOOK_DEADLINE_MS {
        d.push(Diag::new(
            f,
            format!("{at}.deadline_ms"),
            format!(
                "{} is not 1 to {MAX_HOOK_DEADLINE_MS}: one deadline covers the whole chain",
                h.deadline_ms
            ),
        ));
    }
    hook_scope(ir, f, &at, &h.scope, d);
    hook_input(ir, s, &at, &h.input, d);
}

/// A hook point's scope: `<key>:<scope>`, declared by that service.
fn hook_scope(ir: &Ir, f: &str, at: &str, scope: &str, d: &mut Vec<Diag>) {
    let at = format!("{at}.scope");
    let Some((key, name)) = scope.split_once(':') else {
        d.push(Diag::new(
            f,
            at,
            format!("`{scope}` is not <key>:<scope>, such as `hooks:check`"),
        ));
        return;
    };
    match ir.service(key) {
        None => d.push(Diag::new(
            f,
            at,
            format!("`{scope}`: `{key}` is not a schema service"),
        )),
        Some(owner) if owner.scope(name).is_none() => d.push(Diag::new(
            f,
            at,
            format!(
                "`{scope}`: `{}` declares no scope `{name}`; add [scopes.{name}] there",
                owner.file
            ),
        )),
        Some(_) => {}
    }
}

/// A hook point's input: a type in the same file that holds, at any
/// depth, no type of the backends (plugin API v3 spec 5.2).
fn hook_input(ir: &Ir, s: &Service, at: &str, input: &str, d: &mut Vec<Diag>) {
    let at = format!("{at}.input");
    let is_type = s.message(input).is_some_and(|m| m.origin == Origin::Type);
    if !is_type {
        d.push(Diag::new(
            &s.file,
            at,
            format!("`{input}` is not a type in this file"),
        ));
        return;
    }
    let mut seen = BTreeSet::new();
    if let Some(found) = backend_type(ir, &s.key, input, &mut seen) {
        d.push(Diag::new(
            &s.file,
            at,
            format!(
                "`{input}` holds `{found}`: a hook input uses only backend-neutral keys, never a backend's own type"
            ),
        ));
    }
}

/// The first type of the backends that the message `key.name` holds, at
/// any depth, as `backends.<Name>`.
fn backend_type(
    ir: &Ir,
    key: &str,
    name: &str,
    seen: &mut BTreeSet<(String, String)>,
) -> Option<String> {
    if !seen.insert((key.to_string(), name.to_string())) {
        return None;
    }
    let m = ir.message(key, name)?;
    for field in &m.fields {
        let mut t = &field.ty.ty;
        while let TypeRef::List(i) | TypeRef::Map(i) = t {
            t = i.as_ref();
        }
        let TypeRef::Named { service, name } = t else {
            continue;
        };
        let owner = service.as_deref().unwrap_or(key);
        if owner == BACKENDS_KEY {
            return Some(format!("{BACKENDS_KEY}.{name}"));
        }
        if let Some(found) = backend_type(ir, owner, name, seen) {
            return Some(found);
        }
    }
    None
}

/// The level keys of every call, event and hook point (plugin API v3 spec
/// 16.5): an `internal` one names the plugins it is for and only it has
/// `internal_for`; `since` and the deprecation's releases are releases
/// such as `3.2`; a deprecation removes it in a later release than the
/// one that deprecated it, which is not older than its `since`.
fn levels(ir: &Ir, d: &mut Vec<Diag>) {
    for s in &ir.services {
        let f = s.file.as_str();
        for c in &s.calls {
            level(f, &format!("calls.{}", c.name), "call", &c.stability, d);
        }
        for e in &s.events {
            level(f, &format!("events.{}", e.name), "event", &e.stability, d);
        }
        for h in &s.hooks {
            level(
                f,
                &format!("hooks.{}", h.key),
                "hook point",
                &h.stability,
                d,
            );
        }
    }
}

fn level(f: &str, at: &str, what: &str, st: &Stability, d: &mut Vec<Diag>) {
    if st.level == Level::Internal && st.internal_for.is_empty() {
        d.push(Diag::new(
            f,
            format!("{at}.internal_for"),
            format!("an internal {what} names the plugins it is for in `internal_for`"),
        ));
    }
    if st.level != Level::Internal && !st.internal_for.is_empty() {
        d.push(Diag::new(
            f,
            format!("{at}.internal_for"),
            "`internal_for` goes only with `level = \"internal\"`",
        ));
    }
    let mut seen = BTreeSet::new();
    for name in &st.internal_for {
        if name.is_empty() {
            d.push(Diag::new(
                f,
                format!("{at}.internal_for"),
                "a plugin name is empty",
            ));
        } else if !seen.insert(name.as_str()) {
            d.push(Diag::new(
                f,
                format!("{at}.internal_for"),
                format!("`{name}` is listed twice"),
            ));
        }
    }
    let since = st
        .since
        .as_deref()
        .and_then(|v| checked_release(f, &format!("{at}.since"), v, d));
    let Some(dep) = &st.deprecated else {
        return;
    };
    let from = checked_release(f, &format!("{at}.deprecated.since"), &dep.since, d);
    let removal = checked_release(f, &format!("{at}.deprecated.removal"), &dep.removal, d);
    if let (Some(from), Some(removal)) = (from, removal)
        && removal <= from
    {
        d.push(Diag::new(
            f,
            format!("{at}.deprecated.removal"),
            format!(
                "`{}` is not after `{}`: a {what} is removed in a later release than the one that deprecated it",
                dep.removal, dep.since
            ),
        ));
    }
    if let (Some(since), Some(from)) = (since, from)
        && from < since
    {
        d.push(Diag::new(
            f,
            format!("{at}.deprecated.since"),
            format!(
                "`{}` is before its `since`, `{}`",
                dep.since,
                st.since.as_deref().unwrap_or_default()
            ),
        ));
    }
    if dep.use_.as_ref().is_some_and(String::is_empty) {
        d.push(Diag::new(
            f,
            format!("{at}.deprecated.use"),
            "`use` is empty: name what to use instead, or leave it out",
        ));
    }
}

/// `3.2` or `3.2.1` as numbers, with a problem for anything else.
fn checked_release(f: &str, at: &str, v: &str, d: &mut Vec<Diag>) -> Option<(u64, u64, u64)> {
    let found = release(v);
    if found.is_none() {
        d.push(Diag::new(
            f,
            at,
            format!("`{v}` is not a release such as 3.2"),
        ));
    }
    found
}

/// A release, `<major>.<minor>` or `<major>.<minor>.<patch>`, as numbers.
fn release(v: &str) -> Option<(u64, u64, u64)> {
    let parts: Vec<&str> = v.split('.').collect();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let n: Vec<u64> = parts
        .iter()
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    Some((n[0], n[1], n.get(2).copied().unwrap_or(0)))
}
