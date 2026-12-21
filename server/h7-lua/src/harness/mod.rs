//! The schema 3 plugin test harness behind `h7 plugin test` (spec §13.5).
//!
//! Each `tests/*.spec.luau` runs in a fresh sandboxed VM with the globals
//! `describe`, `it`, `beforeEach`, `expect` and `H7Test`. `H7Test.new()`
//! is a fake H7: it loads `src/init.luau` with a mock for every service the
//! manifest declares and refuses the rest, a fake clock, and windows that
//! render to text. Nothing touches the network, a real CLI or the disk
//! outside the plugin folder (only `tests/snapshots/` is written, and only
//! with `--update`).
//!
//! Stand-ins until later tasks land: the mocks are hand-written in
//! `fake.luau` (M1.3 generates the service registry they will come from),
//! and a plugin instance gets a fresh environment in the spec's VM rather
//! than a VM of its own (M3). The Luau lives in `spec.luau`, `fake.luau`
//! and `render.luau`; this file loads it, resolves modules inside the
//! plugin folder, enforces the time limits and keeps the snapshots.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, Lua, LuaSerdeExt, Table, VmState};

use crate::TestResult;

const SPEC: &str = include_str!("spec.luau");
const FAKE: &str = include_str!("fake.luau");
const RENDER: &str = include_str!("render.luau");

/// The whole run's limit, as registry CI applies it (spec §14.2).
const RUN_LIMIT: Duration = Duration::from_secs(120);
const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const TIME_LIMIT: &str = "test exceeded the time limit";

/// How `h7 plugin test` runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// Rewrite `tests/snapshots/*.txt` instead of comparing.
    pub update: bool,
    /// Run only cases whose full name contains this text.
    pub filter: Option<String>,
    /// One case's limit, in milliseconds (loading a spec has the same).
    pub case_ms: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            update: false,
            filter: None,
            case_ms: 10_000,
        }
    }
}

