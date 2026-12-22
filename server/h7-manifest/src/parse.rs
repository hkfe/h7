//! Reading `plugin.toml`: schemas 3 and 2 strictly, schema 1 leniently.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use toml::{Table, Value};

use crate::doc::Doc;
use crate::hosts::{host_covered, normalize_host, parse_size};
use crate::problem::{ErrorDoc, Level, Problem, valid_local_code};
use crate::services;
use crate::settings::{Kind, Pattern, Setting, validate_value};
use crate::{
    Conflict, Decl, Dep, EventDecl, Exports, H7Req, KeyDecl, Listed, Load, Manifest, Permissions,
    RESERVED, Storage,
};

/// The largest `plugin.toml` read.
const MAX_MANIFEST: usize = 256 << 10;
/// The most problems one manifest reports.
const MAX_PROBLEMS: usize = 100;
const QUOTA_DEFAULT: u64 = 1 << 20;
const QUOTA_MAX: u64 = 64 << 20;
const LOG_QUOTA_DEFAULT: u64 = 16 << 20;
const LOG_QUOTA_MAX: u64 = 256 << 20;

/// Whether `name` is a plugin name schema 2 allows: `^[a-z][a-z0-9-]{0,39}$`
/// and not reserved.
pub fn valid_name(name: &str) -> bool {
    shaped_name(name) && !RESERVED.contains(&name)
}

fn shaped_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// A name schema 1 still accepts (with a warning when schema 2 would not):
/// lowercase letters, digits, dashes and dots, starting with a letter.
fn legacy_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.' || *c == b'_'
        })
}

fn setting_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// An interface name has at least two parts, such as `git.status`.
pub fn interface_name(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|p| {
            let b = p.as_bytes();
            !b.is_empty()
                && b[0].is_ascii_lowercase()
                && b.iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        })
}

fn event_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-')
        })
}

/// A bare program name, as `h7.run` takes it: `^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$`.
pub fn program_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn command_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// A key path, from string slices.
macro_rules! path {
    ($($part:expr),* $(,)?) => { vec![$(String::from($part)),*] };
}

mod v3;

/// The checker: collects problems as it reads, each at its key.
struct Ck<'a> {
    doc: &'a Doc,
    plugin: String,
    problems: Vec<Problem>,
    /// Schema 1: wrong values are warnings and are left out.
    lenient: bool,
    /// Schema 1 in a folder: the `--!` headers give the permissions, so
    /// the `permissions` list's names are not checked (only its shape).
    headers_rule: bool,
}

impl Ck<'_> {
    fn bad(&mut self, key: Vec<String>, message: impl Into<String>) {
        if self.problems.len() >= MAX_PROBLEMS {
            return;
        }
        let level = if self.lenient {
            Level::Warn
        } else {
            Level::Error
        };
        let at = self.doc.at(&key);
        let mut p = Problem::core(&self.plugin, "manifest_invalid", message)
            .with_key(key)
            .with_level(level);
        p.at = at;
        self.problems.push(p);
    }

    fn warn(&mut self, code: &str, key: Vec<String>, message: impl Into<String>) {
        let at = self.doc.at(&key);
        let mut p = Problem::core(&self.plugin, code, message)
            .with_key(key)
            .with_level(Level::Warn);
        p.at = at;
        self.problems.push(p);
    }

    /// Refuses keys of `t` not in `allowed` (`x-*` keys are always free).
    fn only(&mut self, t: &Table, at: &[String], allowed: &[&str]) {
        for key in t.keys() {
            if !allowed.contains(&key.as_str()) && !key.starts_with("x-") {
                let mut p = at.to_vec();
                p.push(key.clone());
                let hint = crate::did_you_mean(key, allowed)
                    .map(|k| format!("; did you mean {k}?"))
                    .unwrap_or_default();
                let place = if at.is_empty() {
                    "a manifest".to_string()
                } else {
                    format!("[{}]", at.join("."))
                };
                self.bad(p, format!("unknown key {key:?} in {place}{hint}"));
            }
        }
    }

    fn get<'t>(
        &mut self,
        t: &'t Table,
        at: &[String],
        key: &str,
    ) -> Option<(&'t Value, Vec<String>)> {
        let mut p = at.to_vec();
        p.push(key.to_string());
        t.get(key).map(|v| (v, p))
    }

    fn string(&mut self, t: &Table, at: &[String], key: &str) -> Option<String> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_str() {
            Some(s) => Some(s.to_string()),
            None => {
                self.bad(p, format!("{key} must be text"));
                None
            }
        }
    }

    fn required_string(&mut self, t: &Table, at: &[String], key: &str) -> Option<String> {
        if !t.contains_key(key) {
            let place = if at.is_empty() {
                String::new()
            } else {
                format!(" in [{}]", at.join("."))
            };
            let mut p = at.to_vec();
            p.push(key.to_string());
            self.bad(p, format!("{key} is required{place}"));
            return None;
        }
        self.string(t, at, key)
    }

    fn boolean(&mut self, t: &Table, at: &[String], key: &str) -> Option<bool> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_bool() {
            Some(b) => Some(b),
            None => {
                self.bad(p, format!("{key} must be true or false"));
                None
            }
        }
    }

    fn integer(&mut self, t: &Table, at: &[String], key: &str) -> Option<i64> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_integer() {
            Some(n) => Some(n),
            None => {
                self.bad(p, format!("{key} must be a whole number"));
                None
            }
        }
    }

    fn unsigned(&mut self, t: &Table, at: &[String], key: &str) -> Option<u32> {
        let n = self.integer(t, at, key)?;
        match u32::try_from(n) {
            Ok(n) => Some(n),
            Err(_) => {
                self.bad(path_of(at, key), format!("{key} must be 0 or more"));
                None
            }
        }
    }

    fn number(&mut self, t: &Table, at: &[String], key: &str) -> Option<f64> {
        let (v, p) = self.get(t, at, key)?;
        match v {
            #[allow(clippy::cast_precision_loss)]
            Value::Integer(n) => Some(*n as f64),
            Value::Float(f) if f.is_finite() => Some(*f),
            _ => {
                self.bad(p, format!("{key} must be a number"));
                None
            }
        }
    }

    /// A list of text. With `scalar`, one string is a list of it.
    fn strings(
        &mut self,
        t: &Table,
        at: &[String],
        key: &str,
        scalar: bool,
    ) -> Option<Vec<String>> {
        let (v, p) = self.get(t, at, key)?;
        match v {
            Value::String(s) if scalar => Some(vec![s.clone()]),
            Value::Array(items) => {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) => out.push(s.to_string()),
                        None => {
                            let mut p = p.clone();
                            p.push(i.to_string());
                            self.bad(p, format!("{key} must be a list of text"));
                            return None;
                        }
                    }
                }
                Some(out)
            }
            _ => {
                self.bad(p, format!("{key} must be a list of text"));
                None
            }
        }
    }

    fn table<'t>(&mut self, t: &'t Table, at: &[String], key: &str) -> Option<&'t Table> {
        let (v, p) = self.get(t, at, key)?;
        match v.as_table() {
            Some(t) => Some(t),
            None => {
                self.bad(p, format!("{key} must be a table"));
                None
            }
        }
    }

    fn version(&mut self, t: &Table, at: &[String], key: &str) -> Option<semver::Version> {
        let text = self.string(t, at, key)?;
        match semver::Version::parse(&text) {
            Ok(v) if !v.build.is_empty() => {
                self.bad(
                    path_of(at, key),
                    format!(
                        "{key} {text:?} has build metadata (+...), which manifests do not allow"
                    ),
                );
                None
            }
            Ok(v) => Some(v),
            Err(e) => {
                self.bad(
                    path_of(at, key),
                    format!("{key} {text:?} is not a version such as 1.2.3: {e}"),
                );
                None
            }
        }
    }

    fn req(&mut self, text: &str, p: Vec<String>) -> Option<semver::VersionReq> {
        match semver::VersionReq::parse(text) {
            Ok(r) => Some(r),
            Err(e) => {
                self.bad(
                    p,
                    format!("{text:?} is not a version range such as ^1.2: {e}"),
                );
                None
            }
        }
    }
}

