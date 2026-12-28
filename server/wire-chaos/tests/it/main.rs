//! The integration tests of h7-wire-chaos, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../common/mod.rs"]
mod common;

mod conn;
mod contract;
mod io;
mod rng_faults;
mod transport;
mod transports;
mod watchdog;
