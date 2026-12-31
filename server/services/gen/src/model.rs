//! One schema file as TOML writes it. The format reference is
//! `server/services/schema/README.md`; `schema.json` is generated from
//! these types with schemars.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

/// Fields by name. Numbers, not order, decide the wire layout.
pub type Fields = BTreeMap<String, Field>;
/// State-tree node properties by name.
pub type Props = BTreeMap<String, Prop>;

/// One `*.toml` file. A file without `[service]` holds only shared `[errors]`;
/// a file under `errors/` holds only `[area]` and `[errors]`.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchemaFile {
    pub service: Option<ServiceHeader>,
    pub area: Option<AreaHeader>,
    #[serde(default)]
    pub types: BTreeMap<String, TypeDef>,
    #[serde(default)]
    pub enums: BTreeMap<String, EnumDef>,
    #[serde(default)]
    pub calls: BTreeMap<String, CallDef>,
    #[serde(default)]
    pub events: BTreeMap<String, EventDef>,
    #[serde(default)]
    pub errors: BTreeMap<String, ErrorDef>,
    #[serde(default)]
    pub remotes: BTreeMap<String, RemoteDef>,
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeDef>,
    #[serde(default)]
    pub actions: BTreeMap<String, ActionDef>,
    #[serde(default)]
    pub client_commands: BTreeMap<String, ClientCommandDef>,
    pub reserved: Option<ReservedDef>,
    #[serde(default)]
    pub scopes: BTreeMap<String, ScopeDef>,
    #[serde(default)]
    pub params: BTreeMap<String, ParamDef>,
    #[serde(default)]
    pub hooks: BTreeMap<String, HookDef>,
}

/// `[hooks.<key>]`: a hook point (plugin API v3 spec 8.1), a fixed moment
/// where plugins act as one ordered chain. A manifest names it by its key.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookDef {
    /// Its public name in Luau and docs, dotted: `tool.check`.
    pub name: String,
    /// Required: what a plugin may do there, in plain words.
    #[serde(default)]
    pub doc: String,
    /// The scope a plugin must hold, `<key>:<scope>`.
    pub scope: String,
    /// What a handler gets: a type in the same file.
    pub input: String,
    /// What a handler may answer: values of the file's `HookVerdict` enum.
    pub verdicts: Vec<String>,
    pub combine: Combine,
    /// One deadline for the whole chain, at most 5000.
    pub deadline_ms: u32,
    /// What a fault, a timeout or a lost holder counts as, by default.
    pub fail: String,
    /// What a plugin may pick instead with `fail = ...` in its manifest.
    pub fail_choices: Vec<String>,
    /// stable (the default), proposed or internal (plugin API v3 spec 16.5).
    #[serde(default)]
    pub level: Level,
    /// The plugins an `internal` point is for, by name. Required with
    /// `internal`, and only with it.
    #[serde(default)]
    pub internal_for: Vec<String>,
    /// The plugin API release it first appeared in, such as `3.2`.
    pub since: Option<String>,
    /// When it was deprecated, what to use instead and the release that
    /// removes it.
    pub deprecated: Option<Deprecation>,
}

/// How settled a call, event or hook point is (plugin API v3 spec 16.5):
/// stable for every plugin, proposed for dev plugins only, internal for
/// the plugins the schema names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Stable,
    Proposed,
    Internal,
}

/// `deprecated = { since, use, removal }` on a call, event or hook point.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Deprecation {
    /// The release that deprecated it, such as `3.4`.
    pub since: String,
    /// What to use instead, if anything: `Threads.Events`.
    #[serde(rename = "use")]
    pub use_: Option<String>,
    /// The release that removes it, such as `4.0`.
    pub removal: String,
}

/// How a hook point's chain ends: strictest (deny over ask over pass),
/// sequence (each hook sees the last one's output) or first (the first
/// verdict other than pass wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Combine {
    Strictest,
    Sequence,
    First,
}

