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
    // The folder as typed names a manifestless plugin, as v1 loaded it
    // (a link's own name, on every OS); the resolved one is where it is.
    let typed = lexical(
        PathBuf::new(),
        &std::path::absolute(&dir).unwrap_or_else(|_| dir.clone()),
    );
    let dir = resolve(&dir);
    let out = out.as_deref().map(resolve);
    let done = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || migrate_named(&dir, &typed, out.as_deref()))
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

/// Migrates the v1 plugin in `dir`, into `out` or in place (the command
/// goes through [`migrate_named`]).
#[cfg(test)]
pub fn migrate(dir: &Path, out: Option<&Path>) -> Result<Report, String> {
    migrate_named(dir, dir, out)
}

/// [`migrate`], with `typed` the folder as the user named it: a plugin
/// with no manifest takes that folder's name.
fn migrate_named(dir: &Path, typed: &Path, out: Option<&Path>) -> Result<Report, String> {
    let manifest_path = dir.join("plugin.toml");
    let table: Table = match fs::read_to_string(&manifest_path) {
        Ok(text) => text
            .parse()
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?,
        // As v1 read it: a folder with only an init.luau is a schema 1
        // plugin named after the folder.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let folder = real_name(typed).unwrap_or_default();
            if folder.is_empty() {
                return Err(format!("{} has no plugin.toml", dir.display()));
            }
            let mut t = Table::new();
            t.insert("name".into(), Value::from(folder.as_str()));
            t
        }
        Err(e) => return Err(format!("cannot read {}: {e}", manifest_path.display())),
    };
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
        segments: 0,
        init: false,
    };

    let mut found = luau::Found::default();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for (module, (_, src)) in &sources {
        plugin.init = module == "init";
        let (text, f) = luau::rewrite(src, &plugin).map_err(|e| format!("{module}.luau: {e}"))?;
        plugin.taken.extend(f.keys.keys().cloned());
        plugin.segments += f.segments;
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
    // The changelog must not land on a file the migration writes or
    // moves (`changelog = "src/init.luau"`, "plugin.toml", "init.luau"),
    // whatever the case.
    let clash = |file: &str| {
        let file = file.to_lowercase();
        (files.keys().map(|f| f.to_lowercase()))
            .chain(
                sources
                    .values()
                    .filter_map(|(p, _)| Some(p.file_name()?.to_string_lossy().to_lowercase())),
            )
            .chain(["readme.md".to_string()])
            .any(|f| f == file)
            || is_luau(Path::new(&file))
    };
    let declared = changelog_path(&table);
    if clash(&declared) {
        return Err(format!(
            "plugin.toml: changelog = \"{declared}\" names a file the migration writes or moves: point it at a Markdown file (CHANGELOG.md) and migrate again"
        ));
    }

    let target = out.map_or_else(|| dir.to_path_buf(), Path::to_path_buf);
    let mut notes = Vec::new();
    let mut undo = Undo::default();
    // A v1 src folder would be copied, or mixed with the migrated one.
    if dir.join("src").exists() {
        return Err(format!("{} already has a src folder", dir.display()));
    }
    if let Some(link) = folder_link(dir) {
        let what = if fs::metadata(&link).is_err() {
            "is a broken link"
        } else {
            "links to a folder"
        };
        return Err(format!(
            "{} {what}: replace the link with a copy, or remove it, and migrate again",
            link.display()
        ));
    }
    if out.is_some() {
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
        let existed = target.exists();
        fs::create_dir_all(&target)
            .map_err(|e| format!("cannot create {}: {e}", target.display()))?;
        claim(&target)?;
        undo.out = Some((target.clone(), existed));
        let copied = copy_other_files(dir, &target, true);
        if let Err(e) = copied {
            let _ = undo.roll_back();
            return Err(e);
        }
    } else {
        claim(&target)?;
        undo.dirs.push(target.join("src"));
    }
    // A doc is found whatever its case (readme.md); one that is there but
    // cannot be read (not UTF-8) is left alone.
    let existing = |file: &str| -> (String, std::io::Result<Option<String>>) {
        let (sub, base) = file.rsplit_once('/').unwrap_or(("", file));
        let folder = target.join(sub);
        let found = (fs::read_dir(&folder).into_iter().flatten().flatten())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.eq_ignore_ascii_case(base))
            .min();
        match found {
            Some(real) => {
                let text = fs::read_to_string(folder.join(&real)).map(Some);
                let file = if sub.is_empty() {
                    real
                } else {
                    format!("{sub}/{real}")
                };
                (file, text)
            }
            None => (file.to_string(), Ok(None)),
        }
    };
    match existing(&declared) {
        (file, Ok(text)) => {
            files.insert(file, changelog(text.as_deref(), &name, &version));
        }
        (file, Err(e)) => notes.push(Todo {
            file,
            line: 1,
            text: format!("cannot read it ({e}): add the {version} entry by hand"),
        }),
    }
    if let (file, Ok(None)) = existing("README.md") {
        files.insert(file, readme(&name, &table, &found));
    }
    if !has_spec(&target.join("tests")) {
        files.insert(
            format!("tests/{}", stub_name(&target.join("tests"))),
            SPEC_STUB.into(),
        );
    }
    if dir.join(".h7-types").is_dir() {
        notes.push(Todo {
            file: ".h7-types".into(),
            line: 1,
            text: "the v1 editor types: refresh them (h7 plugin types) or delete the folder".into(),
        });
    }
    for file in nested_luau(dir, dir) {
        let text = if file.starts_with("tests/") {
            "a v1 test: port it to the v2 test API (describe, it, expect; no h7test)"
        } else {
            "a nested v1 file, copied as it was: migrate its h7 calls and add --!strict by hand"
        };
        notes.push(Todo {
            file,
            line: 1,
            text: text.into(),
        });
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
        return Err(match undo.roll_back() {
            Ok(()) => e,
            Err(kept) => format!("{e}; putting the folder back failed too: {kept}"),
        });
    }
    undo.commit();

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

