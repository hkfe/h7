//! Schema evolution helpers: lock and compile two schema versions, random
//! payloads over their descriptors, a canonical rendering for comparing
//! messages, and the reader-view check both directions share.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use h7_services_gen::emit::rust::descriptor_set;
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{Diag, load, validate};
use prost::Message as _;
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor,
    ReflectMessage, Value,
};

/// One schema version: lowered, locked, compiled with protox.
pub struct Version {
    pub ir: Ir,
    pub lock: Lock,
    pub fds: Vec<u8>,
    pub pool: DescriptorPool,
}

impl Version {
    pub fn message(&self, full: &str) -> MessageDescriptor {
        self.pool
            .get_message_by_name(full)
            .unwrap_or_else(|| panic!("{full} is not in the descriptor set"))
    }
}

/// The prost types of `v`, one module per package, as the golden file
/// `tests/evolution/gen/<label>.rs` holds them.
pub fn prost_source(v: &Version, label: &str) -> String {
    let mods = h7_services_gen::emit::rust::prost_modules(&v.ir).unwrap();
    let mut src = String::new();
    for (key, code) in mods {
        if !code.trim().is_empty() {
            src.push_str(&format!("pub mod {key} {{\n{code}\n}}\n"));
        }
    }
    let body = h7_services_gen::fmt::format_rust(&src).unwrap();
    format!(
        "// @generated from tests/evolution/hand/{label} by tests/evolution.rs: the prost types.\n// Rewrite with H7_BLESS=1 cargo test -p h7-services-gen --test evolution generated.\n{body}"
    )
}

/// The message as its own version reads it back off the wire.
pub fn wire(m: &DynamicMessage) -> DynamicMessage {
    DynamicMessage::decode(m.descriptor(), m.encode_to_vec().as_slice()).unwrap()
}

pub fn diags(d: &[Diag]) -> String {
    d.iter().map(|d| format!("\n  {d}")).collect()
}

/// Every `*.toml` in `dir` as (file name, text), sorted.
pub fn read_dir(dir: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    files.sort();
    files
}

pub fn lower(files: &[(String, String)]) -> Result<Ir, String> {
    let parsed = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let ir = ir::lower(&parsed).map_err(|d| format!("lower: {}", diags(&d)))?;
    let problems = validate::validate(&ir);
    if !problems.is_empty() {
        return Err(format!("validate: {}", diags(&problems)));
    }
    Ok(ir)
}

fn version(ir: Ir, lock: Lock) -> Result<Version, String> {
    let fds = descriptor_set(&ir).map_err(|e| format!("protox: {e}"))?;
    let pool = DescriptorPool::decode(fds.as_slice()).map_err(|e| format!("pool: {e}"))?;
    Ok(Version {
        ir,
        lock,
        fds,
        pool,
    })
}

/// Locks `v1` from nothing, then checks `v2` against that lock: an allowed
/// change must pass `lock::check(v2, lock(v1))`. Both get their reserved
/// numbers and are compiled.
pub fn evolve(
    v1: &[(String, String)],
    v2: &[(String, String)],
) -> Result<(Version, Version), String> {
    let mut ir1 = lower(v1).map_err(|e| format!("v1 {e}"))?;
    let l1 = lock::check(&ir1, &Lock::default()).map_err(|d| format!("lock(v1): {}", diags(&d)))?;
    lock::apply(&mut ir1, &l1);
    let mut ir2 = lower(v2).map_err(|e| format!("v2 {e}"))?;
    let l2 = lock::check(&ir2, &l1).map_err(|d| {
        format!(
            "lock::check(v2, lock(v1)) refused an allowed change: {}",
            diags(&d)
        )
    })?;
    // The lock reached a fixpoint: checking v2 again changes nothing.
    let again = lock::check(&ir2, &l2).map_err(|d| format!("lock(v2) again: {}", diags(&d)))?;
    if again != l2 {
        return Err("lock::check(v2, lock(v2)) changed the lock".to_string());
    }
    lock::apply(&mut ir2, &l2);
    Ok((version(ir1, l1)?, version(ir2, l2)?))
}

