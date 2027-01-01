//! `h7-server plugin test`: runs a plugin's spec files (`tests/*.spec.luau`)
//! against the real plugin host.
//!
//! Each spec runs in its own Luau state with `describe`, `it`,
//! `beforeEach`, `expect` and `H7Test`. `H7Test.new()` makes a fake H7
//! that runs the plugin under test as a dev plugin: the real plugin actor
//! and `svc/plugins`, the Warden as the gate, fake schema services the
//! spec stubs, and a clock that moves only when the spec says. A run
//! never touches the network, the person's home, or the system clock.
//! The gates are production's: the spec gives the workspaces and the
//! consents, and a refusal or a call no stub answers fails the spec
//! unless it says it expects it (contract spec 7.8).
//!
//! `H7Test.new({ Plugins = { "provider" } })` loads other plugins beside
//! it, each with its own grant, so calls between them take the real
//! export path ([`find_plugin`] says where each is found).
//!
//! `H7Test.new({ Dry = true })` runs it dry (plugin API v3 16.6), and
//! [`dry_run`] runs a plugin dry on a scratch thread with no spec
//! (`h7-server plugin dry-run`).
//!
//! See `docs/plugins/testing.md` for the spec API.

mod codec;
mod harness;
mod node;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value as Lv};
use serde::Serialize;

use self::harness::{Made, Plugin};

pub use self::harness::{DryTrace, EPOCH_MS, SCRATCH_THREAD};

/// Why the specs could not run at all.
#[derive(Debug, thiserror::Error)]
pub enum TestError {
    #[error("{} is not a plugin: {}", .dir.display(), .problems.join("; "))]
    NotAPlugin { dir: PathBuf, problems: Vec<String> },
    #[error("{} has no tests: add tests/<name>.spec.luau", .0.display())]
    NoSpecs(PathBuf),
    #[error("the dry run of {} did not finish: {why}", .dir.display())]
    DryRun { dir: PathBuf, why: String },
    #[error("the tests folder of {} does not read", .dir.display())]
    Read {
        dir: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Why a plugin a spec names in `Plugins` does not load.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FindError {
    #[error("{0:?} is not a plugin name: Plugins takes folder names, such as \"provider\"")]
    BadName(String),
    #[error(
        "no plugin {name}: it is looked for next to {} and in the repo's plugins/",
        .beside.display()
    )]
    Missing { name: String, beside: PathBuf },
    #[error("{} is not a plugin: {}", .dir.display(), .problems.join("; "))]
    NotAPlugin { dir: PathBuf, problems: Vec<String> },
}

/// One test case: `<spec> > <describe> > <it>`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CaseResult {
    pub name: String,
    pub ok: bool,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Every case of a run, in spec then source order.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Report {
    pub passed: usize,
    pub failed: usize,
    pub tests: Vec<CaseResult>,
}

impl Report {
    fn push(&mut self, name: String, failure: Option<String>) {
        if failure.is_some() {
            self.failed += 1;
        } else {
            self.passed += 1;
        }
        self.tests.push(CaseResult {
            name,
            ok: failure.is_none(),
            message: failure,
        });
    }

    /// The text report: one `ok`/`not ok` line per case, then the totals.
    pub fn text(&self) -> String {
        self.render(&crate::term::Term::PLAIN)
    }

    /// [`Report::text`], or on a terminal (`t`) a check or a cross per
    /// case, the messages under the failed ones, and the counts in colour.
    pub fn render(&self, t: &crate::term::Term) -> String {
        if !t.rich {
            return self.plain();
        }
        let mut out = String::new();
        for t_case in &self.tests {
            match &t_case.message {
                None => out.push_str(&t.ok("", &t_case.name, "")),
                Some(m) => {
                    out.push_str(&t.fail("", &t_case.name, ""));
                    for line in m.lines() {
                        out.push('\n');
                        out.push_str(&format!("      {line}"));
                    }
                }
            }
            out.push('\n');
        }
        let failed = format!("{} failed", self.failed);
        out.push_str(&format!(
            "\n  {}{}{}\n",
            t.green(&format!("{} passed", self.passed)),
            t.grey(" \u{00b7} "),
            if self.failed > 0 {
                t.red(&failed)
            } else {
                t.grey(&failed)
            }
        ));
        out
    }

