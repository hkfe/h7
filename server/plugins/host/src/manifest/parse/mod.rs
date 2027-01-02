//! Reading `plugin.toml`: schemas 4, 3 and 2 strictly, schema 1 leniently.
//! Schema 4 is plugin API 3; schema 3 is plugin API 2, read so that
//! `plugin check` and `plugin migrate` can say what to change.

use std::collections::BTreeMap;

use h7_errors::codes;
use toml::Value;

use crate::manifest::doc::Doc;
use crate::manifest::problem::{Problem, Severity};
use crate::manifest::{H7Req, Load, Manifest, Permissions, RESERVED, Runs};

/// A key path, from string slices.
macro_rules! path {
    ($($part:expr),* $(,)?) => { vec![$(String::from($part)),*] };
}

mod ck;
mod dir;
mod names;
pub(crate) mod services;
mod setting;
mod v1;
mod v2;
mod v3;

use ck::Ck;
pub use dir::{header_separator, lazy_lasting, parse_dir, parse_loose};
use names::{device_name, legacy_name, shaped_name};
pub use names::{interface_name, program_name, valid_name};

/// The largest `plugin.toml` read.
const MAX_MANIFEST: usize = 256 << 10;
/// The most problems one manifest reports.
const MAX_PROBLEMS: usize = 100;

/// Reads one `plugin.toml`. `file` names it in problems. Schema 1 (no
/// `schema` key) is read leniently; schemas 2, 3 and 4 strictly.
pub fn parse(text: &str, file: &str) -> Result<crate::manifest::Manifest, Vec<Problem>> {
    parse_as(text, file, false)
}

/// [`parse`]; with `headers_rule`, a schema-1 `permissions` list is only
/// checked for its shape ([`parse_dir`] reads the headers instead).
fn parse_as(text: &str, file: &str, headers_rule: bool) -> Result<Manifest, Vec<Problem>> {
    if text.len() > MAX_MANIFEST {
        return Err(vec![Problem::core(
            "",
            codes::MANIFEST_INVALID,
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
                codes::MANIFEST_INVALID,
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
        Some(Value::Integer(4)) => 4,
        Some(other) => {
            ck.bad(
                path!["schema"],
                format!("schema {other} is not one this H7 reads (1 to 4); update H7"),
            );
            return Err(ck.problems);
        }
    };
    let manifest = match schema {
        1 => {
            ck.lenient = true;
            v1::v1(&mut ck)
        }
        2 => v2::v2(&mut ck),
        3 => v3::v3(&mut ck, false),
        _ => v3::v3(&mut ck, true),
    };
    finish(manifest, ck.problems)
}

fn finish(manifest: Option<Manifest>, problems: Vec<Problem>) -> Result<Manifest, Vec<Problem>> {
    match manifest {
        Some(mut m) if !problems.iter().any(|p| p.level == Severity::Error) => {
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
                .filter(|p| p.level == Severity::Error)
                .collect();
            if problems.is_empty() {
                problems.push(Problem::core(
                    "",
                    codes::MANIFEST_INVALID,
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
        runs: Runs::Home,
        name,
        version: semver::Version::new(0, 0, 0),
        description: String::new(),
        authors: Vec::new(),
        license: None,
        repository: None,
        keywords: Vec::new(),
        categories: Vec::new(),
        changelog: None,
        default: false,
        h7: H7Req {
            api: api_v1(),
            min: None,
        },
        dependencies: BTreeMap::new(),
        conflicts: BTreeMap::new(),
        permissions: Permissions::default(),
        services: BTreeMap::new(),
        load: Load::default(),
        commands: BTreeMap::new(),
        keys: BTreeMap::new(),
        tools: BTreeMap::new(),
        hooks: BTreeMap::new(),
        schedule: BTreeMap::new(),
        context: BTreeMap::new(),
        provides: BTreeMap::new(),
        uses: BTreeMap::new(),
        settings: Vec::new(),
        errors: BTreeMap::new(),
        exports: None,
        storage: None,
        events: BTreeMap::new(),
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
    if device_name(&name) {
        ck.lenient = false;
        ck.bad(
            path!["name"],
            format!("the name {name:?} is a Windows device name, which cannot be a folder; choose another"),
        );
        ck.lenient = legacy;
        return None;
    }
    if shaped_name(&name) {
        return Some(name);
    }
    if legacy && legacy_name(&name) {
        ck.warn(codes::MANIFEST_NAME_LEGACY, path!["name"], format!("the name {name:?} is allowed only in schema 1; schema 2 names are lowercase letters, digits and dashes"));
        return Some(name);
    }
    ck.lenient = false;
    ck.bad(path!["name"], format!("the name {name:?} must be lowercase letters, digits and dashes, start with a letter, and be at most 40 long"));
    ck.lenient = legacy;
    None
}
