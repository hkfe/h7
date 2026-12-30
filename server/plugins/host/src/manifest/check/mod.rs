//! `h7 plugin check` for a schema-3 plugin folder, past its manifest: the
//! fixed layout (spec §13.1), the H7 lints, strict mode and the docs
//! check (spec §13.2). Types, style and lint by the Luau tools run in h7-server
//! (`plugin_cmd.rs`).

mod api;
mod code;
mod docs;
mod layout;
mod lex;
mod strict;

use std::path::Path;

use h7_errors::codes;

use crate::manifest::Manifest;
use crate::manifest::problem::Problem;

/// Every layout, lint and docs problem of the schema-3 plugin in `dir`, whose
/// manifest is `m`. Code problems name files relative to `dir`
/// (`src/init.luau`).
pub(crate) fn check_plugin(dir: &Path, m: &Manifest) -> Vec<Problem> {
    let mut out = layout::check(dir, m);
    out.extend(docs::check(dir, m));
    out.extend(strict::check(dir, m));
    let mut lints = code::Lints::new(m);
    for (rel, path) in sources(dir) {
        match std::fs::read_to_string(&path) {
            Ok(text) => lints.file(&rel, &text),
            Err(e) => out.push(Problem::core(
                &m.name,
                codes::legacy::LAYOUT,
                format!("cannot read {rel} as UTF-8 text: {e}"),
            )),
        }
    }
    out.extend(lints.finish());
    out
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
