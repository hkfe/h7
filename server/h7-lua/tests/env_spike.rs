//! What the plugin sandbox relies on in mlua (Luau, sandbox mode), kept as
//! a test so an mlua upgrade that changes it fails here first:
//! per-chunk environments, read-only standard libraries, `table.freeze`,
//! and an interrupt that stops endless loops even under `pcall`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Lua, Table, Value, VmState};

/// A sandboxed state without the escape hatches, and its read-only globals.
fn sandboxed() -> (Lua, Table) {
    let lua = Lua::new();
    for name in ["getfenv", "setfenv", "loadstring", "load", "require"] {
        lua.globals().raw_set(name, Value::Nil).unwrap();
    }
    lua.sandbox(true).unwrap();
    // In sandbox mode the main thread gets a writable proxy whose
    // `__index` is the real, read-only globals table.
    let proxy = lua.globals();
    let base = match proxy.metatable() {
        Some(meta) => meta.raw_get::<Table>("__index").unwrap(),
        None => proxy,
    };
    (lua, base)
}

/// A plugin's own environment: writes stay in it, reads fall through.
fn env(lua: &Lua, base: &Table) -> Table {
    let env = lua.create_table().unwrap();
    let meta = lua.create_table().unwrap();
    meta.raw_set("__index", base).unwrap();
    meta.raw_set("__metatable", false).unwrap();
    env.set_metatable(Some(meta)).unwrap();
    env
}

#[test]
fn the_real_globals_are_read_only() {
    let (_lua, base) = sandboxed();
    assert!(base.is_readonly());
    let string: Table = base.get("string").unwrap();
    assert!(string.is_readonly());
}

#[test]
fn each_chunk_keeps_its_own_environment() {
    let (lua, base) = sandboxed();
    let (a, b) = (env(&lua, &base), env(&lua, &base));
    let get_a: mlua::Function = lua
        .load("shared = 1; return function() return shared, string.lower('X') end")
        .set_name("@a.luau")
        .set_environment(a.clone())
        .eval()
        .unwrap();
    let seen: Value = lua
        .load("return shared")
        .set_name("@b.luau")
        .set_environment(b)
        .eval()
        .unwrap();
    assert!(seen.is_nil(), "b saw a's global");
    // A closure keeps its chunk's environment when called later.
    let (shared, lower): (i64, String) = get_a.call(()).unwrap();
    assert_eq!((shared, lower.as_str()), (1, "x"));
    assert_eq!(a.raw_get::<i64>("shared").unwrap(), 1);
    assert!(base.raw_get::<Value>("shared").unwrap().is_nil());
}

#[test]
fn standard_libraries_and_metatables_cannot_be_changed() {
    let (lua, base) = sandboxed();
    for code in [
        "string.lower = function(s) return s end",
        "table.insert = nil",
        "getmetatable('').__index.gsub = nil",
        "math.pi = 3",
        "setmetatable(string, {})",
    ] {
        let result = lua.load(code).set_environment(env(&lua, &base)).exec();
        let error = result.expect_err(code).to_string();
        assert!(
            error.contains("readonly") || error.contains("protected metatable"),
            "{code}: {error}"
        );
    }
}

#[test]
fn the_escape_hatches_are_gone() {
    let (lua, base) = sandboxed();
    let found: (Value, Value, Value, Value, Value) = lua
        .load("return getfenv, setfenv, loadstring, load, require")
        .set_environment(env(&lua, &base))
        .eval()
        .unwrap();
    assert!(found.0.is_nil() && found.1.is_nil() && found.2.is_nil());
    assert!(found.3.is_nil() && found.4.is_nil());
    // `_G`, if a chunk sees it, is the read-only globals, not its own env.
    let safe: bool = lua
        .load("return _G == nil or table.isfrozen(_G)")
        .set_environment(env(&lua, &base))
        .eval()
        .unwrap();
    assert!(safe);
}

#[test]
fn a_frozen_table_cannot_be_changed() {
    let (lua, base) = sandboxed();
    let module: Table = lua
        .load("return { f = function() return 1 end, inner = { x = 1 } }")
        .set_environment(env(&lua, &base))
        .eval()
        .unwrap();
    module.set_readonly(true);
    let inner: Table = module.get("inner").unwrap();
    inner.set_readonly(true);
    let probe = env(&lua, &base);
    probe.raw_set("m", module).unwrap();
    for code in ["m.f = nil", "m.inner.x = 2", "rawset(m, 'g', 1)"] {
        let error = lua
            .load(code)
            .set_environment(probe.clone())
            .exec()
            .expect_err(code)
            .to_string();
        assert!(error.contains("readonly"), "{code}: {error}");
    }
    let frozen: bool = lua
        .load("local t = table.freeze({}); return table.isfrozen(t)")
        .set_environment(env(&lua, &base))
        .eval()
        .unwrap();
    assert!(frozen);
}

/// A deadline the interrupt enforces; once tripped it stays tripped.
#[derive(Default)]
struct Gate {
    deadline: Cell<Option<Instant>>,
    tripped: Cell<bool>,
}

fn gated() -> (Lua, Table, Rc<Gate>) {
    let (lua, base) = sandboxed();
    let gate = Rc::new(Gate::default());
    let g = Rc::clone(&gate);
    lua.set_interrupt(move |_| {
        let late = g.deadline.get().is_some_and(|d| Instant::now() >= d);
        if late || g.tripped.get() {
            g.tripped.set(true);
            return Err(mlua::Error::runtime("took too long"));
        }
        Ok(VmState::Continue)
    });
    (lua, base, gate)
}

fn run_gated(lua: &Lua, base: &Table, gate: &Gate, code: &str) -> (mlua::Result<()>, Duration) {
    gate.tripped.set(false);
    gate.deadline
        .set(Some(Instant::now() + Duration::from_millis(50)));
    let begun = Instant::now();
    let result = lua.load(code).set_environment(env(lua, base)).exec();
    gate.deadline.set(None);
    gate.tripped.set(false);
    (result, begun.elapsed())
}

#[test]
fn the_interrupt_stops_an_endless_loop_in_a_sandboxed_chunk() {
    let (lua, base, gate) = gated();
    let (result, took) = run_gated(&lua, &base, &gate, "while true do end");
    assert!(result.unwrap_err().to_string().contains("took too long"));
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn pcall_cannot_swallow_the_interrupt() {
    let (lua, base, gate) = gated();
    let code = "while true do pcall(function() while true do end end) end";
    let (result, took) = run_gated(&lua, &base, &gate, code);
    assert!(result.is_err());
    assert!(took < Duration::from_secs(1), "{took:?}");
    let code = "local function f() pcall(f) f() end f()";
    let (result, took) = run_gated(&lua, &base, &gate, code);
    assert!(result.is_err());
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn the_state_works_after_an_interrupt() {
    let (lua, base, gate) = gated();
    let (result, _) = run_gated(&lua, &base, &gate, "while true do end");
    assert!(result.is_err());
    let two: i64 = lua
        .load("return 1 + 1")
        .set_environment(env(&lua, &base))
        .eval()
        .unwrap();
    assert_eq!(two, 2);
}
