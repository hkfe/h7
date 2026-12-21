//! One Luau VM per plugin (design spec 7.1): its own sandboxed globals
//! (`h7` and the safe standard library, frozen), its own heap limit and
//! budgets. A fault in one entry stops only that entry; out-of-memory or
//! a panic in host code kills the VM, never its worker.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};

use super::budget::{Budgets, Entry, Gate, check_heap};
use crate::{Grant, ServiceRegistry};

/// Globals a plugin must not have: they read or replace another
/// function's environment, or load code outside the plugin loader.
const REMOVED: [&str; 5] = ["getfenv", "setfenv", "loadstring", "load", "require"];

/// The error Luau raises when an allocation fails.
const NO_MEMORY: &str = "not enough memory";

/// `pcall`, `xpcall` and `coroutine.resume`, wrapped: an out-of-memory
/// they caught is raised again, and a caught overrun stops the entry, so
/// neither can be swallowed. `coroutine.wrap` puts the file and line in
/// front of the error, so out-of-memory is matched at the end. The base
/// `pcall` is mlua's, which raises a host panic again: `resume` hands its
/// error to it so a panic inside a coroutine is not swallowed either.
const GUARDS: &str = r#"
local pcall, xpcall, resume, check, NO_MEMORY = ...
local error, type, sub = error, type, string.sub
local function no_memory(err)
    return type(err) == "string" and sub(err, -#NO_MEMORY) == NO_MEMORY
end
local function pass(ok, ...)
    if not ok then
        if no_memory((...)) then
            error(NO_MEMORY, 0)
        end
        check()
    end
    return ok, ...
end
return function(f, ...)
    return pass(pcall(f, ...))
end, function(f, handler, ...)
    return pass(xpcall(f, function(err)
        if no_memory(err) then
            return err
        end
        return handler(err)
    end, ...))
end, function(co, ...)
    local function rethrow(ok, ...)
        if not ok then
            pcall(error, (...))
        end
        return ok, ...
    end
    return pass(rethrow(resume(co, ...)))
end
"#;

/// How to build a plugin's VM.
#[derive(Clone, Default)]
pub struct VmConfig {
    pub budgets: Budgets,
    services: Option<(Arc<ServiceRegistry>, Arc<Grant>)>,
}

impl VmConfig {
    pub fn new(budgets: Budgets) -> Self {
        VmConfig {
            budgets,
            services: None,
        }
    }

    /// `h7:GetService` in the VM hands out `registry`'s services as
    /// `grant` allows. Without it `h7` is an empty table.
    pub fn with_services(mut self, registry: Arc<ServiceRegistry>, grant: Grant) -> Self {
        self.services = Some((registry, Arc::new(grant)));
        self
    }
}

/// Why an entry stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The plugin raised an error; the VM goes on.
    Error(String),
    /// The entry ran past its budget; the VM goes on.
    Timeout {
        budget: Duration,
        /// The file whose code ran past it, if Luau code was found.
        file: Option<String>,
    },
    /// The VM ran out of its heap and is dead.
    OutOfMemory,
    /// Host code panicked inside the entry; the VM is dead.
    Panic(String),
    /// The VM is dead or gone: nothing ran.
    Dead,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Error(text) => write!(f, "{text}"),
            Fault::Timeout { budget, file } => {
                write!(f, "took longer than {} ms", budget.as_millis())?;
                match file {
                    Some(file) => write!(f, " in {file}"),
                    None => Ok(()),
                }
            }
            Fault::OutOfMemory => write!(f, "ran out of memory"),
            Fault::Panic(text) => write!(f, "H7 failed inside the plugin: {text}"),
            Fault::Dead => write!(f, "the plugin is not running"),
        }
    }
}

impl std::error::Error for Fault {}

/// One plugin's Luau state. It is not `Send`: it lives on one worker.
pub struct Vm {
    name: String,
    budgets: Budgets,
    gate: Rc<Gate>,
    /// `None` once dead.
    lua: Option<Lua>,
}

