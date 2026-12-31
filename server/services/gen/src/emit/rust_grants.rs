//! What a plugin may be granted (contract spec 7.2), three ways from the
//! same data: `registry::GRANTS` for the Rust build, `grants.json` for
//! Python and TS tools, and `gate_policy.json`, the method allow-list with
//! field numbers that an embedded-web client loads (spec 9.4). Local
//! services are in `GRANTS` and `grants.json`; they are not on the wire, so
//! the gate policy leaves them out.

use std::fmt::Write as _;

use crate::emit::HEADER_LINE;
use crate::emit::json_errors::text;
use crate::ir::{Ir, LEGACY_TOOLS, Message, Service, Stability, package};
use crate::model::{
    CallStatus, Consent, Direction, Isolation, Level, ParamKind, RemoteKind, WorkspaceAccess,
};

/// Where `grants.json` goes, from the repository root.
pub const GRANTS_PATH: &str = "server/services/schema/gen/grants.json";

/// Where `gate_policy.json` goes, from the repository root.
pub const GATE_POLICY_PATH: &str = "server/services/schema/gen/gate_policy.json";

/// The calls a scope holds: every call that requires `<key>:<scope>`, as
/// `<service>.<call>`, sorted. A call may require another service's scope
/// (`plugins.reply` requires `prompt:reply`).
pub fn methods(ir: &Ir, key: &str, scope: &str) -> Vec<String> {
    let tool = format!("{key}:{scope}");
    let mut out = Vec::new();
    for s in &ir.services {
        for c in &s.calls {
            if c.requires.tool == tool {
                out.push(format!("{}.{}", s.key, c.name));
            }
        }
    }
    out.sort();
    out
}

/// Every service, local ones too, sorted by key.
fn by_key(ir: &Ir) -> Vec<&Service> {
    let mut out: Vec<&Service> = ir.services.iter().collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// A semver version as `(major, minor, patch)`. Validation refuses a
/// version that is not semver.
fn version(s: &Service) -> (u64, u64, u64) {
    semver::Version::parse(&s.version).map_or((0, 0, 0), |v| (v.major, v.minor, v.patch))
}

pub fn consent(c: Consent) -> &'static str {
    match c {
        Consent::None => "none",
        Consent::Install => "install",
        Consent::FirstUse => "first_use",
    }
}

fn consent_rust(c: Consent) -> &'static str {
    match c {
        Consent::None => "Consent::None",
        Consent::Install => "Consent::Install",
        Consent::FirstUse => "Consent::FirstUse",
    }
}

pub fn param_kind(k: ParamKind) -> &'static str {
    match k {
        ParamKind::Paths => "paths",
        ParamKind::Programs => "programs",
        ParamKind::Hosts => "hosts",
        ParamKind::EnumList => "enum-list",
        ParamKind::ToolList => "tool-list",
    }
}

fn param_kind_rust(k: ParamKind) -> &'static str {
    match k {
        ParamKind::Paths => "ParamKind::Paths",
        ParamKind::Programs => "ParamKind::Programs",
        ParamKind::Hosts => "ParamKind::Hosts",
        ParamKind::EnumList => "ParamKind::EnumList",
        ParamKind::ToolList => "ParamKind::ToolList",
    }
}

pub fn status(s: CallStatus) -> &'static str {
    match s {
        CallStatus::Served => "served",
        CallStatus::Parked => "parked",
    }
}

