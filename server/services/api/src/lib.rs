//! The generated service API (spec 9.1): prost types and `DESCRIPTORS`, the
//! service traits and `dispatch`, remotes, the permission registry, typed
//! errors and, with the `luau` feature, the Luau v2 bindings. Generated from
//! `server/services/schema` by `h7-services-gen`. Every crate that needs
//! these types depends on this one; none generates its own copy.
//!
//! Hand-written beside the generated code: [`json`] (canonical JSON),
//! [`catalog_rules`] (the rules every catalog `Option` must follow) and
//! [`problem`] (the error codes envelope on the wire).

include!(concat!(env!("OUT_DIR"), "/services.rs"));

pub mod catalog_rules;
pub mod json;
pub mod problem;
