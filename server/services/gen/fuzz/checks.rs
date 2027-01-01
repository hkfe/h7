//! Fuzz checks for h7-services-gen, shared by the cargo-fuzz targets
//! (`devtools/fuzz/fuzz_targets/services_gen_*.rs`), their seed tests
//! (`devtools/h7-fuzz-targets/tests/seeds_services_gen.rs`) and the
//! property tests (`tests/gen_props.rs`). Each check takes untrusted
//! input, must never panic on it, and asserts the contract on whatever
//! is accepted: text forms round-trip, a schema that validates locks and
//! generates clean text, and a lock only grows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use h7_services_gen::emit::OutFile;
use h7_services_gen::emit::proto;
use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::model::SchemaFile;
use h7_services_gen::types::{parse_rate, parse_type};
use h7_services_gen::validate::{self, placeholders};
use h7_services_gen::{generate, load};

/// The sample schema the tests and the seeds use.
pub const SAMPLE: &str = include_str!("../tests/fixtures/sample/sample.toml");
pub const OTHER: &str = include_str!("../tests/fixtures/sample/other.toml");
pub const SHARED: &str = include_str!("../tests/fixtures/sample/shared.toml");
pub const SAMPLE_LOCK: &str = include_str!("../tests/fixtures/sample/fields.lock");

/// The sample schema, lowered once.
pub fn sample_ir() -> &'static Ir {
    static IR: OnceLock<Ir> = OnceLock::new();
    IR.get_or_init(|| {
        let files = vec![
            load::parse_str("other.toml", OTHER).unwrap(),
            load::parse_str("sample.toml", SAMPLE).unwrap(),
            load::parse_str("shared.toml", SHARED).unwrap(),
        ];
        ir::lower(&files).unwrap()
    })
}

/// Field types: an accepted type prints back to itself and parses back
/// to the same type.
pub fn type_text(src: &str) {
    if let Ok(t) = parse_type(src) {
        // `display_in` writes `map<string, T>` with the one space; the
        // parser also takes it without, so compare parsed forms.
        let shown = t.display_in("\u{0}none");
        assert_eq!(parse_type(&shown), Ok(t), "{src:?} -> {shown:?}");
        if !src.contains(',') {
            assert_eq!(shown, src);
        }
    }
}

/// Rates: an accepted rate counts at least 1, prints as `N/s` or `N/m`
/// and parses back.
pub fn rate_text(src: &str) {
    if let Ok(r) = parse_rate(src) {
        assert!(r.count >= 1, "{src:?} accepted with count 0");
        assert_eq!(parse_rate(&r.to_string()), Ok(r));
    }
}

/// Error-message placeholders: every name found is snake_case and is in
/// the message as `{name}`.
pub fn placeholder_text(msg: &str) {
    if let Ok(names) = placeholders(msg) {
        for n in names {
            assert!(validate::is_snake(&n), "{n:?} is not snake_case");
            assert!(msg.contains(&format!("{{{n}}}")), "{n:?} not in {msg:?}");
        }
    }
}

/// The small grammars on one input: field types, rates, placeholders.
pub fn grammar(data: &[u8]) {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    type_text(s);
    rate_text(s);
    placeholder_text(s);
}

/// One schema file as TOML text, through the whole pipeline.
pub fn schema_text(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(f) = load::parse_str("t.toml", text) {
        schema_files(vec![f]);
    }
}

/// Everything after parsing: no panic, every problem names a file the
/// schema has, and a schema that lowers and validates must lock and
/// generate, deterministically, with clean text. Returns the locked IR
/// and its fresh lock.
pub fn schema_files(files: Vec<(String, SchemaFile)>) -> Option<(Ir, Lock)> {
    let ir = ir::lower(&files).ok()?;
    let problems = validate::validate(&ir);
    let names: BTreeSet<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for p in &problems {
        assert!(
            names.contains(p.file.as_str()),
            "problem in unknown file: {p}"
        );
    }
    if !problems.is_empty() {
        return None;
    }
    let fresh = lock::check(&ir, &Lock::default())
        .unwrap_or_else(|d| panic!("a valid schema must lock from nothing: {d:#?}"));
    assert_eq!(
        lock::check(&ir, &fresh),
        Ok(fresh.clone()),
        "locking is not a fixpoint"
    );
    let rendered = lock::render(&fresh).unwrap();
    assert_eq!(
        lock::parse("fields.lock", &rendered).unwrap(),
        fresh,
        "the lock does not round-trip:\n{rendered}"
    );
    let mut locked = ir.clone();
    lock::apply(&mut locked, &fresh);
    let out = generate::outputs(
        &locked,
        &RustOptions {
            luau: true,
            codes: false,
        },
    )
    .unwrap_or_else(|e| {
        panic!(
            "a valid schema must generate: {}\n{files:#?}",
            generate::render_error(&e)
        )
    });
    clean_text(&out);
    Some((locked, fresh))
}

/// `fields.lock` as TOML text: an accepted lock writes back to itself; a
/// schema with no services retires every number and loses none; and the
/// sample schema checked against it keeps every number it had.
pub fn lock_text(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(l) = lock::parse("fields.lock", text) else {
        return;
    };
    let back = lock::parse("fields.lock", &lock::render(&l).unwrap()).unwrap();
    assert_eq!(back, l);
    let empty = Ir {
        services: Vec::new(),
        errors: Vec::new(),
        areas: Vec::new(),
        area_errors: Vec::new(),
        errors_lock: Default::default(),
    };
    if let Ok(next) = lock::check(&empty, &l) {
        lock_invariants(&l, &next);
        // `common.ServiceError` is written by hand, so it stays live.
        for (full, n) in next.messages.iter().chain(&next.enums) {
            if full != proto::SERVICE_ERROR {
                assert!(n.live.is_empty(), "{full} is live with no schema");
            }
        }
    }
    if let Ok(next) = lock::check(sample_ir(), &l) {
        lock_invariants(&l, &next);
    }
}

/// Generated files use LF only, and no prose may carry a line break that
/// a comment or a table row does not expect: a CR or U+2028/U+2029 ends a
/// `//` comment in TS, a `--` comment in Luau and a row in Markdown.
pub fn clean_text(out: &[OutFile]) {
    for f in out {
        for (i, line) in f.contents.split('\n').enumerate() {
            let bad = line
                .chars()
                .find(|c| matches!(c, '\r' | '\u{2028}' | '\u{2029}'));
            assert!(
                bad.is_none(),
                "{} line {} holds {:?}: {line:?}",
                f.path,
                i + 1,
                bad
            );
        }
    }
}

/// A lock only grows: every number it held is still held, by the same name
/// (live or retired), and no number is held twice.
pub fn lock_invariants(old: &Lock, new: &Lock) {
    for (tables_old, tables_new) in [(&old.messages, &new.messages), (&old.enums, &new.enums)] {
        for (full, o) in tables_old {
            let n = tables_new
                .get(full)
                .unwrap_or_else(|| panic!("{full} left the lock"));
            for (name, num) in o.live.iter().chain(&o.retired) {
                let now = n.live.get(name).or_else(|| n.retired.get(name));
                assert_eq!(now, Some(num), "{full}.{name} lost number {num}");
            }
        }
        for (full, n) in tables_new {
            let mut seen = BTreeMap::new();
            for (name, num) in n.live.iter().chain(&n.retired) {
                if let Some(prev) = seen.insert(*num, name) {
                    panic!("{full}: number {num} held by {prev} and {name}");
                }
            }
            for k in n.live.keys() {
                assert!(!n.retired.contains_key(k), "{full}.{k} is live and retired");
            }
        }
    }
}
