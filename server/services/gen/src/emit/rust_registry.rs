//! The Rust `rt` module (what generated code needs at run time), the
//! `registry` (the only permission list, every event, log kind, remote,
//! node, action, hook point, capability, error and secret field) and `errors` (one thiserror + miette enum per service).

use std::fmt::Write as _;

use heck::ToUpperCamelCase;

use crate::emit::rust_errors::const_name;
use crate::emit::{
    error_enum, event_static, log_kind, method_static, node_static, remote_static, rust_ident,
    summary,
};
use crate::emit::{proto, rust_grants};
use crate::ir::{ErrorInfo, Event, Ir, IrField, Requires, Service, Stability, package};
use crate::model::{
    CallStatus, Coalesce, Combine, Direction, Level, RemoteKind, Visibility, WorkspaceAccess,
};
use crate::types::{FieldType, Per, Scalar, TypeRef};

pub const RT: &str = r#"
#[allow(dead_code, unused_imports, clippy::all)]
pub mod rt {
    //! What the generated code needs at run time.
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// A boxed call future.
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
    /// A boxed reply stream; it ends when the call is done.
    pub type BoxStream<'a, T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send + 'a>>;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Workspace { None, Read, Write }
    /// Isolation levels (spec 8): I0 trusted .. I4 remote container or VM.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Isolation { I0, I1, I2, I3, I4 }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Visibility { Replicated, ServerOnly }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RemoteKind { Event, Function, Unreliable }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Direction { ClientToServer, ServerToClient, Both }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Coalesce { Latest, Drop }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Per { Second, Minute }

