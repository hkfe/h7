//! How long a plugin may run, and what happens to one that keeps failing.
//!
//! Every entry point H7 calls (a handler, key, command, callback, or a
//! file loading) has a budget of CPU time, with a longer limit on the
//! clock behind it (see `meter`). A Luau interrupt stops the code past it,
//! and stays tripped until the entry returns, so `pcall` cannot swallow
//! it. The [`FaultBook`] counts each plugin's errors and overruns: one
//! that fails too often is turned off until its files change or H7
//! restarts.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::PluginId;
use crate::meter::{Meter, clock_limit};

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
    meter: Meter,
    /// The limit it tripped at: the budget, or the clock's.
    passed: Cell<Duration>,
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
            if !gate.tripped.get() {
                let Some(limit) = gate.meter.over() else {
                    return Ok(mlua::VmState::Continue);
                };
                gate.tripped.set(true);
                gate.passed.set(limit);
                *gate.blamed.borrow_mut() = running_file(lua);
            }
            Err(mlua::Error::runtime(format!(
                "took longer than {} ms",
                gate.passed.get().as_millis()
            )))
        });
    }

    /// Starts an entry with `budget`. An entry inside another keeps the
    /// outer deadline; `None` then.
    pub fn arm(&self, budget: Duration) -> Option<Armed<'_>> {
        self.arm_until(budget, clock_limit(budget))
    }

    /// [`Gate::arm`], for an entry somebody waits only `clock` for.
    pub fn arm_until(&self, budget: Duration, clock: Duration) -> Option<Armed<'_>> {
        if self.meter.running() {
            return None;
        }
        self.tripped.set(false);
        self.blamed.borrow_mut().take();
        self.meter.start(budget, clock);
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
            budget: gate.passed.get(),
            file: gate.blamed.borrow_mut().take(),
        });
        drop(self);
        trip
    }
}

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        self.gate.meter.stop();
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
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::rc::Rc;

    use super::*;

    /// Time the entry's thread waits is not the plugin's.
    #[test]
    fn an_entry_that_waited_past_its_budget_goes_on() {
        let lua = mlua::Lua::new();
        let gate = Rc::new(Gate::default());
        Gate::install(&gate, &lua);
        let armed = gate.arm(Duration::from_millis(300)).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let ran = lua.load("for i = 1, 1000 do end return 1").eval::<i64>();
        assert_eq!(ran.unwrap(), 1);
        assert!(armed.end().is_none());

        let armed = gate.arm(Duration::from_millis(50)).unwrap();
        assert!(lua.load("while true do end").exec().is_err());
        assert!(armed.end().is_some());
    }
}
