//! Plugin folders and single-file scripts.

use std::collections::BTreeSet;
use std::path::Path;

use super::names::{legacy_name, shaped_name};
use super::v1::add_v1_permission;
use super::{blank, parse};
use crate::problem::{Level, Problem};
use crate::{Manifest, Permissions, RESERVED};

/// The `--!` header lines of a script: `(permissions, programs)`.
fn headers(code: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut perms = BTreeSet::new();
    let mut runs = BTreeSet::new();
    for line in code.lines().filter_map(|l| l.trim().strip_prefix("--!")) {
        let line = line.trim();
        let (set, rest) = if let Some(rest) = line.strip_prefix("permissions:") {
            (&mut perms, rest)
        } else if let Some(rest) = line.strip_prefix("run:") {
            (&mut runs, rest)
        } else {
            continue;
        };
        set.extend(
            rest.split([',', ' '])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(String::from),
        );
    }
    (perms, runs)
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
        Ok(text) => parse(&text, &file.to_string_lossy())?,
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
        let mut perms = BTreeSet::new();
        let mut runs = BTreeSet::new();
        for f in luau_files(dir) {
            if let Ok(code) = std::fs::read_to_string(&f) {
                let (p, r) = headers(&code);
                perms.extend(p);
                runs.extend(r);
            }
        }
        let runs: Vec<String> = runs.into_iter().collect();
        m.permissions = Permissions::default();
        for perm in &perms {
            add_v1_permission(&mut m.permissions, perm, &runs);
        }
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
    let (perms, runs) = headers(&code);
    let runs: Vec<String> = runs.into_iter().collect();
    for perm in &perms {
        add_v1_permission(&mut m.permissions, perm, &runs);
    }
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