/// True for a plugin this harness runs: a schema 3 manifest, or the fixed
/// layout's `src/init.luau`. Older plugins use the v1 kit.
pub fn is_v2(dir: &Path) -> bool {
    let schema = fs::read_to_string(dir.join("plugin.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| t.get("schema").and_then(toml::Value::as_integer));
    match schema {
        Some(n) => n >= 3,
        None => dir.join("src/init.luau").is_file(),
    }
}

/// Runs every `tests/*.spec.luau` of the plugin at `dir`, in name order.
/// An error is a problem with the plugin folder or a spec that does not
/// load; a failing case is a result with `ok == false`.
pub fn run(dir: &Path, options: &Options) -> Result<Vec<TestResult>, String> {
    let manifest_path = dir.join("plugin.toml");
    let text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let manifest: toml::Table = text
        .parse()
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let specs = spec_files(&dir.join("tests"))?;
    if specs.is_empty() {
        return Err(format!(
            "no *.spec.luau files in {}",
            dir.join("tests").display()
        ));
    }
    let started = Instant::now();
    let mut results = Vec::new();
    for spec in specs {
        let mut file = Spec::new(dir, &spec, &manifest, options)?;
        results.extend(file.run(started)?);
    }
    Ok(results)
}

fn spec_files(dir: &Path) -> Result<Vec<String>, String> {
    let read_error = |e| format!("{}: {e}", dir.display());
    let mut specs = Vec::new();
    for entry in fs::read_dir(dir).map_err(read_error)? {
        let entry = entry.map_err(read_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".spec.luau") && entry.path().is_file() {
            specs.push(name);
        }
    }
    specs.sort();
    Ok(specs)
}

/// One spec file in its own VM.
struct Spec<'a> {
    lua: Lua,
    name: &'a str,
    options: &'a Options,
    deadline: Rc<Cell<Option<Instant>>>,
    runner: Table,
}

impl<'a> Spec<'a> {
    fn new(
        root: &'a Path,
        name: &'a str,
        manifest: &toml::Table,
        options: &'a Options,
    ) -> Result<Self, String> {
        let fail = |e: mlua::Error| format!("{name}: {}", first_line(&e));
        let lua = Lua::new();
        lua.set_memory_limit(MEMORY_LIMIT).map_err(fail)?;
        let globals = crate::env::sandbox(&lua).map_err(fail)?;
        let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let due = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            if due.get().is_some_and(|d| Instant::now() >= d) {
                return Err(mlua::Error::runtime(TIME_LIMIT));
            }
            Ok(VmState::Continue)
        });
        let native = native(&lua, root, name, options).map_err(fail)?;
        let manifest = lua.to_value(manifest).map_err(fail)?;
        let render: Table = chunk(&lua, RENDER, "render", &globals)
            .and_then(|f| f.call(()))
            .map_err(fail)?;
        let fake: Table = chunk(&lua, FAKE, "fake", &globals)
            .and_then(|f| f.call((native.clone(), manifest, render, globals.clone())))
            .map_err(fail)?;
        let runner: Table = chunk(&lua, SPEC, "spec", &globals)
            .and_then(|f| f.call((native, fake, globals, name)))
            .map_err(fail)?;
        Ok(Spec {
            lua,
            name,
            options,
            deadline,
            runner,
        })
    }

    fn run(&mut self, started: Instant) -> Result<Vec<TestResult>, String> {
        let name = self.name;
        let limit = Duration::from_millis(self.options.case_ms);
        let load: Function = self.runner.get("load").map_err(|e| first_line(&e))?;
        self.deadline.set(Some(Instant::now() + limit));
        let loaded = load.call::<()>(());
        self.deadline.set(None);
        loaded.map_err(|e| format!("{name}: {}", first_line(&e)))?;
        let cases: Vec<String> = self
            .runner
            .get::<Function>("cases")
            .and_then(|f| f.call(self.options.filter.clone()))
            .map_err(|e| first_line(&e))?;
        let run_case: Function = self.runner.get("run").map_err(|e| first_line(&e))?;
        let mut results = Vec::new();
        for (i, case) in cases.into_iter().enumerate() {
            let full = format!("{name} > {case}");
            if started.elapsed() >= RUN_LIMIT {
                results.push(TestResult {
                    name: full,
                    ok: false,
                    message: Some(format!(
                        "not run: the run exceeded {} s",
                        RUN_LIMIT.as_secs()
                    )),
                });
                continue;
            }
            self.deadline.set(Some(Instant::now() + limit));
            let outcome = run_case.call::<Option<String>>(i + 1);
            self.deadline.set(None);
            let message = match outcome {
                Ok(message) => message,
                Err(e) => Some(first_line(&e)),
            };
            results.push(TestResult {
                name: full,
                ok: message.is_none(),
                message,
            });
        }
        // Collect what the spec left behind before the next VM starts.
        self.lua.gc_collect().map_err(|e| first_line(&e))?;
        Ok(results)
    }
}

fn chunk(lua: &Lua, code: &str, name: &str, globals: &Table) -> mlua::Result<Function> {
    lua.load(code)
        .set_name(format!("=h7test/{name}"))
        .set_environment(globals.clone())
        .into_function()
}

/// What the Luau side needs from Rust: modules, snapshots and the flags.
fn native(lua: &Lua, root: &Path, spec: &str, options: &Options) -> mlua::Result<Table> {
    let native = lua.create_table()?;
    let base = root.to_path_buf();
    native.set(
        "load",
        lua.create_function(move |lua, (from, request, env): (String, String, Table)| {
            let path = resolve(&from, &request).ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "cannot require {request:?}: a module must be a .luau file inside the plugin"
                ))
            })?;
            let file = base.join(&path);
            let code = fs::read_to_string(&file).map_err(|e| {
                mlua::Error::runtime(format!("cannot require {request:?} ({path}): {e}"))
            })?;
            let code = code.strip_prefix('\u{feff}').unwrap_or(&code).to_string();
            let f = lua
                .load(code)
                .set_name(format!("@{path}"))
                .set_environment(env)
                .into_function()?;
            Ok((f, path))
        })?,
    )?;
    native.set(
        "json",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })?,
    )?;
    let snapshots = root.join("tests").join("snapshots");
    let stem = spec.strip_suffix(".spec.luau").unwrap_or(spec).to_string();
    let update = options.update;
    native.set(
        "snapshot",
        lua.create_function(move |_, (name, text): (String, String)| {
            snapshot(&snapshots, &stem, &name, &text, update).map_err(mlua::Error::runtime)
        })?,
    )?;
    Ok(native)
}

