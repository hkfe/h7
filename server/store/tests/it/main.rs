//! The integration tests of h7-store, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod actor_store;
mod blob;
mod budget_store_model;
mod catchup;
mod contract_blob;
mod contract_log;
mod crash_fsync_trace;
mod crash_images;
mod crash_kill;
mod crash_short_write;
mod crash_store;
mod e2e;
mod edges;
mod errors;
mod frame;
mod import;
mod index;
mod kernel_contract;
mod log;
mod model_blob;
mod model_catchup;
mod model_log;
mod prop_catchup;
mod prop_hash;
mod scaffold;
mod search;
mod store;
mod syncer_model;
