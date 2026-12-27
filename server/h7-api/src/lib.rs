//! The plugin services (design spec 3, 4 and 12.2).
//!
//! The generated half comes from apis/ through devtools/apigen: the
//! registry of every service, and for each hosted service its records,
//! `trait <Name>Host` and the table `h7:GetService` returns. h7-server
//! implements the hosts; a missing method is a compile error.
//!
//! The hand-written half: [`Grant`], what a plugin's manifest declared;
//! [`ServiceRegistry`], the hosts by name behind `h7:GetService`; and the
//! helpers the generated glue calls ([`glue`], [`error`]).
//!
//! [`stdlib`]: the library calls a budget cannot stop, made linear or
//! stoppable, for both plugin runtimes.
//!
//! The runtime, [`rt`]: one Luau VM per plugin on a pool of workers.

pub mod error;
pub mod glue;
mod grant;
mod meter;
pub mod rt;
mod services;
pub mod stdlib;

// `gen` is a reserved word in Rust 2024, hence the path.
#[path = "gen/mod.rs"]
#[rustfmt::skip]
mod generated;

pub use generated::*;
pub use grant::{Grant, token_allowed};
pub use services::{MakeTable, ServiceRegistry};

/// The plugin API's Luau definitions (spec 12.2, 13.4), as apigen writes
/// them from apis/: the server installs them in `<home>/types` for
/// luau-lsp, `h7 plugin check` and editors.
pub const TYPES: &str = include_str!("../types/h7.d.luau");

/// [`TYPES`] plus the test harness (`H7Test`, `describe`, `expect`...),
/// for `tests/*.spec.luau`.
pub const TEST_TYPES: &str = include_str!("../types/h7-test.d.luau");
