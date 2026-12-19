//! `h7-server plugin-migrate [--out <dir>] [dir]` (`h7 plugin migrate`):
//! the v1 -> v2 codemod of the design spec §20.2.
//!
//! It does the mechanical part: the fixed layout (`src/init.luau`, a spec
//! stub, README and CHANGELOG), a schema 3 manifest with `[services]`,
//! and the v1 calls that have a direct v2 form. Everything else is marked
//! `-- TODO(migrate): ...` (`# TODO(migrate): ...` in the manifest), and
//! printed by file and line. The result does not pass `h7 plugin check`
//! until the TODOs are done.
//!
//! Without `--out` the folder is changed in place: the root `.luau` files
//! move under `src/`. With `--out` the v1 folder is left alone.

mod luau;
mod manifest;
mod scan;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use toml::{Table, Value};

pub use luau::TODO;

const USAGE: &str = "usage: h7-server plugin-migrate [--out <dir>] [dir]";

/// The parser recurses; a deep v1 file must not overflow the main stack.
const STACK: usize = 64 * 1024 * 1024;

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut args = args;
    while let Some(arg) = args.next() {
        if arg == "--out" {
            match args.next() {
                Some(o) if out.is_none() => out = Some(o.into()),
                _ => return usage(),
            }
        } else if arg.to_string_lossy().starts_with('-') || dir.is_some() {
            return usage();
        } else {
            dir = Some(arg.into());
        }
    }
    let dir = dir.unwrap_or_else(|| ".".into());
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    let done = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || migrate(&dir, out.as_deref()))
        .map_err(|e| e.to_string())
        .and_then(|t| t.join().map_err(|_| "the codemod panicked".to_string()));
    match done {
        Ok(Ok(report)) => {
            for todo in &report.todos {
                println!("{}:{}: {}", todo.file, todo.line, todo.text);
            }
            println!(
                "migrated {} to {}: {} TODO(migrate) to finish by hand",
                report.name,
                report.out.display(),
                report.todos.len()
            );
            ExitCode::SUCCESS
        }
        Ok(Err(e)) | Err(e) => {
            eprintln!("h7-server plugin-migrate: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

#[derive(Debug)]
pub struct Report {
    pub name: String,
    pub out: PathBuf,
    pub todos: Vec<Todo>,
}

#[derive(Debug)]
pub struct Todo {
    /// Relative to the plugin folder, with `/`.
    pub file: String,
    pub line: usize,
    pub text: String,
}

/// Migrates the v1 plugin in `dir`, into `out` or in place.
pub fn migrate(dir: &Path, out: Option<&Path>) -> Result<Report, String> {
    let manifest_path = dir.join("plugin.toml");
    let manifest_src = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let table: Table = manifest_src
        .parse()
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let schema = table.get("schema").and_then(Value::as_integer).unwrap_or(1);
    if schema >= 3 {
        return Err(format!(
            "{} is already a v2 plugin (schema {schema})",
            dir.display()
        ));
    }
    let name = table
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{}: no name", manifest_path.display()))?
        .to_string();
    if !dir.join("init.luau").is_file() {
        return Err(format!("{} has no init.luau at its root", dir.display()));
    }

    // The root modules, in a stable order.
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_file()
            && path.extension().is_some_and(|e| e == "luau")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            let src = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            sources.insert(stem.to_string(), src);
        }
    }
    let plugin = luau::Plugin {
        name: name.clone(),
        modules: sources.keys().filter(|m| *m != "init").cloned().collect(),
        settings: settings(&table),
    };

    let mut found = luau::Found::default();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (module, src) in &sources {
        let (text, f) = luau::rewrite(src, &plugin).map_err(|e| format!("{module}.luau: {e}"))?;
        found.services.extend(f.services);
        found.commands.extend(f.commands);
        found.keys.extend(f.keys);
        found.dependencies.extend(f.dependencies);
        found.store |= f.store;
        found.permissions.extend(f.permissions);
        found.programs.extend(f.programs);
        files.insert(format!("src/{module}.luau"), text);
    }
    found.dependencies.remove(&name);
    let manifest = manifest::rewrite(&manifest_src, &table, &found);
    let version = manifest
        .parse::<Table>()
        .ok()
        .and_then(|t| t.get("version").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    files.insert("plugin.toml".into(), manifest);

    let target = out.map_or_else(|| dir.to_path_buf(), Path::to_path_buf);
    if out.is_some() {
        if target.exists()
            && fs::read_dir(&target)
                .map(|mut d| d.next().is_some())
                .unwrap_or(true)
        {
            return Err(format!("{} is not empty", target.display()));
        }
        copy_other_files(dir, &target)?;
    } else if dir.join("src").exists() {
        return Err(format!("{} already has a src folder", dir.display()));
    }
    let existing = |file: &str| fs::read_to_string(target.join(file)).ok();
    files.insert(
        "CHANGELOG.md".into(),
        changelog(existing("CHANGELOG.md").as_deref(), &name, &version),
    );
    if existing("README.md").is_none() {
        files.insert("README.md".into(), readme(&name, &table, &found));
    }
    if !target.join("tests").exists() {
        files.insert("tests/basic.spec.luau".into(), SPEC_STUB.into());
    }

    for (file, text) in &files {
        let path = target.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    if out.is_none() {
        for module in sources.keys() {
            let old = dir.join(format!("{module}.luau"));
            fs::remove_file(&old).map_err(|e| format!("cannot remove {}: {e}", old.display()))?;
        }
    }

    let todos = files
        .iter()
        .flat_map(|(file, text)| {
            text.lines().enumerate().filter_map(move |(i, line)| {
                let at = line.find(TODO)?;
                Some(Todo {
                    file: file.clone(),
                    line: i + 1,
                    text: line[at + TODO.len()..].trim().to_string(),
                })
            })
        })
        .collect();
    Ok(Report {
        name,
        out: target,
        todos,
    })
}

/// Declared settings and their types.
fn settings(table: &Table) -> BTreeMap<String, String> {
    let Some(Value::Table(settings)) = table.get("settings") else {
        return BTreeMap::new();
    };
    settings
        .iter()
        .map(|(k, v)| {
            let kind = v.get("type").and_then(Value::as_str).unwrap_or("string");
            (k.clone(), kind.to_string())
        })
        .collect()
}

/// With `--out`: what is not code or the manifest goes along unchanged.
fn copy_other_files(dir: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_name().unwrap_or_default();
        if path.extension().is_some_and(|e| e == "luau") || name == "plugin.toml" {
            continue;
        }
        if path.is_dir() {
            copy_other_files(&path, &target.join(name))?;
        } else {
            fs::copy(&path, target.join(name))
                .map_err(|e| format!("cannot copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// The existing changelog with an entry for the new version on top, or a
/// new one.
fn changelog(existing: Option<&str>, name: &str, version: &str) -> String {
    let entry = format!("## {version}\n\n- Plugin API v2 (`h7 plugin migrate`).\n\n");
    match existing {
        Some(text) => match text.find("\n## ") {
            Some(at) => format!("{}\n{entry}{}", &text[..at + 1], &text[at + 1..]),
            None => format!("{}\n\n{entry}", text.trim_end()),
        },
        None => format!("# {name}\n\n{entry}"),
    }
}

fn readme(name: &str, table: &Table, found: &luau::Found) -> String {
    let description = table
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut out = format!("# {name}\n\n{description}\n");
    if !found.commands.is_empty() {
        out.push_str("\n## Commands\n\n");
        for (command, d) in &found.commands {
            out.push_str(&format!("- `/{command}`: {d}\n"));
        }
    }
    if !found.keys.is_empty() {
        out.push_str("\n## Keys\n\n");
        for (keys, d) in found.keys.values() {
            out.push_str(&format!("- `{keys}`: {d}\n"));
        }
    }
    out.push_str(&format!(
        "\n<!-- {TODO} describe what it does, its settings and keys, with a screenshot from assets/ -->\n"
    ));
    out
}

const SPEC_STUB: &str = "--!strict
-- TODO(migrate): test what the plugin does (h7 plugin test runs this file).

describe(\"the plugin\", function()
\tit(\"loads\", function()
\t\texpect(true):toBe(true)
\tend)
end)
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_gets_an_entry_on_top() {
        assert_eq!(
            changelog(Some("# demo\n\n## 0.4.0\n\n- Old.\n"), "demo", "0.5.0"),
            "# demo\n\n## 0.5.0\n\n- Plugin API v2 (`h7 plugin migrate`).\n\n## 0.4.0\n\n- Old.\n"
        );
        assert_eq!(
            changelog(None, "demo", "0.5.0"),
            "# demo\n\n## 0.5.0\n\n- Plugin API v2 (`h7 plugin migrate`).\n\n"
        );
    }
}
