//! One Luau VM per plugin (design spec 7.1): its own sandboxed globals
//! (`h7` and the safe standard library, frozen), its own heap limit and
//! budgets. A fault in one entry stops only that entry; out-of-memory or
//! a panic in host code kills the VM, never its worker.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use mlua::{Function, Lua, LuaOptions, MultiValue, StdLib, Table, Value};
use thiserror::Error;

use super::budget::{Budgets, Entry, Gate, HeapError, check_heap};
use super::lazy::Cause;
use super::profile::{Profile, Report};
use super::reactive;
use super::signal::{self, MAX_DELIVERIES, Slice};
pub use crate::fault::Fault;
use crate::faults::Level;
use crate::scrub::{REDACT_BYTES, redact};

/// Globals a plugin must not have: they read or replace another
/// function's environment, load code outside the plugin loader, or (`debug`)
/// reach the raw `pcall` under the guards.
const REMOVED: [&str; 6] = [
    "getfenv",
    "setfenv",
    "loadstring",
    "load",
    "require",
    "debug",
];

/// How many event budgets one [`Vm::deliver`] may take in all.
pub const DELIVER_BUDGETS: u32 = 5;

/// The error Luau raises when an allocation fails.
const NO_MEMORY: &str = "not enough memory";

/// `pcall`, `xpcall`, `coroutine.resume` and `coroutine.wrap`, wrapped: an
/// out-of-memory they caught is raised again as `OOM`, a value only the
/// guards hold, a host panic they caught is raised again, and a caught
/// overrun stops the entry, so none can be swallowed. `is_oom` (Rust)
/// tells a real out-of-memory from a plugin's error and marks the VM.
///
/// The base `pcall` and `xpcall` are Luau's own, which a task can yield
/// across, so `Await` works under them (mlua's panic-safe ones are C
/// calls, which cannot be yielded across). They catch a host panic too:
/// `is_oom` raises it again, as mlua does whenever a caught panic reaches
/// Rust, so every caught error goes through it before the plugin sees it.
/// Inside an `xpcall` handler a raise would only become "error in error
/// handling", so `fatal` catches it there and the handler returns it, for
/// `pass` to raise once the handler is done.
const GUARDS: &str = r#"
local pcall, xpcall, create, resume, is_oom, check = ...
local error, rawequal, pack, unpack = error, rawequal, table.pack, table.unpack
local OOM = {}
local function no_memory(err)
    return rawequal(err, OOM) or is_oom(err)
end
local function pass(ok, ...)
    if not ok then
        if no_memory((...)) then
            error(OOM, 0)
        end
        check()
    end
    return ok, ...
end
-- What an xpcall handler must hand on instead of `err`: OOM for an
-- out-of-memory, the host panic (raised again by `pass`), or nil.
local function fatal(err)
    local ok, hit = pcall(no_memory, err)
    if not ok then
        return hit
    end
    if hit then
        return OOM
    end
    return nil
end
local function guarded_resume(co, ...)
    return pass(resume(co, ...))
end
return function(f, ...)
    return pass(pcall(f, ...))
end, function(f, handler, ...)
    return pass(xpcall(f, function(err)
        local out = fatal(err)
        if out ~= nil then
            return out
        end
        -- Luau turns a failing handler into "error in error handling",
        -- which would hide an out-of-memory or a panic: catch it here.
        local ok
        ok, out = pcall(handler, err)
        if ok then
            return out
        end
        local hit = fatal(out)
        if hit ~= nil then
            return hit
        end
        error(out, 0)
    end, ...))
end, guarded_resume, function(f)
    local co = create(f)
    return function(...)
        local out = pack(guarded_resume(co, ...))
        if not out[1] then
            error(out[2], 2)
        end
        return unpack(out, 2, out.n)
    end
end
"#;

/// Fills the language helpers on a VM's `h7` table (`h7.Self`,
/// `h7.null`, `h7:Array`, `h7:Error`) before the base is frozen. The host
/// gives it: the JSON codec those helpers belong to lives there.
pub type Language = Arc<dyn Fn(&Lua, &Table) -> mlua::Result<()> + Send + Sync>;

/// Makes `h7.GetService` for one VM (the host's bridge, Task 6).
pub type GetService = Arc<dyn Fn(&Lua) -> mlua::Result<Function> + Send + Sync>;

