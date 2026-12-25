//! Test-only: the generator's Rust output for the sample schema
//! (`server/services/gen/tests/fixtures/sample`), compiled for real.

include!(concat!(env!("OUT_DIR"), "/services.rs"));