fn path_of(at: &[String], key: &str) -> Vec<String> {
    let mut p = at.to_vec();
    p.push(key.to_string());
    p
}

/// Reads one `plugin.toml`. `file` names it in problems. Schema 1 (no
/// `schema` key) is read leniently; schema 2 strictly.
pub fn parse(text: &str, file: &str) -> Result<crate::Manifest, Vec<Problem>> {
    parse_as(text, file, false)
}

/// [`parse`]; with `headers_rule`, a schema-1 `permissions` list is only
/// checked for its shape ([`parse_dir`] reads the headers instead).
fn parse_as(text: &str, file: &str, headers_rule: bool) -> Result<Manifest, Vec<Problem>> {
    if text.len() > MAX_MANIFEST {
        return Err(vec![Problem::core(
            "",
            "manifest_invalid",
            format!(
                "{file} is {} bytes; a manifest is at most {} KiB",
                text.len(),
                MAX_MANIFEST >> 10
            ),
        )]);
    }
    let doc = match Doc::parse(text, file) {
        Ok(doc) => doc,
        Err(e) => {
            let mut p = Problem::core(
                "",
                "manifest_invalid",
                format!("{file} is not valid TOML: {}", e.message),
            );
            p.at = Some(e.at);
            return Err(vec![p]);
        }
    };
    let plugin: String = (doc
        .table
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars())
    .take(64)
    .collect();
    let mut ck = Ck {
        doc: &doc,
        plugin,
        problems: Vec::new(),
        lenient: false,
        headers_rule,
    };
    let schema = match doc.table.get("schema") {
        None => 1,
        Some(Value::Integer(1)) => 1,
        Some(Value::Integer(2)) => 2,
        Some(Value::Integer(3)) => 3,
        Some(other) => {
            ck.bad(
                path!["schema"],
                format!("schema {other} is not one this H7 reads (1, 2 or 3); update H7"),
            );
            return Err(ck.problems);
        }
    };
    let manifest = match schema {
        1 => {
            ck.lenient = true;
            v1(&mut ck)
        }
        2 => v2(&mut ck),
        _ => v3::v3(&mut ck),
    };
    finish(manifest, ck.problems)
}

fn finish(manifest: Option<Manifest>, problems: Vec<Problem>) -> Result<Manifest, Vec<Problem>> {
    match manifest {
        Some(mut m) if !problems.iter().any(|p| p.level == Level::Error) => {
            for p in &mut m.warnings {
                p.plugin.clone_from(&m.name);
            }
            m.warnings.extend(problems.into_iter().map(|mut p| {
                p.plugin.clone_from(&m.name);
                p
            }));
            Ok(m)
        }
        _ => {
            let mut problems: Vec<Problem> = problems
                .into_iter()
                .filter(|p| p.level == Level::Error)
                .collect();
            if problems.is_empty() {
                problems.push(Problem::core(
                    "",
                    "manifest_invalid",
                    "the manifest is not valid",
                ));
            }
            Err(problems)
        }
    }
}

fn blank(name: String) -> Manifest {
    Manifest {
        schema: 1,
        name,
        version: semver::Version::new(0, 0, 0),
        description: String::new(),
        authors: Vec::new(),
        license: None,
        repository: None,
        keywords: Vec::new(),
        changelog: None,
        default: false,
        h7: H7Req {
            api: api_v1(),
            min: None,
        },
        dependencies: BTreeMap::new(),
        conflicts: BTreeMap::new(),
        permissions: Permissions::default(),
        load: Load::default(),
        commands: BTreeMap::new(),
        keys: BTreeMap::new(),
        settings: Vec::new(),
        errors: BTreeMap::new(),
        exports: None,
        storage: None,
        events: BTreeMap::new(),
        services: BTreeMap::new(),
        warnings: Vec::new(),
    }
}

fn api_v1() -> semver::VersionReq {
    semver::VersionReq::parse("^1").unwrap_or(semver::VersionReq::STAR)
}

