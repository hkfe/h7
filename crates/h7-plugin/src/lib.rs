//! The H7 plugin host: sandboxed Luau states, one per plugin, each on its own
//! thread.
//!
//! This crate is the only one that depends on `mlua`.

pub mod api;
mod check;
pub mod config;
pub mod convert;
mod devtools;
pub mod error;
pub mod gate;
mod graph;
mod input_host;
pub mod instance;
pub mod limits;
pub mod link;
pub mod logbook;
pub mod manager;
mod peers_host;
pub mod permissions;
pub mod prelude;
pub mod registry;
pub mod sandbox;
mod stdlib;
pub mod testkit;
pub mod thread;
pub mod types;
mod ui_spec;

#[cfg(test)]
mod test_util;
