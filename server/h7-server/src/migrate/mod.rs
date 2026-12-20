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
//! move under `src/`, and a failure puts back what was there. With
//! `--out` the v1 folder is left alone.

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

    // The root modules, in a stable order, with their files.
    let mut sources: BTreeMap<String, (PathBuf, String)> = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_file()
            && is_luau(&path)
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            let src = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let stem = if stem.eq_ignore_ascii_case("init") {
                "init"
            } else {
                stem
            };
            if sources.contains_key(stem) {
                return Err(format!(
                    "{} has two {stem} modules: keep one",
                    dir.display()
                ));
            }
            sources.insert(stem.to_string(), (path, src));
        }
    }
    if !sources.contains_key("init") {
        return Err(format!("{} has no init.luau at its root", dir.display()));
    }
    let mut plugin = luau::Plugin {
        name: name.clone(),
        modules: sources.keys().filter(|m| *m != "init").cloned().collect(),
        settings: settings(&table),
        taken: Default::default(),
    };

    let mut found = luau::Found::default();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (module, (_, src)) in &sources {
        let (text, f) = luau::rewrite(src, &plugin).map_err(|e| format!("{module}.luau: {e}"))?;
        plugin.taken.extend(f.keys.keys().cloned());
        found.merge(f);
        files.insert(format!("src/{module}.luau"), text);
    }
    found.dependencies.remove(&name);
    let manifest = manifest::rewrite(&table, &found)?;
    let version = manifest
        .parse::<Table>()
        .ok()
        .and_then(|t| t.get("version").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    files.insert("plugin.toml".into(), manifest);

    let target = out.map_or_else(|| dir.to_path_buf(), Path::to_path_buf);
    let mut notes = Vec::new();
    let mut undo = Undo::default();
    if out.is_some() {
        let up = std::path::absolute(&target)
            .unwrap_or_else(|_| target.clone())
            .components()
            .any(|c| c == std::path::Component::ParentDir);
        if up {
            return Err(format!("{}: give --out without ..", target.display()));
        }
        if canonical(&target).starts_with(canonical(dir)) {
            return Err(format!(
                "{} is inside {}: pick a folder outside the plugin",
                target.display(),
                dir.display()
            ));
        }
        if target.exists()
            && fs::read_dir(&target)
                .map(|mut d| d.next().is_some())
                .unwrap_or(true)
        {
            return Err(format!("{} is not empty", target.display()));
        }
        undo.out = Some((target.clone(), target.exists()));
        let copied = copy_other_files(dir, &target, true);
        if let Err(e) = copied {
            undo.roll_back();
            return Err(e);
        }
    } else if dir.join("src").exists() {
        return Err(format!("{} already has a src folder", dir.display()));
    }
    // A doc that is there but cannot be read (not UTF-8) is left alone.
    let existing = |file: &str| match fs::read_to_string(target.join(file)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    match existing("CHANGELOG.md") {
        Ok(text) => {
            files.insert(
                "CHANGELOG.md".into(),
                changelog(text.as_deref(), &name, &version),
            );
        }
        Err(e) => notes.push(Todo {
            file: "CHANGELOG.md".into(),
            line: 1,
            text: format!("cannot read it ({e}): add the {version} entry by hand"),
        }),
    }
    if let Ok(None) = existing("README.md") {
        files.insert("README.md".into(), readme(&name, &table, &found));
    }
    if !target.join("tests").exists() {
        files.insert("tests/basic.spec.luau".into(), SPEC_STUB.into());
    }

    // plugin.toml last: it is what marks the folder as migrated. Any
    // failure puts back what was there.
    let written = (|| {
        for (file, text) in files.iter().filter(|(f, _)| *f != "plugin.toml") {
            undo.write(&target.join(file), text)?;
        }
        if out.is_none() {
            for (path, _) in sources.values() {
                undo.remove(path)?;
            }
        }
        undo.write(&target.join("plugin.toml"), &files["plugin.toml"])
    })();
    if let Err(e) = written {
        undo.roll_back();
        return Err(e);
    }

    let mut todos: Vec<Todo> = files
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
    todos.extend(notes);
    Ok(Report {
        name,
        out: target,
        todos,
    })
}

fn is_luau(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("luau"))
}

/// `path` with its symlinks and `..` resolved, as far as it exists.
fn canonical(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut rest = Vec::new();
    let mut at = path.as_path();
    loop {
        if let Ok(found) = at.canonicalize() {
            return rest.iter().rev().fold(found, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent;
            }
            _ => return path,
        }
    }
}

/// What a migration wrote or removed, to put back on failure.
#[derive(Default)]
struct Undo {
    /// Files written or removed, with what was there before.
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
    /// Folders made, outermost first.
    dirs: Vec<PathBuf>,
    /// With `--out`: the target, and whether it was there (empty) before.
    out: Option<(PathBuf, bool)>,
}

impl Undo {
    fn write(&mut self, path: &Path, text: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let mut made = Vec::new();
            let mut at = Some(parent);
            while let Some(p) = at.filter(|p| !p.exists()) {
                made.push(p.to_path_buf());
                at = p.parent();
            }
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            self.dirs.extend(made.into_iter().rev());
        }
        let before = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        self.files.push((path.to_path_buf(), before));
        fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    fn remove(&mut self, path: &Path) -> Result<(), String> {
        let before = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        self.files.push((path.to_path_buf(), Some(before)));
        fs::remove_file(path).map_err(|e| format!("cannot remove {}: {e}", path.display()))
    }

    /// Best effort: each step is tried even when one fails.
    fn roll_back(&mut self) {
        for (path, before) in self.files.drain(..).rev() {
            let _ = match before {
                Some(bytes) => fs::write(&path, bytes),
                None => fs::remove_file(&path),
            };
        }
        for dir in self.dirs.drain(..).rev() {
            let _ = fs::remove_dir_all(&dir);
        }
        match self.out.take() {
            Some((target, true)) => {
                for entry in fs::read_dir(&target).into_iter().flatten().flatten() {
                    let path = entry.path();
                    let _ = if path.is_dir() {
                        fs::remove_dir_all(&path)
                    } else {
                        fs::remove_file(&path)
                    };
                }
            }
            Some((target, false)) => {
                let _ = fs::remove_dir_all(&target);
            }
            None => {}
        }
    }
}

/// Declared settings: their types, and whether they are secret or
/// optional.
fn settings(table: &Table) -> BTreeMap<String, luau::Setting> {
    let Some(Value::Table(settings)) = table.get("settings") else {
        return BTreeMap::new();
    };
    let flag = |v: &Value, key: &str| v.get(key).and_then(Value::as_bool).unwrap_or(false);
    settings
        .iter()
        .map(|(k, v)| {
            let kind = v.get("type").and_then(Value::as_str).unwrap_or("string");
            let setting = luau::Setting {
                kind: kind.to_string(),
                secret: flag(v, "secret"),
                optional: flag(v, "optional"),
            };
            (k.clone(), setting)
        })
        .collect()
}

/// With `--out`: what is not code or the manifest goes along unchanged.
/// Only the root's `.luau` files and `plugin.toml` are rewritten; nested
/// ones (tests, assets) are copied.
fn copy_other_files(dir: &Path, target: &Path, root: bool) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_name().unwrap_or_default();
        if root && path.is_file() && (is_luau(&path) || name == "plugin.toml") {
            continue;
        }
        if path.is_dir() {
            copy_other_files(&path, &target.join(name), false)?;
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
            Some(at) => format!("{}{entry}{}", &text[..at + 1], &text[at + 1..]),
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
