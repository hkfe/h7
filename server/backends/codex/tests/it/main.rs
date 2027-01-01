//! The integration tests of h7-backend-codex, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod backend;
mod catalog;
mod collab;
mod contract;
mod driver;
mod mcp_tools;
mod parse;
mod resume;
mod session;