    /// Whether a call is served, or parked: in the types, failing
    /// `h7/parked` when called (contract spec 7.1).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Status { Served, Parked }
    /// How settled a call, event or hook point is (plugin API v3 spec
    /// 16.5): stable for every plugin, proposed for dev plugins only,
    /// internal for the plugins it names.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Level { Stable, Proposed, Internal }
    /// A deprecated call, event or hook point: the release that
    /// deprecated it, what to use instead (the schema's `use`) and the
    /// release that removes it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Deprecated {
        pub since: &'static str,
        pub instead: Option<&'static str>,
        pub removal: &'static str,
    }
    /// When a person is asked to agree to a scope (contract spec 7.4).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Consent { None, Install, FirstUse }
    /// What a parameter's entries are.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ParamKind { Paths, Programs, Hosts, EnumList, ToolList }

    /// At most `count` per `per`, per session.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Rate { pub count: u32, pub per: Per }

    /// The grant facts one call or remote needs (spec 8). The Warden checks them before dispatch;
    /// expiry and owner it checks on every envelope. A caller whose isolation level is above
    /// `isolation` is refused.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Requires {
        pub tool: &'static str,
        pub workspace: Workspace,
        pub tokens: bool,
        pub wall_clock: bool,
        pub spawns: bool,
        pub isolation: Isolation,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MethodInfo {
        pub service: &'static str,
        pub method: &'static str,
        pub requires: Requires,
        pub errors: &'static [&'static str],
        pub stream: bool,
        /// Its args go straight to the vault: never logged, audited without the payload.
        pub vault: bool,
        pub request: &'static str,
        pub reply: &'static str,
        pub status: Status,
        pub level: Level,
        /// The plugins an internal one is for, by name.
        pub internal_for: &'static [&'static str],
        /// The release it first appeared in, when the schema says.
        pub since: Option<&'static str>,
        pub deprecated: Option<Deprecated>,
    }

    /// One service's scopes and params (contract spec 7.2), local or on
    /// the wire. A scope's tool is `<key>:<scope>`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ServiceGrant {
        pub key: &'static str,
        pub version: (u32, u32, u32),
        pub local: bool,
        pub scopes: &'static [ScopeDef],
        pub params: &'static [ParamDef],
    }

    impl ServiceGrant {
        /// Its scope with this name.
        pub fn scope(&self, name: &str) -> Option<&'static ScopeDef> {
            let scopes: &'static [ScopeDef] = self.scopes;
            scopes.iter().find(|s| s.name == name)
        }
    }

    /// A scope (contract spec 7.1): what a plugin may be granted.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ScopeDef {
        pub name: &'static str,
        /// What the person agrees to, in plain words.
        pub doc: &'static str,
        /// Granted when a plugin declares the service.
        pub basic: bool,
        /// Other scopes of the same service it includes.
        pub implies: &'static [&'static str],
        /// Whether a plugin may hold it at all.
        pub grantable: bool,
        /// Granting it on update needs fresh consent.
        pub sensitive: bool,
        pub consent: Consent,
        /// Declaring it loads the plugin at start.
        pub eager: bool,
        /// Registry tiers that may declare it; empty for every tier.
        pub tiers: &'static [&'static str],
        /// The calls it holds, as `<service>.<call>`, sorted.
        pub methods: &'static [&'static str],
    }

    /// A parameter a plugin declares next to the service (contract spec 7.1).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ParamDef {
        pub name: &'static str,
        pub kind: ParamKind,
        /// A plugin that declares the service must set it.
        pub required: bool,
        /// The values it may hold (enum-list only).
        pub values: &'static [&'static str],
        /// Tokens only some tiers may use, with those tiers (paths only).
        pub token_tiers: &'static [(&'static str, &'static [&'static str])],
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EventInfo {
        pub service: &'static str,
        pub event: &'static str,
        pub visibility: Visibility,
        pub log: bool,
        /// `LogEntry.kind` when it is logged: `"<key>.<event>"`.
        pub log_kind: Option<&'static str>,
        pub message: &'static str,
        pub level: Level,
        /// The plugins an internal one is for, by name.
        pub internal_for: &'static [&'static str],
        /// The release it first appeared in, when the schema says.
        pub since: Option<&'static str>,
        pub deprecated: Option<Deprecated>,
    }

    /// A log kind (contract spec 6.4): a logged event as a `LogEntry` holds it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct KindInfo {
        /// `<key>.<event>`, the `LogEntry.kind`.
        pub kind: &'static str,
        pub service: &'static str,
        pub event: &'static str,
        /// The event message, which the entry's payload holds.
        pub message: &'static str,
        /// The one line a client shows for it; `{field}` stands for that field's value.
        pub summary: &'static str,
        /// Server-only kinds never reach a client.
        pub visibility: Visibility,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct RemoteInfo {
        pub service: &'static str,
        pub remote: &'static str,
        pub kind: RemoteKind,
        pub direction: Direction,
        pub requires: Requires,
        pub rate: Rate,
        pub coalesce: Option<Coalesce>,
        pub args: &'static str,
        pub reply: Option<&'static str>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct NodeInfo {
        pub service: &'static str,
        pub node: &'static str,
        pub path: &'static str,
        pub visibility: Visibility,
        /// Node types that may sit below it: `Name` for this service's,
        /// `key.Name` for another service's.
        pub children: &'static [&'static str],
        pub message: &'static str,
        /// The replicated-only message clients receive.
        pub view: Option<&'static str>,
    }

    /// A client action that keys bind to. The ids are shared; most keys
    /// stay local to each client.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ActionInfo {
        /// `<key>.<name>`.
        pub id: &'static str,
        pub service: &'static str,
        /// What clients show for it, in the server's words.
        pub label: &'static str,
        pub doc: &'static str,
        /// Its default keys; empty leaves them to each client.
        pub keys: &'static [&'static str],
    }

    /// A `/` command a window runs itself (contract spec 6.5). The catalog
    /// lists it with the source `client`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ClientCommandInfo {
        /// What the person types, without the slash.
        pub name: &'static str,
        pub service: &'static str,
        pub label: &'static str,
        pub doc: &'static str,
        /// The id of the client action it runs.
        pub action: &'static str,
    }

    /// How a hook point's chain ends (plugin API v3 spec 8.1): strictest
    /// (deny over ask over pass), sequence (each hook sees the last one's
    /// output) or first (the first verdict other than pass wins).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Combine { Strictest, Sequence, First }

    /// A hook point (plugin API v3 spec 8.1): a fixed moment where plugins
    /// act as one ordered chain.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct HookInfo {
        /// Its schema key: what a manifest's `[hooks.<key>]` names.
        pub key: &'static str,
        pub service: &'static str,
        /// Its dotted name: what Luau and docs use.
        pub name: &'static str,
        /// The scope a plugin must hold, `<key>:<scope>`.
        pub scope: &'static str,
        /// The input message a handler gets.
        pub input: &'static str,
        /// What a handler may answer, by `HookVerdict` value name.
        pub verdicts: &'static [&'static str],
        pub combine: Combine,
        /// One deadline for the whole chain.
        pub deadline_ms: u32,
        /// What a fault, a timeout or a lost holder counts as, by default.
        pub fail: &'static str,
        /// What a plugin may pick instead in its manifest.
        pub fail_choices: &'static [&'static str],
        pub level: Level,
        /// The plugins an internal one is for, by name.
        pub internal_for: &'static [&'static str],
        /// The release it first appeared in, when the schema says.
        pub since: Option<&'static str>,
        pub deprecated: Option<Deprecated>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ErrorInfo {
        pub code: &'static str,
        pub message: &'static str,
        pub next: &'static str,
        /// The declaring service's key; None for built-in and shared errors.
        pub service: Option<&'static str>,
    }

    /// A failed call as it travels (spec 10.2): code, message, next step, cause, details.
    /// It shows as its message (and cause); miette shows its code and next step.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ServiceError {
        pub code: String,
        pub message: String,
        pub next: String,
        pub cause: String,
        pub details: Vec<u8>,
        /// The raise site's values by field name; they fill the code's `fix`
        /// (error codes spec 7.3). They do not travel on their own.
        pub fields: Vec<(String, String)>,
    }

    impl ServiceError {
        pub fn new(code: &str, message: impl Into<String>, next: impl Into<String>) -> Self {
            Self { code: code.to_string(), message: message.into(), next: next.into(), cause: String::new(), details: Vec::new(), fields: Vec::new() }
        }

        /// The same error with one more field value.
        pub fn with_field(mut self, name: &str, value: impl Into<String>) -> Self {
            self.fields.push((name.to_string(), value.into()));
            self
        }

        /// `h7/bad_request`: the payload does not decode as the method's request.
        pub fn bad_request(why: impl std::fmt::Display) -> Self {
            Self::new("h7/bad_request", format!("the call's arguments do not decode: {why}"), "update the client or plugin that sent it, or tell its author")
        }

        /// `h7/unknown_method`.
        pub fn unknown_method(service: &str, method: &str) -> Self {
            Self::new("h7/unknown_method", format!("the service has no such method: {service} has no method {method}"), "update the client, or check the method name")
        }

        /// `h7/unknown_method`, for a remote name.
        pub fn unknown_remote(service: &str, remote: &str) -> Self {
            Self::new("h7/unknown_method", format!("the service has no such method: {service} has no remote {remote}"), "update the client, or check the remote name")
        }

        pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
            self.cause = cause.into();
            self
        }
    }

    impl std::fmt::Display for ServiceError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.message)?;
            if !self.cause.is_empty() {
                write!(f, ": {}", self.cause)?;
            }
            Ok(())
        }
    }

    impl std::error::Error for ServiceError {}

    impl miette::Diagnostic for ServiceError {
        fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
            Some(Box::new(&self.code))
        }

        fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
            if self.next.is_empty() { None } else { Some(Box::new(&self.next)) }
        }
    }

