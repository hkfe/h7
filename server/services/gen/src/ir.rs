//! The lowered schema: every message, enum, call, event, remote, node,
//! action and error, names resolved, fields sorted by number. Emitters read
//! only this.

use std::collections::BTreeSet;

use heck::ToUpperCamelCase;

use crate::error::Diag;
use crate::model::{
    CallStatus, Coalesce, Consent, Direction, ErrorDef, Fields, Isolation, ParamKind, Props,
    RemoteKind, Requires as RawRequires, SchemaFile, ServiceHeader, Visibility, WorkspaceAccess,
};
use crate::types::{FieldType, Per, Rate, TypeRef, parse_rate, parse_type};

pub const COMMON_PACKAGE: &str = "h7.svc.common";

/// Codes the generated runtime owns: (code, message, next). A schema may not declare them.
pub const BUILTIN_ERRORS: &[(&str, &str, &str)] = &[
    (
        "h7/bad_argument",
        "a Luau argument has the wrong type",
        "check the argument against the service's .d.luau types",
    ),
    (
        "h7/bad_request",
        "the call's arguments do not decode",
        "check the call's arguments against the service docs",
    ),
    (
        "h7/busy",
        "the actor is busy",
        "it retries by itself after the wait it was given",
    ),
    (
        "h7/denied",
        "the grant does not allow this call",
        "ask for a grant with the facts the docs list for it",
    ),
    (
        "h7/internal",
        "the server failed",
        "see /log; the failure also shows as a coded notice",
    ),
    (
        "h7/unknown_method",
        "the service has no such method",
        "update the client, or check the method name",
    ),
];

/// The only tools that are not `<key>:<scope>` (spec 7.1). Paired clients
/// store these names, so they keep them. Neither is grantable to a plugin.
pub const LEGACY_TOOLS: &[&str] = &["logs:read", "server:stop"];

pub fn package(key: &str) -> String {
    format!("h7.svc.{key}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ir {
    pub services: Vec<Service>,
    /// Every declared error, shared and per service, sorted by code.
    pub errors: Vec<ErrorInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Service {
    pub file: String,
    pub name: String,
    pub key: String,
    pub version: String,
    pub doc: String,
    pub messages: Vec<Message>,
    pub enums: Vec<Enum>,
    pub calls: Vec<Call>,
    pub events: Vec<Event>,
    pub remotes: Vec<Remote>,
    pub nodes: Vec<Node>,
    pub actions: Vec<Action>,
    /// A runtime-local service: no wire output, no `SERVICES` entry.
    pub local: bool,
    /// Sorted by name.
    pub scopes: Vec<Scope>,
    /// Sorted by name.
    pub params: Vec<Param>,
}

/// A scope: `[scopes.<name>]`, its defaults filled in.
#[derive(Debug, Clone, PartialEq)]
pub struct Scope {
    pub name: String,
    pub doc: String,
    pub basic: bool,
    pub implies: Vec<String>,
    pub grantable: bool,
    pub sensitive: bool,
    /// `install` when sensitive and not set.
    pub consent: Consent,
    pub eager: bool,
    pub tiers: Vec<String>,
}

/// A parameter: `[params.<name>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub required: bool,
    pub values: Vec<String>,
    /// (token, tiers), sorted by token.
    pub token_tiers: Vec<(String, Vec<String>)>,
}

/// A client action that keys bind to: `[actions.<name>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub name: String,
    /// `<key>.<name>`: the id clients bind keys to.
    pub id: String,
    /// What clients show for it, in the server's words.
    pub label: String,
    pub doc: String,
    /// Its default keys; empty leaves them to each client.
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Type,
    Request,
    Reply,
    Event,
    RemoteArgs,
    RemoteReply,
    Node,
    NodeView,
    ErrorDetails,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub name: String,
    /// `h7.svc.<key>.<name>`.
    pub full: String,
    pub doc: String,
    pub origin: Origin,
    /// The schema key it came from: the type, call, event, remote, node or error name.
    pub owner: String,
    pub fields: Vec<IrField>,
    /// Retired numbers, from fields.lock (Task 3 fills it in).
    pub reserved: Vec<u32>,
}

