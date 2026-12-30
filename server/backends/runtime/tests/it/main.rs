//! The integration tests of h7-backend-runtime, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod coded;
mod handoff;
mod hot;
mod launch;
mod login;
mod mirror;
mod process;
mod rate;
mod real_store;
mod record;
mod rpc;
mod session;
mod warm;
