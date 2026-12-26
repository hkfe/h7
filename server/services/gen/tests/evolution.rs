#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Schema evolution (spec 5: numbers are never reused, new fields are
//! optional). A v1 schema and a v2 that makes only changes the lock allows
//! must talk both ways: a new writer to an old reader, an old writer to a
//! new reader, through prost-reflect, prost generated types and protobuf-es.
//!
//! - Hand cases: `tests/evolution/hand/{v1,v2}`, every allowed change once.
//! - Random cases: `evolution/random.rs` (PROPTEST_CASES sets how many).
//! - Generated types: `tests/evolution/gen/{v1,v2}.rs`, the hand cases'
//!   prost code (golden; `H7_BLESS=1` rewrites it).
//! - TS: `tests/evolution/ts/evolve.ts` with the pinned Node and
//!   protobuf-es of `tests/ts` (ignored: run with `--include-ignored`).
//!
//! Findings (prost generated types drop unknown fields, `T` to `T?` and
//! -0.0) are asserted as they are, so a change in behaviour shows up here.

mod common;
#[path = "evolution/random.rs"]
mod random;
#[path = "evolution/support.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use proptest::prelude::*;
use prost::Message as _;
use prost_reflect::{DynamicMessage, MessageDescriptor, ReflectMessage, Value};

use support::{
    Rng, Unknown, Version, check_view, evolve, has_unknown, hex, prost_source, random_message,
    read_dir, render, render_field, round_trip, strip_unknown, unhex, wire,
};

#[allow(
    dead_code,
    clippy::all,
    clippy::pedantic,
    missing_docs,
    unused_qualifications,
    unused_imports
)]
mod gen_v1 {
    include!("evolution/gen/v1.rs");
}

#[allow(
    dead_code,
    clippy::all,
    clippy::pedantic,
    missing_docs,
    unused_qualifications,
    unused_imports
)]
mod gen_v2 {
    include!("evolution/gen/v2.rs");
}

fn hand_dir(v: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/evolution/hand/{v}"))
}

/// The hand schemas, locked and compiled once per test binary.
fn hand() -> &'static (Version, Version) {
    static HAND: std::sync::OnceLock<(Version, Version)> = std::sync::OnceLock::new();
    HAND.get_or_init(|| {
        evolve(&read_dir(&hand_dir("v1")), &read_dir(&hand_dir("v2")))
            .unwrap_or_else(|e| panic!("{e}"))
    })
}

/// The hand messages both versions have (Widen has its own test).
const SHARED: &[&str] = &["h7.svc.evo.Inner", "h7.svc.evo.Record", "h7.svc.evo.Holder"];

fn config() -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

// ---------------------------------------------------------------------------
// The lock and the compile.

#[test]
fn hand_v2_passes_the_lock_of_v1() {
    let (v1, v2) = hand();
    let record = &v2.lock.messages["h7.svc.evo.Record"];
    let retired: BTreeMap<&str, u32> = record
        .retired
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(
        retired,
        BTreeMap::from([
            ("dropped_list", 7),
            ("dropped_map", 8),
            ("dropped_msg", 9),
            ("dropped_opt", 10),
            ("dropped_str", 6),
        ])
    );
    assert_eq!(v2.lock.enums["h7.svc.evo.Phase"].retired["gone"], 4);
    let ir_record = v2.ir.message("evo", "Record").unwrap();
    assert_eq!(ir_record.reserved, vec![6, 7, 8, 9, 10]);
    assert_eq!(v2.ir.enum_("evo", "Phase").unwrap().reserved, vec![4]);
    // Both compiled with protox; the removed numbers are gone from v2.
    let r1 = v1.message("h7.svc.evo.Record");
    let r2 = v2.message("h7.svc.evo.Record");
    assert!(r1.get_field(6).is_some() && r2.get_field(6).is_none());
    assert!(r2.get_field(536_870_911).is_some());
    assert_eq!(r2.fields().count(), 11 + 48);
}

