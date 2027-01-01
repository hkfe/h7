//! The lowered schema: every message, enum, call, event, remote, node,
//! action and error, names resolved, fields sorted by number. Emitters read
//! only this.

use std::collections::BTreeSet;

use h7_errors_model::{Class, Fixer, Link, Retry, Severity, Show, Word};
use heck::ToUpperCamelCase;

use crate::errlock::ErrorsLock;
use crate::error::Diag;
use crate::load::ERRORS_DIR;
use crate::model::{
    CallStatus, Coalesce, Combine, Consent, Deprecation, Direction, ErrorDef, Fields, Isolation,
    Level, ParamKind, Props, RemoteKind, Requires as RawRequires, SchemaFile, ServiceHeader,
    Visibility, WorkspaceAccess,
};
use crate::types::{FieldType, Per, Rate, TypeRef, parse_rate, parse_type};

pub const COMMON_PACKAGE: &str = "h7.svc.common";

/// The area of the codes any call can end in (error codes spec 5.2). The
/// generated runtime raises them itself; they are declared in
/// `errors/core.toml`.
pub const CORE_AREA: &str = "core";

/// The holes a code in an area file may use, by area: the raise site fills
/// them (error codes spec 6.7, rule 6). A service's codes use their typed
/// fields. An area not listed here gets `DEFAULT_RAISE_SITE_FIELDS`.
pub const RAISE_SITE_FIELDS: &[(&str, &[&str])] =
    &[("account", &["backend", "name"]), ("backend", &["hint"])];

/// The holes of an area that `RAISE_SITE_FIELDS` does not list.
pub const DEFAULT_RAISE_SITE_FIELDS: &[&str] = &["plugin", "tool", "name"];

/// The holes the raise site fills for a code of `area`.
pub fn raise_site_fields(area: &str) -> &'static [&'static str] {
    RAISE_SITE_FIELDS
        .iter()
        .find(|(a, _)| *a == area)
        .map_or(DEFAULT_RAISE_SITE_FIELDS, |(_, holes)| *holes)
}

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
    /// Every area of codes, sorted by name: one per service and one per
    /// `[area]` file (error codes spec 5.2).
    pub areas: Vec<Area>,
    /// The codes of the files under `errors/`, sorted by code. They belong
    /// to no service, so the service emitters never see them.
    pub area_errors: Vec<ErrorInfo>,
    /// The `errors.lock` applied to it, empty until one is. The names that
    /// are no longer codes (renamed and retired) come from it.
    pub errors_lock: ErrorsLock,
}

/// An area of error codes (error codes spec 5.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    /// The file that declares it: its `errors/<name>.toml` or its service's file.
    pub file: String,
    pub name: String,
    /// Every new code's name starts with it; empty for a closed list.
    pub prefix: String,
    pub doc: String,
    /// The folder that owns its codes.
    pub owner: String,
    /// A service's own area, with the prefix `<key>_`.
    pub service: bool,
}

/// The class keys of a classified code (error codes spec 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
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
    /// Sorted by name.
    pub client_commands: Vec<ClientCommand>,
    /// `[reserved]`: the keys H7 keeps for itself, in one file only.
    pub reserved: Option<Reserved>,
    /// A runtime-local service: no wire output, no `SERVICES` entry.
    pub local: bool,
    /// Sorted by name.
    pub scopes: Vec<Scope>,
    /// Sorted by name.
    pub params: Vec<Param>,
    /// Hook points, sorted by key.
    pub hooks: Vec<Hook>,
}

/// The enum whose values a hook point's verdicts name, in the point's file.
pub const HOOK_VERDICT_ENUM: &str = "HookVerdict";

/// Every verdict H7 runs, in `HookVerdict` order (plugin API v3 spec 8.1).
pub const HOOK_VERDICTS: &[&str] = &[
    "pass",
    "ask",
    "deny",
    "rewrite",
    "add_context",
    "block",
    "continue",
];

/// The only verdicts a `strictest` point may list.
pub const STRICTEST_VERDICTS: &[&str] = &["pass", "ask", "deny"];

