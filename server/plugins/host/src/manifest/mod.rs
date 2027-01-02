//! Plugin manifests: `plugin.toml`.
//!
//! H7 checks a plugin's manifest before any of its code runs. A manifest
//! declares everything about a plugin: its version and the plugin API it
//! needs, its dependencies and conflicts, its permissions with a reason for
//! each, when it loads, its commands and keys, its typed settings and its
//! error codes.
//!
//! - [`parse`] reads one `plugin.toml` (schema 3 or 2, or the old schema 1).
//! - [`parse_dir`] reads a plugin folder: its `plugin.toml`, or a stub from
//!   its `--!` header lines when it has none.
//! - [`effective_settings`] gives a plugin's settings from `config.toml`.
//! - [`check_dir`] checks a plugin folder: its manifest and, for schema 3,
//!   the fixed layout and the H7 lints on its code.
//! - [`check_set`] checks the plugins of one runtime together: API,
//!   dependencies, conflicts and cycles, and the order to load them in.
//! - [`to_json`] is the canonical JSON form (`h7-manifest json`).
//! - [`types_gen`] writes a plugin's generated Luau types (settings, stores,
//!   its dependencies' exports, hook points, error codes): the one file
//!   `types/plugin.d.luau` of `h7 plugin types`.
//!
//! The rules are in `docs/plugins/manifest.md` and
//! `docs/plugins/contract.md`; the shared cases in `devtools/qa/fixtures/manifest/`.

mod check;
mod doc;
pub mod hosts;
mod json;
pub mod keys;
mod parse;
mod problem;
pub mod services;
mod set;
mod settings;
pub mod types_gen;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_errors::codes;

pub use check::{PARKED_REFUSES_FROM, parked_level, scopes_to_add, static_calls};
pub use json::{index_entry, to_json};
pub use parse::{
    header_separator, interface_name, lazy_lasting, parse, parse_dir, parse_loose, program_name,
    valid_name,
};
pub use problem::{
    Code, ErrorDoc, Fix, Problem, Severity, api2_error, first_sentence, printable, valid_local_code,
};
pub use set::{SetCheck, api_old, check_set, cmp_release};
pub use settings::{
    Effective, Kind, Pattern, Setting, did_you_mean, effective_settings, validate_value,
};

/// The newest manifest schema.
pub const SCHEMA: u32 = 3;

/// Names no plugin may take: H7's own config tables and words. h7-core
/// keeps a copy (`config::PLUGIN_RESERVED`) that h7-server's tests check;
/// `packaging/h7pkg/scaffold.py` keeps one that `tests/fixtures.rs` checks.
pub const RESERVED: &[&str] = &[
    "allowed",
    "disabled",
    "dev",
    "h7",
    "core",
    "plugins",
    "registry",
    "settings",
    "lock",
    "builtin",
    "channel",
    "manager-core",
    "claude", // h7-lint: allow(agent-name) a reserved plugin name, not an agent
];

