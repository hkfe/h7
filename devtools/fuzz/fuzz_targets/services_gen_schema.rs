//! One schema file as TOML text, through the whole pipeline: whatever
//! lowers and validates must lock and generate.
#![no_main]

use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{generate, ir, load, validate};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(file) = load::parse_str("t.toml", text) else {
        return;
    };
    let Ok(mut ir) = ir::lower(&[file]) else {
        return;
    };
    if !validate::validate(&ir).is_empty() {
        return;
    }
    let fresh = lock::check(&ir, &Lock::default()).expect("a valid schema locks from nothing");
    assert_eq!(lock::check(&ir, &fresh), Ok(fresh.clone()));
    let rendered = lock::render(&fresh).expect("render");
    assert_eq!(
        lock::parse("fields.lock", &rendered).expect("reparse"),
        fresh
    );
    lock::apply(&mut ir, &fresh);
    let out = match generate::outputs(&ir, &RustOptions { luau: true }) {
        Ok(out) => out,
        Err(e) => panic!(
            "a valid schema must generate: {}",
            generate::render_error(&e)
        ),
    };
    for f in &out {
        assert!(
            !f.contents.contains(['\r', '\u{2028}', '\u{2029}']),
            "{} holds a stray line break",
            f.path
        );
    }
});
