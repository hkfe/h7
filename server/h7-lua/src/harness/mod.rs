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

use mlua::{Function, Lua, LuaSerdeExt, Table, Value, VmState};

use crate::TestResult;
use crate::cpu::CpuBudget;

const SPEC: &str = include_str!("spec.luau");
const FAKE: &str = include_str!("fake.luau");
const RENDER: &str = include_str!("render.luau");

const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const TIME_LIMIT: &str = "test exceeded the time limit";
const RUN_TIME_LIMIT: &str = "the run exceeded its time limit";
const CALL_TIME_LIMIT: &str = "the call exceeded its time limit";

/// When the running Luau must stop: the run's end on the wall clock, the
/// case's (or spec load's) budget of CPU time, so a busy machine that
/// stops the thread does not fail the case, and the budget of a call
/// inside it (`within`), if one runs.
#[derive(Clone, Copy)]
struct Limit {
    run_end: Option<Instant>,
    case: Option<CpuBudget>,
    call: Option<CpuBudget>,
}

impl Limit {
    /// The error the running Luau stops with now, if it must.
    fn passed(&mut self) -> Option<&'static str> {
        if self.run_end.is_some_and(|end| Instant::now() >= end) {
            Some(RUN_TIME_LIMIT)
        } else if self.call.as_mut().is_some_and(CpuBudget::spent) {
            Some(CALL_TIME_LIMIT)
        } else if self.case.as_mut().is_some_and(CpuBudget::spent) {
            Some(TIME_LIMIT)
        } else {
            None
        }
    }
}

type Deadline = Rc<Cell<Option<Limit>>>;

/// How `h7 plugin test` runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// Rewrite `tests/snapshots/*.txt` instead of comparing.
    pub update: bool,
    /// Run only cases whose full name contains this text.
    pub filter: Option<String>,
    /// One case's limit, in milliseconds (loading a spec has the same).
    pub case_ms: u64,
    /// The whole run's limit, in milliseconds: 120 s, as registry CI
    /// applies it (spec §14.2). No case or spec load runs past it.
    pub run_ms: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            update: false,
            filter: None,
            case_ms: 10_000,
            run_ms: 120_000,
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