    fn plain(&self) -> String {
        let mut out = String::new();
        for (i, t) in self.tests.iter().enumerate() {
            let n = i + 1;
            match &t.message {
                None => out.push_str(&format!("ok {n} - {}\n", t.name)),
                Some(m) => out.push_str(&format!(
                    "not ok {n} - {}\n  # {}\n",
                    t.name,
                    m.replace('\n', "\n  # ")
                )),
            }
        }
        out.push_str(&format!("{} passed, {} failed\n", self.passed, self.failed));
        out
    }
}

/// The spec files of the plugin at `dir`, sorted.
pub fn specs(dir: &Path) -> Result<Vec<PathBuf>, TestError> {
    let tests = dir.join("tests");
    let read = match std::fs::read_dir(&tests) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(TestError::NoSpecs(dir.to_path_buf()));
        }
        Err(source) => return Err(TestError::Read { dir: tests, source }),
    };
    let mut found = Vec::new();
    for entry in read {
        let path = entry
            .map_err(|source| TestError::Read {
                dir: tests.clone(),
                source,
            })?
            .path();
        let is_spec = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".spec.luau"));
        if is_spec && path.is_file() {
            found.push(path);
        }
    }
    found.sort();
    if found.is_empty() {
        return Err(TestError::NoSpecs(dir.to_path_buf()));
    }
    Ok(found)
}

/// Runs every spec of the plugin at `dir`. `filter` keeps the cases whose
/// `<spec> > <describe> > <it>` name contains it.
pub fn run(dir: &Path, filter: Option<&str>) -> Result<Report, TestError> {
    let manifest =
        h7_plugins_host::manifest::parse_dir(dir).map_err(|problems| TestError::NotAPlugin {
            dir: dir.to_path_buf(),
            problems: problems.iter().map(ToString::to_string).collect(),
        })?;
    let plugin = Rc::new(Plugin {
        dir: dir.to_path_buf(),
        name: manifest.name,
    });
    let mut report = Report::default();
    for spec in specs(dir)? {
        run_spec(&plugin, &spec, filter, &mut report);
    }
    Ok(report)
}

/// Runs the plugin at `dir` dry on a fake H7 (plugin API v3 16.6): it
/// starts, then a scratch thread is made and runs one turn. Its reads go
/// through with an empty success; every other call is held back and is
/// in the trace.
pub fn dry_run(dir: &Path) -> Result<DryTrace, TestError> {
    let manifest =
        h7_plugins_host::manifest::parse_dir(dir).map_err(|problems| TestError::NotAPlugin {
            dir: dir.to_path_buf(),
            problems: problems.iter().map(ToString::to_string).collect(),
        })?;
    let deps: Vec<String> = manifest.dependencies.keys().cloned().collect();
    let plugin = Rc::new(Plugin {
        dir: dir.to_path_buf(),
        name: manifest.name,
    });
    let failed = |e: mlua::Error| TestError::DryRun {
        dir: dir.to_path_buf(),
        why: clean(&e),
    };
    let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new()).map_err(failed)?;
    h7_plugins_runtime::stdlib::harden(&lua).map_err(failed)?;
    harness::dry_trace(&lua, plugin, &deps).map_err(failed)
}

