//! The shared `arb` module checked against the generator itself: every
//! schema it draws validates, locks to a fixpoint and generates; protox
//! compiles its protos; its payloads survive prost-reflect's encode and
//! decode; its edits keep schemas valid and the lock takes exactly the ones
//! it should. Together the draws cover every field shape and value edge.
//!
//! `PROPTEST_CASES` sets the number of cases (the gate runs 2000).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "arb/mod.rs"]
mod arb;

use std::collections::BTreeSet;

use arb::{Arb, ArbConfig, Edit};
use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{build, generate, ir, load, validate};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use prost::Message as _;
use prost_reflect::{DynamicMessage, ReflectMessage, Value};

/// The whole pipeline on one drawn schema.
fn check(a: &Arb) {
    let files: Vec<_> = a
        .files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    let lowered = ir::lower(&files).unwrap();
    assert_eq!(lowered, a.ir, "the files lower to another IR");
    let problems = validate::validate(&a.ir);
    assert!(
        problems.is_empty(),
        "{problems:#?}\n{}",
        arb::show(&a.files)
    );

    // A fresh lock, then a second check changes nothing.
    let dir = tempfile::tempdir().unwrap();
    let lock_path = arb::write(dir.path(), a);
    let written = lock::read(&lock_path).unwrap();
    assert_eq!(written, arb::fresh_lock(&a.ir));
    let again = lock::check(&a.ir, &written).unwrap();
    assert_eq!(again, written, "the lock is not a fixpoint");

    // The build path reads the same files back and accepts the lock.
    let mut ir = build::load_checked(dir.path(), &lock_path)
        .unwrap_or_else(|e| panic!("{e}\n{}", arb::show(&a.files)));
    lock::apply(&mut ir, &written);
    for luau in [true, false] {
        generate::outputs(&ir, &RustOptions { luau })
            .unwrap_or_else(|e| panic!("{e}\n{}", arb::show(&a.files)));
    }
    // protox compiles the protos (pool panics otherwise) and they hold every message.
    let pool = arb::pool(&ir);
    for full in arb::messages(&ir) {
        assert!(
            pool.get_message_by_name(&full).is_some(),
            "{full} is missing"
        );
    }
}

fn round_trip(m: &DynamicMessage) {
    let bytes = m.encode_to_vec();
    let back = DynamicMessage::decode(m.descriptor(), bytes.as_slice()).unwrap();
    assert!(arb::same(m, &back), "{m:?}\n  decodes to\n{back:?}");
    // And once more from the decoded copy: the same bytes' worth of values.
    let again = DynamicMessage::decode(m.descriptor(), back.encode_to_vec().as_slice()).unwrap();
    assert!(arb::same(&back, &again));
}

/// A schema and payloads for every one of its messages.
fn schema_and_values() -> impl Strategy<Value = (Arb, Vec<DynamicMessage>)> {
    arb::schema().prop_flat_map(|a| {
        let pool = arb::pool(&a.ir);
        let values: Vec<_> = arb::messages(&a.ir)
            .iter()
            .map(|full| {
                let desc = pool.get_message_by_name(full).unwrap();
                arb::value_of(desc, arb::ValueConfig::default())
            })
            .collect();
        (Just(a), values)
    })
}

proptest! {
    #[test]
    fn every_schema_validates_locks_and_generates(a in arb::schema()) {
        check(&a);
    }

    #[test]
    fn plain_schemas_too(a in arb::schema_with(ArbConfig {
        services: 1..=2,
        max_fields: 2,
        awkward_names: false,
        remotes: false,
        nodes: false,
    })) {
        check(&a);
        prop_assert!(a.ir.services.iter().all(|s| s.remotes.is_empty() && s.nodes.is_empty()));
        prop_assert!(a.ir.services.len() <= 2);
    }

    #[test]
    fn payloads_survive_encode_and_decode((_a, values) in schema_and_values()) {
        for m in &values {
            round_trip(m);
        }
    }

    #[test]
    fn open_enum_payloads_survive_too(
        (_a, m) in arb::schema().prop_flat_map(|a| {
            let names = arb::messages(&a.ir);
            let pick = proptest::sample::select(names);
            (Just(a), pick).prop_flat_map(|(a, full)| {
                let cfg = arb::ValueConfig { unknown_enums: true, max_depth: 4 };
                (Just(a.clone()), arb::message_value_with(&a.ir, &full, cfg))
            })
        })
    ) {
        round_trip(&m);
    }

    #[test]
    fn edits_keep_schemas_valid_and_the_lock_takes_the_right_ones(
        (old, (e, new)) in arb::schema().prop_flat_map(|a| (Just(a.clone()), arb::edit(&a, Edit::ALL)))
    ) {
        check(&new);
        let old_lock = arb::fresh_lock(&old.ir);
        let res = lock::check(&new.ir, &old_lock);
        prop_assert_eq!(
            res.is_ok(),
            e.lock_accepts(),
            "{:?}: {:?}\n--- old\n{}\n--- new\n{}",
            e,
            res,
            arb::show(&old.files),
            arb::show(&new.files)
        );
        if let Ok(next) = res {
            prop_assert_eq!(lock::check(&new.ir, &next), Ok(next.clone()));
            // A lock only grows: nothing it held is forgotten.
            for (full, n) in &old_lock.messages {
                let m = &next.messages[full];
                for (name, num) in &n.live {
                    let kept = m.live.get(name).or_else(|| m.retired.get(name));
                    prop_assert_eq!(kept, Some(num));
                }
            }
        }
    }

    /// Every edit kind applies to every default schema.
    #[test]
    fn every_edit_applies(a in arb::schema(), k in 0..Edit::ALL.len()) {
        let e = Edit::ALL[k];
        let mut runner = TestRunner::deterministic();
        let (got, _) = arb::edit(&a, &[e]).new_tree(&mut runner).unwrap().current();
        prop_assert_eq!(got, e);
    }
}