/// Checks the name; `None` when it is refused.
fn check_name(ck: &mut Ck<'_>, legacy: bool) -> Option<String> {
    let t = &ck.doc.table;
    let name = if legacy {
        if !t.contains_key("name") {
            ck.lenient = false;
            ck.bad(path!["name"], "name is required");
            return None;
        }
        let was = ck.lenient;
        ck.lenient = false;
        let name = ck.string(t, &[], "name");
        ck.lenient = was;
        name?
    } else {
        ck.required_string(t, &[], "name")?
    };
    if RESERVED.contains(&name.as_str()) {
        ck.lenient = false;
        ck.bad(
            path!["name"],
            format!("the name {name:?} is H7's own; choose another"),
        );
        ck.lenient = legacy;
        return None;
    }
    if shaped_name(&name) {
        return Some(name);
    }
    if legacy && legacy_name(&name) {
        ck.warn("name_legacy", path!["name"], format!("the name {name:?} is allowed only in schema 1; schema 2 names are lowercase letters, digits and dashes"));
        return Some(name);
    }
    ck.lenient = false;
    ck.bad(path!["name"], format!("the name {name:?} must be lowercase letters, digits and dashes, start with a letter, and be at most 40 long"));
    ck.lenient = legacy;
    None
}

/// Schema 1: `name` (required), `version`, `description`, `author`,
/// `requires`, `min_h7`, `permissions`, `run`, `default`. Other keys are
/// ignored; wrong values are warnings.
fn v1(ck: &mut Ck<'_>) -> Option<Manifest> {
    let name = check_name(ck, true)?;
    let t = &ck.doc.table;
    let mut m = blank(name);
    if t.contains_key("version") {
        m.version = ck.version(t, &[], "version").unwrap_or(m.version);
    }
    m.description = ck.string(t, &[], "description").unwrap_or_default();
    m.authors = ck.string(t, &[], "author").into_iter().collect();
    if t.contains_key("min_h7") {
        m.h7.min = ck.version(t, &[], "min_h7");
    }
    m.default = ck.boolean(t, &[], "default").unwrap_or(false);
    for dep in ck.strings(t, &[], "requires", false).unwrap_or_default() {
        m.dependencies.insert(
            dep,
            Dep {
                req: semver::VersionReq::STAR,
                optional: false,
            },
        );
    }
    let listed = ck.strings(t, &[], "permissions", false).unwrap_or_default();
    let checked = if ck.headers_rule { Vec::new() } else { listed };
    for perm in &checked {
        if let Some(message) = add_v1_permission(&mut m.permissions, perm, &[]) {
            ck.bad(path!["permissions"], message);
        }
    }
    if let Some(programs) = ck.strings(t, &[], "run", false) {
        // As the header path does: a program that is not a bare name is
        // left out with a warning. In a folder the headers give `run`, so
        // the list's names are not checked there.
        let mut kept = Vec::new();
        for program in programs {
            if program_name(&program) {
                kept.push(program);
            } else if !ck.headers_rule {
                ck.bad(path!["run"], not_a_program(&program));
            }
        }
        if let Some(run) = &mut m.permissions.run {
            run.items = kept;
        }
    }
    Some(m)
}

/// Adds schema-1 permission `name`, or returns why it is not taken when
/// the registry ([`services`]) does not back it. `programs` are distinct
/// (and `run` comes once), so they are pushed as they are.
fn add_v1_permission(perms: &mut Permissions, name: &str, programs: &[String]) -> Option<String> {
    if let Some(problem) = services::schema_1_problem(name) {
        return Some(problem);
    }
    if name == "run" {
        let run = perms.run.get_or_insert(Listed {
            items: Vec::new(),
            why: None,
        });
        run.items.extend(programs.iter().cloned());
    } else {
        perms.simple.insert(name.to_string(), None);
    }
    None
}

/// A schema-1 permission warning for plugin `name`.
fn v1_warning(name: &str, message: String) -> Problem {
    Problem::core(name, "manifest_invalid", message).with_level(Level::Warn)
}

const TOP: &[&str] = &[
    "schema",
    "name",
    "version",
    "description",
    "authors",
    "license",
    "repository",
    "keywords",
    "changelog",
    "default",
    "h7",
    "dependencies",
    "conflicts",
    "permissions",
    "load",
    "commands",
    "keys",
    "settings",
    "errors",
    "exports",
    "storage",
    "events",
];

