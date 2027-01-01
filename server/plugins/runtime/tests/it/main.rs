//! The integration tests of h7-plugins-runtime, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod bridge;
mod deprecate;
mod errors;
mod events;
mod exports;
mod faults;
mod hooks;
mod intents;
mod lazy;
mod loader;
mod net05;
mod outbox;
mod panels;
mod print;
mod profile;
mod reactive;
mod registered;
mod secrets;
mod signals;
mod stdlib;
mod tasks;
mod types;
mod ui;
mod view;
mod vm_hook;
