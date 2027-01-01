//! The integration tests of h7-errors, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod builtin;
mod code;
mod hook;
mod kernel_codes;
mod once;
mod plugin_code;
mod problem;
mod registry;
mod registry_install;
mod render;
