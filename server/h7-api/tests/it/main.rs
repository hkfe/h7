//! The integration tests of h7-api, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../common/mod.rs"]
mod common;

mod exports;
mod faults;
mod isolation;
mod lazy;
mod method_sets;
mod profile;
mod reactive;
mod scopes;
mod signals;
mod stdlib;
mod view;