impl Message {
    /// Where its fields sit in the TOML, for diagnostics.
    pub fn schema_path(&self) -> String {
        let o = &self.owner;
        match self.origin {
            Origin::Type => format!("types.{o}.fields"),
            Origin::Request => format!("calls.{o}.args"),
            Origin::Reply => format!("calls.{o}.returns"),
            Origin::Event => format!("events.{o}.fields"),
            Origin::RemoteArgs => format!("remotes.{o}.args"),
            Origin::RemoteReply => format!("remotes.{o}.returns"),
            Origin::Node | Origin::NodeView => format!("nodes.{o}.props"),
            Origin::ErrorDetails => format!("errors.{o}.fields"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct IrField {
    pub name: String,
    pub n: u32,
    pub ty: FieldType,
    pub doc: String,
    pub secret: bool,
    /// Node properties only.
    pub visibility: Option<Visibility>,
    pub coalesce: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Enum {
    pub name: String,
    pub full: String,
    pub doc: String,
    pub values: Vec<EnumValue>,
    pub reserved: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumValue {
    pub name: String,
    pub n: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Requires {
    pub tool: String,
    pub workspace: WorkspaceAccess,
    pub tokens: bool,
    pub wall_clock: bool,
    pub spawns: bool,
    pub isolation: Isolation,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub name: String,
    pub doc: String,
    pub request: String,
    pub reply: String,
    pub requires: Requires,
    pub errors: Vec<String>,
    pub stream: bool,
    pub vault: bool,
    pub status: CallStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub doc: String,
    pub message: String,
    pub visibility: Visibility,
    pub log: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    pub name: String,
    pub doc: String,
    pub kind: RemoteKind,
    pub direction: Direction,
    pub args: String,
    pub reply: Option<String>,
    pub requires: Requires,
    pub rate: Rate,
    pub coalesce: Option<Coalesce>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub doc: String,
    pub path: String,
    pub visibility: Visibility,
    pub children: Vec<String>,
    pub message: String,
    pub view: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorInfo {
    pub file: String,
    pub name: String,
    pub code: String,
    pub message: String,
    pub next: String,
    pub doc: String,
    /// The declaring service's key; None for shared errors.
    pub service: Option<String>,
    /// The details message's name in that service.
    pub details: Option<String>,
}

impl Ir {
    pub fn service(&self, key: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.key == key)
    }

    pub fn error(&self, code: &str) -> Option<&ErrorInfo> {
        self.errors.iter().find(|e| e.code == code)
    }

    pub fn message(&self, key: &str, name: &str) -> Option<&Message> {
        self.service(key)?.message(name)
    }

    pub fn enum_(&self, key: &str, name: &str) -> Option<&Enum> {
        self.service(key)?.enum_(name)
    }

    /// The node a child entry of `s` names, with its service: `Name` is a
    /// node of `s`, `key.Name` a node of the service `key`. None when no
    /// such node exists.
    pub fn child<'a>(&'a self, s: &'a Service, child: &str) -> Option<(&'a Service, &'a Node)> {
        let (owner, name) = match child.split_once('.') {
            Some((key, name)) => (self.service(key)?, name),
            None => (s, child),
        };
        let node = owner.nodes.iter().find(|n| n.name == name)?;
        Some((owner, node))
    }

    /// Every action of every service, as (service, action), sorted by id.
    pub fn actions(&self) -> Vec<(&Service, &Action)> {
        let mut out: Vec<(&Service, &Action)> = self
            .services
            .iter()
            .flat_map(|s| s.actions.iter().map(move |a| (s, a)))
            .collect();
        out.sort_by(|a, b| a.1.id.cmp(&b.1.id));
        out
    }

    /// The schema without its local services: what the wire emitters
    /// (Rust services, TS, Protobuf) read.
    pub fn wire(&self) -> Ir {
        Ir {
            services: self.services.iter().filter(|s| !s.local).cloned().collect(),
            errors: self.errors.clone(),
        }
    }

    /// Every capability the schema can give: one `<key>.v<major>` per
    /// service, sorted. An upper bound: a server lists only the services it
    /// runs (schema README, Capabilities). Local services have none.
    pub fn capabilities(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .services
            .iter()
            .filter(|s| !s.local)
            .map(Service::capability)
            .collect();
        out.sort();
        out
    }

    /// Whether the message, or any message it holds, has a secret field.
    pub fn message_has_secret(&self, key: &str, name: &str) -> bool {
        let mut seen = BTreeSet::new();
        self.secret_in(key, name, &mut seen)
    }

    /// Whether a field of this type holds a secret field somewhere inside.
    pub fn type_has_secret(&self, t: &TypeRef) -> bool {
        let mut seen = BTreeSet::new();
        self.secret_in_type(t, &mut seen)
    }

    fn secret_in(&self, key: &str, name: &str, seen: &mut BTreeSet<(String, String)>) -> bool {
        if !seen.insert((key.to_string(), name.to_string())) {
            return false;
        }
        let Some(m) = self.message(key, name) else {
            return false;
        };
        m.fields
            .iter()
            .any(|f| f.secret || self.secret_in_type(&f.ty.ty, seen))
    }

    fn secret_in_type(&self, t: &TypeRef, seen: &mut BTreeSet<(String, String)>) -> bool {
        match t {
            TypeRef::Scalar(_) => false,
            TypeRef::Named { service, name } => {
                self.secret_in(service.as_deref().unwrap_or_default(), name, seen)
            }
            TypeRef::List(i) | TypeRef::Map(i) => self.secret_in_type(i, seen),
        }
    }
}

impl Service {
    /// Its feature capability, `<key>.v<major>`, the major taken from its
    /// semver `version` (validation refuses a version that is not semver).
    pub fn capability(&self) -> String {
        let major = match semver::Version::parse(&self.version) {
            Ok(v) => v.major.to_string(),
            Err(_) => self
                .version
                .split('.')
                .next()
                .unwrap_or_default()
                .to_string(),
        };
        format!("{}.v{major}", self.key)
    }

    pub fn message(&self, name: &str) -> Option<&Message> {
        self.messages.iter().find(|m| m.name == name)
    }

    pub fn enum_(&self, name: &str) -> Option<&Enum> {
        self.enums.iter().find(|e| e.name == name)
    }

    pub fn scope(&self, name: &str) -> Option<&Scope> {
        self.scopes.iter().find(|s| s.name == name)
    }

    /// The errors its calls can answer with besides the built-in ones: its
    /// own and the shared ones its calls name, each once, by code.
    pub fn errors<'a>(&self, ir: &'a Ir) -> Vec<&'a ErrorInfo> {
        let mut codes: BTreeSet<String> = ir
            .errors
            .iter()
            .filter(|e| e.service.as_deref() == Some(self.key.as_str()))
            .map(|e| e.code.clone())
            .collect();
        for c in &self.calls {
            codes.extend(c.errors.iter().cloned());
        }
        codes.iter().filter_map(|c| ir.error(c)).collect()
    }
}

pub fn lower(files: &[(String, SchemaFile)]) -> Result<Ir, Vec<Diag>> {
    let mut diags = Vec::new();
    let mut services: Vec<Service> = Vec::new();
    let mut errors = Vec::new();
    // Services sort by file name, whatever order the caller passes.
    let mut sorted: Vec<&(String, SchemaFile)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (file, f) in sorted {
        match &f.service {
            None => {
                let tables = [
                    ("types", f.types.is_empty()),
                    ("enums", f.enums.is_empty()),
                    ("calls", f.calls.is_empty()),
                    ("events", f.events.is_empty()),
                    ("remotes", f.remotes.is_empty()),
                    ("nodes", f.nodes.is_empty()),
                    ("actions", f.actions.is_empty()),
                    ("scopes", f.scopes.is_empty()),
                    ("params", f.params.is_empty()),
                ];
                for (table, empty) in tables {
                    if !empty {
                        diags.push(Diag::new(
                            file,
                            table,
                            "a file without [service] holds only [errors]",
                        ));
                    }
                }
                for (name, e) in &f.errors {
                    if !e.fields.is_empty() {
                        diags.push(Diag::new(
                            file,
                            format!("errors.{name}.fields"),
                            "a shared error has no fields; declare it in a service file to give it details",
                        ));
                    }
                    errors.push(ErrorInfo {
                        file: file.clone(),
                        name: name.clone(),
                        code: code_of(name, e),
                        message: prose(&e.message),
                        next: prose(&e.next),
                        doc: prose(&e.doc),
                        service: None,
                        details: None,
                    });
                }
            }
            Some(h) => {
                if services.iter().any(|s| s.key == h.key) {
                    diags.push(Diag::new(
                        file,
                        "service.key",
                        format!("`{}` is already another file's service key", h.key),
                    ));
                    continue;
                }
                services.push(lower_service(file, h, f, &mut errors, &mut diags));
            }
        }
    }
    errors.sort_by(|a, b| a.code.cmp(&b.code));
    if diags.is_empty() {
        Ok(Ir { services, errors })
    } else {
        Err(diags)
    }
}

/// Schema prose (docs, error messages and next steps) with every line break
/// as `\n`. A lone CR, U+2028 or U+2029 would otherwise end a `//` comment
/// in TS, a `--` comment in Luau or a Markdown table row early (the rest of
/// the line then reads as code), and rustc refuses a bare CR in a doc comment.
pub(crate) fn prose(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n")
}

fn code_of(name: &str, e: &ErrorDef) -> String {
    e.code.clone().unwrap_or_else(|| format!("h7/{name}"))
}

fn push_msg(
    s: &mut Service,
    name: String,
    origin: Origin,
    owner: &str,
    doc: String,
    fields: Vec<IrField>,
) {
    s.messages.push(Message {
        full: format!("{}.{name}", package(&s.key)),
        name,
        doc,
        origin,
        owner: owner.to_string(),
        fields,
        reserved: Vec::new(),
    });
}

fn requires(key: &str, name: &str, r: &RawRequires) -> Requires {
    Requires {
        tool: r.tool.clone().unwrap_or_else(|| format!("{key}:{name}")),
        workspace: r.workspace,
        tokens: r.tokens,
        wall_clock: r.wall_clock,
        spawns: r.spawns,
        isolation: r.isolation,
    }
}

fn lower_service(
    file: &str,
    h: &ServiceHeader,
    f: &SchemaFile,
    errors: &mut Vec<ErrorInfo>,
    diags: &mut Vec<Diag>,
) -> Service {
    let key = h.key.as_str();
    let mut s = Service {
        file: file.to_string(),
        name: h.name.clone(),
        key: h.key.clone(),
        version: h.version.clone(),
        doc: prose(&h.doc),
        messages: Vec::new(),
        enums: Vec::new(),
        calls: Vec::new(),
        events: Vec::new(),
        remotes: Vec::new(),
        nodes: Vec::new(),
        actions: Vec::new(),
        local: h.local,
        scopes: Vec::new(),
        params: Vec::new(),
    };
    for (name, sc) in &f.scopes {
        if sc.sensitive && sc.consent == Some(Consent::None) {
            diags.push(Diag::new(
                file,
                format!("scopes.{name}.consent"),
                "a sensitive scope asks for consent: install or first_use",
            ));
        }
        s.scopes.push(Scope {
            name: name.clone(),
            doc: prose(&sc.doc),
            basic: sc.basic,
            implies: sc.implies.clone(),
            grantable: sc.grantable.unwrap_or(true),
            sensitive: sc.sensitive,
            consent: sc.consent.unwrap_or(if sc.sensitive {
                Consent::Install
            } else {
                Consent::None
            }),
            eager: sc.eager,
            tiers: sc.tiers.clone(),
        });
    }
    for (name, p) in &f.params {
        s.params.push(Param {
            name: name.clone(),
            kind: p.kind,
            required: p.required,
            values: p.values.clone(),
            token_tiers: p
                .token_tiers
                .iter()
                .map(|(t, tiers)| (t.clone(), tiers.clone()))
                .collect(),
        });
    }
    for (name, t) in &f.types {
        let fields = lower_fields(file, &format!("types.{name}.fields"), key, &t.fields, diags);
        push_msg(
            &mut s,
            name.clone(),
            Origin::Type,
            name,
            prose(&t.doc),
            fields,
        );
    }
    for (name, e) in &f.enums {
        let mut values: Vec<EnumValue> = e
            .values
            .iter()
            .map(|(v, n)| EnumValue {
                name: v.clone(),
                n: *n,
            })
            .collect();
        values.sort_by_key(|v| v.n);
        s.enums.push(Enum {
            full: format!("{}.{name}", package(key)),
            name: name.clone(),
            doc: prose(&e.doc),
            values,
            reserved: Vec::new(),
        });
    }
    for (name, c) in &f.calls {
        let p = name.to_upper_camel_case();
        let (request, reply) = (format!("{p}Request"), format!("{p}Reply"));
        let args = lower_fields(file, &format!("calls.{name}.args"), key, &c.args, diags);
        let returns = lower_fields(
            file,
            &format!("calls.{name}.returns"),
            key,
            &c.returns,
            diags,
        );
        push_msg(
            &mut s,
            request.clone(),
            Origin::Request,
            name,
            format!("Arguments of `{name}`."),
            args,
        );
        push_msg(
            &mut s,
            reply.clone(),
            Origin::Reply,
            name,
            format!("Reply of `{name}`."),
            returns,
        );
        s.calls.push(Call {
            name: name.clone(),
            doc: prose(&c.doc),
            request,
            reply,
            requires: requires(key, name, &c.requires),
            errors: c.errors.clone(),
            stream: c.stream,
            vault: c.vault,
            status: c.status,
        });
    }
    for (name, e) in &f.events {
        let message = format!("{}Event", name.to_upper_camel_case());
        let fields = lower_fields(
            file,
            &format!("events.{name}.fields"),
            key,
            &e.fields,
            diags,
        );
        push_msg(
            &mut s,
            message.clone(),
            Origin::Event,
            name,
            prose(&e.doc),
            fields,
        );
        s.events.push(Event {
            name: name.clone(),
            doc: prose(&e.doc),
            message,
            visibility: e.visibility,
            log: e.log,
        });
    }
    for (name, r) in &f.remotes {
        let path = format!("remotes.{name}");
        let p = name.to_upper_camel_case();
        let direction = match (r.kind, r.direction) {
            (RemoteKind::Function, None) => Direction::ClientToServer,
            (RemoteKind::Function, Some(_)) => {
                diags.push(Diag::new(
                    file,
                    format!("{path}.direction"),
                    "a function is always asked by the client: leave out direction",
                ));
                Direction::ClientToServer
            }
            (_, Some(d)) => d,
            (_, None) => {
                diags.push(Diag::new(
                    file,
                    format!("{path}.direction"),
                    "an event or unreliable remote needs direction: client-to-server, server-to-client or both",
                ));
                Direction::ClientToServer
            }
        };
        if r.kind != RemoteKind::Function && !r.returns.is_empty() {
            diags.push(Diag::new(
                file,
                format!("{path}.returns"),
                "only a function returns; an event is one-way",
            ));
        }
        let rate = parse_rate(&r.rate).unwrap_or_else(|e| {
            diags.push(Diag::new(file, format!("{path}.rate"), e.to_string()));
            Rate {
                count: 1,
                per: Per::Second,
            }
        });
        let args = format!("{p}Remote");
        let fields = lower_fields(file, &format!("{path}.args"), key, &r.args, diags);
        push_msg(
            &mut s,
            args.clone(),
            Origin::RemoteArgs,
            name,
            prose(&r.doc),
            fields,
        );
        let reply = if r.kind == RemoteKind::Function {
            let reply = format!("{p}RemoteReply");
            let fields = lower_fields(file, &format!("{path}.returns"), key, &r.returns, diags);
            push_msg(
                &mut s,
                reply.clone(),
                Origin::RemoteReply,
                name,
                format!("Reply of remote `{name}`."),
                fields,
            );
            Some(reply)
        } else {
            None
        };
        s.remotes.push(Remote {
            name: name.clone(),
            doc: prose(&r.doc),
            kind: r.kind,
            direction,
            args,
            reply,
            requires: requires(key, name, &r.requires),
            rate,
            coalesce: r.coalesce,
        });
    }
    for (name, n) in &f.nodes {
        let fields = lower_props(file, &format!("nodes.{name}.props"), key, &n.props, diags);
        let message = format!("{name}Node");
        let view = (n.visibility == Visibility::Replicated).then(|| format!("{name}View"));
        let shown: Vec<IrField> = fields
            .iter()
            .filter(|f| f.visibility == Some(Visibility::Replicated))
            .cloned()
            .collect();
        push_msg(
            &mut s,
            message.clone(),
            Origin::Node,
            name,
            prose(&n.doc),
            fields,
        );
        if let Some(view) = &view {
            push_msg(
                &mut s,
                view.clone(),
                Origin::NodeView,
                name,
                format!("What clients see of `{name}`: its replicated properties."),
                shown,
            );
        }
        s.nodes.push(Node {
            name: name.clone(),
            doc: prose(&n.doc),
            path: n.path.clone(),
            visibility: n.visibility,
            children: n.children.clone(),
            message,
            view,
        });
    }
    for (name, a) in &f.actions {
        s.actions.push(Action {
            name: name.clone(),
            id: format!("{key}.{name}"),
            label: prose(&a.label),
            doc: prose(&a.doc),
            keys: a.keys.clone(),
        });
    }
    for (name, e) in &f.errors {
        let code = code_of(name, e);
        let details =
            (!e.fields.is_empty()).then(|| format!("{}Details", name.to_upper_camel_case()));
        if let Some(d) = &details {
            let fields = lower_fields(
                file,
                &format!("errors.{name}.fields"),
                key,
                &e.fields,
                diags,
            );
            push_msg(
                &mut s,
                d.clone(),
                Origin::ErrorDetails,
                name,
                format!("Details of `{code}`."),
                fields,
            );
        }
        errors.push(ErrorInfo {
            file: file.to_string(),
            name: name.clone(),
            code,
            message: prose(&e.message),
            next: prose(&e.next),
            doc: prose(&e.doc),
            service: Some(key.to_string()),
            details,
        });
    }
    s
}

fn qualify(t: &mut TypeRef, key: &str) {
    match t {
        TypeRef::Named { service, .. } if service.is_none() => *service = Some(key.to_string()),
        TypeRef::List(i) | TypeRef::Map(i) => qualify(i, key),
        _ => {}
    }
}

fn lower_type(
    file: &str,
    at: String,
    key: &str,
    src: &str,
    diags: &mut Vec<Diag>,
) -> Option<FieldType> {
    match parse_type(src) {
        Ok(mut ty) => {
            qualify(&mut ty.ty, key);
            Some(ty)
        }
        Err(e) => {
            diags.push(Diag::new(file, at, e.to_string()));
            None
        }
    }
}

fn lower_fields(
    file: &str,
    path: &str,
    key: &str,
    fields: &Fields,
    diags: &mut Vec<Diag>,
) -> Vec<IrField> {
    let mut out: Vec<IrField> = fields
        .iter()
        .filter_map(|(name, f)| {
            let ty = lower_type(file, format!("{path}.{name}"), key, &f.ty, diags)?;
            Some(IrField {
                name: name.clone(),
                n: f.n,
                ty,
                doc: prose(&f.doc),
                secret: f.secret,
                visibility: None,
                coalesce: false,
            })
        })
        .collect();
    out.sort_by_key(|f| f.n);
    out
}

fn lower_props(
    file: &str,
    path: &str,
    key: &str,
    props: &Props,
    diags: &mut Vec<Diag>,
) -> Vec<IrField> {
    let mut out: Vec<IrField> = props
        .iter()
        .filter_map(|(name, p)| {
            let ty = lower_type(file, format!("{path}.{name}"), key, &p.ty, diags)?;
            Some(IrField {
                name: name.clone(),
                n: p.n,
                ty,
                doc: prose(&p.doc),
                secret: false,
                visibility: Some(p.visibility),
                coalesce: p.coalesce,
            })
        })
        .collect();
    out.sort_by_key(|f| f.n);
    out
}