// ---------------------------------------------------------------------------
// prost-reflect, both directions, over the hand schemas.

proptest! {
    #![proptest_config(config())]

    /// (a) A new writer, an old reader: known fields equal, new ones unknown
    /// and kept, so the old reader's re-encoding decodes to the original.
    #[test]
    fn hand_new_writer_old_reader(seed in any::<u64>()) {
        let (v1, v2) = hand();
        let mut rng = Rng::new(seed);
        for name in SHARED {
            let w = random_message(&mut rng, &v2.message(name), 0);
            round_trip(&w, &v1.message(name)).map_err(|e| TestCaseError::fail(format!("{name}: {e}")))?;
        }
    }

    /// (b) An old writer, a new reader: new fields unset, removed ones
    /// unknown and kept, enum numbers as they were.
    #[test]
    fn hand_old_writer_new_reader(seed in any::<u64>()) {
        let (v1, v2) = hand();
        let mut rng = Rng::new(seed);
        for name in SHARED {
            let w = random_message(&mut rng, &v1.message(name), 0);
            round_trip(&w, &v2.message(name)).map_err(|e| TestCaseError::fail(format!("{name}: {e}")))?;
        }
    }

    /// Random v1 schemas and allowed edits: the lock passes, both compile,
    /// and every shared message round-trips both ways.
    #[test]
    fn random_evolutions_round_trip(seed in any::<u64>()) {
        random_case(seed).map_err(TestCaseError::fail)?;
    }
}

fn random_case(seed: u64) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let (s1, s2, edits) = random::evolution(&mut rng, random::ALLOWED);
    let (f1, f2) = (s1.files("1.0.0"), s2.files("1.1.0"));
    let context = || {
        format!(
            "seed {seed}, edits {edits:?}\n--- v1 ---\n{}\n--- v2 ---\n{}",
            f1.iter().map(|f| f.1.as_str()).collect::<String>(),
            f2.iter().map(|f| f.1.as_str()).collect::<String>()
        )
    };
    let (v1, v2) = evolve(&f1, &f2).map_err(|e| format!("{e}\n{}", context()))?;
    for name in s1.messages() {
        for _ in 0..2 {
            let w = random_message(&mut rng, &v2.message(&name), 0);
            round_trip(&w, &v1.message(&name))
                .map_err(|e| format!("new writer, old reader, {name}: {e}\n{}", context()))?;
            let w = random_message(&mut rng, &v1.message(&name), 0);
            round_trip(&w, &v2.message(&name))
                .map_err(|e| format!("old writer, new reader, {name}: {e}\n{}", context()))?;
        }
    }
    Ok(())
}

/// The random cases are not vacuous: every edit kind shows up, and a fair
/// share of new-writer payloads reach the old reader as unknown fields.
#[test]
fn random_cases_cover_every_edit_and_reach_unknown_fields() {
    let mut seen = std::collections::BTreeSet::new();
    let (mut payloads, mut unknown) = (0, 0);
    for seed in 0..300 {
        let mut rng = Rng::new(seed);
        let (s1, s2, edits) = random::evolution(&mut rng, random::ALLOWED);
        seen.extend(edits.iter().map(|e| format!("{e:?}")));
        let (v1, v2) = evolve(&s1.files("1.0.0"), &s2.files("1.1.0")).unwrap();
        for name in s1.messages() {
            let w = random_message(&mut rng, &v2.message(&name), 0);
            let r =
                DynamicMessage::decode(v1.message(&name), w.encode_to_vec().as_slice()).unwrap();
            payloads += 1;
            unknown += usize::from(has_unknown(&r));
        }
    }
    assert_eq!(seen.len(), random::ALLOWED.len(), "{seen:?}");
    assert!(
        unknown * 10 > payloads,
        "only {unknown} of {payloads} payloads reach an unknown field"
    );
}

