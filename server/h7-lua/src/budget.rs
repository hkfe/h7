//! How long a plugin may run, and what happens to one that keeps failing.
//!
//! Every entry point H7 calls (a handler, key, command, callback, or a
//! file loading) has a budget of CPU time ([`CpuBudget`]: time the thread
//! was stopped, on a busy machine, does not count; an entry blocked off
//! the CPU still stops at a wall-clock ceiling, ten budgets and at least
//! 2 s). A Luau interrupt stops the code past it, and stays tripped until
//! the entry returns, so `pcall` cannot swallow it. The [`FaultBook`]
//! counts each plugin's errors and overruns: one that fails too often is
//! turned off until its files change or H7 restarts.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::PluginId;
use crate::cpu::CpuBudget;

/// How long each kind of entry point may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    /// A plugin's files loading.
    pub load: Duration,
    /// An event handler.
    pub event: Duration,
    /// A key, bound or for an open view.
    pub key: Duration,
    /// A command, a pick's answer, a model call's or run's callback.
    pub call: Duration,
    /// Error notices for one plugin come at most this often; the next
    /// one says how many were left out.
    pub quiet: Duration,
}

impl Default for Budgets {
    fn default() -> Self {
        Budgets {
            load: Duration::from_millis(1000),
            event: Duration::from_millis(200),
            key: Duration::from_millis(500),
            call: Duration::from_millis(1000),
            quiet: Duration::from_secs(10),
        }
    }
}

impl Budgets {
    /// The budgets with `event`, `key` and `call` all `ms` (a test hook:
    /// `H7_PLUGIN_BUDGET_MS`).
    pub fn scaled(ms: u64) -> Budgets {
        let each = Duration::from_millis(ms);
        Budgets {
            event: each,
            key: each,
            call: each,
            ..Budgets::default()
        }
    }
}

/// Errors within [`FAULT_WINDOW`] that turn a plugin off.
pub const FAULT_LIMIT: u32 = 5;
pub const FAULT_WINDOW: Duration = Duration::from_secs(60);
/// Overruns since a plugin loaded that turn it off.
pub const TIMEOUT_LIMIT: u32 = 3;

/// The files of a plugin and when they changed: a turned-off plugin loads
/// again once these differ.
pub(crate) type Stamps = Vec<(PathBuf, Option<SystemTime>)>;

#[derive(Default)]
struct Faults {
    errors: VecDeque<Instant>,
    timeouts: u32,
    /// Turned off, with its files as they were then.
    off: Option<Stamps>,
    last_notice: Option<Instant>,
    suppressed: u32,
}

/// Each plugin's errors and overruns, by [`PluginId::key`]. Cloning shares
/// it: H7 keeps one for all its runtimes, across reloads.
#[derive(Clone, Default)]
pub struct FaultBook(Arc<Mutex<BTreeMap<String, Faults>>>);

/// What a fault did.
pub(crate) enum Verdict {
    /// Tell the user, with how many notices were left out before it.
    Notice(u32),
    /// Too many notices lately: leave it out.
    Quiet,
    /// The plugin is turned off now, after this many notices were left out.
    Off(u32),
}

impl FaultBook {
    pub fn new() -> Self {
        FaultBook::default()
    }

    fn book(&self) -> MutexGuard<'_, BTreeMap<String, Faults>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `id` is turned off.
    pub fn is_off(&self, id: &PluginId) -> bool {
        self.book().get(&id.key()).is_some_and(|f| f.off.is_some())
    }

    /// Forgets `id`'s faults: it is on again, with a clean record.
    pub fn forget(&self, id: &PluginId) {
        self.book().remove(&id.key());
    }

    /// The files `id` had when it was turned off; `None` when it is on.
    pub(crate) fn off_stamps(&self, id: &PluginId) -> Option<Stamps> {
        self.book().get(&id.key()).and_then(|f| f.off.clone())
    }

    /// `id` raised an error.
    pub(crate) fn error(&self, id: &PluginId, stamps: Stamps, quiet: Duration) -> Verdict {
        let mut book = self.book();
        let faults = book.entry(id.key()).or_default();
        if faults.off.is_some() {
            return Verdict::Quiet;
        }
        let now = Instant::now();
        faults.errors.push_back(now);
        while (faults.errors.front()).is_some_and(|&at| now.duration_since(at) > FAULT_WINDOW) {
            faults.errors.pop_front();
        }
        if faults.errors.len() as u32 >= FAULT_LIMIT {
            faults.off = Some(stamps);
            return Verdict::Off(std::mem::take(&mut faults.suppressed));
        }
        faults.notice(now, quiet)
    }

    /// `id` ran past its budget.
    pub(crate) fn timeout(&self, id: &PluginId, stamps: Stamps, quiet: Duration) -> Verdict {
        let mut book = self.book();
        let faults = book.entry(id.key()).or_default();
        if faults.off.is_some() {
            return Verdict::Quiet;
        }
        faults.timeouts += 1;
        if faults.timeouts >= TIMEOUT_LIMIT {
            faults.off = Some(stamps);
            return Verdict::Off(std::mem::take(&mut faults.suppressed));
        }
        faults.notice(Instant::now(), quiet)
    }
}

impl Faults {
    fn notice(&mut self, now: Instant, quiet: Duration) -> Verdict {
        if (self.last_notice).is_some_and(|at| now.duration_since(at) < quiet) {
            self.suppressed += 1;
            return Verdict::Quiet;
        }
        self.last_notice = Some(now);
        Verdict::Notice(std::mem::take(&mut self.suppressed))
    }
}