/// A parsed manifest.
#[derive(Debug, Clone)]
pub struct Manifest {
    /// 1 for an old manifest (or none), 2 for the v1 plugin API, 3 for
    /// plugin system v2.
    pub schema: u32,
    /// Schema 3: where the plugin runs (spec 12); only home is meaningful in 0.6.0.
    pub runs: Runs,
    pub name: String,
    pub version: semver::Version,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub repository: Option<String>,
    pub keywords: Vec<String>,
    /// Schema 3: the library's categories.
    pub categories: Vec<String>,
    pub changelog: Option<String>,
    /// H7 ships and seeds it.
    pub default: bool,
    pub h7: H7Req,
    pub dependencies: BTreeMap<String, Dep>,
    pub conflicts: BTreeMap<String, Conflict>,
    pub permissions: Permissions,
    /// Schema 3: `[services]`, the services it uses. Declaring one is the
    /// permission to use it.
    pub services: BTreeMap<String, Service>,
    pub load: Load,
    pub commands: BTreeMap<String, Decl>,
    pub keys: BTreeMap<String, KeyDecl>,
    /// Schema 3: `[tools.<name>]`, the tools it gives the agent.
    pub tools: BTreeMap<String, ToolDecl>,
    /// Plugin API 3: `[hooks.<key>]`, the hook points it uses, by schema
    /// key (`tool_check`). Declaring one grants the point's scope.
    pub hooks: BTreeMap<String, HookDecl>,
    /// Plugin API 3: `[schedule.<name>]`, the jobs it may set, by name
    /// (plugin API v3 23.5). Declaring one grants `schedule:jobs`.
    pub schedule: BTreeMap<String, ScheduleDecl>,
    /// Plugin API 3: `[context.<source>]`, the context sources it provides,
    /// by name (plugin API v3 23.3). Declaring one grants `context:provide`.
    pub context: BTreeMap<String, ContextDecl>,
    /// Plugin API 3: `[provides]`, the named interfaces it provides, by
    /// name, with the version it gives (plugin API v3 13.2).
    pub provides: BTreeMap<String, semver::Version>,
    /// Plugin API 3: `[uses]`, the named interfaces it uses, by name, with
    /// the range it takes.
    pub uses: BTreeMap<String, semver::VersionReq>,
    /// In file order, which is the order of the settings form.
    pub settings: Vec<Setting>,
    pub errors: BTreeMap<String, ErrorDoc>,
    /// `[exports]`, checked; its meaning belongs to the plugin API.
    pub exports: Option<Exports>,
    /// `[storage]`, with the defaults filled in.
    pub storage: Option<Storage>,
    /// `[events.<name>]`: events the plugin publishes.
    pub events: BTreeMap<String, EventDecl>,
    /// Problems that do not stop the plugin (warnings and notes).
    pub warnings: Vec<Problem>,
}

/// Where a plugin runs (`runs`, spec 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Runs {
    #[default]
    Home,
    WithThread,
}

impl Runs {
    /// The manifest spelling: `"home"` or `"with-thread"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Runs::Home => "home",
            Runs::WithThread => "with-thread",
        }
    }
}

/// What H7 the plugin needs.
#[derive(Debug, Clone)]
pub struct H7Req {
    /// The plugin API range (`[h7] api`).
    pub api: semver::VersionReq,
    /// The oldest H7 it runs on.
    pub min: Option<semver::Version>,
}

#[derive(Debug, Clone)]
pub struct Dep {
    pub req: semver::VersionReq,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct Conflict {
    pub req: semver::VersionReq,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Decl {
    pub description: String,
    /// Schema 3: how to type it with its arguments, such as `/wt new <name>`.
    pub usage: Option<String>,
    /// Schema 3: it runs only in a thread.
    pub needs_thread: Option<bool>,
    /// Schema 3: the heading a client lists it under.
    pub category: Option<String>,
    /// Schema 3: other names it runs by, without the slash.
    pub aliases: Vec<String>,
    /// Schema 3: left out of the `/` menu; it still runs when typed.
    pub hidden: Option<bool>,
    /// Schema 3: its `[commands.<name>.args.<arg>]`, in file order.
    pub args: Vec<ArgDecl>,
}

/// One argument of a command (plugin API v3 10.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgDecl {
    pub name: String,
    /// text, choice, thread, path, model or option.
    pub kind: String,
    pub required: bool,
    /// A choice the plugin completes through `plugin.complete`.
    pub complete: bool,
    pub doc: Option<String>,
}

/// A key: in schema 2 a key such as `ctrl+b`, in schema 3 an action with
/// its default keys.
#[derive(Debug, Clone)]
pub struct KeyDecl {
    pub description: String,
    pub after_ms: Option<u64>,
    /// Schema 3: the default keys (`"ctrl+b"`, a chord `"<leader>g s"`).
    pub keys: Vec<String>,
    /// Schema 3: `global` (the default), `composer`, `transcript` or
    /// `surface`.
    pub mode: Option<String>,
}

/// A service a schema-3 manifest declares.
#[derive(Debug, Clone)]
pub struct Service {
    pub req: semver::VersionReq,
    /// The named scopes, with the ones they imply, sorted.
    pub scopes: Vec<String>,
    /// Parameters, such as Net `hosts` or Exec `programs`, normalized.
    pub params: BTreeMap<String, Vec<String>>,
    pub why: Option<String>,
}

/// A tool the agent can call (`[tools.<name>]`).
#[derive(Debug, Clone)]
pub struct ToolDecl {
    /// What the person reads.
    pub description: String,
    /// What the model reads (`model_doc`), when it is not the description.
    pub model_doc: Option<String>,
    /// A short text for the approval card, with `{field}` holes filled
    /// from the input (`confirm`).
    pub confirm: Option<String>,
    /// The install prompt offers to allow it without asking.
    pub read_only: bool,
    /// The call's time limit: 30 s unless it says more, at most 600 s.
    pub timeout_ms: u64,
    /// The tool's JSON Schema (`input`), an object schema; with none,
    /// `{"type": "object"}`: the tool takes no arguments.
    pub input: serde_json::Value,
}

/// A hook point the plugin uses (`[hooks.<key>]`, plugin API v3 8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookDecl {
    /// The reason shown at install.
    pub why: String,
    /// Its place in the chain within its tier: higher runs first, from
    /// -100 to 100.
    pub priority: i32,
    /// What a fault or a lost holder counts as: one of the point's
    /// `fail_choices`. `None` takes the point's `fail`.
    pub fail: Option<String>,
}

