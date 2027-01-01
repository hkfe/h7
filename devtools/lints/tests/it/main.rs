//! The integration tests of h7-lints, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../support/mod.rs"]
mod support;

mod client_facts;
mod code_literals;
mod imports;
mod plain_errors;
mod plugin_levels;
