//! The integration tests of h7-backend-contract, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod accounts;
mod agents;
mod catalog;
mod codes;
mod contract_props;
mod event;
mod fake_contract;
mod lenient;
mod lines;
mod manifest;
mod parser;
mod rpc;
mod tool_view;