/// Draws `n` values of `s` deterministically.
fn sample<T: std::fmt::Debug>(s: impl Strategy<Value = T>, n: usize) -> Vec<T> {
    let mut runner = TestRunner::deterministic();
    (0..n)
        .map(|_| s.new_tree(&mut runner).unwrap().current())
        .collect()
}

/// A field type's shape, as the coverage check names it.
fn shapes(a: &Arb, seen: &mut BTreeSet<String>) {
    use h7_services_gen::types::TypeRef;
    let note = |seen: &mut BTreeSet<String>, s: &str| {
        seen.insert(s.to_string());
    };
    note(seen, &format!("services:{}", a.ir.services.len()));
    if a.ir.errors.iter().any(|e| e.service.is_none()) {
        note(seen, "shared errors");
    }
    for s in &a.ir.services {
        let is_enum = |k: &str, n: &str| a.ir.enum_(k, n).is_some();
        for r in &s.remotes {
            note(seen, &format!("remote:{:?}", r.kind));
        }
        if !s.nodes.is_empty() {
            note(seen, "node");
        }
        for c in &s.calls {
            if c.vault && a.ir.message_has_secret(&s.key, &c.request) {
                note(seen, "vault secret");
            }
            if c.stream {
                note(seen, "stream");
            }
        }
        for m in &s.messages {
            for f in &m.fields {
                let named = |t: &TypeRef| match t {
                    TypeRef::Named {
                        service: Some(k),
                        name,
                    } => {
                        let what = if is_enum(k, name) { "enum" } else { "message" };
                        let whose = if *k == s.key { "own" } else { "foreign" };
                        if *k == s.key && *name == m.name {
                            Some(format!("{whose} self"))
                        } else {
                            Some(format!("{whose} {what}"))
                        }
                    }
                    _ => None,
                };
                let opt = if f.ty.optional { "?" } else { "" };
                match &f.ty.ty {
                    TypeRef::Scalar(sc) => note(seen, &format!("{}{opt}", sc.as_str())),
                    TypeRef::Named { .. } => {
                        note(seen, &format!("{}{opt}", named(&f.ty.ty).unwrap()))
                    }
                    TypeRef::List(i) => match named(i) {
                        Some(n) => note(seen, &format!("list<{n}>")),
                        None => note(seen, "list<scalar>"),
                    },
                    TypeRef::Map(i) => match named(i) {
                        Some(n) => note(seen, &format!("map<{n}>")),
                        None => note(seen, "map<scalar>"),
                    },
                }
            }
        }
    }
}

#[test]
fn draws_cover_every_shape() {
    let mut seen = BTreeSet::new();
    for a in sample(arb::schema(), 400) {
        shapes(&a, &mut seen);
    }
    let mut want: Vec<String> = Vec::new();
    for s in h7_services_gen::types::Scalar::ALL {
        want.push(s.as_str().to_string());
        want.push(format!("{}?", s.as_str()));
    }
    for w in [
        "own message",
        "own message?",
        "own enum",
        "own enum?",
        "foreign message",
        "foreign message?",
        "foreign enum",
        "foreign enum?",
        "list<scalar>",
        "list<own message>",
        "list<own enum>",
        "list<own self>",
        "list<foreign message>",
        "list<foreign enum>",
        "map<scalar>",
        "map<own message>",
        "map<own enum>",
        "map<own self>",
        "map<foreign message>",
        "map<foreign enum>",
        "services:1",
        "services:2",
        "services:3",
        "services:4",
        "shared errors",
        "remote:Event",
        "remote:Function",
        "remote:Unreliable",
        "node",
        "vault secret",
        "stream",
    ] {
        want.push(w.to_string());
    }
    let missing: Vec<&String> = want.iter().filter(|w| !seen.contains(*w)).collect();
    assert!(
        missing.is_empty(),
        "never drawn: {missing:?}\nseen: {seen:?}"
    );
}

