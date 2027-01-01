//! The plugin VMs (spec 12), ported from 0.5's `h7_api::rt`.

mod budget;
pub mod lazy;
pub mod profile;
pub mod reactive;
pub mod signal;
mod vm;
mod worker;

pub use crate::fault::Fault;
pub use budget::{
    Budgets, DEFAULT_HEAP, Entry, HeapError, MAX_HEAP, MemoryError, check_heap, parse_memory,
};
pub use profile::{EntryReport, Report};
pub use reactive::CoreValue;
pub use signal::{MAX_DELIVERIES, Signal};
pub use vm::{About, DELIVER_BUDGETS, GetService, Language, Print, Vm, VmConfig, VmError};
pub use worker::{Answer, DEFAULT_WORKERS, MAX_WORKERS, Pool, SpawnError, VmHandle};
