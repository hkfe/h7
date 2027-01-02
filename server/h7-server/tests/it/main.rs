//! The integration tests of h7-server, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../support/providers.rs"]
mod providers;
#[path = "../support/mod.rs"]
mod support;

mod account;
mod account_breaks;
mod accounts;
mod accounts_e2e;
mod args;
mod backend_switch;
mod boot;
mod catalog_e2e;
mod check_equals_start;
mod clients;
mod context_tools;
mod core_tools;
mod debug;
mod default_plugins;
mod defaults;
mod exit;
mod explain;
mod helper_logins;
mod helpers;
mod import05;
mod logins;
mod mcp;
mod node;
mod offers;
mod pair;
mod plan_limits;
mod plugin_backends;
mod plugin_cmd;
mod plugin_settings;
mod plugin_test;
mod plugins;
mod scrub;
mod scrub_props;
mod selftest;
mod serve;
mod services;
mod stop;
mod systems;
mod team_packs;
mod thread_calls;
mod threads;
mod wiredump;
