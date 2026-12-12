//! Sandboxed Luau states. `build` is the only place states are made, and its
//! setup order is fixed.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};

use crate::api::host_fn;
use crate::gate::Gate;
use crate::limits::MAX_MODULE_BYTES;

/// A bare state: no sandbox yet. The thread pool makes `call_async` cheaper.
///
/// `catch_rust_panics(false)` makes mlua's own `pcall` and `xpcall` refuse to
/// catch a panic that crossed into Luau. That alone does not protect the
/// host: Luau compiles a call of the global `pcall` to its own fast protected
/// call, which catches everything. What does is that no host panic ever
/// crosses into Luau (see `api::host_fn`); this is a second layer.
pub fn new_state() -> mlua::Result<Lua> {
    Lua::new_with(
        StdLib::ALL_SAFE,
        LuaOptions::new()
            .catch_rust_panics(false)
            .thread_pool_size(16),
    )
}

/// The only way a chunk is compiled: text mode, explicit name.
///
/// Luau does not verify bytecode, so a binary chunk must never be accepted.
pub fn load_text(lua: &Lua, source: &[u8], chunk_name: &str) -> mlua::Result<Function> {
    lua.load(source)
        .set_name(chunk_name)
        .set_mode(ChunkMode::Text)
        .into_function()
}

/// One module of a plugin, by canonical path.
enum Module {
    /// Its chunk is running: a second `require` of it is a cycle.
    Loading,
    Loaded(Value),
}

/// Takes a module's `Loading` mark out of the cache again unless the module
/// loaded, on every way out (a panic included): a mark left behind would make
/// every later `require` of it a "cycle".
struct LoadingMark<'a> {
    modules: &'a RefCell<HashMap<PathBuf, Module>>,
    path: Option<PathBuf>,
}

impl LoadingMark<'_> {
    fn loaded(mut self, value: Value) {
        if let Some(path) = self.path.take() {
            self.modules
                .borrow_mut()
                .insert(path, Module::Loaded(value));
        }
    }
}

impl Drop for LoadingMark<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Ok(mut modules) = self.modules.try_borrow_mut()
        {
            modules.remove(&path);
        }
    }
}

/// Reads a module file: a regular file of at most `MAX_MODULE_BYTES`. (Not a
/// FIFO, which would block the plugin thread, nor a device.)
fn read_module(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|_| "not found".to_owned())?;
    let metadata = file.metadata().map_err(|_| "not found".to_owned())?;
    if !metadata.is_file() {
        return Err("not a regular file".to_owned());
    }
    // Bounded by the read, not by the size seen above: the file may grow.
    let mut source = Vec::new();
    file.take(MAX_MODULE_BYTES + 1)
        .read_to_end(&mut source)
        .map_err(|error| error.to_string())?;
    if source.len() as u64 > MAX_MODULE_BYTES {
        return Err(format!("too large (more than {MAX_MODULE_BYTES} bytes)"));
    }
    Ok(source)
}

/// Replaces the global `require` by one that resolves only inside
/// `plugin_dir`: `require("a/b")` is `<plugin_dir>/a/b.luau`, run once.
///
/// A module's chunk runs inside this host function, so it cannot call an
/// async host function at its top level.
pub fn install_require(lua: &Lua, plugin_dir: &Path) -> mlua::Result<()> {
    let root = std::fs::canonicalize(plugin_dir).map_err(|error| {
        mlua::Error::runtime(format!(
            "plugin directory {}: {error}",
            plugin_dir.display()
        ))
    })?;
    // The closure captures the root and the cache, never a `Lua`. The cached
    // values are handles, which do not keep the state alive.
    let modules: RefCell<HashMap<PathBuf, Module>> = RefCell::new(HashMap::new());
    let require = host_fn(lua, move |lua, name: String| {
        if name.starts_with('@') {
            return Err(mlua::Error::runtime(format!(
                "require: '{name}' is not a module; H7's standard library is already loaded as h7.mailbox and h7.workflow"
            )));
        }
        let refused = name.is_empty()
            || name.contains("..")
            || name.contains(':')
            || name.contains('\0')
            || name.starts_with('/')
            || name.starts_with('\\');
        if refused {
            return Err(mlua::Error::runtime(format!(
                "require: invalid module name '{name}'"
            )));
        }
        let not_found = || mlua::Error::runtime(format!("require: module '{name}' not found"));
        // Canonical, so that a symlink (or any spelling the checks above
        // missed) that leads out of the plugin directory is seen for what it
        // is.
        let path =
            std::fs::canonicalize(root.join(format!("{name}.luau"))).map_err(|_| not_found())?;
        if !path.starts_with(&root) {
            return Err(not_found());
        }
        // No borrow of the cache is held while the module's chunk runs: it
        // may call `require` itself.
        match modules.borrow().get(&path) {
            Some(Module::Loaded(value)) => return Ok(value.clone()),
            Some(Module::Loading) => {
                return Err(mlua::Error::runtime(format!(
                    "require: module '{name}' requires itself"
                )));
            }
            None => {}
        }
        let source = read_module(&path).map_err(|reason| {
            mlua::Error::runtime(format!("require: module '{name}': {reason}"))
        })?;
        modules.borrow_mut().insert(path.clone(), Module::Loading);
        let mark = LoadingMark {
            modules: &modules,
            path: Some(path),
        };
        let value = load_text(lua, &source, &format!("@{name}"))
            .and_then(|chunk| chunk.call::<Value>(()))?;
        mark.loaded(value.clone());
        Ok(value)
    })?;
    lua.globals().set("require", require)
}