/// Walks a payload and names the value edges it holds.
fn edges(v: &Value, seen: &mut BTreeSet<&'static str>) {
    const TWO_53: u64 = 1 << 53;
    match v {
        Value::F64(x) => {
            if x.is_nan() {
                seen.insert("NaN");
                if x.to_bits() != f64::NAN.to_bits() {
                    seen.insert("NaN payload");
                }
            }
            if *x == 0.0 && x.is_sign_negative() {
                seen.insert("-0.0");
            }
            if *x == f64::INFINITY {
                seen.insert("inf");
            }
            if *x == f64::NEG_INFINITY {
                seen.insert("-inf");
            }
            if x.is_subnormal() {
                seen.insert("subnormal");
            }
        }
        Value::I64(x) => {
            if *x == i64::MIN {
                seen.insert("i64::MIN");
            }
            if *x == i64::MAX {
                seen.insert("i64::MAX");
            }
            if x.unsigned_abs() > TWO_53 {
                seen.insert("i64 above 2^53");
            }
        }
        Value::U64(x) => {
            if *x == u64::MAX {
                seen.insert("u64::MAX");
            }
            if *x > TWO_53 {
                seen.insert("u64 above 2^53");
            }
        }
        Value::I32(x) if *x == i32::MIN => {
            seen.insert("i32::MIN");
        }
        Value::U32(x) if *x == u32::MAX => {
            seen.insert("u32::MAX");
        }
        Value::String(s) => {
            if s.is_empty() {
                seen.insert("empty string");
            }
            if !s.is_ascii() {
                seen.insert("non-ASCII string");
            }
        }
        Value::Bytes(b) => {
            seen.insert(if b.is_empty() { "empty bytes" } else { "bytes" });
        }
        Value::List(xs) => {
            if xs.len() >= 2 {
                seen.insert("list of 2+");
            }
            for x in xs {
                edges(x, seen);
            }
        }
        Value::Map(m) => {
            seen.insert(match m.len() {
                0 => "empty map",
                1 => "map of 1",
                _ => "map of 2+",
            });
            for x in m.values() {
                edges(x, seen);
            }
        }
        Value::Message(m) => {
            seen.insert("nested message");
            for (_, x) in m.fields() {
                edges(x, seen);
            }
        }
        _ => {}
    }
}

#[test]
fn payloads_cover_the_edges() {
    let mut seen = BTreeSet::new();
    for (_, values) in sample(schema_and_values(), 150) {
        for m in &values {
            for (_, v) in m.fields() {
                edges(v, &mut seen);
            }
        }
    }
    let want = [
        "NaN",
        "NaN payload",
        "-0.0",
        "inf",
        "-inf",
        "subnormal",
        "i64::MIN",
        "i64::MAX",
        "i64 above 2^53",
        "u64::MAX",
        "u64 above 2^53",
        "i32::MIN",
        "u32::MAX",
        "empty string",
        "non-ASCII string",
        "empty bytes",
        "bytes",
        "list of 2+",
        "empty map",
        "map of 2+",
        "nested message",
    ];
    let missing: Vec<&&str> = want.iter().filter(|w| !seen.contains(**w)).collect();
    assert!(missing.is_empty(), "never drawn: {missing:?}");
}

#[test]
fn unknown_enum_numbers_are_off_by_default() {
    let a = sample(arb::schema(), 1).pop().unwrap();
    let pool = arb::pool(&a.ir);
    for full in arb::messages(&a.ir) {
        let desc = pool.get_message_by_name(&full).unwrap();
        for m in sample(arb::value_of(desc, arb::ValueConfig::default()), 20) {
            for (f, v) in m.fields() {
                if let (prost_reflect::Kind::Enum(e), Value::EnumNumber(n)) = (f.kind(), v) {
                    assert!(e.get_value(*n).is_some(), "{full}.{}: {n}", f.name());
                }
            }
        }
    }
}

#[test]
fn an_empty_lock_is_the_starting_point() {
    // `write` locks against an empty lock: the same as `check` from nothing.
    let a = sample(arb::schema(), 1).pop().unwrap();
    assert_eq!(
        lock::check(&a.ir, &Lock::default()).unwrap(),
        arb::fresh_lock(&a.ir)
    );
}
