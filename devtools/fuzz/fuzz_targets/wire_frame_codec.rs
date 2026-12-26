#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../../server/wire/fuzz/frame.rs"]
mod frame;

fuzz_target!(|data: &[u8]| frame::codec(data));