/// Names no hook verdict may have: a plugin never answers allow (rule R2).
pub const NOT_VERDICTS: &[&str] = &["allow", "approve", "accept"];

/// The longest deadline a hook point's chain may have.
pub const MAX_HOOK_DEADLINE_MS: u32 = 5_000;

/// The type an `add_context` verdict carries, in the point's file.
pub const CONTEXT_CHIP: &str = "ContextChip";

/// The service of the backends. A hook input holds none of its types
/// (plugin API v3 spec 5.2).
pub const BACKENDS_KEY: &str = "backends";

/// A hook point: `[hooks.<key>]` (plugin API v3 spec 8.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Hook {
    /// The schema key a manifest names it by: `tool_check`.
    pub key: String,
    /// The dotted name Luau and docs use: `tool.check`.
    pub name: String,
    pub doc: String,
    /// The scope a plugin must hold, `<key>:<scope>`.
    pub scope: String,
    /// The input type's name in this service.
    pub input: String,
    /// Values of this service's `HookVerdict`, in the order written.
    pub verdicts: Vec<String>,
    pub combine: Combine,
    pub deadline_ms: u32,
    pub fail: String,
    pub fail_choices: Vec<String>,
    pub stability: Stability,
}

/// How settled a call, event or hook point is (plugin API v3 spec 16.5),
/// as the schema writes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stability {
    pub level: Level,
    /// The plugins an `internal` one is for, by name.
    pub internal_for: Vec<String>,
    /// The release it first appeared in, when the schema says.
    pub since: Option<String>,
    pub deprecated: Option<Deprecation>,
}

impl Stability {
    fn of(
        level: Level,
        internal_for: &[String],
        since: Option<&String>,
        deprecated: Option<&Deprecation>,
    ) -> Self {
        let trim = |s: &String| s.trim().to_string();
        Self {
            level,
            internal_for: internal_for.iter().map(trim).collect(),
            since: since.map(trim),
            deprecated: deprecated.map(|d| Deprecation {
                since: d.since.trim().to_string(),
                use_: d.use_.as_ref().map(trim),
                removal: d.removal.trim().to_string(),
            }),
        }
    }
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

/// A `/` command a window runs itself: `[client_commands.<name>]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCommand {
    /// What the person types, without the slash.
    pub name: String,
    pub label: String,
    pub doc: String,
    /// The id of the client action it runs (`actions.quit`).
    pub action: String,
}

/// The keys H7 keeps for itself: `[reserved]` (plugin API v3 spec 10.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reserved {
    /// Keys H7 uses in every mode.
    pub core: Vec<String>,
    /// Keys only a plugin's own surface takes, as with plain characters.
    pub input: Vec<String>,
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
    pub stability: Stability,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub doc: String,
    pub message: String,
    pub visibility: Visibility,
    pub log: bool,
    /// Its `summary` override, as written.
    pub summary: Option<String>,
    pub stability: Stability,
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
    pub title: String,
    pub message: String,
    pub next: String,
    pub fix: String,
    pub doc: String,
    /// The declaring service's key; None for shared errors and area files.
    pub service: Option<String>,
    /// The details message's name in that service.
    pub details: Option<String>,
    /// Its area: the entry's `area`, its file's `[area]` or its service's
    /// key. None for a shared error that names none.
    pub area: Option<String>,
    /// Its class keys; None while it has none.
    pub class: Option<Classification>,
    pub show: Show,
    pub caller_fault: bool,
    pub link: Option<Link>,
    pub once: Vec<String>,
    /// As declared, or (once a lock is applied) when it entered errors.lock.
    pub since: Option<String>,
    pub deprecated: Option<String>,
    pub replaces: Vec<String>,
}

impl ErrorInfo {
    /// Declared in a file under `errors/`.
    pub fn in_area_file(&self) -> bool {
        area_file(&self.file).is_some()
    }

    /// Its text for a table of messages: the message, or the title when
    /// the raise site writes the message.
    pub fn shown(&self) -> &str {
        if self.message.trim().is_empty() {
            &self.title
        } else {
            &self.message
        }
    }
}

