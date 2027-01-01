//! The integration tests of h7-backend-claude, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod accounts;
mod catalog;
mod concurrency;
mod contract;
mod cost;
mod driver;
mod helper;
mod helper_process;
mod history;
mod hooks;
mod keyed;
mod mcp_tools;
mod parse_props;
mod reads;
mod resume;
mod scenarios;
mod seedfile;
mod session;
mod subagents;