fn v2(ck: &mut Ck<'_>) -> Option<Manifest> {
    let t = &ck.doc.table;
    ck.only(t, &[], TOP);
    let name = check_name(ck, false);
    let mut m = blank(name.clone().unwrap_or_default());
    m.schema = 2;
    if !t.contains_key("version") {
        ck.bad(path!["version"], "version is required");
    }
    m.version = ck.version(t, &[], "version").unwrap_or(m.version);
    m.description = ck
        .required_string(t, &[], "description")
        .unwrap_or_default();
    m.authors = ck.strings(t, &[], "authors", false).unwrap_or_default();
    m.license = ck.string(t, &[], "license");
    m.repository = ck.string(t, &[], "repository");
    m.keywords = ck.strings(t, &[], "keywords", false).unwrap_or_default();
    m.changelog = ck.string(t, &[], "changelog");
    if let Some(c) = &m.changelog
        && (c.is_empty() || c.contains("..") || c.starts_with(['/', '\\']) || c.contains(':'))
    {
        ck.bad(
            path!["changelog"],
            format!("changelog {c:?} must be a file inside the plugin's folder"),
        );
    }
    m.default = ck.boolean(t, &[], "default").unwrap_or(false);

    // [h7]
    match ck.table(t, &[], "h7") {
        Some(h7) => {
            let at = path!["h7"];
            ck.only(h7, &at, &["api", "min"]);
            if let Some(api) = ck.required_string(h7, &at, "api") {
                m.h7.api = ck.req(&api, path!["h7", "api"]).unwrap_or(m.h7.api);
            }
            m.h7.min = ck.version(h7, &at, "min");
        }
        None if !t.contains_key("h7") => ck.bad(
            path!["h7"],
            "[h7] api is required: the plugin API range, such as \"^1.0\"",
        ),
        None => {}
    }

    // [dependencies], [conflicts]
    if let Some(deps) = ck.table(t, &[], "dependencies") {
        for (dep, v) in deps {
            let p = path!["dependencies", dep];
            if !valid_name(dep) {
                ck.bad(p.clone(), format!("{dep:?} is not a plugin name"));
            }
            if name.as_deref() == Some(dep.as_str()) {
                ck.bad(p.clone(), "a plugin cannot depend on itself");
            }
            let (req, optional) = match v {
                Value::String(s) => (Some(s.clone()), false),
                Value::Table(d) => {
                    ck.only(d, &p, &["version", "optional"]);
                    let req = ck.required_string(d, &p, "version");
                    (req, ck.boolean(d, &p, "optional").unwrap_or(false))
                }
                _ => {
                    ck.bad(p.clone(), "a dependency is a version range, or { version = \"...\", optional = true }");
                    (None, false)
                }
            };
            let req_path = if v.is_table() {
                path_of(&p, "version")
            } else {
                p.clone()
            };
            if let Some(req) = req.and_then(|r| ck.req(&r, req_path)) {
                m.dependencies.insert(dep.clone(), Dep { req, optional });
            }
        }
    }
    if let Some(conflicts) = ck.table(t, &[], "conflicts") {
        for (other, v) in conflicts {
            let p = path!["conflicts", other];
            if !valid_name(other) {
                ck.bad(p.clone(), format!("{other:?} is not a plugin name"));
            }
            if m.dependencies.contains_key(other) {
                ck.bad(
                    p.clone(),
                    format!("{other} is both a dependency and a conflict"),
                );
            }
            let (req, reason) = match v {
                Value::String(s) => (Some(s.clone()), None),
                Value::Table(c) => {
                    ck.only(c, &p, &["version", "reason"]);
                    let req = Some(
                        ck.string(c, &p, "version")
                            .unwrap_or_else(|| "*".to_string()),
                    );
                    (req, ck.string(c, &p, "reason"))
                }
                _ => {
                    ck.bad(
                        p.clone(),
                        "a conflict is a version range, or { version = \"...\", reason = \"...\" }",
                    );
                    (None, None)
                }
            };
            let req_path = if v.is_table() {
                path_of(&p, "version")
            } else {
                p.clone()
            };
            if let Some(req) = req.and_then(|r| ck.req(&r, req_path)) {
                m.conflicts.insert(other.clone(), Conflict { req, reason });
            }
        }
    }

    // [permissions]
    if let Some(perms) = ck.table(t, &[], "permissions") {
        let allowed: Vec<&str> = services::keys().collect();
        ck.only(perms, &["permissions".to_string()], &allowed);
        for (perm, v) in perms
            .iter()
            .filter(|(k, _)| services::with_reason().any(|r| r == k.as_str()))
        {
            let p = path!["permissions", perm];
            match v {
                Value::String(why) if !why.trim().is_empty() => {
                    m.permissions.simple.insert(perm.clone(), Some(why.clone()));
                }
                Value::Boolean(true) => {
                    m.permissions.simple.insert(perm.clone(), None);
                }
                _ => ck.bad(p, format!("{perm} is the reason the plugin needs it (text), or true; leave it out to not ask for it")),
            }
        }
        m.permissions.run = listed(ck, perms, "run", "programs", |program| {
            if !program_name(program) {
                Err(format!(
                    "{program:?} must be a program name, such as \"git\""
                ))
            } else {
                Ok(program.to_string())
            }
        });
        m.permissions.network = listed(ck, perms, "network", "hosts", normalize_host);
    }

    // [load]
    if let Some(load) = ck.table(t, &[], "load") {
        let at = path!["load"];
        ck.only(load, &at, &["lazy", "events", "files"]);
        m.load.lazy = ck.boolean(load, &at, "lazy").unwrap_or(false);
        m.load.events = ck.strings(load, &at, "events", false).unwrap_or_default();
        m.load.files = ck.strings(load, &at, "files", false).unwrap_or_default();
        for (i, event) in m.load.events.clone().iter().enumerate() {
            if event.is_empty() || event.contains('*') {
                ck.bad(
                    path!["load", "events", i.to_string()],
                    format!("{event:?}: name each event kind; \"*\" is not allowed"),
                );
            }
        }
        for (i, glob) in m.load.files.clone().iter().enumerate() {
            if glob.is_empty()
                || glob.starts_with(['/', '\\'])
                || glob.contains("..")
                || glob.contains(':')
            {
                ck.bad(
                    path!["load", "files", i.to_string()],
                    format!("{glob:?} must be a pattern relative to the folder's root"),
                );
            }
        }
        if m.load.lazy
            && let Some(hook) = (services::SERVICES.iter())
                .filter(|s| s.hook)
                .map(|s| s.key)
                .find(|h| m.permissions.simple.contains_key(*h))
        {
            ck.bad(
                at.iter().cloned().chain(["lazy".to_string()]).collect(),
                format!("a plugin with the {hook} permission loads eagerly; remove lazy = true"),
            );
        }
    }

    // [commands], [keys]
    if let Some(commands) = ck.table(t, &[], "commands") {
        for (cmd, v) in commands {
            let p = path!["commands", cmd];
            if !command_name(cmd) {
                ck.bad(
                    p.clone(),
                    format!("/{cmd} is not a command name: lowercase letters, digits, - and _"),
                );
            }
            match v.as_table() {
                Some(c) => {
                    ck.only(c, &p, &["description"]);
                    let description = ck.required_string(c, &p, "description").unwrap_or_default();
                    m.commands.insert(cmd.clone(), Decl { description });
                }
                None => ck.bad(
                    p,
                    "a command is a table: [commands.<name>] description = \"...\"",
                ),
            }
        }
    }
    if let Some(keys) = ck.table(t, &[], "keys") {
        for (key, v) in keys {
            let p = path!["keys", key];
            if key.trim().is_empty() {
                ck.bad(p.clone(), "a key cannot be empty");
            }
            match v.as_table() {
                Some(k) => {
                    ck.only(k, &p, &["description", "after_ms"]);
                    let description = ck.required_string(k, &p, "description").unwrap_or_default();
                    let after_ms = ck.integer(k, &p, "after_ms").and_then(|n| {
                        let ok = u64::try_from(n).ok();
                        if ok.is_none() {
                            ck.bad(path_of(&p, "after_ms"), "after_ms must be 0 or more");
                        }
                        ok
                    });
                    m.keys.insert(
                        key.clone(),
                        KeyDecl {
                            description,
                            after_ms,
                            keys: Vec::new(),
                            mode: None,
                        },
                    );
                }
                None => ck.bad(
                    p,
                    "a key is a table: [keys.\"ctrl+b\"] description = \"...\"",
                ),
            }
        }
    }

    // [settings]
    if let Some(settings) = ck.table(t, &[], "settings") {
        let mut keys: Vec<&String> = settings.keys().collect();
        keys.sort_by_key(|k| ck.doc.offset(&["settings".to_string(), (*k).clone()]));
        let network = m
            .permissions
            .network
            .as_ref()
            .map(|n| n.items.clone())
            .unwrap_or_default();
        for key in keys {
            let p = path!["settings", key];
            if !setting_key(key) {
                ck.bad(p.clone(), format!("{key:?} is not a setting name: lowercase letters, digits and _, starting with a letter"));
            }
            match settings.get(key).and_then(Value::as_table) {
                Some(s) => {
                    if let Some(setting) = parse_setting(ck, key, s, &p, &network) {
                        m.settings.push(setting);
                    }
                }
                None => ck.bad(p, "a setting is a table: [settings.<key>] type = \"...\""),
            }
        }
        let mut seen = BTreeSet::new();
        for s in &m.settings {
            seen.insert(s.key.clone());
        }
        for s in &m.settings {
            if let Some(old) = &s.renamed_from
                && seen.contains(old)
            {
                ck.bad(
                    path!["settings", s.key.as_str(), "renamed_from"],
                    format!("{old} is still a setting of its own"),
                );
            }
        }
    }

    // [errors]
    if let Some(errors) = ck.table(t, &[], "errors") {
        for (code, v) in errors {
            let p = path!["errors", code];
            if !valid_local_code(code) {
                ck.bad(
                    p.clone(),
                    format!("{code:?} is not an error code: lowercase letters, digits and _"),
                );
                continue;
            }
            match v.as_table() {
                Some(e) => {
                    ck.only(e, &p, &["level", "message", "help"]);
                    let level = match ck.string(e, &p, "level") {
                        None => Level::Error,
                        Some(l) => Level::parse(&l).unwrap_or_else(|| {
                            ck.bad(
                                path_of(&p, "level"),
                                format!("level {l:?} must be info, warn or error"),
                            );
                            Level::Error
                        }),
                    };
                    let message = ck.required_string(e, &p, "message").unwrap_or_default();
                    let help = ck.string(e, &p, "help").unwrap_or_default();
                    m.errors.insert(
                        code.clone(),
                        ErrorDoc {
                            level,
                            message,
                            help,
                        },
                    );
                }
                None => ck.bad(p, "an error is a table: [errors.<code>] message = \"...\""),
            }
        }
    }

    // [exports]
    if let Some(exports) = ck.table(t, &[], "exports") {
        let at = path!["exports"];
        ck.only(exports, &at, &["provides", "uses"]);
        let mut out = Exports::default();
        if let Some(provides) = ck.table(exports, &at, "provides") {
            for (iface, v) in provides {
                let p = path!["exports", "provides", iface];
                if !interface_name(iface) {
                    ck.bad(
                        p.clone(),
                        format!("{iface:?} is not an interface name such as git.status"),
                    );
                }
                match v.as_str().map(semver::Version::parse) {
                    Some(Ok(version)) => {
                        out.provides.insert(iface.clone(), version);
                    }
                    _ => ck.bad(p, format!("{iface}: provides a version such as \"1.3.0\"")),
                }
            }
        }
        if let Some(uses) = ck.table(exports, &at, "uses") {
            for (iface, v) in uses {
                let p = path!["exports", "uses", iface];
                if !interface_name(iface) {
                    ck.bad(
                        p.clone(),
                        format!("{iface:?} is not an interface name such as git.status"),
                    );
                }
                match v.as_str() {
                    Some(r) => {
                        if let Some(req) = ck.req(r, p) {
                            out.uses.insert(iface.clone(), req);
                        }
                    }
                    None => ck.bad(p, format!("{iface}: uses a version range such as \"^1\"")),
                }
            }
        }
        m.exports = Some(out);
    }

    // [storage]
    if let Some(storage) = ck.table(t, &[], "storage") {
        let at = path!["storage"];
        ck.only(storage, &at, &["quota", "files", "log_quota"]);
        let size = |ck: &mut Ck<'_>, key: &str, default: u64, max: u64| match storage.get(key) {
            None => default,
            Some(v) => match parse_size(v) {
                Ok(n) if n <= max => n,
                Ok(_) => {
                    ck.bad(
                        path_of(&at, key),
                        format!("{key} is more than the largest allowed, {} MiB", max >> 20),
                    );
                    default
                }
                Err(e) => {
                    ck.bad(path_of(&at, key), format!("{key}: {e}"));
                    default
                }
            },
        };
        let quota = size(ck, "quota", QUOTA_DEFAULT, QUOTA_MAX);
        let log_quota = size(ck, "log_quota", LOG_QUOTA_DEFAULT, LOG_QUOTA_MAX);
        let files = ck.boolean(storage, &at, "files").unwrap_or(false);
        m.storage = Some(Storage {
            quota,
            files,
            log_quota,
        });
    }

    // [events]
    if let Some(events) = ck.table(t, &[], "events") {
        for (event, v) in events {
            let p = path!["events", event];
            if !event_name(event) {
                ck.bad(p.clone(), format!("{event:?} is not an event name"));
            }
            match v.as_table() {
                Some(e) => {
                    ck.only(e, &p, &["doc", "payload"]);
                    let decl = EventDecl {
                        doc: ck.string(e, &p, "doc"),
                        payload: ck.string(e, &p, "payload"),
                    };
                    m.events.insert(event.clone(), decl);
                }
                None => ck.bad(p, "an event is a table: [events.<name>] doc = \"...\""),
            }
        }
    }

    name.map(|_| m)
}