/// The budget the interrupt enforces, and which file ran when it
/// tripped. Once tripped it stays tripped until the entry ends.
#[derive(Default)]
pub(crate) struct Gate {
    deadline: Cell<Option<CpuBudget>>,
    budget: Cell<Duration>,
    tripped: Cell<bool>,
    /// The chunk that ran when it tripped (`motion/init.luau`).
    blamed: RefCell<Option<String>>,
}

/// What an armed entry left behind.
pub(crate) struct Trip {
    pub budget: Duration,
    /// The file whose code ran past it, if Luau code was found.
    pub file: Option<String>,
}

impl Gate {
    /// Installs the interrupt on `lua`.
    pub fn install(gate: &std::rc::Rc<Gate>, lua: &mlua::Lua) {
        let gate = std::rc::Rc::clone(gate);
        lua.set_interrupt(move |lua| {
            if !gate.late() && !gate.tripped.get() {
                return Ok(mlua::VmState::Continue);
            }
            if !gate.tripped.replace(true) {
                *gate.blamed.borrow_mut() = running_file(lua);
            }
            Err(mlua::Error::runtime(format!(
                "took longer than {} ms",
                gate.budget.get().as_millis()
            )))
        });
    }

    /// Whether the entry in progress spent its budget.
    fn late(&self) -> bool {
        let Some(mut budget) = self.deadline.get() else {
            return false;
        };
        let spent = budget.spent();
        self.deadline.set(Some(budget));
        spent
    }

    /// Starts an entry with `budget`. An entry inside another keeps the
    /// outer budget; `None` then.
    pub fn arm(&self, budget: Duration) -> Option<Armed<'_>> {
        if self.deadline.get().is_some() {
            return None;
        }
        self.budget.set(budget);
        self.tripped.set(false);
        self.blamed.borrow_mut().take();
        self.deadline.set(Some(CpuBudget::start(budget)));
        Some(Armed { gate: self })
    }
}

/// An armed gate: [`Armed::end`] disarms it, and so does dropping it.
pub(crate) struct Armed<'a> {
    gate: &'a Gate,
}

impl Armed<'_> {
    /// Disarms the gate; the trip, if it tripped.
    pub fn end(self) -> Option<Trip> {
        let gate = self.gate;
        let trip = gate.tripped.get().then(|| Trip {
            budget: gate.budget.get(),
            file: gate.blamed.borrow_mut().take(),
        });
        drop(self);
        trip
    }
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        self.gate.deadline.set(None);
        self.gate.tripped.set(false);
    }
}

/// The file of the innermost Luau function on the stack: `@motion/init.luau`
/// gives `motion/init.luau`.
fn running_file(lua: &mlua::Lua) -> Option<String> {
    (0..8).find_map(|level| {
        lua.inspect_stack(level, |debug| {
            let source = debug.source().source?;
            source.strip_prefix('@').map(str::to_string)
        })
        .flatten()
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::rc::Rc;

    use super::*;

    /// A VM with the gate and `pause(ms)`, a host call that holds the
    /// thread off the CPU, as a busy runner that stops it does.
    fn vm() -> (mlua::Lua, Rc<Gate>) {
        let lua = mlua::Lua::new();
        let gate = Rc::new(Gate::default());
        Gate::install(&gate, &lua);
        let pause = lua
            .create_function(|_, ms: u64| {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(())
            })
            .unwrap();
        lua.globals().set("pause", pause).unwrap();
        (lua, gate)
    }

    // The flake behind the budget tests on loaded runners: an entry the
    // machine stopped for longer than its budget was stopped for it, with
    // almost none of the budget used.
    #[test]
    fn time_the_thread_is_stopped_is_not_the_plugins() {
        let (lua, gate) = vm();
        let armed = gate.arm(Duration::from_millis(50)).unwrap();
        let ran = lua
            .load("pause(200) local n = 0 for i = 1, 1000 do n += i end pause(100) return n")
            .eval::<i64>();
        assert_eq!(ran.unwrap(), 500_500);
        assert!(armed.end().is_none(), "not tripped");
    }

    #[test]
    fn a_loop_is_stopped_once_it_used_its_budget() {
        let (lua, gate) = vm();
        let armed = gate.arm(Duration::from_millis(50)).unwrap();
        let begun = Instant::now();
        let err = lua.load("pause(100) while true do end").exec().unwrap_err();
        assert!(err.to_string().contains("took longer than 50 ms"), "{err}");
        // Its 50 ms of CPU after the 100 ms pause (a wall-clock deadline
        // tripped at the first check after the pause). Windows counts CPU
        // time in 15.6 ms ticks, hence the room.
        assert!(
            begun.elapsed() >= Duration::from_millis(125),
            "{:?}",
            begun.elapsed()
        );
        let trip = armed.end().unwrap();
        assert_eq!(trip.budget, Duration::from_millis(50));
    }

    // Time off the CPU is free only up to the wall-clock ceiling (2 s on
    // a 50 ms budget): an entry that blocks for longer is still stopped.
    #[test]
    fn an_entry_blocked_past_the_ceiling_is_stopped() {
        let (lua, gate) = vm();
        let armed = gate.arm(Duration::from_millis(50)).unwrap();
        let err = lua
            .load("pause(2100) local n = 0 for i = 1, 10 do n += i end return n")
            .eval::<i64>()
            .unwrap_err();
        assert!(err.to_string().contains("took longer than 50 ms"), "{err}");
        assert!(armed.end().is_some(), "tripped");
    }
}
