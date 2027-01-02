//! H7's built-in commands (spec 12): `/help /quit /version /account /plugin
//! /log /explain`, and the catalog's `/model /mode /effort /backend` (contract
//! spec 6.5), the thread's `/rename /pin /unpin /fork`, core Rust behind the generated `commands` service (schema
//! `server/services/schema/commands.toml`). Every failure is one of the
//! schema's coded errors (spec 10.2). Commands reach other systems only
//! through services: `/plugin` calls the plugins service, `/explain` the
//! problems service and `/log` this service's `log` call with the
//! caller's own grant, so the Warden checks it (spec 2.5): `/log` needs
//! `logs:read` as well as `commands:run`.
//! `stop` (`h7 stop`) stops the server it runs in through a
//! [`service::Stopper`] and needs `server:stop`.
//!
//! A name that is not built in but that the catalog lists for a plugin
//! runs as that plugin's `plugin.command`, with the caller's grant too.
//!
//! Every line settles as a `CommandReply` (contract spec 5.2): `handled`
//! with the intents the calling window does, `pending` from a plugin that
//! replies later, or `send_to_agent` for text and for an agent skill of
//! the thread's provider. `h7/command_unknown` is left only for a `/name`
//! that is none of these. The old `text` and `action` are filled beside
//! the reply through 0.6.x.

pub mod account;
pub mod actor;
pub mod builtin;
pub mod calls;
pub mod catalog_cmds;
pub mod explain;
pub mod log;
pub mod parse;
pub mod plugin;
pub mod plugin_command;
pub mod service;
pub mod thread_cmds;

pub use builtin::{About, Builtin, COMMANDS};
pub use service::Commands;
