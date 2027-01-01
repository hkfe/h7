//! Schema 1, read leniently.

use h7_errors::codes;

use super::ck::Ck;
use super::names::program_name;
use super::{blank, check_name};
use crate::manifest::problem::{Problem, Severity};
use crate::manifest::services;
use crate::manifest::{Dep, Listed, Manifest, Permissions};

/// Schema 1: `name` (required), `version`, `description`, `author`,
/// `requires`, `min_h7`, `permissions`, `run`, `default`. Other keys are
/// ignored; wrong values are warnings.
pub(super) fn v1(ck: &mut Ck<'_>) -> Option<Manifest> {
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
pub(super) fn add_v1_permission(
    perms: &mut Permissions,
    name: &str,
    programs: &[String],
) -> Option<String> {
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
pub(super) fn v1_warning(name: &str, message: String) -> Problem {
    Problem::core(name, codes::MANIFEST_INVALID, message).with_level(Severity::Warn)
}

/// The message for a `run` entry that is not a [`program_name`].
pub(super) fn not_a_program(program: &str) -> String {
    format!("{program:?} is not a program name: a bare name that starts with a letter, digit or _")
}