// ---------------------------------------------------------------------------
// A small seeded generator: proptest picks the seed, so a failure prints it.

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.u64() % n.max(1)
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    pub fn pick<T: Clone>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize].clone()
    }
}

/// How deep random payloads nest messages.
const MAX_DEPTH: usize = 3;

pub fn random_f64(rng: &mut Rng) -> f64 {
    match rng.below(12) {
        0 => 0.0,
        1 => -0.0,
        2 => f64::NAN,
        3 => f64::INFINITY,
        4 => f64::NEG_INFINITY,
        5 => f64::MIN_POSITIVE,
        6 => f64::from_bits(1),
        7 => f64::MAX,
        8 => 1.5,
        // A NaN with a payload: the bits survive Rust, maybe not JS.
        9 => f64::from_bits(0x7ff8_0000_dead_beef),
        _ => f64::from_bits(rng.u64()),
    }
}

pub fn random_string(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "", "a", "é", "日本", "\u{0}", "😀", "\u{ffff}", "\"\\", " ", "Z9",
    ];
    let n = rng.below(4);
    (0..n).map(|_| rng.pick(PIECES)).collect()
}

fn random_bytes(rng: &mut Rng) -> Vec<u8> {
    let n = rng.below(6);
    (0..n).map(|_| rng.u64() as u8).collect()
}

fn random_enum(rng: &mut Rng, e: &prost_reflect::EnumDescriptor) -> i32 {
    let declared: Vec<i32> = e.values().map(|v| v.number()).collect();
    match rng.below(10) {
        0..=5 => rng.pick(&declared),
        6 => 0,
        // Numbers this side does not declare: an open enum keeps them.
        7 => rng.pick(&[-1, i32::MIN, i32::MAX, 99]),
        _ => rng.below(40) as i32,
    }
}

pub fn random_single(rng: &mut Rng, kind: &Kind, depth: usize) -> Value {
    match kind {
        Kind::Double => Value::F64(random_f64(rng)),
        Kind::Int32 => Value::I32(match rng.below(5) {
            0 => 0,
            1 => -1,
            2 => i32::MIN,
            3 => i32::MAX,
            _ => rng.u64() as i32,
        }),
        Kind::Int64 => Value::I64(match rng.below(6) {
            0 => 0,
            1 => -1,
            2 => i64::MIN,
            3 => i64::MAX,
            4 => (1 << 53) + 1,
            _ => rng.u64() as i64,
        }),
        Kind::Uint32 => Value::U32(match rng.below(4) {
            0 => 0,
            1 => u32::MAX,
            _ => rng.u64() as u32,
        }),
        Kind::Uint64 => Value::U64(match rng.below(5) {
            0 => 0,
            1 => u64::MAX,
            2 => (1 << 53) + 1,
            _ => rng.u64(),
        }),
        Kind::Bool => Value::Bool(rng.chance(50)),
        Kind::String => Value::String(random_string(rng)),
        Kind::Bytes => Value::Bytes(random_bytes(rng).into()),
        Kind::Enum(e) => Value::EnumNumber(random_enum(rng, e)),
        Kind::Message(m) => Value::Message(random_message(rng, m, depth + 1)),
        other => panic!("the schema has no {other:?} fields"),
    }
}

/// Skips a field: fields that nest messages get rarer with depth, so a
/// payload stays small however recursive the schema is.
fn skip(rng: &mut Rng, base: u64, nests: bool, depth: usize) -> bool {
    if !nests {
        return rng.chance(base);
    }
    depth >= MAX_DEPTH || rng.chance((base + 25 * depth as u64).min(95))
}