/// `run` or `network`: `{ <items> = [...], why = "..." }`.
fn listed(
    ck: &mut Ck<'_>,
    perms: &Table,
    key: &str,
    items: &str,
    check: impl Fn(&str) -> Result<String, String>,
) -> Option<Listed> {
    let at = path!["permissions"];
    let table = ck.table(perms, &at, key)?;
    let p = path!["permissions", key];
    ck.only(table, &p, &[items, "why"]);
    let why = ck.string(table, &p, "why").filter(|w| !w.trim().is_empty());
    let list = match ck.strings(table, &p, items, false) {
        Some(list) => list,
        None if !table.contains_key(items) => {
            ck.bad(path_of(&p, items), format!("{key} needs {items} = [...]"));
            return None;
        }
        None => return None,
    };
    if list.is_empty() {
        ck.bad(path_of(&p, items), format!("{key} lists no {items}"));
        return None;
    }
    let mut out = Vec::new();
    for item in &list {
        match check(item) {
            Ok(item) if !out.contains(&item) => out.push(item),
            Ok(_) => {}
            Err(e) => {
                ck.bad(path_of(&p, items), e);
                return None;
            }
        }
    }
    Some(Listed { items: out, why })
}

const SETTING_KEYS: &[&str] = &[
    "type",
    "default",
    "optional",
    "title",
    "help",
    "group",
    "advanced",
    "secret",
    "reload",
    "deprecated",
    "renamed_from",
    "hosts",
    "min",
    "max",
    "pattern",
    "min_len",
    "max_len",
    "values",
    "labels",
    "item",
    "min_items",
    "max_items",
    "unique",
    "dir",
    "must_exist",
];

