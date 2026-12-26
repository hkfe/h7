//! `fields.lock` as TOML text: parse, write back, and check it against an
//! empty schema (a broken lock is refused, never a panic).
#![no_main]

use h7_services_gen::ir::Ir;
use h7_services_gen::lock;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(l) = lock::parse("fields.lock", text) else {
        return;
    };
    let back = lock::parse("fields.lock", &lock::render(&l).expect("render")).expect("reparse");
    assert_eq!(back, l);
    let empty = Ir {
        services: Vec::new(),
        errors: Vec::new(),
    };
    if let Ok(next) = lock::check(&empty, &l) {
        // With no schema, every number is retired and none is lost.
        for (full, n) in l.messages.iter().chain(&l.enums) {
            let m = next
                .messages
                .get(full)
                .or_else(|| next.enums.get(full))
                .expect("kept");
            assert!(m.live.is_empty());
            for (k, v) in n.live.iter().chain(&n.retired) {
                assert_eq!(m.retired.get(k), Some(v));
            }
        }
    }
});