/// A job the plugin may set (`[schedule.<name>]`, plugin API v3 23.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleDecl {
    /// The reason shown at install, on the trust card's Jobs line.
    pub why: String,
}

/// A context source the plugin provides (`[context.<source>]`, plugin API
/// v3 23.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDecl {
    /// What the person reads.
    pub doc: String,
    /// What the agent reads: when to search it and what a fetch gives.
    pub model_doc: String,
    /// The kinds of item it gives, in file order: `text`, `diff` or `log`.
    pub kinds: Vec<String>,
}

/// What a plugin may ask for, each with the reason shown when it asks.
#[derive(Debug, Clone, Default)]
pub struct Permissions {
    /// The services declared with a reason ([`services::Form::Reason`]): the reason,
    /// or `None` when it gave none (`= true`).
    pub simple: BTreeMap<String, Option<String>>,
    /// `run`: the programs.
    pub run: Option<Listed>,
    /// `network`: the hosts, normalized.
    pub network: Option<Listed>,
}

impl Permissions {
    /// Whether it declares `name` (any permission, `run` and `network` too).
    pub fn has(&self, name: &str) -> bool {
        match name {
            "run" => self.run.is_some(),
            "network" => self.network.is_some(),
            _ => self.simple.contains_key(name),
        }
    }

    /// Every permission it declares, by name.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.simple.keys().cloned().collect();
        names.extend(self.run.as_ref().map(|_| "run".to_string()));
        names.extend(self.network.as_ref().map(|_| "network".to_string()));
        names.sort();
        names
    }

    /// The reason given for `name`, if any.
    pub fn why(&self, name: &str) -> Option<&str> {
        match name {
            "run" => self.run.as_ref().and_then(|l| l.why.as_deref()),
            "network" => self.network.as_ref().and_then(|l| l.why.as_deref()),
            _ => self.simple.get(name).and_then(Option::as_deref),
        }
    }
}

/// A permission that lists what it allows: `run` (programs), `network`
/// (hosts).
#[derive(Debug, Clone)]
pub struct Listed {
    pub items: Vec<String>,
    pub why: Option<String>,
}

