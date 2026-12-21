//! The plugin runtime (design spec 7.1): one Luau VM per plugin, pinned
//! to a small pool of worker threads, each VM with its own frozen base
//! environment, heap limit and budgets; the Signals (spec 4.2) its
//! plugin connects to; and its reactive values (spec 4.3).

mod budget;
pub mod reactive;
pub mod signal;
mod vm;
mod worker;

pub use budget::{Budgets, DEFAULT_HEAP, Entry, MAX_HEAP, check_heap, parse_memory};
pub use reactive::CoreValue;
pub use signal::{MAX_DELIVERIES, Signal};
pub use vm::{DELIVER_BUDGETS, Fault, Vm, VmConfig};
pub use worker::{DEFAULT_WORKERS, MAX_WORKERS, Pool, VmHandle};