/// Where the plugin's `print` (info) and `warn` lines go, redacted: the
/// host puts them in the plugin's log.
pub type Print = Arc<dyn Fn(Level, &str) + Send + Sync>;

/// How to build a plugin's VM.
#[derive(Clone, Default)]
pub struct VmConfig {
    pub budgets: Budgets,
    get_service: Option<GetService>,
    about: Option<Box<About>>,
    /// Where `math.random` starts: a test's seed, so the plugin draws the
    /// same numbers each run. `None`: Luau's own.
    seed: Option<i32>,
    language: Option<Language>,
    print: Option<Print>,
}

/// What `h7:About()` answers: H7's build and the system it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub version: String,
    /// `stable`, `pre`, `nightly` or `dev`.
    pub channel: String,
    /// `windows`, `macos` or `linux`.
    pub os: String,
    pub arch: String,
    /// H7's home folder.
    pub home: String,
}

impl VmConfig {
    pub fn new(budgets: Budgets) -> Self {
        VmConfig {
            budgets,
            get_service: None,
            about: None,
            seed: None,
            language: None,
            print: None,
        }
    }

    /// `math.random` in the VM starts from `seed` (a test's), so it draws
    /// the same numbers each run.
    pub fn with_seed(mut self, seed: i32) -> Self {
        self.seed = Some(seed);
        self
    }

    /// `language` fills the VM's `h7` with its helpers before the base
    /// is frozen. Without it `h7.Self`, `h7.null`, `h7.Array` and
    /// `h7.Error` are nil.
    pub fn with_language(mut self, language: Language) -> Self {
        self.language = Some(language);
        self
    }

    /// `h7:About()` in the VM answers `about`. Without it `h7.About` is nil.
    pub fn with_about(mut self, about: About) -> Self {
        self.about = Some(Box::new(about));
        self
    }

    /// `h7:GetService` in the VM is what `get` makes. Without it
    /// `h7.GetService` is nil.
    pub fn with_get_service(mut self, get: GetService) -> Self {
        self.get_service = Some(get);
        self
    }

    /// `print` and `warn` in the VM hand their line, redacted, to
    /// `print`. Without it `print` is Luau's own and `warn` is nil.
    pub fn with_print(mut self, print: Print) -> Self {
        self.print = Some(print);
        self
    }
}

/// The VM's mark that a call task's slice failed, kept in its app data
/// for [`Vm::excuse`].
struct CallMark(Rc<Cell<bool>>);

/// The VM's out-of-memory mark, kept in its app data for [`Vm::checked`].
struct OomMark(Rc<Cell<bool>>);

/// One plugin's Luau state. It is not `Send`: it lives on one worker.
pub struct Vm {
    name: String,
    budgets: Budgets,
    gate: Rc<Gate>,
    /// Set when a guard or [`Vm::checked`] saw an out-of-memory.
    oom: Rc<Cell<bool>>,
    /// Set by [`Vm::excuse`] in the entry now running.
    excused: Rc<Cell<bool>>,
    /// `None` once dead.
    lua: Option<Lua>,
    /// Faults of leftover cleanups, for [`Vm::deliver`].
    stray: Vec<Fault>,
    profile: Profile,
}

/// Why a plugin's VM could not be made.
#[derive(Debug, Error)]
pub enum VmError {
    /// The heap budget is out of range.
    #[error("{name}: heap {source}")]
    Heap {
        /// The plugin.
        name: String,
        /// Which bound it passes.
        source: HeapError,
    },
    /// Luau refused a setup step.
    #[error("{name}: {source}")]
    Lua {
        /// The plugin.
        name: String,
        /// Luau's error.
        source: mlua::Error,
    },
}

