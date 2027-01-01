#![no_main]

use libfuzzer_sys::fuzz_target;

// Shared with h7-trace's own tests (server/trace/tests/fuzz_props.rs).
#[path = "../../../server/trace/tests/props/mod.rs"]
mod props;

fuzz_target!(|data: &[u8]| props::log_faults_bytes(data));
