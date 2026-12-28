//! The small grammars: field types, rates, error-message placeholders.
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/services/gen/fuzz/checks.rs"]
mod checks;

fuzz_target!(|data: &[u8]| checks::grammar(data));
