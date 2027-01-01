#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/wire/fuzz/codec.rs"]
mod checks;

fuzz_target!(|data: &[u8]| checks::codec_struct(data));
