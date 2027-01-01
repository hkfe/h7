//! The integration tests of h7-fuzz-targets, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod seeds;
mod seeds_backends;
mod seeds_kernel;
mod seeds_services_gen;
mod seeds_wire;