impl Ir {
    pub fn service(&self, key: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.key == key)
    }

    pub fn error(&self, code: &str) -> Option<&ErrorInfo> {
        self.errors.iter().find(|e| e.code == code)
    }

    /// Every declared code: the service and shared errors, then the codes
    /// of the area files.
    pub fn codes(&self) -> impl Iterator<Item = &ErrorInfo> {
        self.errors.iter().chain(&self.area_errors)
    }

    /// A declared code, wherever it is declared.
    pub fn code(&self, code: &str) -> Option<&ErrorInfo> {
        self.codes().find(|e| e.code == code)
    }

    pub fn area(&self, name: &str) -> Option<&Area> {
        self.areas.iter().find(|a| a.name == name)
    }

    /// The codes of the `core` area, sorted by code: what any call can
    /// end in, so every call may name them.
    pub fn core_errors(&self) -> impl Iterator<Item = &ErrorInfo> {
        self.area_errors
            .iter()
            .filter(|e| e.area.as_deref() == Some(CORE_AREA))
    }

    /// Whether `code` is a code of the `core` area.
    pub fn is_core(&self, code: &str) -> bool {
        self.core_errors().any(|e| e.code == code)
    }

    /// How many codes have no class keys. Validation refuses each.
    pub fn unclassified(&self) -> usize {
        self.codes().filter(|e| e.class.is_none()).count()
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

    /// Every client command of every service, as (service, command),
    /// sorted by name.
    pub fn client_commands(&self) -> Vec<(&Service, &ClientCommand)> {
        let mut out: Vec<(&Service, &ClientCommand)> = self
            .services
            .iter()
            .flat_map(|s| s.client_commands.iter().map(move |c| (s, c)))
            .collect();
        out.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        out
    }

    /// The one `[reserved]` key list, if the schema has one.
    pub fn reserved(&self) -> Option<(&Service, &Reserved)> {
        self.services
            .iter()
            .find_map(|s| s.reserved.as_ref().map(|r| (s, r)))
    }

    /// The schema without its local services: what the wire emitters
    /// (Rust services, TS, Protobuf) read.
    pub fn wire(&self) -> Ir {
        Ir {
            services: self.services.iter().filter(|s| !s.local).cloned().collect(),
            errors: self.errors.clone(),
            areas: self.areas.clone(),
            area_errors: self.area_errors.clone(),
            errors_lock: self.errors_lock.clone(),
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

impl Hook {
    /// The name of its verdict type: `ToolCheckVerdict` for `tool_check`.
    /// Luau prefixes the service's name.
    pub fn verdict_type(&self) -> String {
        format!("{}Verdict", self.key.to_upper_camel_case())
    }
}

impl Ir {
    /// Every hook point of every service, as (service, point), sorted by key.
    pub fn hooks(&self) -> Vec<(&Service, &Hook)> {
        let mut out: Vec<(&Service, &Hook)> = self
            .services
            .iter()
            .flat_map(|s| s.hooks.iter().map(move |h| (s, h)))
            .collect();
        out.sort_by(|a, b| a.1.key.cmp(&b.1.key));
        out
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
    // Area files come after every service: one without `[area]` adds to
    // the service it is named after.
    let mut area_files = Vec::new();
    // Services sort by file name, whatever order the caller passes.
    let mut sorted: Vec<&(String, SchemaFile)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (file, f) in sorted {
        if let Some(stem) = area_file(file) {
            area_files.push((file, stem, f));
            continue;
        }
        if f.area.is_some() {
            diags.push(Diag::new(
                file,
                "area",
                format!("only a file under {ERRORS_DIR}/ has [area]"),
            ));
        }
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
                    ("client_commands", f.client_commands.is_empty()),
                    ("reserved", f.reserved.is_none()),
                    ("scopes", f.scopes.is_empty()),
                    ("params", f.params.is_empty()),
                    ("hooks", f.hooks.is_empty()),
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
                    let area = e.area.clone();
                    errors.push(error_info(file, name, e, None, None, area, &mut diags));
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
    let mut areas: Vec<Area> = services.iter().map(service_area).collect();
    let mut area_errors = Vec::new();
    for (file, stem, f) in area_files {
        lower_area_file(file, stem, f, &mut areas, &mut area_errors, &mut diags);
    }
    areas.sort_by(|a, b| a.name.cmp(&b.name));
    errors.sort_by(|a, b| a.code.cmp(&b.code));
    area_errors.sort_by(|a, b| a.code.cmp(&b.code));
    if diags.is_empty() {
        Ok(Ir {
            services,
            errors,
            areas,
            area_errors,
            errors_lock: ErrorsLock::new(),
        })
    } else {
        Err(diags)
    }
}

/// The area a file under `errors/` declares or adds to: its name without
/// the folder and `.toml`. None for any other file.
pub fn area_file(file: &str) -> Option<&str> {
    file.strip_prefix(ERRORS_DIR)?
        .strip_prefix('/')?
        .strip_suffix(".toml")
}

/// A service's own area: its key, with the prefix `<key>_`.
fn service_area(s: &Service) -> Area {
    Area {
        file: s.file.clone(),
        name: s.key.clone(),
        prefix: format!("{}_", s.key),
        doc: s.doc.clone(),
        owner: format!("server/services/schema/{}", s.file),
        service: true,
    }
}

/// A file under `errors/` (error codes spec 7.1): an `[area]` table and its
/// codes, or, without `[area]`, codes for the service it is named after.
fn lower_area_file(
    file: &str,
    stem: &str,
    f: &SchemaFile,
    areas: &mut Vec<Area>,
    errors: &mut Vec<ErrorInfo>,
    diags: &mut Vec<Diag>,
) {
    let tables = [
        ("service", f.service.is_none()),
        ("types", f.types.is_empty()),
        ("enums", f.enums.is_empty()),
        ("calls", f.calls.is_empty()),
        ("events", f.events.is_empty()),
        ("remotes", f.remotes.is_empty()),
        ("nodes", f.nodes.is_empty()),
        ("actions", f.actions.is_empty()),
        ("client_commands", f.client_commands.is_empty()),
        ("reserved", f.reserved.is_none()),
        ("scopes", f.scopes.is_empty()),
        ("params", f.params.is_empty()),
        ("hooks", f.hooks.is_empty()),
    ];
    for (table, empty) in tables {
        if !empty {
            diags.push(Diag::new(
                file,
                table,
                format!("a file under {ERRORS_DIR}/ holds only [area] and [errors]"),
            ));
        }
    }
    let area = match &f.area {
        Some(h) => {
            if h.name != stem {
                diags.push(Diag::new(
                    file,
                    "area.name",
                    format!(
                        "`{}` must match the file's name, {ERRORS_DIR}/{stem}.toml",
                        h.name
                    ),
                ));
            }
            if areas.iter().any(|a| a.name == h.name) {
                diags.push(Diag::new(
                    file,
                    "area.name",
                    format!(
                        "`{}` is a service's area: drop [area], and the file adds to it",
                        h.name
                    ),
                ));
            }
            areas.push(Area {
                file: file.to_string(),
                name: h.name.clone(),
                prefix: h.prefix.clone(),
                doc: prose(&h.doc),
                owner: h.owner.clone(),
                service: false,
            });
            h.name.clone()
        }
        None => {
            if !areas.iter().any(|a| a.service && a.name == stem) {
                diags.push(Diag::new(
                    file,
                    "area",
                    format!(
                        "`{stem}` is no service key: add an [area] table, or name the file after a service"
                    ),
                ));
            }
            stem.to_string()
        }
    };
    for (name, e) in &f.errors {
        if !e.fields.is_empty() {
            diags.push(Diag::new(
                file,
                format!("errors.{name}.fields"),
                "a code in an area file has no typed fields: its holes are the ones the raise site fills",
            ));
        }
        if e.area.is_some() {
            diags.push(Diag::new(
                file,
                format!("errors.{name}.area"),
                "the file sets the area: its [area], or the service it is named after",
            ));
        }
        errors.push(error_info(
            file,
            name,
            e,
            None,
            None,
            Some(area.clone()),
            diags,
        ));
    }
}

/// One error as the emitters and checks read it. A class key with a word
/// it does not know, or only some of the four class keys, is a problem.
fn error_info(
    file: &str,
    name: &str,
    e: &ErrorDef,
    service: Option<&str>,
    details: Option<String>,
    area: Option<String>,
    diags: &mut Vec<Diag>,
) -> ErrorInfo {
    let at = |key: &str| format!("errors.{name}.{key}");
    let class = word(file, at("class"), e.class.as_deref(), diags);
    let severity = word(file, at("severity"), e.severity.as_deref(), diags);
    let fixer = word(file, at("fixer"), e.fixer.as_deref(), diags);
    let retry = word(file, at("retry"), e.retry.as_deref(), diags);
    let show = word::<Show>(file, at("show"), e.show.as_deref(), diags);
    let link = word(file, at("link"), e.link.as_deref(), diags);
    let set = [&e.class, &e.severity, &e.fixer, &e.retry].map(Option::is_some);
    if set.contains(&true) && set.contains(&false) {
        diags.push(Diag::new(
            file,
            format!("errors.{name}"),
            "the class keys go together: set `class`, `severity`, `fixer` and `retry`, or none of them",
        ));
    }
    let class = match (class, severity, fixer, retry) {
        (Some(class), Some(severity), Some(fixer), Some(retry)) => Some(Classification {
            class,
            severity,
            fixer,
            retry,
        }),
        _ => None,
    };
    ErrorInfo {
        file: file.to_string(),
        name: name.to_string(),
        code: code_of(name, e),
        title: prose(&e.title),
        message: prose(&e.message),
        next: prose(&e.next),
        fix: prose(&e.fix),
        doc: prose(&e.doc),
        service: service.map(str::to_string),
        details,
        area,
        class,
        show: show.unwrap_or_default(),
        caller_fault: e.caller_fault,
        link,
        once: e.once.clone(),
        since: e.since.clone(),
        deprecated: e.deprecated.clone(),
        replaces: e.replaces.clone(),
    }
}

/// A class key's value read as its word; a word it does not know is a
/// problem that lists the ones it does.
fn word<T: Word>(file: &str, at: String, value: Option<&str>, diags: &mut Vec<Diag>) -> Option<T> {
    let value = value?;
    let parsed = T::from_word(value);
    if parsed.is_none() {
        let known: Vec<&str> = T::all().iter().map(|v| v.word()).collect();
        diags.push(Diag::new(
            file,
            at,
            format!("`{value}` is not one of: {}", known.join(", ")),
        ));
    }
    parsed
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
        client_commands: Vec::new(),
        reserved: f.reserved.as_ref().map(|r| Reserved {
            core: r.core.iter().map(|k| k.trim().to_string()).collect(),
            input: r.input.iter().map(|k| k.trim().to_string()).collect(),
        }),
        local: h.local,
        scopes: Vec::new(),
        params: Vec::new(),
        hooks: Vec::new(),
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
            stability: Stability::of(
                c.level,
                &c.internal_for,
                c.since.as_ref(),
                c.deprecated.as_ref(),
            ),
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
            summary: e.summary.clone(),
            stability: Stability::of(
                e.level,
                &e.internal_for,
                e.since.as_ref(),
                e.deprecated.as_ref(),
            ),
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
    for (key, h) in &f.hooks {
        s.hooks.push(Hook {
            key: key.clone(),
            name: h.name.trim().to_string(),
            doc: prose(&h.doc),
            scope: h.scope.trim().to_string(),
            input: h.input.trim().to_string(),
            verdicts: h.verdicts.clone(),
            combine: h.combine,
            deadline_ms: h.deadline_ms,
            fail: h.fail.clone(),
            fail_choices: h.fail_choices.clone(),
            stability: Stability::of(
                h.level,
                &h.internal_for,
                h.since.as_ref(),
                h.deprecated.as_ref(),
            ),
        });
    }
    for (name, c) in &f.client_commands {
        s.client_commands.push(ClientCommand {
            name: name.clone(),
            label: prose(&c.label),
            doc: prose(&c.doc),
            action: c.action.trim().to_string(),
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
        let area = Some(e.area.clone().unwrap_or_else(|| key.to_string()));
        errors.push(error_info(file, name, e, Some(key), details, area, diags));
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
