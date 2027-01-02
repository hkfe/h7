//! Plugin API v2 runtime (spec 12). No kernel types: a VM reaches the
//! outside world only through its plugin's [`outbox::Outbox`], and the host
//! answers by posting jobs to the VM (`rt::VmHandle::post`).

pub mod bridge;
pub mod context;
pub mod entry_tap;
pub mod error;
pub mod errors;
pub mod events;
pub mod exports;
pub mod fault;
pub mod faults;
pub mod future;
pub mod glue;
pub mod health;
pub mod hooks;
pub mod loader;
pub mod log;
pub mod net05;
pub mod outbox;
pub mod rt;
pub mod schedule;
pub mod scrub;
pub mod secrets;
pub mod settings;
pub mod stdlib;
pub mod stream;
pub mod tasks;
pub mod tools;
pub mod types;
pub mod ui;
pub mod view;
