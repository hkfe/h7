//! The integration tests of h7-services-gen, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../common/mod.rs"]
mod common;

mod actions;
mod build_entry;
mod cli;
mod concurrency;
mod emit_dluau;
mod emit_docs;
mod emit_errors;
mod emit_proto;
mod emit_rust;
mod emit_rust_luau;
mod emit_rust_registry;
mod emit_rust_traits;
mod emit_ts;
mod errors;
mod errors_gen_fresh;
mod format;
mod gen_props;
mod generate;
mod grants;
mod hooks;
mod ir;
mod levels;
mod lock;
mod lock_props;
mod schema_hooks;
mod schema_scopes;
mod scopes;
mod sdk_ts_fresh;
mod ts_check;
mod validate;