/// `request` ("./title", "../src/title") from the module `from`
/// ("src/init.luau"), as a path inside the plugin with `/` separators.
fn resolve(from: &str, request: &str) -> Option<String> {
    // The same rules on every system: `/` only, no drive or root.
    if !(request.starts_with("./") || request.starts_with("../")) || request.contains(['\\', ':']) {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in request.split('/') {
        match part {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            "" => return None,
            name => parts.push(name),
        }
    }
    let file = format!("{}.luau", parts.pop()?);
    parts.push(&file);
    Some(parts.join("/"))
}

/// Compare `text` with `<stem>.<name>.txt`, or write it with `update`.
fn snapshot(dir: &Path, stem: &str, name: &str, text: &str, update: bool) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(plain) {
        return Err(format!(
            "snapshot name {name:?}: use letters, digits, spaces, '-', '_' and '.'"
        ));
    }
    let file: PathBuf = dir.join(format!("{stem}.{name}.txt"));
    let want = format!("{}\n", text.trim_end_matches('\n'));
    if update {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        return fs::write(&file, want).map_err(|e| format!("{}: {e}", file.display()));
    }
    let shown = format!("tests/snapshots/{stem}.{name}.txt");
    let have = match fs::read_to_string(&file) {
        Ok(have) => have.replace("\r\n", "\n"),
        Err(_) => {
            return Err(format!(
                "no snapshot {shown}: run h7 plugin test --update to write it"
            ));
        }
    };
    if have == want {
        return Ok(());
    }
    Err(format!(
        "snapshot {shown} differs (h7 plugin test --update rewrites it)\n{}",
        diff(&have, &want)
    ))
}

/// The first differing line, numbered.
fn diff(have: &str, want: &str) -> String {
    let mut a = have.lines();
    let mut b = want.lines();
    let mut n = 1;
    loop {
        match (a.next(), b.next()) {
            (None, None) => return "the line endings differ".into(),
            (x, y) if x == y => n += 1,
            (x, y) => {
                return format!(
                    "line {n}: snapshot {:?}, got {:?}",
                    x.unwrap_or("<end>"),
                    y.unwrap_or("<end>")
                );
            }
        }
    }
}

/// An error's message without mlua's prefix and tracebacks.
fn first_line(error: &mlua::Error) -> String {
    let mut error = error;
    while let mlua::Error::CallbackError { cause, .. } = error {
        error = cause;
    }
    let text = match error {
        mlua::Error::RuntimeError(text) => text.clone(),
        other => other.to_string(),
    };
    let first = text.lines().next().unwrap_or_default();
    first
        .strip_prefix("runtime error: ")
        .unwrap_or(first)
        .to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn modules_resolve_inside_the_plugin() {
        assert_eq!(
            resolve("src/init.luau", "./title").as_deref(),
            Some("src/title.luau")
        );
        assert_eq!(
            resolve("tests/a.spec.luau", "../src/title").as_deref(),
            Some("src/title.luau")
        );
        assert_eq!(resolve("tests/a.spec.luau", "../../x"), None);
        assert_eq!(resolve("src/init.luau", "title"), None);
        assert_eq!(resolve("src/init.luau", "./a\\b"), None);
        assert_eq!(resolve("src/init.luau", "./c:/x"), None);
        assert_eq!(resolve("src/init.luau", ".//x"), None);
        assert_eq!(resolve("", "./src/init").as_deref(), Some("src/init.luau"));
    }

    #[test]
    fn snapshot_messages_show_the_first_difference() {
        assert_eq!(
            diff("a\nb\n", "a\nc\n"),
            "line 2: snapshot \"b\", got \"c\""
        );
        assert_eq!(
            diff("a\n", "a\nb\n"),
            "line 2: snapshot \"<end>\", got \"b\""
        );
    }
}
