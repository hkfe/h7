//! The integration tests of h7-gateway, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../gateway_support/mod.rs"]
mod gateway_support;
#[path = "../replica_model/mod.rs"]
mod replica_model;
#[path = "../tree_support/mod.rs"]
mod tree_support;
#[path = "../warden_support/mod.rs"]
mod warden_support;

mod admit;
mod callers;
mod codec;
mod deliver;
mod e2e;
mod error_next;
mod kinds;
mod link;
mod logsub;
mod model_logsub;
mod model_prompt;
mod model_treesub;
mod prompt;
mod queue;
mod rate;
mod scaffold;
mod sdk_ts;
mod session;
mod show;
mod treesub;
