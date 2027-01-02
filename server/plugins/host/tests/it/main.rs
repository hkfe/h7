//! The integration tests of h7-plugins-host, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[path = "../registry/mod.rs"]
mod registry;
#[path = "../support/mod.rs"]
mod support;

mod actor;
mod api_levels;
mod backends;
mod catalog;
mod derive;
mod dev;
mod first_use;
mod folders;
mod grant;
mod grant_diff;
mod handlers;
mod health;
mod hooks;
mod host;
mod install;
mod intents;
mod interfaces;
mod language;
mod lazy;
mod listing;
mod manifest_behaviour;
mod manifest_check;
mod manifest_fixtures;
mod manifest_runs;
mod manifest_schema3;
mod manifest_services;
mod manifest_types_gen;
mod no_hand_tables;
mod packages_verify;
mod packs;
mod probation;
mod reload;
mod revoked;
mod rollback;
mod schedule;
mod secrets;
mod service;
mod settings;
mod thread_settings;
mod trust_card;
mod ui;
mod warden;
mod watch;
mod workspaces;