#[test]
fn new_fields_read_as_null_empty_list_or_empty_map() {
    let (v1, v2) = hand();
    let (d1, d2) = (
        v1.message("h7.svc.evo.Record"),
        v2.message("h7.svc.evo.Record"),
    );
    let mut w = random_message(&mut Rng::new(7), &d1, 0);
    // Every removed field set, so each must come through as an unknown field.
    w.set_field_by_name("dropped_str", Value::String("old".into()));
    w.set_field_by_name("dropped_list", Value::List(vec![Value::I64(-1)]));
    w.set_field_by_name("dropped_opt", Value::F64(0.0));
    let inner = DynamicMessage::new(v1.message("h7.svc.evo.Inner"));
    w.set_field_by_name("dropped_msg", Value::Message(inner.clone()));
    let mut map = std::collections::HashMap::new();
    map.insert(
        prost_reflect::MapKey::String("k".into()),
        Value::Message(inner),
    );
    w.set_field_by_name("dropped_map", Value::Map(map));
    let r = DynamicMessage::decode(d2.clone(), w.encode_to_vec().as_slice()).unwrap();
    let mut shapes = BTreeMap::new();
    for f in d2.fields().filter(|f| d1.get_field(f.number()).is_none()) {
        let json = render_field(&r, &f);
        let want = if f.is_map() {
            "{}"
        } else if f.is_list() {
            "[]"
        } else {
            "null"
        };
        assert_eq!(json, want, "{}", f.name());
        *shapes.entry(want).or_insert(0) += 1;
    }
    assert_eq!(
        shapes,
        BTreeMap::from([("null", 16), ("[]", 16), ("{}", 16)])
    );
    let unknown: Vec<u32> = r
        .unknown_fields()
        .map(|u| u.number())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(unknown, vec![6, 7, 8, 9, 10]);
    check_view(&wire(&w), &r, Unknown::Kept, "").unwrap();
}

/// (d) An enum number the reader does not declare stays that number, in a
/// field, a list and a map, and survives the reader's re-encoding.
#[test]
fn enum_numbers_unknown_to_the_reader_are_kept() {
    let (v1, v2) = hand();
    let phase_values = |n: &[i32]| Value::List(n.iter().map(|n| Value::EnumNumber(*n)).collect());
    // v2 adds paused = 5; 99 and -3 are in neither.
    let mut w = DynamicMessage::new(v2.message("h7.svc.evo.Record"));
    w.set_field_by_name("phase", Value::EnumNumber(5));
    w.set_field_by_name("phases", phase_values(&[5, 99, -3, 1]));
    let mut map = std::collections::HashMap::new();
    map.insert(
        prost_reflect::MapKey::String("a".into()),
        Value::EnumNumber(5),
    );
    w.set_field_by_name("by_phase", Value::Map(map));
    let r = DynamicMessage::decode(
        v1.message("h7.svc.evo.Record"),
        w.encode_to_vec().as_slice(),
    )
    .unwrap();
    assert_eq!(*r.get_field_by_name("phase").unwrap(), Value::EnumNumber(5));
    assert_eq!(
        *r.get_field_by_name("phases").unwrap(),
        phase_values(&[5, 99, -3, 1])
    );
    assert!(render(&r, false).contains("\"by_phase\":{\"a\":5}"));
    round_trip(&w, &v1.message("h7.svc.evo.Record")).unwrap();
    // v2 removes gone = 4: an old writer's 4 reaches the new reader as 4.
    let mut w = DynamicMessage::new(v1.message("h7.svc.evo.Record"));
    w.set_field_by_name("phase", Value::EnumNumber(4));
    let r = DynamicMessage::decode(
        v2.message("h7.svc.evo.Record"),
        w.encode_to_vec().as_slice(),
    )
    .unwrap();
    assert_eq!(*r.get_field_by_name("phase").unwrap(), Value::EnumNumber(4));
    round_trip(&w, &v2.message("h7.svc.evo.Record")).unwrap();
}

