//! The v2 service hosts (design spec 5): what `h7:GetService` hands a
//! plugin, one module per service. Nothing calls them yet: the
//! per-plugin VM runtime (M3.1) wires them up.

// Wired up by M3.1; until then only the tests use these.
#![cfg_attr(not(test), allow(dead_code))]

pub mod plugins;