__WIRE__
    /// What `dispatch` and `dispatch_remote` give back: one encoded reply, a
    /// stream of them, or nothing to send back (a one-way remote).
    pub enum Dispatched<'a> {
        Unary(BoxFuture<'a, Result<Vec<u8>, ServiceError>>),
        Stream(BoxStream<'a, Result<Vec<u8>, ServiceError>>),
        OneWay(BoxFuture<'a, ()>),
    }

    /// The `KIND_REPLY` payload for one result; with `Ok` it is also a `KIND_STREAM_CHUNK` payload.
    pub fn reply(result: Result<Vec<u8>, ServiceError>) -> super::pb::common::Reply {
        let result = match result {
            Ok(bytes) => super::pb::common::reply::Result::Ok(bytes),
            Err(e) => super::pb::common::reply::Result::Error(e.into()),
        };
        super::pb::common::Reply { result: Some(result), taint: 0 }
    }

    /// The `KIND_STREAM_CLOSE` payload: `None` when the stream ended cleanly.
    pub fn stream_close(error: Option<ServiceError>) -> super::pb::common::StreamClose {
        super::pb::common::StreamClose { error: error.map(Into::into), taint: 0 }
    }

    /// Encodes each reply of a typed stream.
    pub fn encode_stream<'a, T, E>(inner: BoxStream<'a, Result<T, E>>) -> BoxStream<'a, Result<Vec<u8>, ServiceError>>
    where
        T: prost::Message + 'a,
        E: Into<ServiceError> + 'a,
    {
        Box::pin(EncodeStream { inner })
    }

    struct EncodeStream<'a, T, E> {
        inner: BoxStream<'a, Result<T, E>>,
    }

    impl<T: prost::Message, E: Into<ServiceError>> futures_core::Stream for EncodeStream<'_, T, E> {
        type Item = Result<Vec<u8>, ServiceError>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.inner.as_mut().poll_next(cx).map(|item| item.map(|r| r.map(|m| m.encode_to_vec()).map_err(Into::into)))
        }
    }
}
"#;

/// How `rt::ServiceError` crosses to and from the wire, without the error
/// codes envelope.
pub const WIRE_PLAIN: &str = r#"    impl From<ServiceError> for super::pb::common::ServiceError {
        fn from(e: ServiceError) -> Self {
            Self { code: e.code, message: e.message, next: e.next, cause: e.cause, details: e.details }
        }
    }

    impl From<super::pb::common::ServiceError> for ServiceError {
        fn from(e: super::pb::common::ServiceError) -> Self {
            Self { code: e.code, message: e.message, next: e.next, cause: e.cause, details: e.details, fields: Vec::new() }
        }
    }

"#;

/// The same with the envelope (error codes spec 9.2): the crate's own
/// `problem` module fills `problem` from the registry, and reads the new
/// name of a renamed code back from it.
pub const WIRE_PROBLEM: &str = r#"    impl From<ServiceError> for super::pb::common::ServiceError {
        fn from(e: ServiceError) -> Self {
            super::problem::to_wire(e)
        }
    }

    impl From<super::pb::common::ServiceError> for ServiceError {
        fn from(e: super::pb::common::ServiceError) -> Self {
            super::problem::from_wire(e)
        }
    }

