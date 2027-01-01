//! How long each entry of a plugin may run, and how much memory its VM
//! may hold (design spec 7.1). Every VM has its own [`Gate`]: a Luau
//! interrupt stops code past the entry's deadline and stays tripped until
//! the entry returns, so `pcall` cannot swallow it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use thiserror::Error;

/// The kinds of entry H7 calls into a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// The plugin's files loading.
    Load,
    /// An event or signal handler.
    Event,
    /// A key or a command.
    Key,
    /// An export call, a Tools handler slice or a narrower.
    Call,
    /// A render or a recompute slice.
    Render,
}

/// The heap a VM gets when its manifest says nothing: 64 MiB.
pub const DEFAULT_HEAP: usize = 64 << 20;
/// The most `[load] memory` may ask for: 256 MiB.
pub const MAX_HEAP: usize = 256 << 20;

/// One VM's budgets: a time per kind of entry, and its heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    pub load: Duration,
    pub event: Duration,
    pub key: Duration,
    pub call: Duration,
    pub render: Duration,
    /// The Luau allocator's limit, in bytes.
    pub heap: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Budgets {
            load: Duration::from_millis(1000),
            event: Duration::from_millis(200),
            key: Duration::from_millis(500),
            call: Duration::from_millis(1000),
            render: Duration::from_millis(200),
            heap: DEFAULT_HEAP,
        }
    }
}

impl Entry {
    /// Its name in a profile when the host gave the entry none.
    pub fn label(self) -> &'static str {
        match self {
            Entry::Load => "load",
            Entry::Event => "event",
            Entry::Key => "key",
            Entry::Call => "call",
            Entry::Render => "render",
        }
    }
}

impl Budgets {
    /// Every entry `ms`, the default heap (a test hook, as
    /// `H7_PLUGIN_BUDGET_MS` is today).
    pub fn scaled(ms: u64) -> Budgets {
        let each = Duration::from_millis(ms);
        Budgets {
            load: each,
            event: each,
            key: each,
            call: each,
            render: each,
            heap: DEFAULT_HEAP,
        }
    }

    /// The time `entry` may run.
    pub fn of(&self, entry: Entry) -> Duration {
        match entry {
            Entry::Load => self.load,
            Entry::Event => self.event,
            Entry::Key => self.key,
            Entry::Call => self.call,
            Entry::Render => self.render,
        }
    }

    /// The default budgets with `[load] memory` applied: `"128MB"`.
    pub fn with_memory(memory: &str) -> Result<Budgets, MemoryError> {
        Ok(Budgets {
            heap: parse_memory(memory)?,
            ..Budgets::default()
        })
    }
}

/// A heap limit out of range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HeapError {
    /// Under 1 MiB.
    #[error("at least 1MB")]
    TooSmall,
    /// Over [`MAX_HEAP`].
    #[error("at most 256MB")]
    TooBig,
}

/// A `[load] memory` value H7 cannot use.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MemoryError {
    /// Not a whole number with a unit.
    #[error("memory {text:?}: write it as \"64MB\"")]
    Malformed {
        /// The value as written.
        text: String,
    },
    /// A size out of range.
    #[error("memory {text:?}: {source}")]
    OutOfRange {
        /// The value as written.
        text: String,
        /// Which bound it passes.
        source: HeapError,
    },
}

/// `[load] memory`: a whole number with `KB`, `MB` or `GB` (binary units;
/// `KiB`, `MiB` and `GiB` too), at least 1 MB and at most [`MAX_HEAP`].
pub fn parse_memory(text: &str) -> Result<usize, MemoryError> {
    let malformed = || MemoryError::Malformed {
        text: text.to_string(),
    };
    let trimmed = text.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);
    let shift = match unit.trim().to_ascii_uppercase().as_str() {
        "KB" | "KIB" => 10,
        "MB" | "MIB" => 20,
        "GB" | "GIB" => 30,
        _ => return Err(malformed()),
    };
    let size = digits
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(1 << shift))
        .ok_or_else(malformed)?;
    check_heap(size).map_err(|source| MemoryError::OutOfRange {
        text: text.to_string(),
        source,
    })
}