/// Finding: `T` to `T?` is the one type change the lock allows, but an
/// explicit zero a new writer sends reads as unset after an old reader
/// re-encodes it (proto3 leaves zero values of plain fields off the wire),
/// and an old writer's zero reads as null, not as zero.
#[test]
fn widening_to_optional_turns_zero_into_unset() {
    let (v1, v2) = hand();
    let (d1, d2) = (
        v1.message("h7.svc.evo.Widen"),
        v2.message("h7.svc.evo.Widen"),
    );
    let mut w = DynamicMessage::new(d2.clone());
    w.set_field_by_name("count", Value::U32(0));
    w.set_field_by_name("text", Value::String(String::new()));
    w.set_field_by_name("phase", Value::EnumNumber(0));
    assert_eq!(render(&w, false), r#"{"count":0,"text":"","phase":0}"#);
    let old = DynamicMessage::decode(d1.clone(), w.encode_to_vec().as_slice()).unwrap();
    let back = DynamicMessage::decode(d2.clone(), old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(
        render(&back, false),
        r#"{"count":null,"text":null,"phase":null}"#
    );
    assert!(round_trip(&w, &d1).is_err());
    // Values other than zero come through.
    w.set_field_by_name("count", Value::U32(3));
    w.set_field_by_name("text", Value::String("x".into()));
    w.set_field_by_name("phase", Value::EnumNumber(2));
    round_trip(&w, &d1).unwrap();
    // An old writer's zero is null to the new reader.
    let mut w = DynamicMessage::new(d1);
    w.set_field_by_name("count", Value::U32(0));
    let r = DynamicMessage::decode(d2, w.encode_to_vec().as_slice()).unwrap();
    assert_eq!(
        render(&r, false),
        r#"{"count":null,"text":null,"phase":null}"#
    );
}

/// Finding: a plain `f64` holding -0.0 equals the zero default, so prost and
/// prost-reflect leave it off the wire when they re-encode; protobuf-es
/// writes it. A TS writer's -0.0 becomes 0.0 through any Rust re-encoder.
#[test]
fn negative_zero_in_a_plain_double_is_dropped_by_rust_re_encoders() {
    let (v1, _) = hand();
    // Field 15 (`ratio`, double), wire type 1, -0.0.
    let bytes = [0x79, 0, 0, 0, 0, 0, 0, 0, 0x80];
    let d = DynamicMessage::decode(v1.message("h7.svc.evo.Record"), bytes.as_slice()).unwrap();
    let Value::F64(x) = *d.get_field_by_name("ratio").unwrap() else {
        panic!("ratio is a double")
    };
    assert_eq!(x.to_bits(), (-0.0f64).to_bits());
    assert!(d.encode_to_vec().is_empty());
    let g = gen_v1::evo::Record::decode(bytes.as_slice()).unwrap();
    assert_eq!(g.ratio.to_bits(), (-0.0f64).to_bits());
    assert!(g.encode_to_vec().is_empty());
}

// ---------------------------------------------------------------------------
// prost generated types (the hand schemas' code in tests/evolution/gen).

#[test]
fn generated_types_are_current() {
    let (v1, v2) = hand();
    common::golden("evolution/gen/v1.rs", &prost_source(v1, "v1"));
    common::golden("evolution/gen/v2.rs", &prost_source(v2, "v2"));
}

/// Finding: prost generated types drop unknown fields. An old reader built on
/// them that re-encodes (a gateway or Warden relaying a payload it decoded)
/// loses every field it does not know; prost-reflect keeps them.
#[test]
fn generated_types_drop_unknown_fields_and_dynamic_ones_keep_them() {
    let inner = gen_v2::evo::Inner {
        id: "i".into(),
        size: 1,
        extra: Some("nested".into()),
        more: vec![gen_v2::evo::Extra {
            note: "n".into(),
            ..Default::default()
        }],
    };
    let new = gen_v2::evo::Record {
        id: "r".into(),
        phase: 5,
        inner: Some(inner),
        o_i32: Some(7),
        l_string: vec!["x".into()],
        m_bytes: BTreeMap::from([("k".to_string(), vec![1u8])]),
        o_far: Some("far".into()),
        ..Default::default()
    };
    let bytes = new.encode_to_vec();
    let old = gen_v1::evo::Record::decode(bytes.as_slice()).unwrap();
    assert_eq!((old.id.as_str(), old.phase), ("r", 5));
    assert_eq!(old.inner.as_ref().unwrap().id, "i");
    let back = gen_v2::evo::Record::decode(old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.o_i32, None);
    assert!(back.l_string.is_empty() && back.m_bytes.is_empty() && back.o_far.is_none());
    let back_inner = back.inner.unwrap();
    assert_eq!(back_inner.extra, None);
    assert!(back_inner.more.is_empty());
    // The same old reader through prost-reflect gives the message back.
    let (v1, _) = hand();
    let dynamic =
        DynamicMessage::decode(v1.message("h7.svc.evo.Record"), bytes.as_slice()).unwrap();
    assert!(has_unknown(&dynamic));
    let back = gen_v2::evo::Record::decode(dynamic.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back, new);
}

/// (d) with generated types: enum fields are `i32`, so numbers survive; the
/// typed getter turns a number it does not know into the default.
#[test]
fn generated_types_keep_enum_numbers_they_do_not_know() {
    use gen_v1::evo::Phase as Phase1;
    use gen_v2::evo::Phase as Phase2;
    let new = gen_v2::evo::Record {
        phase: Phase2::Paused as i32,
        phases: vec![5, 99, -3],
        by_phase: BTreeMap::from([("a".to_string(), 5)]),
        o_phase: Some(5),
        l_phase: vec![7],
        ..Default::default()
    };
    let old = gen_v1::evo::Record::decode(new.encode_to_vec().as_slice()).unwrap();
    assert_eq!(old.phase, 5);
    assert_eq!(old.phase(), Phase1::Unspecified);
    assert_eq!(old.phases, vec![5, 99, -3]);
    assert_eq!(old.by_phase["a"], 5);
    let back = gen_v2::evo::Record::decode(old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(back.phase(), Phase2::Paused);
    assert_eq!(back.phases, vec![5, 99, -3]);
    // The new fields were unknown to the old type, so they are gone.
    assert_eq!((back.o_phase, back.l_phase.len()), (None, 0));
    // An old writer's removed value (gone = 4) reaches the new type as 4.
    let old = gen_v1::evo::Record {
        phase: Phase1::Gone as i32,
        ..Default::default()
    };
    let new = gen_v2::evo::Record::decode(old.encode_to_vec().as_slice()).unwrap();
    assert_eq!(new.phase, 4);
    assert!(Phase2::try_from(4).is_err());
}

/// The generated writer and reader for (a): known fields equal, and the old
/// type's re-encoding is the original minus what it did not know.
fn generated_new_old<T2, T1>(w: &DynamicMessage, v1: &MessageDescriptor) -> Result<(), String>
where
    T2: prost::Message + Default,
    T1: prost::Message + Default,
{
    let typed2 = T2::decode(w.encode_to_vec().as_slice()).map_err(|e| e.to_string())?;
    let bytes2 = typed2.encode_to_vec();
    let writer = DynamicMessage::decode(w.descriptor(), bytes2.as_slice()).unwrap();
    let typed1 = T1::decode(bytes2.as_slice()).map_err(|e| e.to_string())?;
    let bytes1 = typed1.encode_to_vec();
    let read = DynamicMessage::decode(v1.clone(), bytes1.as_slice()).unwrap();
    check_view(&writer, &read, Unknown::Dropped, "")?;
    let mut kept = DynamicMessage::decode(v1.clone(), bytes2.as_slice()).unwrap();
    strip_unknown(&mut kept);
    let want = DynamicMessage::decode(w.descriptor(), kept.encode_to_vec().as_slice()).unwrap();
    let got = DynamicMessage::decode(w.descriptor(), bytes1.as_slice()).unwrap();
    if render(&want, true) != render(&got, true) {
        return Err(format!(
            "the old type's re-encoding is not the known part:\n  want {}\n  got  {}",
            render(&want, true),
            render(&got, true)
        ));
    }
    Ok(())
}

/// (b) with generated types: the new type reads an old type's bytes with
/// every new field unset and removed ones gone.
fn generated_old_new<T1, T2>(w: &DynamicMessage, v2: &MessageDescriptor) -> Result<(), String>
where
    T1: prost::Message + Default,
    T2: prost::Message + Default,
{
    let typed1 = T1::decode(w.encode_to_vec().as_slice()).map_err(|e| e.to_string())?;
    let bytes1 = typed1.encode_to_vec();
    let writer = DynamicMessage::decode(w.descriptor(), bytes1.as_slice()).unwrap();
    let typed2 = T2::decode(bytes1.as_slice()).map_err(|e| e.to_string())?;
    let read = DynamicMessage::decode(v2.clone(), typed2.encode_to_vec().as_slice()).unwrap();
    check_view(&writer, &read, Unknown::Dropped, "")
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn generated_new_writer_old_reader(seed in any::<u64>()) {
        let (v1, v2) = hand();
        let mut rng = Rng::new(seed);
        let mut run = |name: &str, f: fn(&DynamicMessage, &MessageDescriptor) -> Result<(), String>| {
            let w = random_message(&mut rng, &v2.message(name), 0);
            f(&w, &v1.message(name)).map_err(|e| TestCaseError::fail(format!("{name}: {e}")))
        };
        run("h7.svc.evo.Inner", generated_new_old::<gen_v2::evo::Inner, gen_v1::evo::Inner>)?;
        run("h7.svc.evo.Record", generated_new_old::<gen_v2::evo::Record, gen_v1::evo::Record>)?;
        run("h7.svc.evo.Holder", generated_new_old::<gen_v2::evo::Holder, gen_v1::evo::Holder>)?;
    }

    #[test]
    fn generated_old_writer_new_reader(seed in any::<u64>()) {
        let (v1, v2) = hand();
        let mut rng = Rng::new(seed);
        let mut run = |name: &str, f: fn(&DynamicMessage, &MessageDescriptor) -> Result<(), String>| {
            let w = random_message(&mut rng, &v1.message(name), 0);
            f(&w, &v2.message(name)).map_err(|e| TestCaseError::fail(format!("{name}: {e}")))
        };
        run("h7.svc.evo.Inner", generated_old_new::<gen_v1::evo::Inner, gen_v2::evo::Inner>)?;
        run("h7.svc.evo.Record", generated_old_new::<gen_v1::evo::Record, gen_v2::evo::Record>)?;
        run("h7.svc.evo.Holder", generated_old_new::<gen_v1::evo::Holder, gen_v2::evo::Holder>)?;
    }

    /// A generated new writer, a dynamic old reader that re-encodes, a
    /// generated new reader: the same bytes as the original.
    #[test]
    fn dynamic_old_reader_keeps_what_generated_types_would_drop(seed in any::<u64>()) {
        let (v1, v2) = hand();
        let mut rng = Rng::new(seed);
        let w = random_message(&mut rng, &v2.message("h7.svc.evo.Holder"), 0);
        let typed = gen_v2::evo::Holder::decode(w.encode_to_vec().as_slice()).unwrap();
        let bytes = typed.encode_to_vec();
        let old = DynamicMessage::decode(v1.message("h7.svc.evo.Holder"), bytes.as_slice()).unwrap();
        let back = gen_v2::evo::Holder::decode(old.encode_to_vec().as_slice()).unwrap();
        prop_assert_eq!(hex(&back.encode_to_vec()), hex(&bytes));
    }
}

// ---------------------------------------------------------------------------
// TS: protobuf-es with createFileRegistry over each version's descriptors.

/// Installs the pinned Node and protobuf-es once; returns the work folder.
fn ts_setup() -> PathBuf {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("evolution-ts");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/evolution/ts/setup.sh");
    let status = std::process::Command::new("bash")
        .arg(&script)
        .arg(&work)
        .status()
        .unwrap();
    assert!(status.success(), "tests/evolution/ts/setup.sh failed");
    work
}

struct TsCase {
    id: String,
    v1: Version,
    v2: Version,
    /// (full name, new-writer messages, old-writer messages)
    messages: Vec<(String, Vec<DynamicMessage>, Vec<DynamicMessage>)>,
}

fn top_unknown(m: &DynamicMessage, reader: &MessageDescriptor) -> Vec<u32> {
    let r = DynamicMessage::decode(reader.clone(), m.encode_to_vec().as_slice()).unwrap();
    let set: std::collections::BTreeSet<u32> = r.unknown_fields().map(|u| u.number()).collect();
    set.into_iter().collect()
}

fn ts_job(cases: &[TsCase]) -> serde_json::Value {
    let cases: Vec<serde_json::Value> = cases
        .iter()
        .map(|c| {
            let messages: Vec<serde_json::Value> = c
                .messages
                .iter()
                .map(|(name, new, old)| {
                    let (d1, d2) = (c.v1.message(name), c.v2.message(name));
                    let payload = |m: &DynamicMessage, reader: &MessageDescriptor| {
                        serde_json::json!({"bytes": hex(&m.encode_to_vec()), "unknown": top_unknown(m, reader)})
                    };
                    serde_json::json!({
                        "name": name,
                        "new": new.iter().map(|m| payload(m, &d1)).collect::<Vec<_>>(),
                        "old": old.iter().map(|m| payload(m, &d2)).collect::<Vec<_>>(),
                    })
                })
                .collect();
            serde_json::json!({"id": c.id, "v1": hex(&c.v1.fds), "v2": hex(&c.v2.fds), "messages": messages})
        })
        .collect();
    serde_json::json!({ "cases": cases })
}

/// What the Rust side checks of the TS answers: TS's re-encoding of a
/// Rust writer's bytes, by the other version, decodes in Rust to what the
/// writer sent. NaN payload bits are compared as "NaN" (JS may not keep
/// them); counted, not failed.
fn ts_check(
    cases: &[TsCase],
    out: &serde_json::Value,
    nan_bits_changed: &mut usize,
) -> Vec<String> {
    let mut failures = Vec::new();
    let results = out["cases"].as_array().unwrap();
    assert_eq!(results.len(), cases.len());
    for (c, res) in cases.iter().zip(results) {
        for ((name, new, old), mres) in c.messages.iter().zip(res["messages"].as_array().unwrap()) {
            let sides = [(new, "new", &c.v2), (old, "old", &c.v1)];
            for (writers, key, own) in sides {
                for (i, (w, r)) in writers
                    .iter()
                    .zip(mres[key].as_array().unwrap())
                    .enumerate()
                {
                    if let Some(e) = r["err"].as_str() {
                        failures.push(format!("{} {name} {key}[{i}]: TS: {e}", c.id));
                        continue;
                    }
                    let bytes = unhex(r["reencoded"].as_str().unwrap());
                    let w = wire(w);
                    let back = match DynamicMessage::decode(own.message(name), bytes.as_slice()) {
                        Ok(m) => m,
                        Err(e) => {
                            failures.push(format!(
                                "{} {name} {key}[{i}]: Rust cannot decode TS bytes: {e}",
                                c.id
                            ));
                            continue;
                        }
                    };
                    if render(&back, false) != render(&w, false) {
                        failures.push(format!(
                            "{} {name} {key}[{i}]: Rust writer -> TS reader -> TS re-encode -> Rust reader changed it:\n  sent {}\n  back {}",
                            c.id,
                            render(&w, false),
                            render(&back, false)
                        ));
                    } else if render(&back, true) != render(&w, true) {
                        *nan_bits_changed += 1;
                    }
                }
            }
        }
    }
    failures
}

fn ts_run(work: &Path, cases: &[TsCase], batch: usize, nan: &mut usize) -> Vec<String> {
    let job = work.join(format!("job-{batch}.json"));
    let out = work.join(format!("out-{batch}.json"));
    std::fs::write(&job, serde_json::to_vec(&ts_job(cases)).unwrap()).unwrap();
    let status = std::process::Command::new(work.join("node/bin/node"))
        .arg(work.join("evolve.ts"))
        .arg(&job)
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success(), "node evolve.ts failed on batch {batch}");
    let out: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    ts_check(cases, &out, nan)
}

/// (a), (b) and (d) in TS, and Rust writer -> TS reader -> TS re-encode ->
/// Rust reader, over the hand cases and PROPTEST_CASES random evolutions
/// (default 256; seed from H7_EVO_SEED or the clock).
#[test]
#[ignore = "downloads node and npm packages: run with --include-ignored on the devbox"]
fn ts_evolution_round_trips() {
    let work = ts_setup();
    let count: usize = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(256);
    let seed: u64 = std::env::var("H7_EVO_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos() as u64
        });
    println!("ts evolution: {count} random cases, H7_EVO_SEED={seed}");
    let mut rng = Rng::new(seed);
    let mut failures = Vec::new();
    let mut nan = 0;
    // The hand case first, then the random ones.
    let (v1, v2) = evolve(&read_dir(&hand_dir("v1")), &read_dir(&hand_dir("v2"))).unwrap();
    let mut messages = Vec::new();
    for name in SHARED {
        let new: Vec<DynamicMessage> = (0..8)
            .map(|_| random_message(&mut rng, &v2.message(name), 0))
            .collect();
        let old: Vec<DynamicMessage> = (0..8)
            .map(|_| random_message(&mut rng, &v1.message(name), 0))
            .collect();
        messages.push((name.to_string(), new, old));
    }
    let hand_case = TsCase {
        id: "hand".into(),
        v1,
        v2,
        messages,
    };
    failures.extend(ts_run(&work, std::slice::from_ref(&hand_case), 0, &mut nan));
    let mut batch = Vec::new();
    let mut n = 0;
    for i in 0..count {
        let case_seed = rng.u64();
        let mut crng = Rng::new(case_seed);
        let (s1, s2, edits) = random::evolution(&mut crng, random::ALLOWED);
        let (v1, v2) = evolve(&s1.files("1.0.0"), &s2.files("1.1.0"))
            .unwrap_or_else(|e| panic!("case seed {case_seed} {edits:?}: {e}"));
        let messages = s1
            .messages()
            .into_iter()
            .map(|name| {
                let new: Vec<DynamicMessage> = (0..2)
                    .map(|_| random_message(&mut crng, &v2.message(&name), 0))
                    .collect();
                let old: Vec<DynamicMessage> = (0..2)
                    .map(|_| random_message(&mut crng, &v1.message(&name), 0))
                    .collect();
                (name, new, old)
            })
            .collect();
        batch.push(TsCase {
            id: format!("case {i} seed {case_seed} {edits:?}"),
            v1,
            v2,
            messages,
        });
        if batch.len() == 500 || i + 1 == count {
            n += 1;
            failures.extend(ts_run(&work, &batch, n, &mut nan));
            batch.clear();
        }
    }
    println!("ts evolution: NaN payload bits changed in {nan} payloads (compared as NaN)");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
