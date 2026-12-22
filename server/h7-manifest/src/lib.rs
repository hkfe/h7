//! Plugin manifests: `plugin.toml`.
//!
//! H7 checks a plugin's manifest before any of its code runs. A manifest
//! declares everything about a plugin: its version and the plugin API it
//! needs, its dependencies and conflicts, its permissions with a reason for
//! each, when it loads, its commands and keys, its typed settings and its
//! error codes.
//!
//! - [`parse`] reads one `plugin.toml` (schema 3, the plugin API v2's;
//!   schema 2; or the old schema 1).
//! - [`parse_dir`] reads a plugin folder: its `plugin.toml`, or a stub from
//!   its `--!` header lines when it has none.
//! - [`effective_settings`] gives a plugin's settings from `config.toml`.
//! - [`check_set`] checks the plugins of one runtime together: API,
//!   dependencies, conflicts and cycles, and the order to load them in.
//! - [`to_json`] is the canonical JSON form (`h7-manifest json`).
//! - [`types_gen`] writes a plugin's generated Luau types (settings, stores,
//!   its dependencies' exports) under `<home>/types/plugins/<name>/`.
//!
//! The rules are in `docs/plugins/manifest.md` and
//! `docs/plugins/contract.md`; the shared cases in `qa/fixtures/manifest/`.

mod doc;
pub mod hosts;
mod json;
mod parse;
mod problem;
pub mod services;
mod set;
/// The services `[services]` may declare: written by devtools/apigen from
/// apis/ (`gen` is a reserved word in Rust 2024, hence the path). Named
/// apart from [`services`], the hand-written `[permissions]` table it
/// replaces (plan M1.3), while both are in the tree.
#[path = "gen/services.rs"]
#[rustfmt::skip]
pub mod v2_services;
mod settings;
pub mod types_gen;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use json::{index_entry, to_json};
pub use parse::{
    header_separator, interface_name, lazy_lasting, parse, parse_dir, parse_loose, program_name,
    valid_name,
};
pub use problem::{
    Code, ErrorDoc, Fix, Level, Problem, core_error, core_errors, printable, valid_local_code,
};
pub use set::{SetCheck, check_set};
pub use settings::{
    Effective, Kind, Pattern, Setting, did_you_mean, effective_settings, validate_value,
};

/// The newest manifest schema the v1 plugin API reads.
pub const SCHEMA: u32 = 2;

/// The plugin API v2's manifest schema (design spec 4.5, 7.3, 13.1).
pub const SCHEMA_V2: u32 = 3;

/// Names no plugin may take: H7's own config tables and words. h7-core
/// keeps a copy (`config::PLUGIN_RESERVED`) that h7-server's tests check;
/// `tools/h7pkg/scaffold.py` keeps one that `tests/fixtures.rs` checks.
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
    "claude",
];

/// A parsed manifest.
#[derive(Debug, Clone)]
pub struct Manifest {
    /// 1 for an old manifest (or none), 2 for the v1 plugin API's, 3 for
    /// the plugin API v2's.
    pub schema: u32,
    pub name: String,
    pub version: semver::Version,
    pub description: String,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub repository: Option<String>,
    pub keywords: Vec<String>,
    pub changelog: Option<String>,
    /// H7 ships and seeds it.
    pub default: bool,
    pub h7: H7Req,
    pub dependencies: BTreeMap<String, Dep>,
    pub conflicts: BTreeMap<String, Conflict>,
    pub permissions: Permissions,
    pub load: Load,
    pub commands: BTreeMap<String, Decl>,
    pub keys: BTreeMap<String, KeyDecl>,
    /// In file order, which is the order of the settings form.
    pub settings: Vec<Setting>,
    pub errors: BTreeMap<String, ErrorDoc>,
    /// `[exports]`, checked; its meaning belongs to the plugin API.
    pub exports: Option<Exports>,
    /// `[storage]`, with the defaults filled in.
    pub storage: Option<Storage>,
    /// `[events.<name>]`: events the plugin publishes.
    pub events: BTreeMap<String, EventDecl>,
    /// Schema 3's `[services]`, by key (`sessions`).
    pub services: BTreeMap<String, ServiceDecl>,
    /// Problems that do not stop the plugin (warnings and notes).
    pub warnings: Vec<Problem>,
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
}

#[derive(Debug, Clone)]
pub struct KeyDecl {
    pub description: String,
    pub after_ms: Option<u64>,
    /// Schema 3: the action's default keys (`ctrl+b`, `<leader>g s`).
    pub keys: Vec<String>,
    /// Schema 3: `global`, `composer`, `transcript` or `surface`.
    pub mode: Option<String>,
}

/// One service a schema 3 manifest declares under `[services]`.
#[derive(Debug, Clone)]
pub struct ServiceDecl {
    /// The version range asked for; it matches the service H7 has.
    pub range: semver::VersionReq,
    /// The named scopes declared (not what they imply).
    pub scopes: Vec<String>,
    pub why: Option<String>,
    /// Its parameters: `hosts`, `programs`, `read`, ...
    pub params: BTreeMap<String, Vec<String>>,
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
    /// Schema 3: `[load] on`, the triggers (`command:wt`).
    pub on: Vec<String>,
    /// Schema 3: loads at start (`eager = true`, or a scope that forces it).
    pub eager: bool,
    /// Schema 3: `[load] memory` in bytes, if given.
    pub memory: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct Exports {
    /// Interface to the version provided.
    pub provides: BTreeMap<String, semver::Version>,
    /// Interface to the range used.
    pub uses: BTreeMap<String, semver::VersionReq>,
}

#[derive(Debug, Clone)]
pub struct Storage {
    /// Bytes.
    pub quota: u64,
    pub files: bool,
    /// Bytes.
    pub log_quota: u64,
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

/// Every problem of a plugin folder: its manifest, its name against the
/// folder's, and the lasting calls a lazy plugin may not make; for schema
/// 3, the entry point of the fixed layout (spec 13.1).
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
                "manifest_invalid",
                format!(
                    "the folder is {folder:?} but the manifest's name is {:?}",
                    m.name
                ),
            )
            .with_key(vec!["name".into()]),
        );
    }
    if m.schema >= SCHEMA_V2 {
        out.extend(layout_v2(dir, &m.name));
        return out;
    }
    if m.load.lazy {
        let init = dir.join("init.luau");
        let code = std::fs::read_to_string(&init).unwrap_or_default();
        for (line, call) in lazy_lasting(&code) {
            let mut p = Problem::core(
                &m.name,
                "lazy_lasting",
                format!("a lazy plugin calls {call} when it loads"),
            );
            p.at = Some((init.to_string_lossy().into_owned(), line, 1));
            out.push(p);
        }
    }
    out
}

/// A schema 3 folder's entry point: `src/init.luau`, never a root
/// `init.luau` (spec 13.1; `h7 plugin migrate` moves it).
fn layout_v2(dir: &Path, name: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let at = |file: &str| (dir.join(file).to_string_lossy().into_owned(), 1u32, 1u32);
    if !dir.join("src").join("init.luau").is_file() {
        let mut p = Problem::core(
            name,
            "layout",
            "a schema 3 plugin's entry point is src/init.luau, and it is missing",
        );
        p.at = Some(at("src/init.luau"));
        out.push(p);
    }
    if dir.join("init.luau").is_file() {
        let mut p = Problem::core(
            name,
            "layout",
            "a schema 3 plugin keeps its code in src/: move init.luau to src/init.luau",
        );
        p.at = Some(at("init.luau"));
        out.push(p);
    }
    out
}