/// True for a folder the v2 runtime loads: a `plugin.toml` of schema 3
/// or more and the fixed layout's `src/init.luau`. Unlike [`is_v2`], a
/// folder with no manifest is not one.
pub fn is_v2_folder(dir: &Path) -> bool {
    let schema = fs::read_to_string(dir.join("plugin.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|t| t.get("schema").and_then(toml::Value::as_integer));
    schema.is_some_and(|n| n >= 3) && dir.join("src/init.luau").is_file()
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
    let root = fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let specs = spec_files(&root)?;
    if specs.is_empty() {
        return Err(format!(
            "no *.spec.luau files in {}",
            dir.join("tests").display()
        ));
    }
    let run_end = Instant::now() + Duration::from_millis(options.run_ms);
    let mut results = Vec::new();
    for spec in specs {
        if Instant::now() >= run_end {
            results.push(not_run(spec, options));
            continue;
        }
        let ran = Spec::new(&root, &spec, &manifest, options, run_end).and_then(|mut f| f.run());
        match ran {
            Ok(ran) => results.extend(ran),
            // A load the run limit cut short is not the spec's fault.
            Err(_) if Instant::now() >= run_end => results.push(not_run(spec, options)),
            Err(e) => return Err(e),
        }
    }
    Ok(results)
}

fn not_run(name: String, options: &Options) -> TestResult {
    TestResult {
        name,
        ok: false,
        message: Some(format!(
            "not run: the run exceeded {} s",
            options.run_ms as f64 / 1000.0
        )),
    }
}

/// `path` with links resolved, if it is inside the plugin folder `root`
/// (itself canonical).
fn inside(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let real = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if real.starts_with(root) {
        Ok(real)
    } else {
        Err(format!("{} is outside the plugin folder", path.display()))
    }
}

/// Whether each part of `path` (relative to `root`, `/` only) names a
/// directory entry with exactly that case, so a require that works on Windows
/// or macOS also works on Linux.
fn exact_case(root: &Path, path: &str) -> bool {
    let mut dir = root.to_path_buf();
    for part in path.split('/') {
        if part == ".." {
            return false;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            return false;
        };
        let found = entries
            .flatten()
            .any(|entry| entry.file_name().to_str() == Some(part));
        if !found {
            return false;
        }
        dir.push(part);
    }
    true
}

/// The time limit a case or load gets now: its own, cut short by the run's.
fn limit(case_ms: u64, run_end: Instant) -> Limit {
    Limit {
        run_end: Some(run_end),
        case: Some(CpuBudget::start(Duration::from_millis(case_ms))),
        call: None,
    }
}

fn spec_files(root: &Path) -> Result<Vec<String>, String> {
    let dir = inside(root, &root.join("tests"))?;
    let read_error = |e| format!("{}: {e}", dir.display());
    let mut specs = Vec::new();
    for entry in fs::read_dir(&dir).map_err(read_error)? {
        let entry = entry.map_err(read_error)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".spec.luau")
            && inside(root, &entry.path()).is_ok_and(|path| path.is_file())
        {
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
    run_end: Instant,
    deadline: Deadline,
    runner: Table,
}

impl<'a> Spec<'a> {
    fn new(
        root: &'a Path,
        name: &'a str,
        manifest: &toml::Table,
        options: &'a Options,
        run_end: Instant,
    ) -> Result<Self, String> {
        let fail = |e: mlua::Error| format!("{name}: {}", first_line(&e));
        let lua = Lua::new();
        lua.set_memory_limit(MEMORY_LIMIT).map_err(fail)?;
        let globals = crate::env::sandbox(&lua).map_err(fail)?;
        let deadline: Deadline = Rc::new(Cell::new(None));
        let due = Rc::clone(&deadline);
        lua.set_interrupt(move |_| {
            let Some(mut limit) = due.get() else {
                return Ok(VmState::Continue);
            };
            let passed = limit.passed();
            due.set(Some(limit));
            match passed {
                Some(why) => Err(mlua::Error::runtime(why)),
                None => Ok(VmState::Continue),
            }
        });
        // Building the fake runs Luau too, so it is under the limit.
        deadline.set(Some(limit(options.case_ms, run_end)));
        let built = Self::build(&lua, root, name, manifest, options, &globals, &deadline);
        deadline.set(None);
        let runner = built.map_err(fail)?;
        Ok(Spec {
            lua,
            name,
            options,
            run_end,
            deadline,
            runner,
        })
    }

    fn build(
        lua: &Lua,
        root: &Path,
        name: &str,
        manifest: &toml::Table,
        options: &Options,
        globals: &Table,
        deadline: &Deadline,
    ) -> mlua::Result<Table> {
        let native = native(lua, root, name, options, deadline)?;
        let manifest = lua.to_value(manifest)?;
        let render: Table = chunk(lua, RENDER, "render", globals)?.call(())?;
        native.set("keymap", keymap(lua, &manifest)?)?;
        let fake: Table =
            chunk(lua, FAKE, "fake", globals)?.call((native.clone(), manifest, render, globals))?;
        chunk(lua, SPEC, "spec", globals)?.call((native, fake, globals, name))
    }

    fn run(&mut self) -> Result<Vec<TestResult>, String> {
        let name = self.name;
        let case_ms = self.options.case_ms;
        let load: Function = self.runner.get("load").map_err(|e| first_line(&e))?;
        self.deadline.set(Some(limit(case_ms, self.run_end)));
        let loaded = load.call::<()>(());
        self.deadline.set(None);
        loaded.map_err(|e| format!("{name}: {}", first_line(&e)))?;
        let cases: Vec<String> = self
            .runner
            .get::<Function>("cases")
            .and_then(|f| f.call(self.options.filter.clone()))
            .map_err(|e| first_line(&e))?;
        let run_case: Function = self.runner.get("run").map_err(|e| first_line(&e))?;
        let reset: Function = self.runner.get("reset").map_err(|e| first_line(&e))?;
        let mut results = Vec::new();
        for (i, case) in cases.into_iter().enumerate() {
            let full = format!("{name} > {case}");
            if Instant::now() >= self.run_end {
                results.push(not_run(full, self.options));
                continue;
            }
            self.deadline.set(Some(limit(case_ms, self.run_end)));
            let outcome = run_case.call::<Option<String>>(i + 1);
            self.deadline.set(None);
            let message = match outcome {
                Ok(message) => message,
                Err(e) => Some(first_line(&e)),
            };
            if message.is_some() {
                // A case cut off by the limit leaves failures and tasks behind.
                reset.call::<()>(()).map_err(|e| first_line(&e))?;
            }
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
fn native(
    lua: &Lua,
    root: &Path,
    spec: &str,
    options: &Options,
    deadline: &Deadline,
) -> mlua::Result<Table> {
    let native = lua.create_table()?;
    let base = root.to_path_buf();
    let outside = |request: &str, path: &str, e: String| {
        mlua::Error::runtime(format!("cannot require {request:?} ({path}): {e}"))
    };
    native.set(
        "load",
        lua.create_function(move |lua, (from, request, env): (String, String, Table)| {
            let path = resolve(&from, &request).ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "cannot require {request:?}: a module must be a .luau file inside the plugin"
                ))
            })?;
            let file = inside(&base, &base.join(&path)).map_err(|e| outside(&request, &path, e))?;
            if !exact_case(&base, &path) {
                return Err(outside(
                    &request,
                    &path,
                    "no file with exactly that name (names are case-sensitive)".to_string(),
                ));
            }
            let code =
                fs::read_to_string(&file).map_err(|e| outside(&request, &path, e.to_string()))?;
            let code = code.strip_prefix('\u{feff}').unwrap_or(&code).to_string();
            let f = lua
                .load(code)
                .set_name(format!("@{path}"))
                .set_mode(mlua::chunk::ChunkMode::Text)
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
    // `within(ms, f, arg)`: calls `f(arg)` with a limit of its own, as H7
    // runs an approval narrower: `true, result`, or `false, why` when it
    // raised, yielded or ran past `ms` (or past the case's own limit).
    let due = Rc::clone(deadline);
    native.set(
        "within",
        lua.create_function(move |lua, (ms, f, arg): (f64, Function, Value)| {
            let outer = due.get();
            let mine = CpuBudget::start(Duration::from_secs_f64(ms.max(0.0) / 1000.0));
            let limit = match outer {
                Some(outer) => Limit {
                    call: Some(mine),
                    ..outer
                },
                None => Limit {
                    run_end: None,
                    case: None,
                    call: Some(mine),
                },
            };
            due.set(Some(limit));
            let result = f.call::<Value>(arg);
            due.set(outer);
            match result {
                Ok(value) => Ok((true, value)),
                Err(e) => Ok((false, Value::String(lua.create_string(first_line(&e))?))),
            }
        })?,
    )?;
    // H7's scrubber, for the Secrets mock: Redact is the real one.
    native.set("scrub", crate::scrub::load(lua)?)?;
    let snapshots = root.to_path_buf();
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

/// The plugin's own key map, resolved as the server resolves it from its
/// `[keys.<action>]` with no user `[keys]`: `Leader`, and `Bindings` by
/// action id, each `{ Action, Keys, Mode, Desc, Source, Conflicts }`. The
/// Input mock binds from it, so a test presses what H7 would bind.
fn keymap(lua: &Lua, manifest: &mlua::Value) -> mlua::Result<Table> {
    use crate::keymap::{self, Action, Mode, Overrides, Tier};
    let manifest = manifest.as_table();
    let plugin: String = (manifest.map(|m| m.get::<Option<String>>("name")))
        .transpose()?
        .flatten()
        .unwrap_or_else(|| "plugin".to_string());
    let mut actions = Vec::new();
    let declared: Option<Table> = manifest.map(|m| m.get("keys")).transpose()?.flatten();
    for pair in declared
        .iter()
        .flat_map(|t| t.pairs::<String, mlua::Value>())
    {
        let (action, decl) = pair?;
        let Some(decl) = decl.as_table().filter(|_| !action.starts_with("x-")) else {
            continue;
        };
        let keys = match decl.get::<mlua::Value>("keys")? {
            mlua::Value::String(key) => vec![key.to_str()?.to_string()],
            mlua::Value::Table(list) => list
                .sequence_values::<String>()
                .collect::<mlua::Result<_>>()?,
            _ => Vec::new(),
        };
        // As the server: composer and transcript resolve as global for now.
        let mode = decl.get::<Option<String>>("mode")?;
        let mode = match mode.as_deref().and_then(Mode::parse) {
            Some(Mode::Surface) => Mode::Surface,
            _ => Mode::Global,
        };
        actions.push(Action {
            id: format!("{plugin}.{action}"),
            plugin: plugin.clone(),
            tier: Tier::Unverified,
            mode,
            desc: decl
                .get::<Option<String>>("description")?
                .unwrap_or_default(),
            keys,
        });
    }
    // By id, as the server reads a manifest's actions (a sorted map).
    actions.sort_by(|a, b| a.id.cmp(&b.id));
    let map = keymap::resolve(&actions, &Overrides::default(), &Overrides::default());
    let bindings = lua.create_table()?;
    for b in &map.bindings {
        let mut conflicts: Vec<&str> = Vec::new();
        for c in map.conflicts.iter().filter(|c| c.mode == b.mode) {
            let other = if c.lost == b.action {
                c.kept.as_str()
            } else if c.kept == b.action {
                c.lost.as_str()
            } else {
                continue;
            };
            if !conflicts.contains(&other) {
                conflicts.push(other);
            }
        }
        let t = lua.create_table()?;
        t.set("Action", b.action.as_str())?;
        t.set(
            "Keys",
            lua.create_sequence_from(b.keys.iter().map(String::as_str))?,
        )?;
        t.set("Mode", b.mode.name())?;
        t.set("Desc", b.desc.as_str())?;
        t.set("Source", b.source.name())?;
        t.set("Conflicts", lua.create_sequence_from(conflicts)?)?;
        bindings.set(b.action.as_str(), t)?;
    }
    let out = lua.create_table()?;
    out.set("Leader", map.leader)?;
    out.set("Bindings", bindings)?;
    Ok(out)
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

/// Compare `text` with `tests/snapshots/<stem>.<name>.txt` of the plugin
/// at `root`, or write it with `update`.
fn snapshot(root: &Path, stem: &str, name: &str, text: &str, update: bool) -> Result<(), String> {
    // Lowercase only: "Bar" and "bar" would share one file on Windows and macOS.
    let plain = |c: char| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | ' ')
    };
    if name.is_empty() || name.starts_with('.') || !name.chars().all(plain) {
        return Err(format!(
            "snapshot name {name:?}: use lowercase letters, digits, spaces, '-', '_' and '.'"
        ));
    }
    let dir = root.join("tests").join("snapshots");
    let file: PathBuf = dir.join(format!("{stem}.{name}.txt"));
    let want = format!("{}\n", text.trim_end_matches('\n'));
    let shown = format!("tests/snapshots/{stem}.{name}.txt");
    if update {
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let dir = inside(root, &dir)?;
        let file = dir.join(format!("{stem}.{name}.txt"));
        // A link, even a broken one, could point out of the plugin.
        if fs::symlink_metadata(&file).is_ok() {
            inside(root, &file)?;
        }
        return fs::write(&file, want).map_err(|e| format!("{shown}: {e}"));
    }
    let file = match inside(root, &file) {
        Ok(file) => file,
        Err(_) if fs::symlink_metadata(&file).is_err() => {
            return Err(format!(
                "no snapshot {shown}: run h7 plugin test --update to write it"
            ));
        }
        Err(e) => return Err(e),
    };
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