/// Takes the migration of `target` for this run: its `src` folder is
/// made here, and a run that finds it there stops before writing
/// anything. So two runs at once never mix their writes.
fn claim(target: &Path) -> Result<(), String> {
    let src = target.join("src");
    match fs::create_dir(&src) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "{} already has a src folder (or another migration is running)",
            target.display()
        )),
        Err(e) => Err(format!("cannot create {}: {e}", src.display())),
    }
}

/// Whether `tests` holds a `.spec.luau` file directly (§13.1: a spec in
/// a subfolder does not count), named as `h7 plugin test` finds it: the
/// exact bytes, whatever the file system's case rules.
fn has_spec(tests: &Path) -> bool {
    fs::read_dir(tests)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let path = e.path();
            path.is_file() && path.as_os_str().as_encoded_bytes().ends_with(b".spec.luau")
        })
}

/// A name for the spec stub that no file in `tests` has, whatever the
/// case: on a file system that ignores case, `basic.spec.luau` would be
/// a `basic.SPEC.LUAU` that is there.
fn stub_name(tests: &Path) -> String {
    let taken: Vec<String> = (fs::read_dir(tests).into_iter().flatten().flatten())
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let mut name = "basic.spec.luau".to_string();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("basic{n}.spec.luau");
        n += 1;
    }
    name
}

/// The folder's name as the folder itself spells it: on a case-blind
/// disk, `migrate DEMO` finds `demo/`, and the plugin is `demo`.
fn real_name(dir: &Path) -> Option<String> {
    let typed = dir.file_name()?.to_str()?;
    let parent = match dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let names: Vec<String> = (fs::read_dir(parent).into_iter().flatten().flatten())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    if names.iter().any(|n| n == typed) {
        return Some(typed.to_string());
    }
    let mut same = names.into_iter().filter(|n| n.eq_ignore_ascii_case(typed));
    match (same.next(), same.next()) {
        (Some(real), None) => Some(real),
        _ => Some(typed.to_string()),
    }
}

/// Where the manifest says the changelog is (`changelog = "./NEWS.md"`),
/// relative with `/`; `CHANGELOG.md` when it does not say, or names a
/// place outside the plugin.
fn changelog_path(table: &Table) -> String {
    table
        .get("changelog")
        .and_then(Value::as_str)
        .map(|p| p.replace('\\', "/"))
        .map(|p| p.trim_start_matches("./").to_string())
        .filter(|p| {
            !p.is_empty()
                && Path::new(p)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
        })
        .unwrap_or_else(|| "CHANGELOG.md".into())
}

