//! The integration tests of h7-statetree, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../support/mod.rs"]
mod support;

mod checkpoint;
mod codec;
mod derive;
mod entry_source;
mod list_prop;
mod model_replicator;
mod model_tree;
mod replicator;
mod scaffold;
mod state_store;
mod summary;
mod tree;
