//! The integration tests of h7-warden, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod audit;
mod budgets;
mod cache;
mod check;
mod codes;
mod envelope;
mod jail;
mod jail_props;
mod kernel_gate;
mod secrets_nightly;
mod service;
mod vault;
mod vocabulary;
