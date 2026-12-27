#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/kernel/fuzz/checks.rs"]
mod checks;

fuzz_target!(|data: &[u8]| checks::envelope_proto(data));
