#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    h7_fuzz_targets::claude_lines(data);
});
