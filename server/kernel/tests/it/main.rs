//! The integration tests of h7-kernel, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../common/mod.rs"]
mod common;

mod address;
mod address_props;
mod concurrency;
mod contracts;
mod envelope;
mod golden_sdk;
mod hash;
mod hostile_input_props;
mod json;
mod latency;
mod layering;
mod log_entry;
mod msgid;
mod park;
mod pattern;
mod proto;
mod remote;
mod restart;
mod runtime;
mod stress_admission;
mod stress_cycles;
mod stress_latency;
mod stress_park;
mod stress_supervision;
mod supervision;
mod timer;
mod types;
mod workspace;