fn parse_setting(
    ck: &mut Ck<'_>,
    key: &str,
    s: &Table,
    p: &[String],
    network: &[String],
) -> Option<Setting> {
    ck.only(s, p, SETTING_KEYS);
    let kind = parse_kind(ck, s, p, true)?;
    let optional = ck.boolean(s, p, "optional").unwrap_or(false);
    let secret = ck.boolean(s, p, "secret").unwrap_or(false);
    let mut setting = Setting {
        key: key.to_string(),
        kind,
        default: None,
        optional,
        title: ck
            .string(s, p, "title")
            .unwrap_or_else(|| key.replace('_', " ")),
        help: ck.string(s, p, "help"),
        group: ck.string(s, p, "group"),
        advanced: ck.boolean(s, p, "advanced").unwrap_or(false),
        secret,
        reload: ck.boolean(s, p, "reload").unwrap_or(false),
        deprecated: ck.string(s, p, "deprecated"),
        renamed_from: ck.string(s, p, "renamed_from"),
        hosts: Vec::new(),
    };
    if let Some(old) = &setting.renamed_from
        && (!setting_key(old) || old == key)
    {
        ck.bad(
            path_of(p, "renamed_from"),
            format!("renamed_from {old:?} must be another setting name"),
        );
    }
    match s.get("default") {
        Some(v) => match validate_value(&setting, v) {
            Ok(v) => setting.default = Some(v),
            Err(e) => ck.bad(path_of(p, "default"), format!("the default {e}")),
        },
        None if !optional => ck.bad(
            path_of(p, "default"),
            "a setting needs a default, unless it is optional = true",
        ),
        None => {}
    }
    if s.contains_key("hosts") {
        let hp = path_of(p, "hosts");
        if !secret || !matches!(setting.kind, Kind::String { .. }) {
            ck.bad(
                hp,
                "hosts is only for a secret = true, type = \"string\" setting",
            );
        } else if let Some(hosts) = ck.strings(s, p, "hosts", false) {
            for host in hosts {
                match normalize_host(&host) {
                    Ok(h) if host_covered(&h, network) => setting.hosts.push(h),
                    Ok(h) => ck.bad(
                        hp.clone(),
                        format!("{h} is not under [permissions] network"),
                    ),
                    Err(e) => ck.bad(hp.clone(), e),
                }
            }
            if setting.hosts.is_empty() && !ck.problems.iter().any(|x| x.key == hp) {
                ck.bad(hp, "hosts lists no hosts");
            }
        }
    }
    Some(setting)
}