/// A random message of `desc`: every field shape, set or unset, defaults
/// included (an optional field set to its zero value is present).
pub fn random_message(rng: &mut Rng, desc: &MessageDescriptor, depth: usize) -> DynamicMessage {
    let mut m = DynamicMessage::new(desc.clone());
    for f in desc.fields() {
        if f.is_map() {
            let Kind::Message(entry) = f.kind() else {
                unreachable!("a map field's kind is its entry message")
            };
            let vk = entry.map_entry_value_field().kind();
            if skip(rng, 35, matches!(vk, Kind::Message(_)), depth) {
                continue;
            }
            let mut map = HashMap::new();
            for _ in 0..rng.below(4) {
                map.insert(
                    MapKey::String(random_string(rng)),
                    random_single(rng, &vk, depth),
                );
            }
            m.set_field(&f, Value::Map(map));
            continue;
        }
        let nests = matches!(f.kind(), Kind::Message(_));
        if f.is_list() {
            if skip(rng, 35, nests, depth) {
                continue;
            }
            let n = rng.below(4);
            let xs = (0..n)
                .map(|_| random_single(rng, &f.kind(), depth))
                .collect();
            m.set_field(&f, Value::List(xs));
        } else if f.supports_presence() {
            if skip(rng, 45, nests, depth) {
                continue;
            }
            m.set_field(&f, random_single(rng, &f.kind(), depth));
        } else {
            m.set_field(&f, random_single(rng, &f.kind(), depth));
        }
    }
    m
}

// ---------------------------------------------------------------------------
// Canonical rendering (Plan 5 Task 15's JSON rules, test-local until
// h7-services-api lands): field-number order, 64-bit integers as strings,
// bytes as hex, unset optional or message as null, maps sorted by key. Enums
// print as numbers, so two versions with different value names compare.
// Unknown fields follow as "?unknown". `exact` prints floats as their bits.

pub fn render(m: &DynamicMessage, exact: bool) -> String {
    let mut o = String::new();
    write_message(&mut o, m, exact);
    o
}

/// One field's canonical JSON, as a reader shows it.
pub fn render_field(m: &DynamicMessage, f: &FieldDescriptor) -> String {
    let mut o = String::new();
    if f.supports_presence() && !m.has_field(f) {
        o.push_str("null");
    } else {
        write_value(&mut o, &m.get_field(f), false);
    }
    o
}

fn write_message(o: &mut String, m: &DynamicMessage, exact: bool) {
    let mut fields: Vec<FieldDescriptor> = m.descriptor().fields().collect();
    fields.sort_by_key(FieldDescriptor::number);
    o.push('{');
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let _ = write!(o, "{:?}:", f.name());
        if f.supports_presence() && !m.has_field(f) {
            o.push_str("null");
        } else {
            write_value(o, &m.get_field(f), exact);
        }
    }
    let unknown: Vec<String> = m
        .unknown_fields()
        .map(|u| {
            let mut b = Vec::new();
            u.encode(&mut b);
            format!("\"{}:{}\"", u.number(), hex(&b))
        })
        .collect();
    if !unknown.is_empty() {
        let _ = write!(o, ",\"?unknown\":[{}]", unknown.join(","));
    }
    o.push('}');
}

fn write_value(o: &mut String, v: &Value, exact: bool) {
    match v {
        Value::List(xs) => {
            o.push('[');
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                write_single(o, x, exact);
            }
            o.push(']');
        }
        Value::Map(map) => {
            let mut entries: Vec<(String, &Value)> = map
                .iter()
                .map(|(k, x)| {
                    let MapKey::String(k) = k else {
                        panic!("schema map keys are strings")
                    };
                    (k.clone(), x)
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            o.push('{');
            for (i, (k, x)) in entries.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                let _ = write!(o, "{k:?}:");
                write_single(o, x, exact);
            }
            o.push('}');
        }
        single => write_single(o, single, exact),
    }
}

