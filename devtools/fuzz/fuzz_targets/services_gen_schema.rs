//! One schema file as TOML text, through the whole pipeline: whatever
//! lowers and validates must lock and generate clean text.
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/services/gen/fuzz/checks.rs"]
mod checks;

fuzz_target!(|data: &[u8]| checks::schema_text(data));