/// `[scopes.<name>]`: a part of the service a plugin may be granted. Its
/// tool is `<key>:<name>`, and it holds every call and remote that requires
/// that tool (spec 7.1).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopeDef {
    /// Required: what the person is agreeing to, in plain words.
    #[serde(default)]
    pub doc: String,
    /// Granted when a plugin declares the service, without `scopes = [...]`.
    /// Only for scopes whose calls change nothing.
    #[serde(default)]
    pub basic: bool,
    /// Other scopes of this service it includes.
    #[serde(default)]
    pub implies: Vec<String>,
    /// Whether a plugin may hold it at all. Default true.
    pub grantable: Option<bool>,
    /// Granting it on update needs fresh consent.
    #[serde(default)]
    pub sensitive: bool,
    /// When the person is asked. Default none, or install when sensitive.
    pub consent: Option<Consent>,
    /// Declaring it loads the plugin at start.
    #[serde(default)]
    pub eager: bool,
    /// Registry tiers that may declare it; empty for every tier.
    #[serde(default)]
    pub tiers: Vec<String>,
}

/// When a person is asked to agree to a scope: never, at install, or the
/// first time a default plugin uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    None,
    Install,
    FirstUse,
}

/// `[params.<name>]`: a list a plugin declares next to the service, such as
/// `hosts = [...]` for `net`.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParamDef {
    pub kind: ParamKind,
    /// A plugin that declares the service must set it.
    #[serde(default)]
    pub required: bool,
    /// The values it may hold (enum-list only).
    #[serde(default)]
    pub values: Vec<String>,
    /// Tokens only some tiers may use, with those tiers (paths only):
    /// `{ "$home" = ["official"] }`.
    #[serde(default)]
    pub token_tiers: BTreeMap<String, Vec<String>>,
}

/// What a parameter's entries are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ParamKind {
    Paths,
    Programs,
    Hosts,
    EnumList,
    ToolList,
}

/// `[actions.<name>]`: a client action that keys bind to, with the id
/// `<key>.<name>`. The ids are shared; most keys stay local to each client.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActionDef {
    /// Required: what clients show for it, in the server's words.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub doc: String,
    /// Its default keys (`"ctrl+b"`), listed in the catalog's actions.
    /// Empty leaves the keys to each client.
    #[serde(default)]
    pub keys: Vec<String>,
}

/// `[client_commands.<name>]`: a `/` command a window runs itself, such as
/// `/clear` (contract spec 6.5). The name is what the person types, without
/// the slash.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientCommandDef {
    /// Required: what clients show for it, in the server's words.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub doc: String,
    /// Required: the id of the client action it runs (`actions.quit`).
    #[serde(default)]
    pub action: String,
}

/// `[reserved]`: the keys H7 keeps for itself (plugin API v3 spec 10.2).
/// One file has it. `h7 plugin check` warns about a plugin key that starts
/// with one, the catalog refuses a person's `[keys]` chord that does
/// (`h7/config_key_reserved`), and `@h7/client`'s keymap drops it.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReservedDef {
    /// Keys H7 uses in every mode, written as the keymap writes them
    /// (`ctrl+c`). No action takes one.
    #[serde(default)]
    pub core: Vec<String>,
    /// Keys the composer, the cards and the lists answer to (`enter`).
    /// With any plain character, only a plugin's own surface takes one.
    #[serde(default)]
    pub input: Vec<String>,
}

/// `[area]`: an area of error codes that belongs to no service (error codes
/// spec 5.2). Only a file under `errors/` has one, and the file is named
/// after it.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AreaHeader {
    /// snake_case, the file's name.
    pub name: String,
    /// Every new code's name starts with it (`wire_`). Empty only for a
    /// closed list such as `core`.
    pub prefix: String,
    pub doc: String,
    /// The folder that owns its codes (`server/wire`).
    pub owner: String,
}

