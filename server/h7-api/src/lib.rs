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