/// The kind of a setting (`type` and its parameters), or of a list's
/// `item` (`top` false: no lists of lists).
fn parse_kind(ck: &mut Ck<'_>, s: &Table, p: &[String], top: bool) -> Option<Kind> {
    let ty = ck.required_string(s, p, "type")?;
    let kind = match ty.as_str() {
        "bool" => Kind::Bool,
        "int" => {
            let (min, max) = (ck.integer(s, p, "min"), ck.integer(s, p, "max"));
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                ck.bad(path_of(p, "min"), "min is more than max");
            }
            Kind::Int { min, max }
        }
        "float" => {
            let (min, max) = (ck.number(s, p, "min"), ck.number(s, p, "max"));
            if let (Some(a), Some(b)) = (min, max)
                && a > b
            {
                ck.bad(path_of(p, "min"), "min is more than max");
            }
            Kind::Float { min, max }
        }
        "string" => {
            let pattern =
                ck.string(s, p, "pattern").and_then(|source| {
                    match regex_lite::Regex::new(&source) {
                        Ok(regex) => Some(Pattern { source, regex }),
                        Err(e) => {
                            ck.bad(
                                path_of(p, "pattern"),
                                format!("pattern is not a valid regular expression: {e}"),
                            );
                            None
                        }
                    }
                });
            let (min_len, max_len) = (ck.unsigned(s, p, "min_len"), ck.unsigned(s, p, "max_len"));
            check_range(ck, p, "len", min_len, max_len);
            Kind::String {
                pattern,
                min_len,
                max_len,
            }
        }
        "enum" => {
            let values = ck.strings(s, p, "values", false).unwrap_or_default();
            if values.is_empty() {
                ck.bad(path_of(p, "values"), "an enum needs values = [...]");
            }
            let mut seen = BTreeSet::new();
            if let Some(dup) = values.iter().find(|v| !seen.insert(*v)) {
                ck.bad(path_of(p, "values"), format!("{dup:?} is listed twice"));
            }
            let labels = ck.strings(s, p, "labels", false).unwrap_or_default();
            if !labels.is_empty() && labels.len() != values.len() {
                ck.bad(
                    path_of(p, "labels"),
                    "labels must have one label for each value",
                );
            }
            Kind::Enum { values, labels }
        }
        "list" if top => {
            let item = match s.get("item") {
                None => {
                    ck.bad(
                        path_of(p, "item"),
                        "a list needs item = \"<type>\" or item = { type = \"...\", ... }",
                    );
                    return None;
                }
                Some(Value::String(ty)) => {
                    let mut t = Table::new();
                    t.insert("type".to_string(), Value::String(ty.clone()));
                    parse_kind(ck, &t, &path_of(p, "item"), false)?
                }
                Some(Value::Table(t)) => {
                    let ip = path_of(p, "item");
                    ck.only(
                        t,
                        &ip,
                        &[
                            "type",
                            "min",
                            "max",
                            "pattern",
                            "min_len",
                            "max_len",
                            "values",
                            "labels",
                            "dir",
                            "must_exist",
                        ],
                    );
                    parse_kind(ck, t, &ip, false)?
                }
                Some(_) => {
                    ck.bad(path_of(p, "item"), "item is a type name or a table");
                    return None;
                }
            };
            let (min_items, max_items) = (
                ck.unsigned(s, p, "min_items"),
                ck.unsigned(s, p, "max_items"),
            );
            check_range(ck, p, "items", min_items, max_items);
            Kind::List {
                item: Box::new(item),
                min_items,
                max_items,
                unique: ck.boolean(s, p, "unique").unwrap_or(false),
            }
        }
        "path" => Kind::Path {
            dir: ck.boolean(s, p, "dir").unwrap_or(false),
            must_exist: ck.boolean(s, p, "must_exist").unwrap_or(false),
        },
        "model" => Kind::Model,
        other => {
            let kinds = if top {
                "bool, int, float, string, enum, list, path or model"
            } else {
                "bool, int, float, string, enum, path or model"
            };
            ck.bad(
                path_of(p, "type"),
                format!("type {other:?} must be {kinds}"),
            );
            return None;
        }
    };
    let allowed: &[&str] = match &kind {
        Kind::Bool | Kind::Model => &[],
        Kind::Int { .. } | Kind::Float { .. } => &["min", "max"],
        Kind::String { .. } => &["pattern", "min_len", "max_len"],
        Kind::Enum { .. } => &["values", "labels"],
        Kind::List { .. } => &["item", "min_items", "max_items", "unique"],
        Kind::Path { .. } => &["dir", "must_exist"],
    };
    for param in PARAMS
        .iter()
        .filter(|k| s.contains_key(**k) && !allowed.contains(k))
    {
        ck.bad(
            path_of(p, param),
            format!("{param} does not apply to a {} setting", kind.name()),
        );
    }
    Some(kind)
}

/// The parameters of a kind; each applies to some kinds only.
const PARAMS: &[&str] = &[
    "min",
    "max",
    "pattern",
    "min_len",
    "max_len",
    "values",
    "labels",
    "item",
    "min_items",
    "max_items",
    "unique",
    "dir",
    "must_exist",
];

/// Refuses a `min` above its `max`: no value could be valid.
fn check_range(ck: &mut Ck<'_>, p: &[String], what: &str, min: Option<u32>, max: Option<u32>) {
    if let (Some(a), Some(b)) = (min, max)
        && a > b
    {
        ck.bad(
            path_of(p, &format!("min_{what}")),
            format!("min_{what} is more than max_{what}"),
        );
    }
}