/// `[service]`: who this file describes.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceHeader {
    /// PascalCase: the Luau `GetService` name and the Rust trait's prefix.
    pub name: String,
    /// snake_case: the Protobuf package `h7.svc.<key>` and the default tool prefix.
    pub key: String,
    /// Semver of the service surface.
    pub version: String,
    pub doc: String,
    /// A runtime-local service (files under `local/`): version, scopes and
    /// params only, nothing on the wire.
    #[serde(default)]
    pub local: bool,
}

/// One field of a type, call, event, remote or error.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// The Protobuf field number: never reused, guarded by fields.lock.
    pub n: u32,
    /// The field type: a scalar, Name, key.Name, list<T> or map<string, T>, with `?` for optional.
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub doc: String,
    /// Holds a secret. Only the args of a `vault = true` call may hold one (spec 8).
    #[serde(default)]
    pub secret: bool,
}

/// One property of a state-tree node. It has no `secret` key: properties are
/// checkpointed and may be replicated, so they never hold a secret (spec 8).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Prop {
    pub n: u32,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub doc: String,
    pub visibility: Visibility,
    /// Slow clients get only the latest value (counters, token totals).
    #[serde(default)]
    pub coalesce: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TypeDef {
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub fields: Fields,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnumDef {
    #[serde(default)]
    pub doc: String,
    /// Value names to numbers; 0 is reserved for "unspecified".
    pub values: BTreeMap<String, u32>,
}

/// The grant facts a call or remote needs (spec 8).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Requires {
    /// The `tools` fact, `<key>:<scope>`. Defaults to `<key>:<call>`.
    pub tool: Option<String>,
    /// The `workspace` fact: none, read (read-only is enough) or write.
    #[serde(default)]
    pub workspace: WorkspaceAccess,
    /// Charges the token budget.
    #[serde(default)]
    pub tokens: bool,
    /// Charges the wall-clock budget (it can run long).
    #[serde(default)]
    pub wall_clock: bool,
    /// Starts child threads, so it counts against concurrency.
    #[serde(default)]
    pub spawns: bool,
    /// The most isolated level a caller may run at and still make this call:
    /// `I0` means trusted callers only. Default `I4`: any caller.
    #[serde(default)]
    pub isolation: Isolation,
}

