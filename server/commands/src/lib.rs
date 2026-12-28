//! H7's built-in commands (spec 12): `/help /quit /version /plugin /log`,
//! core Rust behind the generated `commands` service (schema
//! `server/services/schema/commands.toml`). Every failure is one of the
//! schema's coded errors (spec 10.2). Commands reach other systems only
//! through services: `/plugin` calls the plugins service and `/log` this
//! service's `log` call with the caller's own grant, so the Warden checks
//! it (spec 2.5): `/log` needs `logs:read` as well as `commands:run`.
//! `stop` (`h7 stop`) stops the server it runs in through a
//! [`service::Stopper`] and needs `server:stop`.

pub mod actor;
pub mod builtin;
pub mod calls;
pub mod log;
pub mod parse;
pub mod plugin;
pub mod service;

pub use builtin::{About, Builtin, COMMANDS};
pub use service::Commands;
