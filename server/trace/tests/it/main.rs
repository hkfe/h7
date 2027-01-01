//! The integration tests of h7-trace, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../props/mod.rs"]
mod props;

mod cause;
mod concurrency;
mod e2e;
mod fuzz_props;
mod init;
mod logfile;
mod panic;
mod rotation_limits;
mod setup;