/// The plugin `name` that a spec loads beside the plugin under test
/// (`H7Test.new({ Plugins = { name } })`): the plugin under test itself,
/// else the folder `name` next to it (the other fixtures, or the repo's
/// other plugins), else `plugins/<name>` of the repo that holds it.
pub(crate) fn find_plugin(under_test: &Plugin, name: &str) -> Result<Plugin, FindError> {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain {
        return Err(FindError::BadName(name.to_string()));
    }
    if name == under_test.name {
        return Ok(Plugin {
            dir: under_test.dir.clone(),
            name: under_test.name.clone(),
        });
    }
    let here = std::path::absolute(&under_test.dir).unwrap_or_else(|_| under_test.dir.clone());
    let beside = here.parent().map(|p| p.join(name));
    let in_repo = here
        .ancestors()
        .find(|a| a.join("plugins/registry.toml").is_file())
        .map(|repo| repo.join("plugins").join(name));
    let dir = beside
        .into_iter()
        .chain(in_repo)
        .find(|d| d.join("plugin.toml").is_file())
        .ok_or_else(|| FindError::Missing {
            name: name.to_string(),
            beside: under_test.dir.clone(),
        })?;
    let manifest =
        h7_plugins_host::manifest::parse_dir(&dir).map_err(|problems| FindError::NotAPlugin {
            dir: dir.clone(),
            problems: problems.iter().map(ToString::to_string).collect(),
        })?;
    Ok(Plugin {
        dir,
        name: manifest.name,
    })
}

fn spec_name(spec: &Path) -> String {
    let file = spec.file_name().and_then(|n| n.to_str()).unwrap_or("spec");
    file.strip_suffix(".spec.luau").unwrap_or(file).to_string()
}

/// Runs one spec file's cases into `report`. A spec that does not load is
/// one failed case.
fn run_spec(plugin: &Rc<Plugin>, spec: &Path, filter: Option<&str>, report: &mut Report) {
    let name = spec_name(spec);
    let made: Made = Rc::default();
    let result = run_cases(plugin, spec, &name, filter, &made, report);
    stop_all(&made);
    if let Err(e) = result {
        report.push(format!("{name} (harness)"), Some(clean(&e)));
    }
}

fn run_cases(
    plugin: &Rc<Plugin>,
    spec: &Path,
    name: &str,
    filter: Option<&str>,
    made: &Made,
    report: &mut Report,
) -> mlua::Result<()> {
    let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new())?;
    h7_plugins_runtime::stdlib::harden(&lua)?;
    let runner = load_runner(&lua, plugin, spec, name, made)?;
    let load: Function = runner.get("load")?;
    if let Err(e) = load.call::<()>(()) {
        report.push(format!("{name} (load)"), Some(clean(&e)));
        return Ok(());
    }
    let cases: Function = runner.get("cases")?;
    let names: Vec<String> = cases.call(filter)?;
    let run: Function = runner.get("run")?;
    for (i, case) in names.into_iter().enumerate() {
        let mut failure: Option<String> = match run.call(i + 1) {
            Ok(f) => f,
            Err(e) => Some(clean(&e)),
        };
        // A fault no step raised (the spec caught the step's own error)
        // still fails the case.
        if failure.is_none() {
            let left: Vec<String> = made.borrow().iter().flat_map(|t| t.take_faults()).collect();
            if !left.is_empty() {
                failure = Some(left.join("\n"));
            }
        }
        stop_all(made);
        report.push(format!("{name} > {case}"), failure);
    }
    Ok(())
}

fn stop_all(made: &Made) {
    let tests: Vec<_> = made.borrow_mut().drain(..).collect();
    for t in tests {
        t.stop();
    }
}

/// An error's own text, without the Rust callback wrapping.
fn clean(e: &mlua::Error) -> String {
    match e {
        mlua::Error::CallbackError { cause, .. } => clean(cause),
        mlua::Error::RuntimeError(m) | mlua::Error::SyntaxError { message: m, .. } => m.clone(),
        mlua::Error::ExternalError(e) => e.to_string(),
        other => other.to_string(),
    }
}