/// When the plugin loads.
#[derive(Debug, Clone, Default)]
pub struct Load {
    /// Load on first use rather than at start.
    pub lazy: bool,
    /// Event kinds that load it.
    pub events: Vec<String>,
    /// Globs matched at a folder's root when a session opens there.
    pub files: Vec<String>,
    /// Schema 3: the triggers that load it, such as `command:wt`.
    pub on: Vec<String>,
    /// Schema 3: load at start.
    pub eager: bool,
    /// Schema 4: why it loads at start, for the store (plugin API v3 12).
    /// The registry warns on `eager = true` without it.
    pub eager_why: Option<String>,
    /// Schema 3: the heap limit, in bytes.
    pub memory: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Exports {
    /// Interface to the version provided.
    pub provides: BTreeMap<String, semver::Version>,
    /// Interface to the range used.
    pub uses: BTreeMap<String, semver::VersionReq>,
    /// Schema 3: the version of what it exports.
    pub version: Option<semver::Version>,
}

#[derive(Debug, Clone)]
pub struct Storage {
    /// Bytes.
    pub quota: u64,
    pub files: bool,
    /// Bytes.
    pub log_quota: u64,
    /// Schema 3: `[storage.stores.<name>]`.
    pub stores: BTreeMap<String, Store>,
}

/// A named store (schema 3).
#[derive(Debug, Clone)]
pub struct Store {
    /// `global`, `folder` or `thread`.
    pub scope: String,
    /// 1 or more; a bump needs a migration.
    pub version: u32,
    pub schema: StoreType,
    /// One value per target.
    pub record: bool,
    /// A thread store a fork copies.
    pub inherit: bool,
}

/// A store's value type: `"string"`, `"number"`, `"boolean"` or `"any"`,
/// with `[]` for a list and `?` for optional, or a table of them.
#[derive(Debug, Clone, PartialEq)]
pub enum StoreType {
    Atom {
        base: String,
        list: bool,
        optional: bool,
    },
    Table(BTreeMap<String, StoreType>),
}

#[derive(Debug, Clone, Default)]
pub struct EventDecl {
    pub doc: Option<String>,
    pub payload: Option<String>,
}

/// Where a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// Embedded in the server.
    Builtin,
    /// Seeded by H7 into the home's plugin folder.
    Default,
    /// Installed into the home's plugin folder.
    Home,
    /// A local folder an author works on (`[plugins] dev`).
    Dev(PathBuf),
    /// A project's own plugins (`.h7/scripts/` of a folder).
    Folder(PathBuf),
    /// A single-file script, `<name>.luau`.
    Loose,
}

/// The folder holding plugin folder `dir`'s `init.luau` and modules:
/// `src` in the layout of spec 13.1 (what `h7 plugin migrate` and the
/// installer write), else `dir` itself, today's layout; `None` when
/// neither has an `init.luau`.
pub fn code_dir(dir: &Path) -> Option<PathBuf> {
    let src = dir.join("src");
    if src.join("init.luau").is_file() {
        return Some(src);
    }
    dir.join("init.luau").is_file().then(|| dir.to_path_buf())
}

/// The plugin folder whose code is in `code`, the folder of an
/// `init.luau`: the one above a `src` beside a `plugin.toml`, else `code`.
pub fn plugin_dir(code: &Path) -> &Path {
    match code.parent() {
        Some(up)
            if code.file_name().is_some_and(|n| n == "src") && up.join("plugin.toml").is_file() =>
        {
            up
        }
        _ => code,
    }
}

/// Every problem of a plugin folder: its manifest, its name against the
/// folder's, and the lasting calls a lazy plugin may not make. For schema
/// 3, also the fixed layout and the H7 lints on `src/*.luau`.
pub fn check_dir(dir: &Path) -> Vec<Problem> {
    let m: Manifest = match parse_dir(dir) {
        Ok(m) => m,
        Err(problems) => return problems,
    };
    let mut out = m.warnings.clone();
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !folder.is_empty() && folder != m.name {
        out.push(
            Problem::core(
                &m.name,
                codes::MANIFEST_INVALID,
                format!(
                    "the folder is {folder:?} but the manifest's name is {:?}",
                    m.name
                ),
            )
            .with_key(vec!["name".into()]),
        );
    }
    if m.schema >= 3 {
        out.extend(check::check_plugin(dir, &m));
    }
    // Schema 3 code lives in src/; its lazy_lasting lint comes later.
    if m.load.lazy && m.schema < 3 {
        let init = code_dir(dir)
            .unwrap_or_else(|| dir.to_path_buf())
            .join("init.luau");
        let code = std::fs::read_to_string(&init).unwrap_or_default();
        for (line, call) in lazy_lasting(&code) {
            let mut p = Problem::core(
                &m.name,
                codes::PLUGIN_LAZY_LASTING,
                format!("a lazy plugin calls {call} when it loads"),
            );
            p.at = Some((init.to_string_lossy().into_owned(), line, 1));
            out.push(p);
        }
    }
    out
}
