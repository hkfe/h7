//! Schema 1, read leniently.

use super::ck::Ck;
use super::{blank, check_name};
use crate::{Dep, Listed, Manifest, Permissions};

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
    for perm in ck.strings(t, &[], "permissions", false).unwrap_or_default() {
        add_v1_permission(&mut m.permissions, &perm, &[]);
    }
    if let Some(programs) = ck.strings(t, &[], "run", false)
        && let Some(run) = &mut m.permissions.run
    {
        run.items = programs;
    }
    Some(m)
}

pub(super) fn add_v1_permission(perms: &mut Permissions, name: &str, programs: &[String]) {
    match name {
        "run" => {
            let run = perms.run.get_or_insert(Listed {
                items: Vec::new(),
                why: None,
            });
            for p in programs {
                if !run.items.contains(p) {
                    run.items.push(p.clone());
                }
            }
        }
        "network" => {}
        other => {
            perms.simple.insert(other.to_string(), None);
        }
    }
}
