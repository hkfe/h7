//! The integration tests of h7-svc-catalog, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod catalog;
mod derive;
mod follow_route;
mod select_route;
mod thread_settings;