/// The first link to a folder (or a junction, or a broken link) under
/// `dir`, not followed: the migration writes and copies only inside the
/// plugin, so it refuses them.
fn folder_link(dir: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            if !path.is_file() {
                return Some(path);
            }
        } else if kind.is_dir()
            && let Some(link) = folder_link(&path)
        {
            return Some(link);
        }
    }
    None
}

/// A dot folder (`.h7-types`, `.git`, `.vscode`): tooling, not the
/// plugin's own files.
fn dot_folder(path: &Path) -> bool {
    path.is_dir()
        && path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// The `.luau` files below the root of `root` (`dir` is where to look),
/// relative with `/`, in a stable order: left as they were. Dot folders
/// are left out.
fn nested_luau(root: &Path, dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut entries: Vec<PathBuf> = (fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|p| !dot_folder(p))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            out.extend(nested_luau(root, &path));
        } else if dir != root && is_luau(&path) {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    out
}

/// `path` made absolute, with `..` resolved as the OS does: on the text
/// on Windows; on Unix through the symlinks of the part that exists
/// (`link/..` is the parent of the link's target), and on the text after
/// it.
fn resolve(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if cfg!(windows) {
        return lexical(PathBuf::new(), &path);
    }
    // The longest head that exists, through the OS; the rest on the text.
    let parts: Vec<std::path::Component> = path.components().collect();
    for n in (1..=parts.len()).rev() {
        let head: PathBuf = parts[..n].iter().collect();
        if let Ok(found) = head.canonicalize() {
            let tail: PathBuf = parts[n..].iter().collect();
            return lexical(found, &tail);
        }
    }
    lexical(PathBuf::new(), &path)
}

/// `path`'s components pushed on `base`, with `.` and `..` resolved on
/// the text.
fn lexical(base: PathBuf, path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = base;
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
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

/// What a migration wrote or removed, to put back on failure. What was
/// there before is renamed aside (so links and modes stay) and deleted
/// only once the migration is done.
#[derive(Default)]
struct Undo {
    /// Files written or removed: the path, whether this run wrote it, and
    /// where what was there before was moved.
    files: Vec<(PathBuf, bool, Option<PathBuf>)>,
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
        let before = match fs::symlink_metadata(path) {
            Ok(_) => Some(set_aside(path)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        self.files.push((path.to_path_buf(), true, before));
        fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    fn remove(&mut self, path: &Path) -> Result<(), String> {
        let aside = set_aside(path)?;
        self.files.push((path.to_path_buf(), false, Some(aside)));
        Ok(())
    }

    /// Puts back what was there. Each file is tried even when one fails;
    /// then, only if every original is back, the folders made go. The
    /// error names the originals still set aside.
    fn roll_back(&mut self) -> Result<(), String> {
        let mut kept = Vec::new();
        for (path, wrote, before) in self.files.drain(..).rev() {
            if wrote {
                let _ = fs::remove_file(&path);
            }
            if let Some(aside) = before
                && let Err(e) = fs::rename(&aside, &path)
            {
                kept.push(format!(
                    "{} is at {} ({e})",
                    path.display(),
                    aside.display()
                ));
            }
        }
        if !kept.is_empty() {
            return Err(kept.join("; "));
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
        Ok(())
    }

    /// The migration is done: the originals set aside go.
    fn commit(&mut self) {
        for (_, _, before) in self.files.drain(..) {
            if let Some(aside) = before {
                let _ = fs::remove_file(aside);
            }
        }
    }
}

/// Renames `path` to a free `.<name>.migrate-<n>` next to it.
fn set_aside(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for n in 0.. {
        let aside = path.with_file_name(format!(".{name}.migrate-{n}"));
        if fs::symlink_metadata(&aside).is_ok() {
            continue;
        }
        return fs::rename(path, &aside)
            .map(|()| aside)
            .map_err(|e| format!("cannot move {} aside: {e}", path.display()));
    }
    Err(format!("cannot move {} aside", path.display()))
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
            // `item = "int"` or `item = { type = "enum", ... }`.
            let item = match v.get("item") {
                Some(Value::String(t)) => t.as_str(),
                Some(t) => t.get("type").and_then(Value::as_str).unwrap_or("string"),
                None => "string",
            };
            let setting = luau::Setting {
                kind: kind.to_string(),
                item: item.to_string(),
                secret: flag(v, "secret"),
                optional: flag(v, "optional"),
            };
            (k.clone(), setting)
        })
        .collect()
}

/// With `--out`: what is not code or the manifest goes along unchanged.
/// Only the root's `.luau` files and `plugin.toml` are rewritten; nested
/// ones (tests, assets) are copied. Dot folders (editor types, `.git`)
/// are not.
fn copy_other_files(dir: &Path, target: &Path, root: bool) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|e| format!("cannot create {}: {e}", target.display()))?;
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path.file_name().unwrap_or_default();
        if (root && path.is_file() && (is_luau(&path) || name == "plugin.toml"))
            || dot_folder(&path)
        {
            continue;
        }
        if path.is_dir() {
            copy_other_files(&path, &target.join(name), false)?;
        } else {
            // The bytes only: a read-only file stays writable in the copy.
            fs::read(&path)
                .and_then(|bytes| fs::write(target.join(name), bytes))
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
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A v1 plugin `name` under `root`, with a manifest or without.
    fn v1(root: &Path, name: &str, manifest: bool) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        if manifest {
            fs::write(
                dir.join("plugin.toml"),
                format!("name = \"{name}\"\nversion = \"0.1.0\"\nauthor = \"me\"\n"),
            )
            .unwrap();
        }
        fs::write(dir.join("init.luau"), "h7.after(1, function() end)\n").unwrap();
        dir
    }

    #[test]
    fn runs_at_once_never_leave_a_manifest_without_source() {
        for round in 0..20 {
            let tmp = tempfile::tempdir().unwrap();
            let dir = v1(tmp.path(), "demo", true);
            let runs: Vec<_> = (0..4)
                .map(|_| {
                    let dir = dir.clone();
                    std::thread::Builder::new()
                        .stack_size(STACK)
                        .spawn(move || migrate(&dir, None).is_ok())
                        .unwrap()
                })
                .collect();
            let ok = runs
                .into_iter()
                .map(|r| r.join().unwrap())
                .filter(|ok| *ok)
                .count();
            assert_eq!(ok, 1, "round {round}: one run migrates");
            let manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
            assert!(manifest.starts_with("schema = 3\n"), "round {round}");
            assert!(dir.join("src/init.luau").is_file(), "round {round}");
            assert!(!dir.join("init.luau").exists(), "round {round}");
        }
    }

    #[test]
    fn a_folder_with_only_init_luau_migrates() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "bare", false);
        let report = migrate(&dir, None).unwrap();
        assert_eq!(report.name, "bare");
        let manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
        assert!(manifest.contains("name = \"bare\""), "{manifest}");
        assert!(dir.join("src/init.luau").is_file());
    }

    #[test]
    fn out_with_dots_is_resolved_and_a_v1_src_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        let out = resolve(&tmp.path().join("x").join("..").join("out"));
        assert_eq!(out, resolve(&tmp.path().join("out")));
        migrate(&dir, Some(&out)).unwrap();
        assert!(out.join("src/init.luau").is_file());

        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/init.luau"), "-- v1\n").unwrap();
        let again = tmp.path().join("again");
        let e = migrate(&dir, Some(&again)).unwrap_err();
        assert!(e.contains("already has a src folder"), "{e}");
        assert!(!again.exists());
    }

    #[cfg(unix)]
    #[test]
    fn dots_after_a_symlink_go_where_the_os_goes() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(real.join("inner")).unwrap();
        let target = v1(&real, "demo", true);
        let links = tmp.path().join("links");
        let decoy = v1(&links, "demo", true);
        std::os::unix::fs::symlink(real.join("inner"), links.join("current")).unwrap();

        let dir = resolve(&links.join("current").join("..").join("demo"));
        assert_eq!(dir, target.canonicalize().unwrap());
        migrate(&dir, None).unwrap();
        assert!(target.join("src/init.luau").is_file());
        assert!(
            decoy.join("init.luau").is_file(),
            "the folder next to the link is left alone"
        );
        // A missing tail is resolved on the text, after the link.
        let out = resolve(
            &links
                .join("current")
                .join("..")
                .join("x")
                .join("..")
                .join("out"),
        );
        assert_eq!(out, real.canonicalize().unwrap().join("out"));
    }

    #[test]
    fn a_spec_in_a_subfolder_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("tests/suite")).unwrap();
        fs::write(dir.join("tests/suite/a.spec.luau"), "-- spec\n").unwrap();
        migrate(&dir, None).unwrap();
        assert!(dir.join("tests/basic.spec.luau").is_file());
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn read_only_files_copy_to_writable_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        let changelog = dir.join("CHANGELOG.md");
        fs::write(&changelog, "# demo\n\n## 0.1.0\n\n- First.\n").unwrap();
        let mut perms = fs::metadata(&changelog).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&changelog, perms.clone()).unwrap();
        let out = tmp.path().join("out");
        let done = migrate(&dir, Some(&out));
        perms.set_readonly(false);
        fs::set_permissions(&changelog, perms).unwrap();
        done.unwrap();
        let text = fs::read_to_string(out.join("CHANGELOG.md")).unwrap();
        assert!(text.contains("## 0.2.0"), "{text}");
    }

    #[test]
    fn nested_luau_files_are_reported_and_tests_need_a_spec() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("tests/__snapshots__")).unwrap();
        fs::write(dir.join("tests/__snapshots__/a.snap"), "x").unwrap();
        fs::create_dir_all(dir.join("lib")).unwrap();
        fs::write(dir.join("lib/util.luau"), "return {}\n").unwrap();
        let report = migrate(&dir, None).unwrap();
        assert!(dir.join("tests/basic.spec.luau").is_file());
        let notes: Vec<&str> = (report.todos.iter())
            .filter(|t| t.line == 1 && t.file.ends_with(".luau") && !t.file.starts_with("src/"))
            .map(|t| t.file.as_str())
            .collect();
        assert_eq!(notes, ["lib/util.luau"]);

        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("tests/a.spec.luau"), "h7test.run()\n").unwrap();
        let report = migrate(&dir, None).unwrap();
        assert!(!dir.join("tests/basic.spec.luau").exists());
        assert!(
            (report.todos.iter())
                .any(|t| t.file == "tests/a.spec.luau" && t.text.starts_with("a v1 test"))
        );
    }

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

    #[test]
    fn a_spec_must_end_in_spec_luau_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("tests/Smoke.SPEC.LUAU"), "-- spec\n").unwrap();
        migrate(&dir, None).unwrap();
        assert!(
            dir.join("tests/basic.spec.luau").is_file(),
            "h7 plugin test would run no spec"
        );
    }

    #[test]
    fn a_spec_in_another_case_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("tests/basic.SPEC.LUAU"), "-- mine\n").unwrap();
        migrate(&dir, None).unwrap();
        let mut names: Vec<String> = (fs::read_dir(dir.join("tests")).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["basic.SPEC.LUAU", "basic2.spec.luau"]);
        assert_eq!(
            fs::read_to_string(dir.join("tests/basic.SPEC.LUAU")).unwrap(),
            "-- mine\n"
        );
    }

    /// A link to the folder `to` at `at`: a symlink, or on Windows a
    /// junction when this user may not make symlinks. False when neither
    /// can be made.
    fn link_folder(to: &Path, at: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at).is_ok();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if std::os::windows::fs::symlink_dir(to, at).is_ok() {
                return true;
            }
            // No console window (CREATE_NO_WINDOW).
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(at)
                .arg(to)
                .creation_flags(0x0800_0000)
                .output()
                .is_ok_and(|o| o.status.success())
        }
    }

    #[test]
    fn a_linked_folder_is_refused_before_anything_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let dir = v1(tmp.path(), "demo", true);
        if !link_folder(&outside, &dir.join("tests")) {
            return;
        }
        for out in [None, Some(tmp.path().join("out"))] {
            let e = migrate(&dir, out.as_deref()).unwrap_err();
            assert!(e.contains("links to a folder"), "{e}");
            assert_eq!(
                fs::read_dir(&outside).unwrap().count(),
                0,
                "nothing outside"
            );
            assert!(dir.join("init.luau").is_file());
            assert!(!dir.join("src").exists());
            assert!(out.is_none_or(|o| !o.exists()));
        }
        // A loop below the root is refused too, not walked for ever.
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join("assets")).unwrap();
        if !link_folder(&dir, &dir.join("assets").join("loop")) {
            return;
        }
        let e = migrate(&dir, Some(&tmp.path().join("out"))).unwrap_err();
        assert!(e.contains("links to a folder"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_link_is_called_one() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        std::os::unix::fs::symlink(tmp.path().join("gone"), dir.join("old")).unwrap();
        let e = migrate(&dir, Some(&tmp.path().join("out"))).unwrap_err();
        assert!(e.contains("old is a broken link"), "{e}");
    }

    #[test]
    fn a_folder_typed_in_another_case_keeps_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", false);
        fs::write(dir.join("x.luau"), "return 1\n").unwrap();
        fs::write(dir.join("init.luau"), "local x = h7.require(\"demo/x\")\n").unwrap();
        let typed = tmp.path().join("DEMO");
        if !typed.exists() {
            return; // a case-aware disk: DEMO is another folder
        }
        let report = migrate(&typed, Some(&tmp.path().join("out"))).unwrap();
        assert_eq!(report.name, "demo");
        let manifest = fs::read_to_string(tmp.path().join("out/plugin.toml")).unwrap();
        assert!(!manifest.contains("[dependencies]"), "{manifest}");
    }

    #[test]
    fn a_declared_changelog_gets_the_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", false);
        fs::write(
            dir.join("plugin.toml"),
            "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\nauthors = [\"me\"]\nchangelog = \"./NEWS.md\"\n",
        )
        .unwrap();
        fs::write(dir.join("NEWS.md"), "# demo\n\n## 0.1.0\n\n- First.\n").unwrap();
        migrate(&dir, None).unwrap();
        let news = fs::read_to_string(dir.join("NEWS.md")).unwrap();
        assert!(
            news.contains("## 0.2.0") && news.contains("## 0.1.0"),
            "{news}"
        );
        assert!(!dir.join("CHANGELOG.md").exists());
        assert_eq!(
            changelog_path(&"changelog = \"../x.md\"".parse().unwrap()),
            "CHANGELOG.md"
        );
    }

    #[test]
    fn a_changelog_on_a_written_file_is_refused() {
        for declared in [
            "src/init.luau",
            "plugin.toml",
            "PLUGIN.TOML",
            "Init.luau",
            "README.md",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = v1(tmp.path(), "demo", false);
            let manifest = format!(
                "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\nchangelog = \"{declared}\"\n"
            );
            fs::write(dir.join("plugin.toml"), &manifest).unwrap();
            for out in [None, Some(tmp.path().join("out"))] {
                let e = migrate(&dir, out.as_deref()).unwrap_err();
                assert!(
                    e.contains("names a file the migration writes"),
                    "{declared}: {e}"
                );
                assert_eq!(
                    fs::read_to_string(dir.join("plugin.toml")).unwrap(),
                    manifest
                );
                assert!(dir.join("init.luau").is_file());
                assert!(!dir.join("src").exists());
                assert!(out.is_none_or(|o| !o.exists()), "{declared}");
            }
        }
    }

    #[test]
    fn dot_folders_are_not_v1_files_and_not_copied() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::create_dir_all(dir.join(".h7-types")).unwrap();
        fs::write(dir.join(".h7-types/h7.d.luau"), "declare h7: any\n").unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/x.luau"), "x\n").unwrap();
        let out = tmp.path().join("out");
        let report = migrate(&dir, Some(&out)).unwrap();
        let notes: Vec<(&str, &str)> = (report.todos.iter())
            .filter(|t| t.file.starts_with('.'))
            .map(|t| (t.file.as_str(), t.text.as_str()))
            .collect();
        assert_eq!(
            notes,
            [(
                ".h7-types",
                "the v1 editor types: refresh them (h7 plugin types) or delete the folder"
            )]
        );
        assert!(!out.join(".h7-types").exists());
        assert!(!out.join(".git").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_plugin_is_named_after_the_link() {
        let tmp = tempfile::tempdir().unwrap();
        let real = v1(tmp.path(), "real", false);
        let link = tmp.path().join("demo");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let report = migrate_named(&resolve(&link), &link, Some(&tmp.path().join("out"))).unwrap();
        assert_eq!(report.name, "demo");
    }

    #[test]
    fn lower_case_docs_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = v1(tmp.path(), "demo", true);
        fs::write(dir.join("readme.md"), "# mine\n").unwrap();
        fs::write(dir.join("changelog.md"), "# demo\n\n## 0.1.0\n\n- First.\n").unwrap();
        migrate(&dir, None).unwrap();
        let names: Vec<String> = (fs::read_dir(&dir).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.to_ascii_lowercase().ends_with(".md"))
            .collect();
        assert_eq!(names.len(), 2, "no second README or CHANGELOG: {names:?}");
        assert_eq!(
            fs::read_to_string(dir.join("readme.md")).unwrap(),
            "# mine\n"
        );
        let log = fs::read_to_string(dir.join("changelog.md")).unwrap();
        assert!(log.contains("## 0.2.0"), "{log}");
    }

    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn roll_back_renames_the_originals_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("p");
        fs::create_dir_all(&dir).unwrap();
        let (init, manifest) = (dir.join("init.luau"), dir.join("plugin.toml"));
        fs::write(&init, "-- v1\n").unwrap();
        fs::write(&manifest, "name = \"p\"\n").unwrap();
        let mut perms = fs::metadata(&init).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&init, perms.clone()).unwrap();

        let mut undo = Undo::default();
        undo.write(&dir.join("src/init.luau"), "--!strict\n")
            .unwrap();
        undo.remove(&init).unwrap();
        undo.write(&manifest, "schema = 3\n").unwrap();
        undo.roll_back().unwrap();
        assert_eq!(fs::read_to_string(&init).unwrap(), "-- v1\n");
        assert!(fs::metadata(&init).unwrap().permissions().readonly());
        assert_eq!(fs::read_to_string(&manifest).unwrap(), "name = \"p\"\n");
        assert!(!dir.join("src").exists());
        let left: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(left.len(), 2, "no file set aside is left");
        perms.set_readonly(false);
        fs::set_permissions(&init, perms).unwrap();
    }

    #[test]
    fn a_failed_restore_keeps_the_original_and_the_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("p");
        fs::create_dir_all(&dir).unwrap();
        let init = dir.join("init.luau");
        fs::write(&init, "-- v1\n").unwrap();
        let mut undo = Undo::default();
        undo.write(&dir.join("src/init.luau"), "--!strict\n")
            .unwrap();
        undo.remove(&init).unwrap();
        // Something now stands where the original goes back.
        fs::create_dir_all(init.join("x")).unwrap();
        let e = undo.roll_back().unwrap_err();
        let aside = dir.join(".init.luau.migrate-0");
        assert!(e.contains(&aside.display().to_string()), "{e}");
        assert_eq!(fs::read_to_string(&aside).unwrap(), "-- v1\n");
        assert!(dir.join("src").is_dir(), "the folder made stays");
    }

    #[cfg(unix)]
    #[test]
    fn links_and_modes_survive_a_roll_back() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("p");
        fs::create_dir_all(&dir).unwrap();
        let real = tmp.path().join("real.toml");
        fs::write(&real, "name = \"p\"\n").unwrap();
        let manifest = dir.join("plugin.toml");
        std::os::unix::fs::symlink(&real, &manifest).unwrap();
        let init = dir.join("init.luau");
        fs::write(&init, "-- v1\n").unwrap();
        fs::set_permissions(&init, fs::Permissions::from_mode(0o751)).unwrap();

        let mut undo = Undo::default();
        undo.remove(&init).unwrap();
        undo.write(&manifest, "schema = 3\n").unwrap();
        assert_eq!(fs::read_to_string(&real).unwrap(), "name = \"p\"\n");
        undo.roll_back().unwrap();
        assert!(
            fs::symlink_metadata(&manifest)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let mode = fs::metadata(&init).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o751);
    }
}
