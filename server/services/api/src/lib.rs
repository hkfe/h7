//! The generated service API (spec 9.1): prost types and `DESCRIPTORS`, the
//! service traits and `dispatch`, remotes, the permission registry, typed
//! errors and, with the `luau` feature, the Luau v2 bindings. Generated from
//! `server/services/schema` by `h7-services-gen`. Every crate that needs
//! these types depends on this one; none generates its own copy.

include!(concat!(env!("OUT_DIR"), "/services.rs"));

/// The schema's declared errors, for `h7_errors::Registry::from_parts` next to
/// `h7_errors::BUILTIN` (Plan 11a). One source: the schema.
pub mod error_specs {
    include!(concat!(env!("OUT_DIR"), "/error_specs.rs"));
}

#[path = "catalog.rs"]
pub mod catalog_rules;
pub mod json;
