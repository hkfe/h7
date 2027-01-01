//! The integration tests of h7-backend-api, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod backend;
mod catalog;
mod coded;
mod engine;
mod plugin_tools;
mod request;
mod stream;
mod transport;
