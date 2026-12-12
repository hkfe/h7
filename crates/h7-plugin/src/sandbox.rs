//! Sandboxed Luau states. `build` is the only place states are made, and its
//! setup order is fixed.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};

use crate::gate::Gate;

/// A bare state: no sandbox yet. `catch_rust_panics(false)` keeps a host panic
/// out of reach of a plugin's `pcall`; the thread pool makes `call_async`
/// cheaper.
pub fn new_state() -> mlua::Result<Lua> {
    Lua::new_with(
        StdLib::ALL_SAFE,
        LuaOptions::new()
            .catch_rust_panics(false)
            .thread_pool_size(16),
    )
}

/// Put before every plugin chunk, on its first line (so line numbers stay).
///
/// Luau compiles a call of the global `pcall` or `xpcall` to a "fast
/// protected call" that never looks the global up, and that catches what
/// the host's `pcall` must not let a plugin catch: the panic of a host
/// function. The compiler only does that for a global the chunk never
/// assigns. This statement never runs, but it is such an assignment, so
/// plugin code always calls the `pcall` the host installed.
const NO_FAST_PCALL: &[u8] = b"if false then pcall, xpcall = nil end ";

/// The only way a chunk is compiled: text mode, explicit name.
///
/// Luau does not verify bytecode, so a binary chunk must never be accepted.
pub fn load_text(lua: &Lua, source: &[u8], chunk_name: &str) -> mlua::Result<Function> {
    lua.load([NO_FAST_PCALL, source].concat())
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
    let require = lua.create_function(move |lua, name: String| {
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
        let source = std::fs::read(&path).map_err(|_| not_found())?;
        modules.borrow_mut().insert(path.clone(), Module::Loading);
        let loaded =
            load_text(lua, &source, &format!("@{name}")).and_then(|chunk| chunk.call::<Value>(()));
        match loaded {
            Ok(value) => {
                modules
                    .borrow_mut()
                    .insert(path, Module::Loaded(value.clone()));
                Ok(value)
            }
            Err(error) => {
                modules.borrow_mut().remove(&path);
                Err(error)
            }
        }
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
    let g = lua.globals();
    // 1. No dynamic code. (Luau has no io, package, load, dofile or loadfile to remove.)
    g.set("loadstring", Value::Nil)?;
    // 2. No plugin-made coroutines: the slicing interrupt would yield them to plugin code, and an async host
    //    function called inside one hands the plugin mlua's internal "pending" marker. The rest of the
    //    `coroutine` table stays: mlua's own async machinery looks `coroutine.yield` up.
    let co: Table = g.get("coroutine")?;
    co.set("create", Value::Nil)?;
    co.set("wrap", Value::Nil)?;
    // 3. mlua's default `require` reads any file (`require("../secret")` works): replace it.
    install_require(&lua, plugin_dir)?;
    // 4. The whole API, `print` included. Globals set from Rust after sandboxing would land in the
    //    plugin-writable proxy table, so nothing is added later.
    let h7 = install_api(&lua)?;
    g.set("h7", &h7)?;
    // 5. `sandbox(true)` freezes only the top level of `h7`: freeze every nested table ourselves.
    freeze(&h7)?;
    // 6. The one-shot interrupt. It costs nothing while disarmed.
    let gate = Gate::install(&lua);
    // 7. LAST: library tables, builtin metatables and the real globals become read-only, `collectgarbage`
    //    becomes count-only, and script globals go to a per-state proxy.
    lua.sandbox(true)?;
    // 8. Only the plugin's own allocations count against its limit.
    lua.set_memory_limit(memory_bytes)?;
    lua.set_app_data(MemoryLimit(memory_bytes));
    Ok((lua, gate))
}
