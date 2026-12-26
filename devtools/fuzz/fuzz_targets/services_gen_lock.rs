//! `fields.lock` as TOML text: it writes back to itself, and checking it
//! against no schema or the sample schema loses no number.
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/services/gen/fuzz/checks.rs"]
mod checks;

fuzz_target!(|data: &[u8]| checks::lock_text(data));