/// Isolation levels (spec 8, shape frozen): I0 trusted, I1 scoped, I2 own
/// worktree, I3 OS sandbox, I4 remote container or VM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, JsonSchema)]
pub enum Isolation {
    I0,
    I1,
    I2,
    I3,
    #[default]
    I4,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceAccess {
    #[default]
    None,
    Read,
    Write,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallDef {
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub args: Fields,
    #[serde(default)]
    pub returns: Fields,
    #[serde(default)]
    pub requires: Requires,
    /// Error codes it can answer with, besides the built-in ones.
    #[serde(default)]
    pub errors: Vec<String>,
    /// Replies are a stream of `returns` messages.
    #[serde(default)]
    pub stream: bool,
    /// Its args go straight to the Warden's vault: never logged, and audited
    /// without their payload. Only a vault call's args may hold a `secret` field.
    #[serde(default)]
    pub vault: bool,
    /// Served, or parked: in the types but failing `h7/parked` when called.
    #[serde(default)]
    pub status: CallStatus,
    /// stable (the default), proposed or internal (plugin API v3 spec 16.5).
    #[serde(default)]
    pub level: Level,
    /// The plugins an `internal` call is for, by name. Required with
    /// `internal`, and only with it.
    #[serde(default)]
    pub internal_for: Vec<String>,
    /// The plugin API release it first appeared in, such as `3.2`.
    pub since: Option<String>,
    /// When it was deprecated, what to use instead and the release that
    /// removes it.
    pub deprecated: Option<Deprecation>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    #[default]
    Served,
    Parked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Visibility {
    Replicated,
    ServerOnly,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventDef {
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub fields: Fields,
    pub visibility: Visibility,
    /// Written to the thread's event log.
    #[serde(default)]
    pub log: bool,
    /// The one line a client shows for a logged event, with `{field}` for a
    /// field's value. Unset, it is the doc's first sentence and up to two
    /// of the first fields.
    pub summary: Option<String>,
    /// stable (the default), proposed or internal (plugin API v3 spec 16.5).
    #[serde(default)]
    pub level: Level,
    /// The plugins an `internal` event is for, by name. Required with
    /// `internal`, and only with it.
    #[serde(default)]
    pub internal_for: Vec<String>,
    /// The plugin API release it first appeared in, such as `3.2`.
    pub since: Option<String>,
    /// When it was deprecated, what to use instead and the release that
    /// removes it.
    pub deprecated: Option<Deprecation>,
}

/// `[errors.<name>]`: one error code. The class keys (`class`, `severity`,
/// `fixer`, `retry`) go together: set all four or none.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ErrorDef {
    /// Defaults to `h7/<name>`.
    pub code: Option<String>,
    /// A short, fixed line, always safe to show. Required with the class keys.
    #[serde(default)]
    pub title: String,
    /// What went wrong; `{field}` fills in a details field. Required outside
    /// `errors/`; empty there means the raise site's text.
    #[serde(default)]
    pub message: String,
    /// The next step for the person. Required unless `fixer` is `none` or `author`.
    #[serde(default)]
    pub next: String,
    /// What the fixer must change. Required when `fixer` is `author`.
    #[serde(default)]
    pub fix: String,
    #[serde(default)]
    pub doc: String,
    /// What kind of failure: input, grant, config, setup, network, backend,
    /// plugin, state, limit, transient, h7 or info.
    pub class: Option<String>,
    /// info, warn, error or fatal.
    pub severity: Option<String>,
    /// Who can fix it: person, author, h7 or none.
    pub fixer: Option<String>,
    /// Whether the same request may succeed later: no, yes or auto.
    pub retry: Option<String>,
    /// What may reach a window: message (the default), title or log.
    pub show: Option<String>,
    /// The fields that make two occurrences the same problem.
    #[serde(default)]
    pub once: Vec<String>,
    /// The request itself was wrong, so whoever sent it fixes it.
    #[serde(default)]
    pub caller_fault: bool,
    /// How the SDK's link loops treat it: fatal, unpaired or attach.
    pub link: Option<String>,
    /// The version it first appeared in. Default: when it entered errors.lock.
    pub since: Option<String>,
    /// The release that removes it.
    pub deprecated: Option<String>,
    /// Old codes it takes over; errors.lock keeps each as renamed.
    #[serde(default)]
    pub replaces: Vec<String>,
    /// Its area when not its service's own (service files only).
    pub area: Option<String>,
    /// Details sent with the error (service files only; scalars only).
    #[serde(default)]
    pub fields: Fields,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteKind {
    /// RemoteEvent: one-way, either direction.
    Event,
    /// RemoteFunction: the client asks, the server answers.
    Function,
    /// May drop or coalesce.
    Unreliable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    ClientToServer,
    ServerToClient,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Coalesce {
    /// Keep only the newest pending message.
    Latest,
    /// Drop new messages while one is pending.
    Drop,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteDef {
    #[serde(default)]
    pub doc: String,
    pub kind: RemoteKind,
    /// Required for event and unreliable; a function has none.
    pub direction: Option<Direction>,
    #[serde(default)]
    pub args: Fields,
    /// Function only.
    #[serde(default)]
    pub returns: Fields,
    #[serde(default)]
    pub requires: Requires,
    /// `N/s` or `N/m`, per session.
    pub rate: String,
    /// Unreliable only, and required there.
    pub coalesce: Option<Coalesce>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeDef {
    #[serde(default)]
    pub doc: String,
    /// Address pattern under `h7://<owner>/<node>/`: kind/id pairs, ids may be `{name}`.
    pub path: String,
    pub visibility: Visibility,
    /// Node types that may sit below it: `Name` for a node of this
    /// service, `key.Name` for a node of another service.
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    pub props: Props,
}