/// Whether `c` separates the names on a `--!` header line: a comma or
/// ASCII whitespace, as `scripts/registry.py` splits them. Any other
/// character, Unicode spaces too, is part of a name.
pub fn header_separator(c: char) -> bool {
    matches!(c, ',' | ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// A name on a `--!` header line, and where in its file: line and column
/// (from 1).
struct Named {
    name: String,
    line: u32,
    col: u32,
}

/// The names on the `--!` header lines of `code`: `(permissions,
/// programs)`. Linear in the length of `code`: columns are counted as the
/// names are read.
fn headers(code: &str) -> (Vec<Named>, Vec<Named>) {
    let mut perms = Vec::new();
    let mut runs = Vec::new();
    for (i, line) in code.lines().enumerate() {
        let Some(rest) = line.trim_start().strip_prefix("--!") else {
            continue;
        };
        let rest = rest.trim_start();
        let (list, rest) = if let Some(rest) = rest.strip_prefix("permissions:") {
            (&mut perms, rest)
        } else if let Some(rest) = rest.strip_prefix("run:") {
            (&mut runs, rest)
        } else {
            continue;
        };
        let line_no = u32::try_from(i + 1).unwrap_or(u32::MAX);
        // `rest` ends `line`; `column` is the character column (from 0) of
        // each piece's start. Each separator is one character.
        let mut column = line[..line.len() - rest.len()].chars().count();
        for word in rest.split(header_separator) {
            let start = column;
            column += word.chars().count() + 1;
            if word.is_empty() {
                continue;
            }
            list.push(Named {
                name: word.to_string(),
                line: line_no,
                col: u32::try_from(start + 1).unwrap_or(u32::MAX),
            });
        }
    }
    (perms, runs)
}

/// The message for a `run` entry that is not a [`program_name`].
fn not_a_program(program: &str) -> String {
    format!("{program:?} is not a program name: a bare name that starts with a letter, digit or _")
}

/// A schema-1 header warning at `at`, within [`MAX_PROBLEMS`].
fn warn_at(m: &mut Manifest, at: (&str, u32, u32), message: String) {
    if m.warnings.len() < MAX_PROBLEMS {
        let mut p = v1_warning(&m.name, message);
        p.at = Some((at.0.to_string(), at.1, at.2));
        m.warnings.push(p);
    }
}

/// Schema 1: `m`'s permissions are the `--!` headers of `scripts` (file,
/// code), read one at a time. A name the service registry does not back,
/// or a program that is not a bare name ([`program_name`]), is left out
/// with a warning at it.
fn v1_headers(m: &mut Manifest, scripts: impl IntoIterator<Item = (String, String)>) {
    // Each file name is kept once, shared by the names found in it.
    let mut files: Vec<String> = Vec::new();
    let mut perms: BTreeMap<String, (usize, u32, u32)> = BTreeMap::new();
    let mut runs: BTreeMap<String, (usize, u32, u32)> = BTreeMap::new();
    for (file, code) in scripts {
        let (p, r) = headers(&code);
        let f = files.len();
        files.push(file);
        for (into, named) in [(&mut perms, p), (&mut runs, r)] {
            for n in named {
                into.entry(n.name).or_insert((f, n.line, n.col));
            }
        }
    }
    let mut programs = Vec::new();
    for (program, (f, line, col)) in runs {
        if program_name(&program) {
            programs.push(program);
        } else {
            warn_at(m, (&files[f], line, col), not_a_program(&program));
        }
    }
    m.permissions = Permissions::default();
    for (perm, (f, line, col)) in perms {
        if let Some(message) = add_v1_permission(&mut m.permissions, &perm, &programs) {
            warn_at(m, (&files[f], line, col), message);
        }
    }
}

/// Every `*.luau` file of a folder, recursively, sorted.
fn luau_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                Ok(t) if t.is_file() && path.extension().is_some_and(|x| x == "luau") => {
                    out.push(path)
                }
                _ => {}
            }
        }
    }
    out.sort();
    out
}

/// Reads a plugin folder: its `plugin.toml` if it has one, else a schema-1
/// stub named after the folder. For schema 1 the permissions are the `--!`
/// headers of every `.luau` file in it (submodules too), as H7 has always
/// read them.
pub fn parse_dir(dir: &Path) -> Result<Manifest, Vec<Problem>> {
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = dir.join("plugin.toml");
    let mut m = match std::fs::read_to_string(&file) {
        Ok(text) => parse_as(&text, &file.to_string_lossy(), true)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !dir.join("init.luau").is_file() {
                return Err(vec![Problem::core(
                    &folder,
                    "manifest_invalid",
                    format!("{} has neither plugin.toml nor init.luau", dir.display()),
                )]);
            }
            if !legacy_name(&folder) || RESERVED.contains(&folder.as_str()) {
                return Err(vec![Problem::core(
                    &folder,
                    "manifest_invalid",
                    format!("the folder name {folder:?} is not a plugin name"),
                )]);
            }
            let mut m = blank(folder.clone());
            if !shaped_name(&folder) {
                m.warnings.push(
                    Problem::core(
                        &folder,
                        "name_legacy",
                        format!("the name {folder:?} is allowed only in schema 1"),
                    )
                    .with_level(Level::Warn),
                );
            }
            m
        }
        Err(e) => {
            return Err(vec![Problem::core(
                &folder,
                "manifest_invalid",
                format!("cannot read {}: {e}", file.display()),
            )]);
        }
    };
    if m.schema == 1 {
        // Lazily: one file's code is held at a time.
        let scripts = luau_files(dir).into_iter().filter_map(|f| {
            let code = std::fs::read_to_string(&f).ok()?;
            Some((f.to_string_lossy().into_owned(), code))
        });
        v1_headers(&mut m, scripts);
    }
    Ok(m)
}

/// A single-file script, `<name>.luau`: a schema-1 stub with its headers.
pub fn parse_loose(file: &Path) -> Result<Manifest, Vec<Problem>> {
    let name = file
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !legacy_name(&name) || RESERVED.contains(&name.as_str()) {
        return Err(vec![Problem::core(
            &name,
            "manifest_invalid",
            format!("{name:?} is not a plugin name"),
        )]);
    }
    let code = std::fs::read_to_string(file).map_err(|e| {
        vec![Problem::core(
            &name,
            "manifest_invalid",
            format!("cannot read {}: {e}", file.display()),
        )]
    })?;
    let mut m = blank(name.clone());
    if !shaped_name(&name) {
        m.warnings.push(
            Problem::core(
                &name,
                "name_legacy",
                format!("the name {name:?} is allowed only in schema 1"),
            )
            .with_level(Level::Warn),
        );
    }
    v1_headers(&mut m, [(file.to_string_lossy().into_owned(), code)]);
    Ok(m)
}

/// Calls a lazy plugin may not make when it loads, as text at the start of
/// a line (top level): they set something that lasts.
const LASTING: &[&str] = &[
    "h7.theme(",
    "h7.motion(",
    "h7.working_words(",
    "ctx.status(",
    "h7.key(\"idle\"",
    "h7.key('idle'",
];

/// For a lazy plugin, the top-level lines of `code` that make a lasting
/// call (`h7/lazy_lasting`): `(line, call)`. A static check; H7 checks
/// again when the plugin loads.
pub fn lazy_lasting(code: &str) -> Vec<(u32, String)> {
    (code.lines().enumerate())
        .filter(|(_, l)| !l.starts_with([' ', '\t']) && !l.starts_with("--"))
        .filter_map(|(i, l)| {
            let call = LASTING
                .iter()
                .find(|c| l.starts_with(**c) || l.contains(&format!("= {c}")))?;
            Some((
                u32::try_from(i + 1).unwrap_or(u32::MAX),
                call.trim_end_matches(['(', '"', '\'']).to_string(),
            ))
        })
        .collect()
}