"#;

const LOOKUPS: &str = r#"
    /// The call `service.method`, if the schema has it.
    pub fn method(service: &str, method: &str) -> Option<&'static MethodInfo> {
        METHODS.iter().copied().find(|m| m.service == service && m.method == method)
    }

    /// The grant table of the service with this key, local or not.
    pub fn grant(key: &str) -> Option<&'static ServiceGrant> {
        GRANTS.iter().find(|g| g.key == key)
    }

    /// The event `service.event`, if the schema has it.
    pub fn event(service: &str, event: &str) -> Option<&'static EventInfo> {
        EVENTS.iter().copied().find(|e| e.service == service && e.event == event)
    }

    /// The remote `service.remote`, if the schema has it.
    pub fn remote(service: &str, remote: &str) -> Option<&'static RemoteInfo> {
        REMOTES.iter().copied().find(|r| r.service == service && r.remote == remote)
    }

    /// The action with this id (`<key>.<name>`), if the schema has it.
    pub fn action(id: &str) -> Option<&'static ActionInfo> {
        ACTIONS.iter().find(|a| a.id == id)
    }

    /// True if no action takes `first`, the first key of a chord written as
    /// the keymap writes it (`ctrl+b`), outside a plugin's own surface
    /// (`surface` false) or in it (`surface` true). In its own surface a
    /// plugin has the input keys and plain characters.
    pub fn key_reserved(first: &str, surface: bool) -> bool {
        if RESERVED_CORE_KEYS.contains(&first) {
            return true;
        }
        !surface && (RESERVED_INPUT_KEYS.contains(&first) || first.chars().count() == 1)
    }

    /// The reserved first key of `chord` (`"ctrl+c"`, `"j"`, `"<leader>g"`,
    /// `"Escape x"`), if it has one, in a plugin's own surface (`surface`
    /// true) or outside it. A rough normal form, enough to refuse: modifiers
    /// and names lower case, the usual aliases (`escape`, `return`, `pgup`,
    /// `pgdn`). A chord that starts with `<leader>` starts with the leader,
    /// which is not reserved.
    pub fn reserved_start(chord: &str, surface: bool) -> Option<String> {
        fn alias(name: &str) -> String {
            match name.to_ascii_lowercase().as_str() {
                "escape" => "esc".into(),
                "return" => "enter".into(),
                "pgup" => "pageup".into(),
                "pgdn" => "pagedown".into(),
                other => other.into(),
            }
        }
        let first = chord.split_whitespace().next()?;
        if first.len() >= 8 && first.is_char_boundary(8) && first[..8].eq_ignore_ascii_case("<leader>") {
            return None;
        }
        let first = match first.rsplit_once('+') {
            Some((mods, name)) if !name.is_empty() && name.chars().count() > 1 => {
                format!("{}+{}", mods.to_ascii_lowercase(), alias(name))
            }
            Some((mods, name)) => format!("{}+{}", mods.to_ascii_lowercase(), name.to_lowercase()),
            None if first.chars().count() == 1 => first.to_string(),
            None => alias(first),
        };
        key_reserved(&first, surface).then_some(first)
    }

    /// The client command with this name (no slash), if the schema has it.
    pub fn client_command(name: &str) -> Option<&'static ClientCommandInfo> {
        CLIENT_COMMANDS.iter().find(|c| c.name == name)
    }

    /// The hook point with this schema key (`tool_check`), if the schema has it.
    pub fn hook(key: &str) -> Option<&'static HookInfo> {
        HOOKS.iter().find(|h| h.key == key)
    }

    /// The hook point with this dotted name (`tool.check`), if the schema has it.
    pub fn hook_named(name: &str) -> Option<&'static HookInfo> {
        HOOKS.iter().find(|h| h.name == name)
    }

    /// The error with this code, built in or declared.
    pub fn error(code: &str) -> Option<&'static ErrorInfo> {
        ERRORS.iter().find(|e| e.code == code)
    }

    /// The logged event a `LogEntry.kind` names, if any.
    pub fn event_by_log_kind(kind: &str) -> Option<&'static EventInfo> {
        EVENTS.iter().copied().find(|e| e.log_kind == Some(kind))
    }

    /// The log kind with this name (`<key>.<event>`), if the schema has it.
    pub fn kind(kind: &str) -> Option<&'static KindInfo> {
        KINDS.iter().find(|k| k.kind == kind)
    }
"#;

pub fn emit(ir: &Ir) -> String {
    emit_with(ir, false)
}