/// Makes `table` and every table reachable from it through keys, values and
/// metatables read-only. Cycle-safe, and without native recursion.
fn freeze(table: &Table) -> mlua::Result<()> {
    let mut seen = HashSet::new();
    let mut pending = vec![table.clone()];
    while let Some(table) = pending.pop() {
        if !seen.insert(table.to_pointer()) {
            continue;
        }
        table.for_each(|key: Value, value: Value| {
            for nested in [key, value] {
                if let Value::Table(nested) = nested {
                    pending.push(nested);
                }
            }
            Ok(())
        })?;
        if let Some(metatable) = table.metatable() {
            pending.push(metatable);
        }
        table.set_readonly(true);
    }
    Ok(())
}

/// The limit of a state's Luau heap, in bytes: app data of every state
/// `build` makes. (mlua can set the limit but not read it back.)
#[derive(Debug, Clone, Copy)]
pub struct MemoryLimit(pub usize);

/// Builds the state of one plugin. `install_api` returns the finished `h7`
/// table; `memory_bytes` is the limit of the Luau heap.
pub fn build(
    plugin_dir: &Path,
    memory_bytes: usize,
    install_api: impl FnOnce(&Lua) -> mlua::Result<Table>,
) -> mlua::Result<(Lua, Arc<Gate>)> {
    let lua = new_state()?;
    // 1. The one-shot interrupt, registered with the watchdog (watching is not optional). It costs nothing
    //    while disarmed. First: every host function latches its panics in it.
    let gate = Gate::install(&lua)?;
    let g = lua.globals();
    // 2. No dynamic code. (Luau has no io, package, load, dofile or loadfile to remove.) No `getfenv`
    //    (it turns off Luau's safe-environment optimisations) or `setfenv` (it would rebind the globals
    //    of the host's own Luau code).
    for name in ["loadstring", "getfenv", "setfenv"] {
        g.set(name, Value::Nil)?;
    }
    // 3. No plugin-made coroutines, and no way to reach a coroutine the host made: the slicing interrupt
    //    would yield them to plugin code, an async host function called inside one hands the plugin
    //    mlua's internal "pending" marker, and a handler resuming another handler's thread would run that
    //    handler's code inside its own call. `coroutine.yield` stays: mlua's own async machinery looks it
    //    up when it makes an async function.
    let co: Table = g.get("coroutine")?;
    for name in ["create", "wrap", "running", "resume", "close", "status"] {
        co.set(name, Value::Nil)?;
    }
    // 4. mlua's default `require` reads any file (`require("../secret")` works): replace it.
    install_require(&lua, plugin_dir)?;
    // 5. The whole API, `print` included. Globals set from Rust after sandboxing would land in the
    //    plugin-writable proxy table, so nothing is added later.
    let h7 = install_api(&lua)?;
    g.set("h7", &h7)?;
    // 6. `sandbox(true)` freezes only the top level of `h7`: freeze every nested table ourselves.
    freeze(&h7)?;
    // 7. LAST: library tables, builtin metatables and the real globals become read-only, `collectgarbage`
    //    becomes count-only, and script globals go to a per-state proxy.
    lua.sandbox(true)?;
    // 8. Only the plugin's own allocations count against its limit.
    lua.set_memory_limit(memory_bytes)?;
    lua.set_app_data(MemoryLimit(memory_bytes));
    Ok((lua, gate))
}