impl Vm {
    /// A fresh VM for the plugin `name`.
    pub fn new(name: &str, config: VmConfig) -> Result<Vm, VmError> {
        let started = Instant::now();
        let lua_err = |source: mlua::Error| VmError::Lua {
            name: name.to_string(),
            source,
        };
        let heap = check_heap(config.budgets.heap).map_err(|source| VmError::Heap {
            name: name.to_string(),
            source,
        })?;
        let gate = Rc::new(Gate::default());
        let oom = Rc::new(Cell::new(false));
        // Luau's own `pcall` and `xpcall` stay (mlua's panic-safe ones
        // cannot be yielded across): the guards raise a host panic they
        // catch again, so it reaches `run` and kills the VM.
        let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::new()).map_err(lua_err)?;
        reactive::install(&lua, heap).map_err(lua_err)?;
        if let Some(seed) = config.seed {
            seed_random(&lua, seed).map_err(lua_err)?;
        }
        base(&lua, &gate, &oom, &config).map_err(lua_err)?;
        signal::install(&lua).map_err(lua_err)?;
        Gate::install(&gate, &lua);
        lua.set_app_data(OomMark(Rc::clone(&oom)));
        let excused = Rc::new(Cell::new(false));
        lua.set_app_data(CallMark(Rc::clone(&excused)));
        lua.set_memory_limit(heap).map_err(lua_err)?;
        Ok(Vm {
            name: name.to_string(),
            budgets: config.budgets,
            gate,
            oom,
            excused,
            lua: Some(lua),
            stray: Vec::new(),
            profile: Profile::new(started.elapsed()),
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

    /// What loaded the plugin, for its profile.
    pub fn loaded_by(&mut self, cause: &Cause) {
        self.profile.trigger(cause.to_string());
    }

    /// The VM's profile now.
    pub fn profile(&self) -> Report {
        self.profile.report(&self.name, self.heap(), Instant::now())
    }

    /// [`Vm::run`], kept in the profile as `name` (`command:/usage`)
    /// rather than the entry's kind. A load entry adds to the load time.
    pub fn run_as<R>(
        &mut self,
        entry: Entry,
        name: &str,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        self.run_kept(entry, name, false, f)
    }

    /// [`Vm::run_as`] for host work done for the plugin (`reply`): the
    /// profile keeps its row but leaves it out of the plugin's calls,
    /// p95 and max.
    #[allow(dead_code, reason = "used by exports, Plan 10 Task 11")]
    pub(crate) fn run_host<R>(
        &mut self,
        entry: Entry,
        name: &str,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        self.run_kept(entry, name, true, f)
    }

    fn run_kept<R>(
        &mut self,
        entry: Entry,
        name: &str,
        host: bool,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        if !self.alive() {
            return Err(Fault::Dead);
        }
        // Leftover cleanups are not this entry's time; if they kill the
        // VM, `f` never runs and nothing is kept.
        self.clean_leftover()?;
        let started = Instant::now();
        let out = self.enter(entry, true, f);
        self.record(entry, name, host, started);
        crate::entry_tap::emit(
            &self.name,
            entry.label(),
            name,
            host,
            started.elapsed(),
            &out,
        );
        out
    }

    /// Keeps in the profile one `entry`, named `name`, begun at `started`;
    /// `host` for host work done for the plugin.
    fn record(&mut self, entry: Entry, name: &str, host: bool, started: Instant) {
        let recomputes = self.lua.as_ref().map_or(0, reactive::recomputes);
        let now = Instant::now();
        self.profile.record(
            name,
            entry == Entry::Load,
            host,
            now.duration_since(started),
            recomputes,
            now,
        );
    }

    /// Runs `f` as one `entry`, within the entry's budget. Cleanups an
    /// overrun left run first, within an event budget of their own: their
    /// fault goes to [`Vm::deliver`], not to `f`'s result, unless it
    /// killed the VM, when it is the result; what they mark
    /// is flushed with `f`'s changes. Core proxies are brought up to date
    /// before `f`. When `f` returns, the entry's reactive
    /// changes are flushed, inside the same entry: Computeds re-run once
    /// and `Changed` is queued.
    ///
    /// An out-of-memory kills the VM when `f` returns it, or when a guard
    /// (`pcall` and the like) caught it. Host code in `f` that calls into
    /// Lua and does not return the error must pass the result through
    /// [`Vm::checked`], or the VM goes on after it.
    ///
    /// The profile keeps it under the entry's kind (`event`).
    pub fn run<R>(
        &mut self,
        entry: Entry,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        self.run_as(entry, entry.label(), f)
    }

    /// Runs the cleanups an overrun left, within an event budget. Their
    /// fault is kept for [`Vm::deliver`], unless it killed the VM, when
    /// it is the result.
    fn clean_leftover(&mut self) -> Result<(), Fault> {
        if self.lua.as_ref().is_some_and(reactive::leftover)
            && let Err(fault) = self.enter(Entry::Event, false, reactive::clean)
        {
            if !self.alive() {
                return Err(fault);
            }
            self.stray.push(fault);
        }
        Ok(())
    }

    /// [`Vm::run`] without the leftover cleanups; with `batch` false it
    /// runs `f` alone, with no begin and no flush.
    fn enter<R>(
        &mut self,
        entry: Entry,
        batch: bool,
        f: impl FnOnce(&Lua) -> mlua::Result<R>,
    ) -> Result<R, Fault> {
        let Some(lua) = &self.lua else {
            return Err(Fault::Dead);
        };
        let gate = Rc::clone(&self.gate);
        let armed = gate.arm(self.budgets.of(entry));
        let oom = Rc::clone(&self.oom);
        let result = catch_unwind(AssertUnwindSafe(|| {
            if !batch {
                return Vm::checked(lua, f(lua));
            }
            let out = Vm::checked(lua, reactive::begin(lua)).and_then(|()| f(lua));
            // After an overrun every run would fail: the marks stay for
            // the next entry's flush.
            if oom.get() || gate.tripped() || matches!(&out, Err(err) if out_of_memory(err)) {
                return out;
            }
            let flushed = Vm::checked(lua, reactive::flush(lua));
            match (out, flushed) {
                (Ok(value), Ok(())) => Ok(value),
                (Err(err), _) | (Ok(_), Err(err)) => Err(err),
            }
        }));
        let trip = armed.and_then(|armed| armed.end());
        // Only a call entry runs a call task's slices.
        let excused = self.excused.replace(false) && entry == Entry::Call;
        let fault = match (result, trip) {
            (Err(panic), _) => {
                let text = (panic.downcast_ref::<&str>().map(|s| s.to_string()))
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic".into());
                Fault::Panic(text)
            }
            // An out-of-memory a guard or `checked` saw kills the VM even
            // when the host drops the error.
            (Ok(_), _) if self.oom.get() => Fault::OutOfMemory,
            (Ok(Err(err)), _) if out_of_memory(&err) => Fault::OutOfMemory,
            (_, Some(trip)) => Fault::Timeout {
                budget: trip.budget,
                file: trip.file,
            },
            (Ok(Err(err)), None) if excused => Fault::CallError(err.to_string()),
            (Ok(Err(err)), None) => Fault::Error(err.to_string()),
            (Ok(Ok(value)), None) => return Ok(value),
        };
        if matches!(fault, Fault::OutOfMemory | Fault::Panic(_))
            && let Some(lua) = self.lua.take()
        {
            // The host may still hold its signals: drop their connections.
            reactive::unload(&lua);
            signal::unload(&lua);
        }
        Err(fault)
    }

    /// Marks the VM that owns `lua` for death if `result` is an
    /// out-of-memory, then hands `result` back. For host code in
    /// [`Vm::run`] that may drop a Lua error.
    pub fn checked<R>(lua: &Lua, result: mlua::Result<R>) -> mlua::Result<R> {
        if let Err(err) = &result {
            Vm::note(lua, err);
        }
        result
    }

    /// The mark of the VM that owns `lua`, for a task that serves an
    /// export call. The task sets it when a slice fails; a call entry
    /// that then ends with a plain error gives a [`Fault::CallError`].
    /// Overruns, out-of-memory and panics still count.
    pub(crate) fn excuse(lua: &Lua) -> Option<Rc<Cell<bool>>> {
        lua.app_data_ref::<CallMark>()
            .map(|mark| Rc::clone(&mark.0))
    }

    /// Marks the VM that owns `lua` for death if `err` is an
    /// out-of-memory. For host code that keeps one error of many.
    pub(crate) fn note(lua: &Lua, err: &mlua::Error) {
        if out_of_memory(err)
            && let Some(mark) = lua.app_data_ref::<OomMark>()
        {
            mark.0.set(true);
        }
    }

    /// Sets the request the calls this VM makes are part of
    /// (`outbox::set_trace`); nothing once dead.
    pub fn set_trace(&self, trace: Option<crate::outbox::Trace>) {
        if let Some(lua) = &self.lua {
            crate::outbox::set_trace(lua, trace);
        }
    }

    /// Runs the signal handlers and waiting tasks that firings queued,
    /// each slice as its own entry: an event, or a call for a slice of a
    /// call's task. It stops after
    /// [`MAX_DELIVERIES`] slices, or once [`DELIVER_BUDGETS`] event
    /// budgets have passed, so a handler that keeps firing its own signal
    /// cannot hold the worker; the rest stay queued. The faults of
    /// leftover cleanups since the last call, then those of the slices
    /// that failed, in order; it stops early if the VM dies.
    ///
    /// The profile keeps each slice that ran under the name of the
    /// signal whose firing started its task (`Sessions.TurnEnded`), even
    /// when a later slice resumes from another signal, or under its kind
    /// for an unnamed signal. A host handler's slice is kept as host work
    /// under its own name (`export`). A stale delivery that is dropped
    /// unrun is not kept.
    pub fn deliver(&mut self) -> Vec<Fault> {
        let mut faults = std::mem::take(&mut self.stray);
        let deadline = Instant::now() + self.budgets.of(Entry::Event) * DELIVER_BUDGETS;
        for _ in 0..MAX_DELIVERIES {
            if !self.alive() || Instant::now() >= deadline {
                break;
            }
            if let Err(fault) = self.clean_leftover() {
                faults.push(fault);
                break;
            }
            let (entry, name, host) =
                self.lua
                    .as_ref()
                    .map_or((Entry::Event, None, false), |lua| {
                        (
                            signal::next_entry(lua),
                            signal::next_name(lua),
                            signal::next_host(lua),
                        )
                    });
            let started = Instant::now();
            match self.enter(entry, true, signal::step) {
                Ok(Slice::Empty) => break,
                Ok(Slice::Skipped) => continue,
                Ok(Slice::Ran) => {}
                Err(fault) => faults.push(fault),
            }
            self.record(
                entry,
                name.as_deref().unwrap_or(entry.label()),
                host,
                started,
            );
        }
        faults
    }

    /// Keeps the fault of host work done for the plugin outside its
    /// own entries (a call's reply, a mirror's update), for the next
    /// [`Vm::deliver`].
    #[allow(dead_code, reason = "used by exports, Plan 10 Task 11")]
    pub(crate) fn keep(&mut self, fault: Fault) {
        if fault != Fault::Dead {
            self.stray.push(fault);
        }
    }

    /// Whether task slices or kept faults wait for [`Vm::deliver`].
    pub fn has_work(&self) -> bool {
        self.pending() > 0 || !self.stray.is_empty()
    }

    /// How many task slices wait for [`Vm::deliver`].
    pub fn pending(&self) -> usize {
        self.lua.as_ref().map_or(0, signal::pending)
    }

    /// Runs the chunk `source`, named `file` (`init.luau`), as one `entry`.
    pub fn exec(&mut self, entry: Entry, file: &str, source: &str) -> Result<(), Fault> {
        self.run(entry, |lua| {
            lua.load(source)
                .set_name(format!("@{file}"))
                .set_mode(mlua::chunk::ChunkMode::Text)
                .exec()
        })
    }
}

impl Drop for Vm {
    /// Unloading drops every connection, also those the host still holds.
    fn drop(&mut self) {
        if let Some(lua) = &self.lua {
            reactive::unload(lua);
            signal::unload(lua);
        }
    }
}

/// Starts `math.random` from `seed`, before the sandbox freezes `math`.
fn seed_random(lua: &Lua, seed: i32) -> mlua::Result<()> {
    let math: mlua::Table = lua.globals().get("math")?;
    let randomseed: mlua::Function = math.get("randomseed")?;
    randomseed.call::<()>(seed)
}

/// Builds the base environment, then freezes it with Luau's sandbox: the
/// globals, the libraries and `h7` become read-only, and the plugin's own
/// globals go in a writable table that reads through to them.
///
/// Each VM builds its own base, and compiles [`GUARDS`] again, where spec
/// 7.1 says one base built once and shared read-only: Luau's heap limit
/// is per state, so a per-VM heap needs a separate state, and a table
/// cannot be shared across states.
fn base(lua: &Lua, gate: &Rc<Gate>, oom: &Rc<Cell<bool>>, config: &VmConfig) -> mlua::Result<()> {
    let globals = lua.globals();
    let h7 = lua.create_table()?;
    if let Some(get) = &config.get_service {
        h7.raw_set("GetService", get(lua)?)?;
    }
    if let Some(about) = &config.about {
        h7.raw_set("About", about_fn(lua, (**about).clone())?)?;
    }
    h7.raw_set("Root", reactive::root(lua)?)?;
    if let Some(language) = &config.language {
        language(lua, &h7)?;
    }
    globals.raw_set("h7", h7)?;
    for name in REMOVED {
        globals.raw_set(name, Value::Nil)?;
    }
    guard_catches(lua, gate, oom, &globals)?;
    if let Some(print) = &config.print {
        print_fns(lua, &globals, print)?;
    }
    crate::stdlib::harden(lua)?;
    lua.sandbox(true)
}

/// `print` and `warn`: their arguments as `tostring` gives them, tab
/// apart, as Luau's `print` joins them, redacted, to `print` at info and
/// warn. Text past [`REDACT_BYTES`] is dropped.
fn print_fns(lua: &Lua, globals: &Table, print: &Print) -> mlua::Result<()> {
    let tostring: Function = globals.raw_get("tostring")?;
    for (name, level) in [("print", Level::Info), ("warn", Level::Warn)] {
        let (print, tostring) = (Arc::clone(print), tostring.clone());
        let f = lua.create_function(move |_, args: MultiValue| {
            let mut text = String::new();
            for (i, arg) in args.into_iter().enumerate() {
                if text.len() >= REDACT_BYTES {
                    break;
                }
                if i > 0 {
                    text.push('\t');
                }
                let arg: mlua::LuaString = tostring.call(arg)?;
                text.push_str(&arg.to_string_lossy());
            }
            print(level, &redact(&text));
            Ok(())
        })?;
        globals.raw_set(name, f)?;
    }
    Ok(())
}

/// `h7:About()`: a new table each call, so a plugin may keep or change it.
fn about_fn(lua: &Lua, about: About) -> mlua::Result<mlua::Function> {
    lua.create_function(move |lua, this: Value| {
        if !this.is_table() {
            return Err(crate::glue::colon("h7", "About"));
        }
        let t = lua.create_table()?;
        t.raw_set("Version", about.version.as_str())?;
        t.raw_set("Channel", about.channel.as_str())?;
        t.raw_set("Os", about.os.as_str())?;
        t.raw_set("Arch", about.arch.as_str())?;
        t.raw_set("Home", about.home.as_str())?;
        Ok(t)
    })
}

/// Replaces `pcall`, `xpcall`, `coroutine.resume` and `coroutine.wrap`
/// with [`GUARDS`].
fn guard_catches(
    lua: &Lua,
    gate: &Rc<Gate>,
    oom: &Rc<Cell<bool>>,
    globals: &Table,
) -> mlua::Result<()> {
    let coroutine: Table = globals.raw_get("coroutine")?;
    let gate = Rc::clone(gate);
    let check = lua.create_function(move |lua, ()| gate.check(lua))?;
    let oom = Rc::clone(oom);
    let is_oom = lua.create_function(move |_, err: Value| {
        let hit = caught_out_of_memory(&err);
        if hit {
            oom.set(true);
        }
        Ok(hit)
    })?;
    let (pcall, xpcall, resume, wrap): (Function, Function, Function, Function) =
        lua.load(GUARDS).set_name("=h7").call((
            globals.raw_get::<Function>("pcall")?,
            globals.raw_get::<Function>("xpcall")?,
            coroutine.raw_get::<Function>("create")?,
            coroutine.raw_get::<Function>("resume")?,
            is_oom,
            check,
        ))?;
    globals.raw_set("pcall", pcall)?;
    globals.raw_set("xpcall", xpcall)?;
    coroutine.raw_set("resume", resume)?;
    coroutine.raw_set("wrap", wrap)
}

/// Whether a caught error value is an allocation that failed. Luau raises
/// exactly [`NO_MEMORY`]; host code raises a wrapped [`mlua::Error`].
/// `pcall` drops Luau's error code, so a plugin that catches its own
/// `error("not enough memory", 0)` kills only its own VM.
fn caught_out_of_memory(err: &Value) -> bool {
    match err {
        Value::String(text) => text.as_bytes() == NO_MEMORY.as_bytes(),
        Value::Error(err) => out_of_memory(err),
        _ => false,
    }
}

/// Whether `err` is an allocation that failed, however it was wrapped. A
/// plugin's own error is a `RuntimeError`, whatever its text.
fn out_of_memory(err: &mlua::Error) -> bool {
    match err {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } => out_of_memory(cause),
        mlua::Error::WithContext { cause, .. } => out_of_memory(cause),
        _ => false,
    }
}