impl Vm {
    /// A fresh VM for the plugin `name`.
    pub fn new(name: &str, config: VmConfig) -> Result<Vm, String> {
        let heap = check_heap(config.budgets.heap).map_err(|err| format!("{name}: heap {err}"))?;
        let gate = Rc::new(Gate::default());
        // With panics not caught, mlua's `pcall` and `xpcall` raise a
        // host panic again, so it reaches `run` and kills the VM.
        let options = LuaOptions::new().catch_rust_panics(false);
        let lua =
            Lua::new_with(StdLib::ALL_SAFE, options).map_err(|err| format!("{name}: {err}"))?;
        base(&lua, &gate, config.services).map_err(|err| format!("{name}: {err}"))?;
        Gate::install(&gate, &lua);
        lua.set_memory_limit(heap)
            .map_err(|err| format!("{name}: {err}"))?;
        Ok(Vm {
            name: name.to_string(),
            budgets: config.budgets,
            gate,
            lua: Some(lua),
        })
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the VM still runs: not killed by out-of-memory or a panic.
    pub fn alive(&self) -> bool {
        self.lua.is_some()
    }

    /// The bytes its heap holds now; 0 once dead.
    pub fn heap(&self) -> usize {
        self.lua.as_ref().map_or(0, Lua::used_memory)
    }

    /// Runs `f` as one `entry`, within the entry's budget.
    pub fn run<R>(
        &mut self,
        entry: Entry,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        let Some(lua) = &self.lua else {
            return Err(Fault::Dead);
        };
        let gate = Rc::clone(&self.gate);
        let armed = gate.arm(self.budgets.of(entry));
        let result = catch_unwind(AssertUnwindSafe(|| f(lua)));
        let trip = armed.and_then(|armed| armed.end());
        let fault = match (result, trip) {
            (Err(panic), _) => {
                let text = (panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic".into());
                Fault::Panic(text)
            }
            (Ok(Err(err)), _) if out_of_memory(&err) => Fault::OutOfMemory,
            (_, Some(trip)) => Fault::Timeout {
                budget: trip.budget,
                file: trip.file,
            },
            (Ok(Err(err)), None) => Fault::Error(err.to_string()),
            (Ok(Ok(value)), None) => return Ok(value),
        };
        if matches!(fault, Fault::OutOfMemory | Fault::Panic(_)) {
            self.lua = None;
        }
        Err(fault)
    }

    /// Runs the chunk `source`, named `file` (`init.luau`), as one `entry`.
    pub fn exec(&mut self, entry: Entry, file: &str, source: &str) -> Result<(), Fault> {
        self.run(entry, |lua| {
            lua.load(source).set_name(format!("@{file}")).exec()
        })
    }
}

/// Builds the base environment, then freezes it with Luau's sandbox: the
/// globals, the libraries and `h7` become read-only, and the plugin's own
/// globals go in a writable table that reads through to them.
fn base(
    lua: &Lua,
    gate: &Rc<Gate>,
    services: Option<(Arc<ServiceRegistry>, Arc<Grant>)>,
) -> mlua::Result<()> {
    let globals = lua.globals();
    let h7 = lua.create_table()?;
    if let Some((registry, grant)) = services {
        h7.raw_set("GetService", registry.get_service(lua, grant)?)?;
    }
    globals.raw_set("h7", h7)?;
    for name in REMOVED {
        globals.raw_set(name, Value::Nil)?;
    }
    guard_catches(lua, gate, &globals)?;
    lua.sandbox(true)
}

/// Replaces `pcall`, `xpcall` and `coroutine.resume` with [`GUARDS`].
fn guard_catches(lua: &Lua, gate: &Rc<Gate>, globals: &Table) -> mlua::Result<()> {
    let coroutine: Table = globals.raw_get("coroutine")?;
    let gate = Rc::clone(gate);
    let check = lua.create_function(move |lua, ()| gate.check(lua))?;
    let (pcall, xpcall, resume): (Function, Function, Function) =
        lua.load(GUARDS).set_name("=h7").call((
            globals.raw_get::<Function>("pcall")?,
            globals.raw_get::<Function>("xpcall")?,
            coroutine.raw_get::<Function>("resume")?,
            check,
            NO_MEMORY,
        ))?;
    globals.raw_set("pcall", pcall)?;
    globals.raw_set("xpcall", xpcall)?;
    coroutine.raw_set("resume", resume)
}

/// Whether `err` is an allocation that failed, however it was wrapped.
fn out_of_memory(err: &mlua::Error) -> bool {
    match err {
        mlua::Error::MemoryError(_) => true,
        // The message's first line: a traceback may follow it.
        mlua::Error::RuntimeError(text) => {
            (text.lines().next()).is_some_and(|line| line.trim_end().ends_with(NO_MEMORY))
        }
        mlua::Error::CallbackError { cause, .. } => out_of_memory(cause),
        mlua::Error::WithContext { cause, .. } => out_of_memory(cause),
        _ => false,
    }
}