fn workspace(w: WorkspaceAccess) -> &'static str {
    match w {
        WorkspaceAccess::None => "none",
        WorkspaceAccess::Read => "read",
        WorkspaceAccess::Write => "write",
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

/// `pub static GRANTS`, for the `registry` module: every service, local
/// ones too, sorted by key, with its scopes and params.
pub fn emit(ir: &Ir) -> String {
    let mut o = String::from(
        "\n    /// Every service's scopes and params (contract spec 7.2), local\n    /// services too, sorted by key. A scope's tool is `<key>:<scope>`.\n    pub static GRANTS: &[ServiceGrant] = &[\n",
    );
    for s in by_key(ir) {
        let (major, minor, patch) = version(s);
        let _ = writeln!(
            o,
            "        ServiceGrant {{ key: {:?}, version: ({major}, {minor}, {patch}), local: {}, scopes: &[",
            s.key, s.local
        );
        for sc in &s.scopes {
            let _ = writeln!(
                o,
                "            ScopeDef {{ name: {:?}, doc: {:?}, basic: {}, implies: &{:?}, grantable: {}, sensitive: {}, consent: {}, eager: {}, tiers: &{:?}, methods: &{:?} }},",
                sc.name,
                sc.doc.trim(),
                sc.basic,
                sc.implies,
                sc.grantable,
                sc.sensitive,
                consent_rust(sc.consent),
                sc.eager,
                sc.tiers,
                methods(ir, &s.key, &sc.name)
            );
        }
        o.push_str("        ], params: &[\n");
        for p in &s.params {
            let tiers = p
                .token_tiers
                .iter()
                .map(|(token, tiers)| format!("({token:?}, &{tiers:?})"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                o,
                "            ParamDef {{ name: {:?}, kind: {}, required: {}, values: &{:?}, token_tiers: &[{tiers}] }},",
                p.name,
                param_kind_rust(p.kind),
                p.required,
                p.values
            );
        }
        o.push_str("        ] },\n");
    }
    o.push_str("    ];\n");
    o
}

/// A JSON value, written in a fixed order: the generated files must not
/// depend on serde_json's map features.
enum J {
    Str(String),
    Bool(bool),
    Num(u64),
    /// A list of strings, on one line.
    List(Vec<String>),
    Obj(Vec<(String, J)>),
}

fn obj(fields: Vec<(&str, J)>) -> J {
    J::Obj(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn render(o: &mut String, j: &J, indent: usize) {
    match j {
        J::Str(s) => o.push_str(&text(s)),
        J::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        J::Num(n) => {
            let _ = write!(o, "{n}");
        }
        J::List(items) => {
            let items: Vec<String> = items.iter().map(|i| text(i)).collect();
            let _ = write!(o, "[{}]", items.join(", "));
        }
        J::Obj(fields) if fields.is_empty() => o.push_str("{}"),
        J::Obj(fields) => {
            let pad = " ".repeat(indent + 2);
            o.push_str("{\n");
            for (n, (k, v)) in fields.iter().enumerate() {
                let _ = write!(o, "{pad}{}: ", text(k));
                render(o, v, indent + 2);
                o.push_str(if n + 1 < fields.len() { ",\n" } else { "\n" });
            }
            let _ = write!(o, "{}}}", " ".repeat(indent));
        }
    }
}

fn file(fields: Vec<(&str, J)>) -> String {
    let mut all = vec![("@generated", J::Str(HEADER_LINE.to_string()))];
    all.extend(fields);
    let mut o = String::new();
    render(&mut o, &obj(all), 0);
    o.push('\n');
    o
}

fn strings(v: &[String]) -> J {
    J::List(v.to_vec())
}

/// `grants.json`: the data of `registry::GRANTS` and of each call in
/// `registry::METHODS` that a grant decides on, and the legacy tools.
pub fn grants_json(ir: &Ir) -> String {
    let mut services = Vec::new();
    for s in by_key(ir) {
        let scopes = s
            .scopes
            .iter()
            .map(|sc| {
                let fields = obj(vec![
                    ("doc", J::Str(sc.doc.trim().to_string())),
                    ("basic", J::Bool(sc.basic)),
                    ("implies", strings(&sc.implies)),
                    ("grantable", J::Bool(sc.grantable)),
                    ("sensitive", J::Bool(sc.sensitive)),
                    ("consent", J::Str(consent(sc.consent).to_string())),
                    ("eager", J::Bool(sc.eager)),
                    ("tiers", strings(&sc.tiers)),
                    ("methods", J::List(methods(ir, &s.key, &sc.name))),
                ]);
                (sc.name.clone(), fields)
            })
            .collect();
        let params = s
            .params
            .iter()
            .map(|p| {
                let tiers = p
                    .token_tiers
                    .iter()
                    .map(|(token, tiers)| (token.clone(), strings(tiers)))
                    .collect();
                let fields = obj(vec![
                    ("kind", J::Str(param_kind(p.kind).to_string())),
                    ("required", J::Bool(p.required)),
                    ("values", strings(&p.values)),
                    ("token_tiers", J::Obj(tiers)),
                ]);
                (p.name.clone(), fields)
            })
            .collect();
        let service = obj(vec![
            ("version", J::Str(s.version.clone())),
            ("local", J::Bool(s.local)),
            ("scopes", J::Obj(scopes)),
            ("params", J::Obj(params)),
        ]);
        services.push((s.key.clone(), service));
    }
    let mut calls = Vec::new();
    for s in by_key(ir) {
        for c in &s.calls {
            let mut fields = vec![
                ("tool", J::Str(c.requires.tool.clone())),
                (
                    "workspace",
                    J::Str(workspace(c.requires.workspace).to_string()),
                ),
                (
                    "isolation",
                    J::Str(isolation(c.requires.isolation).to_string()),
                ),
                ("status", J::Str(status(c.status).to_string())),
            ];
            fields.extend(stability(&c.stability));
            let fields = obj(fields);
            calls.push((format!("{}.{}", s.key, c.name), fields));
        }
    }
    let legacy: Vec<String> = LEGACY_TOOLS.iter().map(ToString::to_string).collect();
    file(vec![
        ("services", J::Obj(services)),
        ("methods", J::Obj(calls)),
        ("legacy_tools", J::List(legacy)),
    ])
}

/// A call's level keys (plugin API v3 spec 16.5), each only when set, so
/// a plain stable call has none: `level` (`proposed` or `internal`),
/// `internal_for`, `since` and `deprecated` (`since`, `use`, `removal`).
fn stability(st: &Stability) -> Vec<(&'static str, J)> {
    let mut out = Vec::new();
    match st.level {
        Level::Stable => {}
        Level::Proposed => out.push(("level", J::Str("proposed".to_string()))),
        Level::Internal => out.push(("level", J::Str("internal".to_string()))),
    }
    if !st.internal_for.is_empty() {
        out.push(("internal_for", strings(&st.internal_for)));
    }
    if let Some(since) = &st.since {
        out.push(("since", J::Str(since.clone())));
    }
    if let Some(d) = &st.deprecated {
        let mut keys = vec![("since", J::Str(d.since.clone()))];
        if let Some(u) = &d.use_ {
            keys.push(("use", J::Str(u.clone())));
        }
        keys.push(("removal", J::Str(d.removal.clone())));
        out.push(("deprecated", obj(keys)));
    }
    out
}

/// A message's fields by name: number, type as the schema writes it, and
/// whether it holds a secret.
fn args(s: &Service, m: Option<&Message>) -> J {
    let Some(m) = m else {
        return J::Obj(Vec::new());
    };
    let fields = m
        .fields
        .iter()
        .map(|f| {
            let field = obj(vec![
                ("n", J::Num(u64::from(f.n))),
                ("type", J::Str(f.ty.display_in(&s.key))),
                ("secret", J::Bool(f.secret)),
            ]);
            (f.name.clone(), field)
        })
        .collect();
    J::Obj(fields)
}

/// `gate_policy.json` (spec 9.4): every served wire call and every remote a
/// client may send, with its tool and the field numbers of its arguments,
/// for a client that checks what its embedded web page sends. A parked
/// call, a local service and a server-to-client remote are not listed.
pub fn gate_policy_json(ir: &Ir) -> String {
    let mut calls = Vec::new();
    let mut remotes = Vec::new();
    for s in by_key(ir).into_iter().filter(|s| !s.local) {
        for c in s.calls.iter().filter(|c| c.status == CallStatus::Served) {
            let fields = obj(vec![
                ("tool", J::Str(c.requires.tool.clone())),
                ("stream", J::Bool(c.stream)),
                (
                    "request",
                    J::Str(format!("{}.{}", package(&s.key), c.request)),
                ),
                ("args", args(s, s.message(&c.request))),
            ]);
            calls.push((format!("{}.{}", s.key, c.name), fields));
        }
        for r in &s.remotes {
            if r.direction == Direction::ServerToClient {
                continue;
            }
            let kind = match r.kind {
                RemoteKind::Event => "event",
                RemoteKind::Function => "function",
                RemoteKind::Unreliable => "unreliable",
            };
            let fields = obj(vec![
                ("tool", J::Str(r.requires.tool.clone())),
                ("kind", J::Str(kind.to_string())),
                ("args", args(s, s.message(&r.args))),
            ]);
            remotes.push((format!("{}.{}", s.key, r.name), fields));
        }
    }
    file(vec![
        ("methods", J::Obj(calls)),
        ("remotes", J::Obj(remotes)),
    ])
}