/// A heap limit within 1 MiB and [`MAX_HEAP`].
pub fn check_heap(size: usize) -> Result<usize, HeapError> {
    if size < 1 << 20 {
        Err(HeapError::TooSmall)
    } else if size > MAX_HEAP {
        Err(HeapError::TooBig)
    } else {
        Ok(size)
    }
}

/// The deadline the interrupt enforces, and which file ran when it
/// tripped. Once tripped it stays tripped until the entry ends.
#[derive(Default)]
pub(crate) struct Gate {
    deadline: Cell<Option<Instant>>,
    budget: Cell<Duration>,
    tripped: Cell<bool>,
    /// The chunk that ran when it tripped (`git/init.luau`).
    blamed: RefCell<Option<String>>,
}

/// What a tripped entry left behind.
pub(crate) struct Trip {
    pub budget: Duration,
    /// The file whose code ran past it, if Luau code was found.
    pub file: Option<String>,
}

impl Gate {
    /// Installs the interrupt on `lua`.
    pub fn install(gate: &Rc<Gate>, lua: &mlua::Lua) {
        lua.set_app_data(Rc::clone(gate));
        let gate = Rc::clone(gate);
        lua.set_interrupt(move |lua| {
            gate.check(lua)?;
            Ok(mlua::VmState::Continue)
        });
    }

    /// An error once the entry is past its deadline, and from then on
    /// until it ends. The interrupt calls it, and so does `pcall` when it
    /// caught an error, so a caught overrun stops the entry at once.
    pub fn check(&self, lua: &mlua::Lua) -> mlua::Result<()> {
        let late = (self.deadline.get()).is_some_and(|d| Instant::now() >= d);
        if !late && !self.tripped.get() {
            return Ok(());
        }
        if !self.tripped.replace(true) {
            *self.blamed.borrow_mut() = running_file(lua);
        }
        Err(mlua::Error::runtime(format!(
            "took longer than {} ms",
            self.budget.get().as_millis()
        )))
    }

    /// Whether the entry in progress ran past its deadline.
    pub fn tripped(&self) -> bool {
        self.tripped.get()
    }

    /// Whether the entry in progress on `lua` ran past its deadline.
    pub fn tripped_on(lua: &mlua::Lua) -> bool {
        lua.app_data_ref::<Rc<Gate>>()
            .is_some_and(|gate| gate.tripped())
    }

    /// Starts an entry with `budget`. An entry inside another keeps the
    /// outer deadline; `None` then.
    pub fn arm(&self, budget: Duration) -> Option<Armed<'_>> {
        if self.deadline.get().is_some() {
            return None;
        }
        self.budget.set(budget);
        self.tripped.set(false);
        self.blamed.borrow_mut().take();
        self.deadline.set(Some(Instant::now() + budget));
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

/// The file of the innermost Luau function on the stack: `@git/init.luau`
/// gives `git/init.luau`.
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
    use super::*;

    #[test]
    fn memory_takes_binary_units() {
        assert_eq!(parse_memory("64MB"), Ok(64 << 20));
        assert_eq!(parse_memory("128 MiB"), Ok(128 << 20));
        assert_eq!(parse_memory("2048kb"), Ok(2 << 20));
        assert_eq!(parse_memory("256MB"), Ok(MAX_HEAP));
    }

    #[test]
    fn memory_out_of_range_or_malformed_is_refused() {
        for bad in [
            "257MB", "1GB", "512KB", "0MB", "64", "MB", "64 bytes", "-1MB", "",
        ] {
            assert!(parse_memory(bad).is_err(), "{bad}");
        }
        assert!(parse_memory("99999999999999999999GB").is_err());
    }

    #[test]
    fn each_entry_has_its_budget() {
        let budgets = Budgets::default();
        assert_eq!(budgets.of(Entry::Load), Duration::from_millis(1000));
        assert_eq!(budgets.of(Entry::Event), Duration::from_millis(200));
        assert_eq!(budgets.of(Entry::Key), Duration::from_millis(500));
        assert_eq!(budgets.of(Entry::Call), Duration::from_millis(1000));
        assert_eq!(budgets.of(Entry::Render), Duration::from_millis(200));
        assert_eq!(budgets.heap, DEFAULT_HEAP);
        assert_eq!(Budgets::with_memory("128MB").unwrap().heap, 128 << 20);
    }
}
