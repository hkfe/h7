//! h7-services-gen: the one service schema (spec 9.1).
//!
//! TOML files in `server/services/schema/` are parsed into [`model`] types,
//! lowered into one resolved [`ir::Ir`], checked by [`validate`], [`lock`]
//! and [`errlock`], and handed to one [`emit`] module per output.

pub mod build;
pub mod emit;
pub mod errlock;
pub mod error;
pub mod fmt;
pub mod generate;
pub mod ir;
pub mod load;
pub mod lock;
pub mod model;
pub mod types;
pub mod validate;

pub use error::{Diag, GenError};
