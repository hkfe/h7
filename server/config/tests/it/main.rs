//! The integration tests of h7-config, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod codes;
mod hooks;
mod isolation;
mod isolation_matrix;
mod keys;
mod load;
mod plugins;
mod props;
mod resolve;