fn write_single(o: &mut String, v: &Value, exact: bool) {
    match v {
        Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        Value::I32(n) => {
            let _ = write!(o, "{n}");
        }
        Value::U32(n) => {
            let _ = write!(o, "{n}");
        }
        Value::I64(n) => {
            let _ = write!(o, "\"{n}\"");
        }
        Value::U64(n) => {
            let _ = write!(o, "\"{n}\"");
        }
        Value::F64(x) if exact => {
            let _ = write!(o, "\"f64:{:016x}\"", x.to_bits());
        }
        Value::F64(x) if x.is_nan() => o.push_str("\"NaN\""),
        Value::F64(x) if x.is_infinite() => o.push_str(if *x > 0.0 {
            "\"Infinity\""
        } else {
            "\"-Infinity\""
        }),
        Value::F64(x) => {
            let _ = write!(o, "{x}");
        }
        Value::String(s) => {
            let _ = write!(o, "{s:?}");
        }
        Value::Bytes(b) => {
            let _ = write!(o, "\"{}\"", hex(b));
        }
        Value::EnumNumber(n) => {
            let _ = write!(o, "{n}");
        }
        Value::Message(m) => write_message(o, m, exact),
        other => panic!("not a single value: {other:?}"),
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// The reader-view check, for either direction.

/// What a reader does with fields it does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    /// Kept as unknown fields (prost-reflect, protobuf-es).
    Kept,
    /// Dropped (prost generated types).
    Dropped,
}

/// Is the writer's field on the wire?
fn sent(m: &DynamicMessage, f: &FieldDescriptor) -> bool {
    match &*m.get_field(f) {
        Value::List(xs) => !xs.is_empty(),
        Value::Map(xs) => !xs.is_empty(),
        _ => m.has_field(f),
    }
}

fn scalar_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::F64(x), Value::F64(y)) => x.to_bits() == y.to_bits(),
        _ => a == b,
    }
}

fn single_eq(w: &Value, r: &Value, unknown: Unknown, at: &str) -> Result<(), String> {
    match (w, r) {
        (Value::Message(w), Value::Message(r)) => check_view(w, r, unknown, at),
        _ if scalar_eq(w, r) => Ok(()),
        _ => Err(format!("{at}: the writer sent {w:?}, the reader has {r:?}")),
    }
}

/// `r` is `w`'s bytes decoded by another version. Fields both know are
/// equal (enum numbers included, known or not); fields only the reader
/// knows are unset (null, [] or {}); fields only the writer knows are the
/// reader's unknown fields (or gone, for `Unknown::Dropped`). Recurses into
/// nested messages, list items and map values.
pub fn check_view(
    w: &DynamicMessage,
    r: &DynamicMessage,
    unknown: Unknown,
    at: &str,
) -> Result<(), String> {
    let wd = w.descriptor();
    let rd = r.descriptor();
    for rf in rd.fields() {
        let here = format!("{at}.{}", rf.name());
        let Some(wf) = wd.get_field(rf.number()) else {
            let json = render_field(r, &rf);
            let want = if rf.is_map() {
                "{}"
            } else if rf.is_list() {
                "[]"
            } else if rf.supports_presence() {
                "null"
            } else {
                // A non-optional field the writer removed: the zero value.
                if r.has_field(&rf) {
                    return Err(format!(
                        "{here}: the writer does not have it, yet it is set"
                    ));
                }
                continue;
            };
            if json != want {
                return Err(format!(
                    "{here}: the writer does not have it, so it must read as {want}, not {json}"
                ));
            }
            continue;
        };
        if wf.supports_presence() && rf.supports_presence() && w.has_field(&wf) != r.has_field(&rf)
        {
            return Err(format!(
                "{here}: presence changed (writer {}, reader {})",
                w.has_field(&wf),
                r.has_field(&rf)
            ));
        }
        let (wv, rv) = (w.get_field(&wf), r.get_field(&rf));
        match (&*wv, &*rv) {
            (Value::List(a), Value::List(b)) => {
                if a.len() != b.len() {
                    return Err(format!("{here}: {} items became {}", a.len(), b.len()));
                }
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    single_eq(x, y, unknown, &format!("{here}[{i}]"))?;
                }
            }
            (Value::Map(a), Value::Map(b)) => {
                let ka: BTreeSet<&MapKey> = a.keys().collect();
                let kb: BTreeSet<&MapKey> = b.keys().collect();
                if ka != kb {
                    return Err(format!("{here}: keys {ka:?} became {kb:?}"));
                }
                for (k, x) in a {
                    single_eq(x, &b[k], unknown, &format!("{here}[{k:?}]"))?;
                }
            }
            (x, y) => single_eq(x, y, unknown, &here)?,
        }
    }
    let expect: BTreeSet<u32> = match unknown {
        Unknown::Dropped => BTreeSet::new(),
        Unknown::Kept => wd
            .fields()
            .filter(|f| rd.get_field(f.number()).is_none() && sent(w, f))
            .map(|f| f.number())
            .collect(),
    };
    let got: BTreeSet<u32> = r.unknown_fields().map(|u| u.number()).collect();
    if expect != got {
        return Err(format!(
            "{at}: unknown fields {got:?}, but the writer sent {expect:?} that the reader does not know"
        ));
    }
    Ok(())
}

