//! `h7 plugin check` for a schema-3 plugin folder, past its manifest: the
//! fixed layout (spec §13.1), the H7 lints, strict mode, the docs
//! check (spec §13.2), what a provider of a named interface must have
//! (plugin API v3 13.2) and the code passes (error codes spec 8.5).
//! Types, style and lint by the Luau tools run in h7-server
//! (`plugin_cmd.rs`).

mod api;
mod code;
mod code_passes;
mod docs;
mod interfaces;
mod layout;
mod lex;
mod strict;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use h7_errors::codes;
use semver::Version;

use crate::manifest::Manifest;
use crate::manifest::problem::{Problem, Severity};

/// From this H7 on, a parked capability (a parked call) fails the check;
/// before it, it is a warning (contract spec 7.6, decision 13). `[tools]`
/// is no longer parked (plugin API v3 14.1).
pub const PARKED_REFUSES_FROM: Version = Version::new(0, 7, 0);

/// How a parked capability shows on H7 `h7`: a warning before
/// [`PARKED_REFUSES_FROM`], an error from it on. A `-dev` build counts as
/// its release.
pub fn parked_level(h7: &Version) -> Severity {
    if crate::manifest::cmp_release(h7, &PARKED_REFUSES_FROM).is_lt() {
        Severity::Warn
    } else {
        Severity::Error
    }
}

/// This build's H7 version.
fn this_h7() -> Version {
    // The workspace version is always semver; Cargo refuses anything else.
    Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version::new(0, 0, 0))
}

/// Every layout, lint, docs and code-pass problem of the schema-3 plugin in
/// `dir`, whose manifest is `m`. Code problems name files relative to `dir`
/// (`src/init.luau`).
pub(crate) fn check_plugin(dir: &Path, m: &Manifest) -> Vec<Problem> {
    let mut out = layout::check(dir, m);
    out.extend(docs::check(dir, m));
    out.extend(strict::check(dir, m));
    out.extend(loosens(m));
    let mut lints = code::Lints::new(m);
    let mut passes = code_passes::Passes::new(dir, m);
    for (rel, path) in sources(dir) {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                lints.file(&rel, &text);
                passes.file(&rel, &text);
            }
            Err(e) => out.push(Problem::core(
                &m.name,
                codes::CHECK_LAYOUT,
                format!("cannot read {rel} as UTF-8 text: {e}"),
            )),
        }
    }
    // What it provides needs what the code makes (plugin API v3 13.2).
    out.extend(interfaces::check(dir, m, lints.mounts().as_ref()));
    out.extend(lints.finish());
    out.extend(passes.finish());
    out
}

/// The words that make a setting look like it widens what the plugin does.
const LOOSE_WORDS: [&str; 3] = ["allow", "skip", "bypass"];

/// A warning for each setting whose name, title or help says allow, skip
/// or bypass and that does not say `loosens` (plugin API v3 spec 11.1). A
/// folder never sets a `loosens` setting; `loosens = false` silences it.
pub(crate) fn loosens(m: &Manifest) -> Vec<Problem> {
    let mut out = Vec::new();
    for s in m.settings.iter().filter(|s| s.loosens.is_none()) {
        let text = [
            Some(s.key.as_str()),
            Some(s.title.as_str()),
            s.help.as_deref(),
        ];
        let loose = text.into_iter().flatten().any(|t| {
            t.to_lowercase()
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|w| LOOSE_WORDS.iter().any(|l| w.starts_with(l)))
        });
        if loose {
            out.push(
                Problem::core(
                    &m.name,
                    codes::CHECK_LINT,
                    format!(
                        "setting {} reads like it widens what the plugin does: add loosens = true \
                         so a folder cannot set it, or loosens = false if it does not",
                        s.key
                    ),
                )
                .with_key(vec!["settings".into(), s.key.clone(), "loosens".into()])
                .with_level(Severity::Warn),
            );
        }
    }
    out
}

/// The scopes the code of the plugin in `dir` (manifest `m`) calls for
/// that its `[services]` does not list, by service key. `h7-server plugin
/// migrate` adds them (contract spec 7.7). Only static calls on a schema
/// service's handle count, as in the check.
pub fn scopes_to_add(dir: &Path, m: &Manifest) -> BTreeMap<String, BTreeSet<String>> {
    let mut lints = code::Lints::new(m);
    for (rel, path) in sources(dir) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            lints.file(&rel, &text);
        }
    }
    lints.missing_scopes()
}

/// The schema calls the code of the plugin in `dir` (manifest `m`) names
/// on a schema service's handle, as `(service, call)`: the calls the check
/// judges against the grant. The test that holds the check to the host
/// makes each of them once (`check_equals_start` in h7-server).
pub fn static_calls(dir: &Path, m: &Manifest) -> BTreeSet<(&'static str, &'static str)> {
    let mut lints = code::Lints::new(m);
    for (rel, path) in sources(dir) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            lints.file(&rel, &text);
        }
    }
    lints.calls()
}

/// The plain `src/*.luau` files the lints read, sorted: `(relative path,
/// path)`. A file over [`layout::MAX_SOURCE`] or with a name outside
/// [`layout::module_name`] is left out; the layout check reports it.
fn sources(dir: &Path) -> Vec<(String, std::path::PathBuf)> {
    let src = dir.join("src");
    // A linked `src` is a layout problem; never read through it.
    if !std::fs::symlink_metadata(&src).is_ok_and(|meta| meta.is_dir()) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&src) else {
        return Vec::new();
    };
    let mut out: Vec<_> = entries
        .flatten()
        .filter(|e| {
            std::fs::symlink_metadata(e.path())
                .is_ok_and(|meta| meta.is_file() && meta.len() <= layout::MAX_SOURCE)
        })
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| layout::module_name(name))
        .map(|(name, path)| (format!("src/{name}"), path))
        .collect();
    out.sort();
    out
}