/// [`emit`], and with `codes` the typed errors name each code by its
/// `h7_errors::codes` constant, so the crate then needs `h7-errors`.
pub fn emit_with(ir: &Ir, codes: bool) -> String {
    // GRANTS holds the local services too; nothing else here does.
    let grants = rust_grants::emit(ir);
    // Local services are not on the wire.
    let ir = &ir.wire();
    // Only the real schema has the envelope and the registry that fills it.
    let wire = if codes && proto::has_problems(ir) {
        WIRE_PROBLEM
    } else {
        WIRE_PLAIN
    };
    let mut o = RT.replace("__WIRE__\n", wire);
    o.push_str(&registry(ir, &grants));
    o.push_str(&errors(ir, codes));
    o
}

/// A code as a `&str` expression: its `h7_errors::codes` constant with
/// `codes`, else the literal.
fn code_text(code: &str, codes: bool) -> String {
    if codes {
        format!("h7_errors::codes::{}.as_str()", const_name(code))
    } else {
        format!("{code:?}")
    }
}

fn full(s: &Service, message: &str) -> String {
    format!("{}.{message}", package(&s.key))
}

fn some_str(v: Option<&str>) -> String {
    match v {
        Some(s) => format!("Some({s:?})"),
        None => "None".to_string(),
    }
}

/// The level, `internal_for`, `since` and `deprecated` fields of a
/// `MethodInfo`, `EventInfo` or `HookInfo` (plugin API v3 spec 16.5).
pub fn stability(st: &Stability) -> String {
    let level = match st.level {
        Level::Stable => "Level::Stable",
        Level::Proposed => "Level::Proposed",
        Level::Internal => "Level::Internal",
    };
    let deprecated = match &st.deprecated {
        Some(d) => format!(
            "Some(Deprecated {{ since: {:?}, instead: {}, removal: {:?} }})",
            d.since,
            some_str(d.use_.as_deref()),
            d.removal
        ),
        None => "None".to_string(),
    };
    format!(
        "level: {level}, internal_for: &{:?}, since: {}, deprecated: {deprecated}",
        st.internal_for,
        some_str(st.since.as_deref())
    )
}

fn requires(r: &Requires) -> String {
    let workspace = match r.workspace {
        WorkspaceAccess::None => "Workspace::None",
        WorkspaceAccess::Read => "Workspace::Read",
        WorkspaceAccess::Write => "Workspace::Write",
    };
    format!(
        "Requires {{ tool: {:?}, workspace: {workspace}, tokens: {}, wall_clock: {}, spawns: {}, isolation: Isolation::{:?} }}",
        r.tool, r.tokens, r.wall_clock, r.spawns, r.isolation
    )
}

fn visibility(v: Visibility) -> &'static str {
    match v {
        Visibility::Replicated => "Visibility::Replicated",
        Visibility::ServerOnly => "Visibility::ServerOnly",
    }
}

