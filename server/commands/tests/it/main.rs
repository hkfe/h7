//! The integration tests of h7-commands, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod account;
mod actor;
mod builtin;
mod calls;
mod catalog_cmds;
mod explain;
mod log;
mod parse;
mod plugin;
mod plugin_command;
mod stop;
mod thread_cmds;
