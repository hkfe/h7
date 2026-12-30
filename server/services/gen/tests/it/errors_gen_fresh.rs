//! The committed `h7-errors` sources (server/errors/src/gen/*.rs) must be
//! what the generator writes for today's schema and errors.lock (error
//! codes spec 7.3). H7_BLESS=1 rewrites them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_services_gen::emit::rust_errors;
use h7_services_gen::{build, errlock};

#[test]
fn errors_gen_is_fresh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let schema = root.join("server/services/schema");
    // Load, lower, validate and both lock checks, as the CLI does: a stale
    // errors.lock fails here too.
    let lock_path = schema.join("fields.lock");
    let ir = build::load_checked(&schema, &lock_path).unwrap_or_else(|e| panic!("{e}"));
    let lock = errlock::read(&errlock::beside(&lock_path))
        .unwrap_or_else(|e| panic!("{e}"))
        .expect("server/services/schema/errors.lock is committed");
    let dir = root.join(rust_errors::DIR);
    // test-rules: allow(snapshot): server/errors/src/gen is a shipped artifact; the regen label rewrites it
    let bless = std::env::var_os("H7_BLESS").is_some();
    let mut stale = Vec::new();
    for f in rust_errors::emit(&ir, &lock) {
        let path = dir.join(&f.path);
        if bless {
            std::fs::write(&path, &f.contents).unwrap();
        } else {
            let have = std::fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n");
            if have != f.contents {
                stale.push(f.path);
            }
        }
    }
    assert!(
        stale.is_empty(),
        "server/errors/src/gen is stale ({stale:?}): run `H7_BLESS=1 cargo test -p h7-services-gen errors_gen_is_fresh` and commit server/errors/src/gen"
    );
}

#[test]
fn every_code_has_a_constant_and_a_spec() {
    let ir = crate::common::sample_ir();
    let lock = errlock::first(&ir, "0.6.0").unwrap_or_else(|d| panic!("{d:?}"));
    let codes = rust_errors::codes(&ir, &lock);
    let specs = rust_errors::specs(&ir, &lock);
    for e in ir.codes() {
        let name = rust_errors::const_name(&e.code);
        assert!(
            codes.contains(&format!(
                "pub const {name}: Code = Code::new(\"{}\");",
                e.code
            )),
            "{}",
            e.code
        );
        assert!(
            specs.contains(&format!("code: Code::new(\"{}\"),", e.code)),
            "{}",
            e.code
        );
    }
}

#[test]
fn a_string_literal_escapes_only_what_rust_needs() {
    assert_eq!(rust_errors::lit("plain {x}"), "\"plain {x}\"");
    assert_eq!(rust_errors::lit("a \"b\" \\ c"), "\"a \\\"b\\\" \\\\ c\"");
    assert_eq!(rust_errors::lit("one\ntwo\tthree"), "\"one\\ntwo\\tthree\"");
    assert_eq!(rust_errors::lit("bell\u{7}"), "\"bell\\u{7}\"");
}

/// The generator's own codes are text (it never depends on `h7-errors`),
/// so each must be a code `errors/gen.toml` declares, and the schema's
/// `h7/gen_*` codes must all be raised.
#[test]
fn gen_codes_match_the_schema() {
    use h7_services_gen::error::codes;
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let ir = build::load_valid(&schema).unwrap_or_else(|e| panic!("{e}"));
    let mut declared: Vec<&str> = ir
        .codes()
        .map(|e| e.code.as_str())
        .filter(|c| c.starts_with("h7/gen_"))
        .collect();
    declared.sort_unstable();
    let mut ours = codes::ALL.to_vec();
    ours.sort_unstable();
    assert_eq!(ours, declared);
}
