//! Plugin folders and single-file scripts.

use std::collections::BTreeMap;
use std::path::Path;

use super::names::{legacy_name, program_name, shaped_name};
use super::v1::{add_v1_permission, not_a_program, v1_warning};
use super::{MAX_PROBLEMS, blank, parse_as};
use crate::problem::{Level, Problem};
use crate::{Manifest, Permissions, RESERVED};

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
    read_dir_as(dir, false)
}

/// [`parse_dir`] as if H7 served the Tools service, which this version
/// does not (see [`super::parse_serving_tools`]). Only for tests of the
/// Tools host until the service is served.
#[doc(hidden)]
pub fn parse_dir_serving_tools(dir: &Path) -> Result<Manifest, Vec<Problem>> {
    read_dir_as(dir, true)
}

/// [`parse_dir`]; with `serve_tools`, a schema-3 manifest may declare tools.
fn read_dir_as(dir: &Path, serve_tools: bool) -> Result<Manifest, Vec<Problem>> {
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = dir.join("plugin.toml");
    let mut m = match std::fs::read_to_string(&file) {
        Ok(text) => parse_as(&text, &file.to_string_lossy(), true, serve_tools)?,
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
