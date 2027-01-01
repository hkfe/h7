//! The integration tests of h7-services-api, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

mod api;
mod catalog_rules;
mod intents_schema;
mod json;
mod plugins_schema;
mod problem;
mod routes_schema;
mod schema_capabilities;
mod schema_data;
mod schema_platform;
mod schema_thread;
