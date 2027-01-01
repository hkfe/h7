//! The integration tests of h7-services-host, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod behaviour;
mod classify;
mod codes;
mod follow;
mod layering;
mod own_log;
mod requires;
mod subscribe;
