//! The plugin runtime (design spec 7.1): one Luau VM per plugin, pinned
//! to a small pool of worker threads, each VM with its own frozen base
//! environment, heap limit and budgets; the Signals (spec 4.2) its
//! plugin connects to; its reactive values (spec 4.3); the exports
//! plugins call and mirror across VMs (spec 8.1); the triggers that
//! load lazy plugins (spec 7.3); each plugin's fault book, problems
//! and log (spec 7.4); each VM's profile (spec 7.1); and the trees of
//! its views, diffed into patches (spec 6.4, 6.5).

mod budget;
pub mod exports;
pub mod faults;
pub mod lazy;
pub mod profile;
pub mod reactive;
pub mod signal;
pub mod view;
mod vm;
mod worker;

pub use budget::{Budgets, DEFAULT_HEAP, Entry, MAX_HEAP, check_heap, overran, parse_memory};
pub use exports::{Exports, Future, MAX_NESTING};
pub use profile::{EntryReport, Report};
pub use reactive::CoreValue;
pub use signal::{MAX_DELIVERIES, Signal};
pub use vm::{About, DELIVER_BUDGETS, Fault, Language, Vm, VmConfig};
pub use worker::{DEFAULT_WORKERS, MAX_WORKERS, Pool, VmHandle};