/// The whole trip: `w` encoded, decoded by `reader`, checked, re-encoded by
/// the reader and decoded by `w`'s own version, which must give `w` back.
pub fn round_trip(w: &DynamicMessage, reader: &MessageDescriptor) -> Result<(), String> {
    let bytes = w.encode_to_vec();
    // What the writer means is what it put on the wire: prost-reflect, like
    // prost, leaves out an implicit double holding -0.0 (it equals the
    // default), so compare against the writer's own decoding.
    let w = &DynamicMessage::decode(w.descriptor(), bytes.as_slice())
        .map_err(|e| format!("the writer cannot decode its own bytes: {e}"))?;
    let r = DynamicMessage::decode(reader.clone(), bytes.as_slice())
        .map_err(|e| format!("the reader cannot decode it: {e}"))?;
    check_view(w, &r, Unknown::Kept, "")?;
    let again = r.encode_to_vec();
    let back = DynamicMessage::decode(w.descriptor(), again.as_slice())
        .map_err(|e| format!("the writer cannot decode the reader's re-encoding: {e}"))?;
    let (want, got) = (render(w, true), render(&back, true));
    if want != got {
        return Err(format!(
            "re-encoding by the reader lost something:\n  sent {want}\n  back {got}"
        ));
    }
    Ok(())
}

/// Drops every unknown field, nested ones included.
pub fn strip_unknown(m: &mut DynamicMessage) {
    let _ = m.take_unknown_fields().count();
    let fields: Vec<FieldDescriptor> = m.descriptor().fields().collect();
    for f in fields {
        if !m.has_field(&f) {
            continue;
        }
        match m.get_field_mut(&f) {
            Value::Message(x) => strip_unknown(x),
            Value::List(xs) => {
                for x in xs {
                    if let Value::Message(x) = x {
                        strip_unknown(x);
                    }
                }
            }
            Value::Map(xs) => {
                for x in xs.values_mut() {
                    if let Value::Message(x) = x {
                        strip_unknown(x);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Does `m` hold an unknown field anywhere?
pub fn has_unknown(m: &DynamicMessage) -> bool {
    if m.unknown_fields().next().is_some() {
        return true;
    }
    m.descriptor().fields().any(|f| match &*m.get_field(&f) {
        Value::Message(x) => has_unknown(x),
        Value::List(xs) => xs
            .iter()
            .any(|x| matches!(x, Value::Message(x) if has_unknown(x))),
        Value::Map(xs) => xs
            .values()
            .any(|x| matches!(x, Value::Message(x) if has_unknown(x))),
        _ => false,
    })
}
