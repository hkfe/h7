//! The integration tests of h7-threads, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../support/mod.rs"]
mod support;

mod actor;
mod approval;
mod approve;
mod before_send;
mod budgets;
mod calls;
mod children;
mod codes;
mod context;
mod coverage;
mod derive;
mod grants;
mod hooks;
mod host;
mod keeper;
mod keeper_router;
mod limits;
mod logins;
mod narrow;
mod on_stop;
mod pool;
mod queue;
mod route_state;
mod rules_props;
mod schema_facts;
mod seed;
mod send_seed;
mod set_route;
mod settings;
mod spawnq;
mod state;
mod summary;
mod swap;
mod swap_accounts;
mod system;
mod tier;
mod tool_gate;
mod vocabulary;