fn list(o: &mut String, name: &str, ty: &str, items: &[String]) {
    let refs = items
        .iter()
        .map(|i| format!("&{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(o, "    pub static {name}: &[&{ty}] = &[{refs}];");
}

fn registry(ir: &Ir, grants: &str) -> String {
    let mut o = String::from(
        "#[allow(dead_code, unused_imports, clippy::all)]\npub mod registry {\n    //! The only permission list (spec 9.1): what each call and remote needs,\n    //! every scope a plugin may be granted, and every event, log kind, node,\n    //! action, capability, error and secret field.\n    use super::rt::*;\n\n",
    );
    let (mut methods, mut events, mut remotes, mut nodes) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for s in &ir.services {
        for c in &s.calls {
            let name = method_static(&s.key, &c.name);
            let errors = c
                .errors
                .iter()
                .map(|e| format!("{e:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                o,
                "    pub static {name}: MethodInfo = MethodInfo {{ service: {:?}, method: {:?}, requires: {}, errors: &[{errors}], stream: {}, vault: {}, request: {:?}, reply: {:?}, status: {}, {} }};",
                s.key,
                c.name,
                requires(&c.requires),
                c.stream,
                c.vault,
                full(s, &c.request),
                full(s, &c.reply),
                match c.status {
                    CallStatus::Served => "Status::Served",
                    CallStatus::Parked => "Status::Parked",
                },
                stability(&c.stability)
            );
            methods.push(name);
        }
        for e in &s.events {
            let name = event_static(&s.key, &e.name);
            let _ = writeln!(
                o,
                "    pub static {name}: EventInfo = EventInfo {{ service: {:?}, event: {:?}, visibility: {}, log: {}, log_kind: {}, message: {:?}, {} }};",
                s.key,
                e.name,
                visibility(e.visibility),
                e.log,
                some_str(e.log.then(|| log_kind(s, e)).as_deref()),
                full(s, &e.message),
                stability(&e.stability)
            );
            events.push(name);
        }
        for r in &s.remotes {
            let name = remote_static(&s.key, &r.name);
            let kind = match r.kind {
                RemoteKind::Event => "RemoteKind::Event",
                RemoteKind::Function => "RemoteKind::Function",
                RemoteKind::Unreliable => "RemoteKind::Unreliable",
            };
            let direction = match r.direction {
                Direction::ClientToServer => "Direction::ClientToServer",
                Direction::ServerToClient => "Direction::ServerToClient",
                Direction::Both => "Direction::Both",
            };
            let per = match r.rate.per {
                Per::Second => "Per::Second",
                Per::Minute => "Per::Minute",
            };
            let coalesce = match r.coalesce {
                Some(Coalesce::Latest) => "Some(Coalesce::Latest)",
                Some(Coalesce::Drop) => "Some(Coalesce::Drop)",
                None => "None",
            };
            let reply = r.reply.as_ref().map(|m| full(s, m));
            let _ = writeln!(
                o,
                "    pub static {name}: RemoteInfo = RemoteInfo {{ service: {:?}, remote: {:?}, kind: {kind}, direction: {direction}, requires: {}, rate: Rate {{ count: {}, per: {per} }}, coalesce: {coalesce}, args: {:?}, reply: {} }};",
                s.key,
                r.name,
                requires(&r.requires),
                r.rate.count,
                full(s, &r.args),
                some_str(reply.as_deref())
            );
            remotes.push(name);
        }
        for n in &s.nodes {
            let name = node_static(&s.key, &n.name);
            let children = n
                .children
                .iter()
                .map(|c| format!("{c:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let view = n.view.as_ref().map(|v| full(s, v));
            let _ = writeln!(
                o,
                "    pub static {name}: NodeInfo = NodeInfo {{ service: {:?}, node: {:?}, path: {:?}, visibility: {}, children: &[{children}], message: {:?}, view: {} }};",
                s.key,
                n.name,
                n.path,
                visibility(n.visibility),
                full(s, &n.message),
                some_str(view.as_deref())
            );
            nodes.push(name);
        }
    }
    o.push('\n');
    list(&mut o, "METHODS", "MethodInfo", &methods);
    list(&mut o, "EVENTS", "EventInfo", &events);
    list(&mut o, "REMOTES", "RemoteInfo", &remotes);
    list(&mut o, "NODES", "NodeInfo", &nodes);
    o.push_str(
        "\n    /// Every client action, by id.\n    pub static ACTIONS: &[ActionInfo] = &[\n",
    );
    for (s, a) in ir.actions() {
        let _ = writeln!(
            o,
            "        ActionInfo {{ id: {:?}, service: {:?}, label: {:?}, doc: {:?}, keys: &{:?} }},",
            a.id,
            s.key,
            a.label.trim(),
            a.doc.trim(),
            a.keys
        );
    }
    let (core, input) = ir.reserved().map_or((Vec::new(), Vec::new()), |(_, r)| {
        (r.core.clone(), r.input.clone())
    });
    let _ = write!(
        o,
        "    ];\n\n    /// Keys H7 uses in every mode (`[reserved] core`): no action takes one.\n    pub static RESERVED_CORE_KEYS: &[&str] = &{core:?};\n\n    /// Keys the composer, the cards and the lists answer to (`[reserved]\n    /// input`): with any plain character, only a plugin's own surface\n    /// takes one.\n    pub static RESERVED_INPUT_KEYS: &[&str] = &{input:?};\n"
    );
    o.push_str("\n    /// Every log kind (contract spec 6.4): each logged event, sorted by kind.\n    pub static KINDS: &[KindInfo] = &[\n");
    let mut kinds: Vec<(String, &Service, &Event)> = ir
        .services
        .iter()
        .flat_map(|s| {
            s.events
                .iter()
                .filter(|e| e.log)
                .map(move |e| (log_kind(s, e), s, e))
        })
        .collect();
    kinds.sort_by(|a, b| a.0.cmp(&b.0));
    for (kind, s, e) in kinds {
        let _ = writeln!(
            o,
            "        KindInfo {{ kind: {kind:?}, service: {:?}, event: {:?}, message: {:?}, summary: {:?}, visibility: {} }},",
            s.key,
            e.name,
            full(s, &e.message),
            summary(ir, s, e),
            visibility(e.visibility)
        );
    }
    o.push_str(
        "    ];\n\n    /// Every client command, by name: the `/` commands a window runs itself.\n    pub static CLIENT_COMMANDS: &[ClientCommandInfo] = &[\n",
    );
    for (s, c) in ir.client_commands() {
        let _ = writeln!(
            o,
            "        ClientCommandInfo {{ name: {:?}, service: {:?}, label: {:?}, doc: {:?}, action: {:?} }},",
            c.name,
            s.key,
            c.label.trim(),
            c.doc.trim(),
            c.action
        );
    }
    o.push_str("    ];\n\n    /// Every hook point (plugin API v3 spec 8.1), by key.\n    pub static HOOKS: &[HookInfo] = &[\n");
    for (s, h) in ir.hooks() {
        let combine = match h.combine {
            Combine::Strictest => "Combine::Strictest",
            Combine::Sequence => "Combine::Sequence",
            Combine::First => "Combine::First",
        };
        let _ = writeln!(
            o,
            "        HookInfo {{ key: {:?}, service: {:?}, name: {:?}, scope: {:?}, input: {:?}, verdicts: &{:?}, combine: {combine}, deadline_ms: {}, fail: {:?}, fail_choices: &{:?}, {} }},",
            h.key,
            s.key,
            h.name,
            h.scope,
            full(s, &h.input),
            h.verdicts,
            h.deadline_ms,
            h.fail,
            h.fail_choices,
            stability(&h.stability)
        );
    }
    o.push_str("    ];\n\n    /// Every capability this schema can give, one `<key>.v<major>` per\n    /// service, sorted: an upper bound (schema README, Capabilities).\n    pub static CAPABILITIES: &[&str] = &[\n");
    for c in ir.capabilities() {
        let _ = writeln!(o, "        {c:?},");
    }
    o.push_str("    ];\n");
    // The core area's codes, which any call can end in, then the declared
    // ones. Every code is in `h7_errors::BUILTIN` with its class keys.
    let mut errs: Vec<(String, String, String, Option<String>)> = ir
        .core_errors()
        .map(|e| (e.code.clone(), e.shown().to_string(), e.next.clone(), None))
        .collect();
    errs.extend(ir.errors.iter().map(|e| {
        (
            e.code.clone(),
            e.message.clone(),
            e.next.clone(),
            e.service.clone(),
        )
    }));
    errs.sort();
    o.push_str("\n    /// Every error: the core area's and declared, by code.\n    pub static ERRORS: &[ErrorInfo] = &[\n");
    for (code, message, next, service) in &errs {
        let _ = writeln!(
            o,
            "        ErrorInfo {{ code: {code:?}, message: {message:?}, next: {next:?}, service: {} }},",
            some_str(service.as_deref())
        );
    }
    o.push_str("    ];\n\n    /// Fields that hold a secret, as (message, field): logs and the replicator redact them.\n    pub static SECRET_FIELDS: &[(&str, &str)] = &[\n");
    for s in &ir.services {
        for m in &s.messages {
            for f in m.fields.iter().filter(|f| f.secret) {
                let _ = writeln!(o, "        ({:?}, {:?}),", m.full, f.name);
            }
        }
    }
    o.push_str("    ];\n");
    o.push_str(grants);
    o.push_str(LOOKUPS);
    o.push_str("}\n\n");
    o
}

/// Rust type of an error detail field. Validation allows only scalars there.
fn scalar_rust(ft: &FieldType) -> String {
    let base = match &ft.ty {
        TypeRef::Scalar(Scalar::Bool) => "bool",
        TypeRef::Scalar(Scalar::I32) => "i32",
        TypeRef::Scalar(Scalar::I64) => "i64",
        TypeRef::Scalar(Scalar::U32) => "u32",
        TypeRef::Scalar(Scalar::U64 | Scalar::Time) => "u64",
        TypeRef::Scalar(Scalar::F64) => "f64",
        TypeRef::Scalar(Scalar::String | Scalar::Address) => "String",
        TypeRef::Scalar(Scalar::Bytes)
        | TypeRef::Named { .. }
        | TypeRef::List(_)
        | TypeRef::Map(_) => "Vec<u8>",
    };
    if ft.optional {
        format!("Option<{base}>")
    } else {
        base.to_string()
    }
}

fn details<'a>(ir: &'a Ir, e: &ErrorInfo) -> Option<&'a [IrField]> {
    let msg = ir.message(e.service.as_deref()?, e.details.as_deref()?)?;
    Some(msg.fields.as_slice())
}

/// A detail field as text for `rt::ServiceError::fields`, as an expression
/// over its binding; None for bytes, which have no text.
fn field_text(f: &IrField) -> Option<String> {
    let name = rust_ident(&f.name);
    let text = match (&f.ty.ty, f.ty.optional) {
        (TypeRef::Scalar(Scalar::String | Scalar::Address), false) => format!("{name}.clone()"),
        (TypeRef::Scalar(Scalar::String | Scalar::Address), true) => {
            format!("{name}.clone().unwrap_or_default()")
        }
        (
            TypeRef::Scalar(
                Scalar::Bool
                | Scalar::I32
                | Scalar::I64
                | Scalar::U32
                | Scalar::U64
                | Scalar::Time
                | Scalar::F64,
            ),
            false,
        ) => format!("{name}.to_string()"),
        (
            TypeRef::Scalar(
                Scalar::Bool
                | Scalar::I32
                | Scalar::I64
                | Scalar::U32
                | Scalar::U64
                | Scalar::Time
                | Scalar::F64,
            ),
            true,
        ) => format!("{name}.map(|v| v.to_string()).unwrap_or_default()"),
        _ => return None,
    };
    Some(text)
}

fn errors(ir: &Ir, codes: bool) -> String {
    let problem = codes && proto::has_problems(ir);
    let mut o = String::from(
        "#[allow(dead_code, unused_imports, clippy::all)]\npub mod errors {\n    //! Each service's typed errors (spec 10.2), declared in the schema.\n    use super::{pb, rt};\n\n",
    );
    for s in ir.services.iter().filter(|s| !s.calls.is_empty()) {
        let declared = s.errors(ir);
        let en = error_enum(&s.name);
        let _ = writeln!(o, "    /// What {}'s calls fail with.", s.name);
        o.push_str(
            "    #[derive(Debug, Clone, PartialEq, thiserror::Error, miette::Diagnostic)]\n",
        );
        let _ = writeln!(o, "    pub enum {en} {{");
        for e in &declared {
            let v = e.name.to_upper_camel_case();
            for line in e.doc.lines() {
                let _ = writeln!(o, "        /// {}", rustdoc_line(line));
            }
            let help = e.next.replace('{', "{{").replace('}', "}}");
            let _ = writeln!(o, "        #[error({:?})]", e.message);
            let _ = writeln!(
                o,
                "        #[diagnostic(code({:?}), help({help:?}))]",
                e.code
            );
            match details(ir, e) {
                Some(fields) => {
                    let fs = fields
                        .iter()
                        .map(|f| format!("{}: {}", rust_ident(&f.name), scalar_rust(&f.ty)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(o, "        {v} {{ {fs} }},");
                }
                None => {
                    let _ = writeln!(o, "        {v},");
                }
            }
        }
        o.push_str("        /// Any other failure, already coded: bad request, denied, busy, internal.\n        #[error(transparent)]\n        #[diagnostic(transparent)]\n        Other(rt::ServiceError),\n    }\n\n");
        let _ = writeln!(
            o,
            "    impl {en} {{\n        /// Its code.\n        pub fn code(&self) -> &str {{\n            match self {{"
        );
        for e in &declared {
            let v = e.name.to_upper_camel_case();
            let pat = if details(ir, e).is_some() {
                format!("Self::{v} {{ .. }}")
            } else {
                format!("Self::{v}")
            };
            let _ = writeln!(o, "                {pat} => {},", code_text(&e.code, codes));
        }
        o.push_str("                Self::Other(e) => &e.code,\n            }\n        }\n\n");
        o.push_str("        /// The same error with a cause (spec 10.2): what went wrong underneath.\n        pub fn with_cause(self, cause: impl Into<String>) -> Self {\n            Self::Other(rt::ServiceError::from(self).with_cause(cause))\n        }\n    }\n\n");
        let _ = writeln!(
            o,
            "    impl From<{en}> for rt::ServiceError {{\n        fn from(e: {en}) -> Self {{\n            match e {{"
        );
        for e in &declared {
            let v = e.name.to_upper_camel_case();
            match (details(ir, e), e.service.as_deref(), e.details.as_deref()) {
                (Some(fields), Some(svc), Some(det)) => {
                    let names = fields
                        .iter()
                        .map(|f| rust_ident(&f.name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(o, "                {en}::{v} {{ {names} }} => {{");
                    let _ = writeln!(
                        o,
                        "                    let message = format!({:?});",
                        e.message
                    );
                    let texts = fields
                        .iter()
                        .filter_map(|f| {
                            field_text(f).map(|x| format!("({:?}.to_string(), {x})", f.name))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(o, "                    let fields = vec![{texts}];");
                    let _ = writeln!(
                        o,
                        "                    let details = prost::Message::encode_to_vec(&pb::{}::{det} {{ {names} }});",
                        rust_ident(svc)
                    );
                    let _ = writeln!(
                        o,
                        "                    rt::ServiceError {{ details, fields, ..rt::ServiceError::new({}, message, {:?}) }}",
                        code_text(&e.code, codes),
                        e.next
                    );
                    o.push_str("                }\n");
                }
                _ => {
                    let _ = writeln!(
                        o,
                        "                {en}::{v} => rt::ServiceError::new({}, {:?}, {:?}),",
                        code_text(&e.code, codes),
                        e.message,
                        e.next
                    );
                }
            }
        }
        let _ = writeln!(
            o,
            "                {en}::Other(e) => e,\n            }}\n        }}\n    }}\n"
        );
        if problem {
            // An `H7Error` with the same code, text and field values, so its
            // `fix` can be filled (error codes spec 7.3).
            let _ = writeln!(
                o,
                "    impl From<{en}> for h7_errors::H7Error {{\n        fn from(e: {en}) -> Self {{\n            super::problem::h7_error(rt::ServiceError::from(e))\n        }}\n    }}\n"
            );
        }
    }
    o.push_str("}\n\n");
    o
}

/// One schema doc line as rustdoc prose: never an indented code block or a
/// fence, so `cargo test --doc` in a crate that includes the generated code
/// never runs schema prose as a doctest.
pub fn rustdoc_line(line: &str) -> String {
    let line = line.trim_start();
    if line.starts_with("```") || line.starts_with("~~~") {
        format!("\\{line}")
    } else {
        line.to_string()
    }
}