/// Loads the runner for `spec` with its globals, `require` and `H7Test`.
fn load_runner(
    lua: &Lua,
    plugin: &Rc<Plugin>,
    spec: &Path,
    name: &str,
    made: &Made,
) -> mlua::Result<Table> {
    let h7test = harness::h7test(lua, Rc::clone(plugin), Rc::clone(made))?;
    let h7 = detached_h7(lua)?;
    let native = lua.create_table()?;
    let root = plugin.dir.clone();
    let cache: Rc<RefCell<HashMap<PathBuf, Lv>>> = Rc::default();
    let spec_path = spec.to_path_buf();
    // `load(env)`: the spec's chunk, with its own `require`.
    native.set(
        "load",
        lua.create_function(move |lua, env: Table| {
            load_file(lua, &root, &spec_path, &env, &cache)
        })?,
    )?;
    let globals = lua.globals();
    lua.load(include_str!("runner.luau"))
        .set_name("=runner")
        .call((native, h7test, h7, globals, name))
}

/// A chunk of the plugin folder with an environment of its own: the
/// shared globals plus a `require` that resolves next to the file.
/// Returns a function that runs it.
fn load_file(
    lua: &Lua,
    root: &Path,
    file: &Path,
    shared: &Table,
    cache: &Rc<RefCell<HashMap<PathBuf, Lv>>>,
) -> mlua::Result<Function> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| mlua::Error::runtime(format!("{} does not read: {e}", file.display())))?;
    let env = lua.create_table()?;
    let mt = lua.create_table()?;
    mt.set("__index", shared)?;
    env.set_metatable(Some(mt))?;
    let (r, dir, s, c) = (
        root.to_path_buf(),
        file.parent().map(Path::to_path_buf).unwrap_or_default(),
        shared.clone(),
        Rc::clone(cache),
    );
    env.raw_set(
        "require",
        lua.create_function(move |lua, path: String| require(lua, &r, &dir, &path, &s, &c))?,
    )?;
    let shown = file.strip_prefix(root).unwrap_or(file);
    lua.load(source)
        .set_name(format!("@{}", shown.display()))
        .set_environment(env)
        .into_function()
}

/// `require("./x")`, `require("../src/x")`: a module of the plugin folder,
/// relative to the requiring file, run once.
fn require(
    lua: &Lua,
    root: &Path,
    dir: &Path,
    path: &str,
    shared: &Table,
    cache: &Rc<RefCell<HashMap<PathBuf, Lv>>>,
) -> mlua::Result<Lv> {
    if !(path.starts_with("./") || path.starts_with("../")) {
        return Err(mlua::Error::runtime(format!(
            "require({path:?}): a spec requires files of its plugin, such as \"../src/format\""
        )));
    }
    let mut at = dir.to_path_buf();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                at.pop();
            }
            p => at.push(p),
        }
    }
    let file = ["luau", "lua"]
        .iter()
        .map(|ext| at.with_extension(ext))
        .chain(std::iter::once(at.join("init.luau")))
        .find(|f| f.is_file())
        .ok_or_else(|| mlua::Error::runtime(format!("require({path:?}): no such file")))?;
    if !file.starts_with(root) {
        return Err(mlua::Error::runtime(format!(
            "require({path:?}): the file is outside the plugin folder"
        )));
    }
    if let Some(v) = cache.borrow().get(&file) {
        return Ok(v.clone());
    }
    let chunk = load_file(lua, root, &file, shared, cache)?;
    let value: Lv = chunk.call(())?;
    let value = if value.is_nil() {
        Lv::Boolean(true)
    } else {
        value
    };
    cache.borrow_mut().insert(file, value.clone());
    Ok(value)
}

/// The `h7` global of a spec: there is no H7 outside `H7Test`.
fn detached_h7(lua: &Lua) -> mlua::Result<Table> {
    let h7 = lua.create_table()?;
    h7.set(
        "GetService",
        lua.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
            Err(mlua::Error::runtime(
                "the h7 global is not connected in a spec: start an H7Test, which runs the plugin",
            ))
        })?,
    )?;
    Ok(h7)
}
