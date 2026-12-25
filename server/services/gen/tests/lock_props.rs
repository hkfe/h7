//! Property tests for the field-number lock (`lock::check`, `lock::apply`,
//! `lock::parse` and `lock::render`) over random schema histories.
//!
//! A history is 2 to 8 schema versions built by allowed edits on a small
//! model (types, calls, enums, a fixed `Leaf` type, a fixed `Kind` enum and
//! a second service's `u.Ext`). The model keeps its own record of every
//! number each message and enum has used, so the lock is checked against an
//! oracle that does not share code with `lock.rs`. The hand cases in
//! `tests/lock.rs` and the random-schema fixpoint in `tests/fuzz.rs` are not
//! repeated here. When `tests/arb` lands, its `edit` strategy can drive
//! these histories instead of the model below.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use h7_services_gen::ir::{self, Ir};
use h7_services_gen::lock::{self, Lock, Numbers};
use h7_services_gen::{load, validate};
use proptest::prelude::*;

const T_HEAD: &str = "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n";
const U_FILE: &str = "[service]\nname = \"U\"\nkey = \"u\"\nversion = \"1.0.0\"\ndoc = \"u\"\n\n[types.Ext.fields]\na = { n = 1, type = \"string\" }\n";
const SCALARS: [&str; 10] = [
    "bool", "i32", "i64", "u32", "u64", "f64", "string", "bytes", "address", "time",
];
const NAMED: [&str; 3] = ["Leaf", "Kind", "u.Ext"];
/// Numbers at the edges of the field range, next to Protobuf's reserved block.
const EDGE_NUMBERS: [u32; 4] = [18_999, 20_000, 536_870_910, 536_870_911];

type FieldMap = BTreeMap<String, (u32, String)>;
/// One edit as raw numbers: (kind, a, b, c). Each is read against the
/// current schema, so any value is an edit that applies, and they shrink well.
type Op = (u8, u16, u16, u16);

fn all_types() -> Vec<String> {
    let mut v = Vec::new();
    for b in SCALARS.iter().chain(NAMED.iter()) {
        v.push(b.to_string());
        v.push(format!("{b}?"));
        v.push(format!("list<{b}>"));
        v.push(format!("map<string, {b}>"));
    }
    v
}

fn absent_ok(t: &str) -> bool {
    t.ends_with('?') || t.starts_with("list<") || t.starts_with("map<")
}

fn absent_types() -> Vec<String> {
    all_types().into_iter().filter(|t| absent_ok(t)).collect()
}

fn required_types() -> Vec<String> {
    all_types().into_iter().filter(|t| !absent_ok(t)).collect()
}

fn optionalize(t: &str) -> String {
    if absent_ok(t) {
        t.to_string()
    } else {
        format!("{t}?")
    }
}

/// The model's own rule: a type stays, or becomes optional.
fn change_ok(old: &str, new: &str) -> bool {
    new == old || new == format!("{old}?")
}

fn pick<T: Clone>(v: &[T], i: u16) -> Option<T> {
    (!v.is_empty()).then(|| v[usize::from(i) % v.len()].clone())
}

fn fresh_number(used: &BTreeSet<u32>, c: u16) -> u32 {
    if c.is_multiple_of(16)
        && let Some(n) = EDGE_NUMBERS.iter().find(|n| !used.contains(*n))
    {
        return *n;
    }
    let mut n = u32::from(c % 32) + 1;
    while used.contains(&n) || (19_000..=19_999).contains(&n) {
        n += 1;
    }
    n
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Home {
    Type,
    Call,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Msg {
    home: Home,
    fields: FieldMap,
}

fn camel(name: &str) -> String {
    let mut c = name.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

fn full_of(home: Home, name: &str) -> String {
    match home {
        Home::Type => format!("h7.svc.t.{name}"),
        Home::Call => format!("h7.svc.t.{}Request", camel(name)),
    }
}

fn path_of(home: Home, name: &str, field: &str) -> String {
    match home {
        Home::Type => format!("types.{name}.fields.{field}"),
        Home::Call => format!("calls.{name}.args.{field}"),
    }
}

/// Service `t`'s schema. Messages by schema name: `M<id>` types and `c<id>`
/// calls (their args), plus the fixed `Leaf`. Enums by name, `Kind` fixed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Schema {
    msgs: BTreeMap<String, Msg>,
    enums: BTreeMap<String, BTreeMap<String, u32>>,
}

impl Schema {
    fn base() -> Schema {
        let mut s = Schema::default();
        let leaf = [("a".to_string(), (1, "string".to_string()))].into();
        s.msgs.insert(
            "Leaf".into(),
            Msg {
                home: Home::Type,
                fields: leaf,
            },
        );
        s.enums
            .insert("Kind".into(), [("one".to_string(), 1)].into());
        s
    }

    fn text(&self) -> String {
        let mut out = String::from(T_HEAD);
        for (name, m) in &self.msgs {
            let (table, sub) = match m.home {
                Home::Type => ("types", "fields"),
                Home::Call => ("calls", "args"),
            };
            out.push_str(&format!("\n[{table}.{name}]\n"));
            if !m.fields.is_empty() {
                out.push_str(&format!("[{table}.{name}.{sub}]\n"));
                for (f, (n, ty)) in &m.fields {
                    out.push_str(&format!("{f} = {{ n = {n}, type = \"{ty}\" }}\n"));
                }
            }
        }
        for (e, values) in &self.enums {
            let v: Vec<String> = values.iter().map(|(k, n)| format!("{k} = {n}")).collect();
            out.push_str(&format!("\n[enums.{e}]\nvalues = {{ {} }}\n", v.join(", ")));
        }
        out
    }

    /// Lowered and validated: the generator only makes valid schemas, so a
    /// refusal always comes from the lock.
    fn ir(&self) -> Ir {
        let text = self.text();
        let files = vec![
            load::parse_str("t.toml", &text).unwrap_or_else(|e| panic!("{e}\n{text}")),
            load::parse_str("u.toml", U_FILE).unwrap(),
        ];
        let ir = ir::lower(&files).unwrap_or_else(|d| panic!("{d:#?}\n{text}"));
        let problems = validate::validate(&ir);
        assert!(problems.is_empty(), "{problems:#?}\n{text}");
        ir
    }

    /// Every message the schema makes, by full name.
    fn messages(&self) -> BTreeMap<String, FieldMap> {
        let mut out = BTreeMap::new();
        for (name, m) in &self.msgs {
            out.insert(full_of(m.home, name), m.fields.clone());
            if m.home == Home::Call {
                out.insert(format!("h7.svc.t.{}Reply", camel(name)), FieldMap::new());
            }
        }
        let ext = [("a".to_string(), (1, "string".to_string()))].into();
        out.insert("h7.svc.u.Ext".into(), ext);
        out
    }

    fn enum_values(&self) -> BTreeMap<String, FieldMap> {
        self.enums
            .iter()
            .map(|(e, values)| {
                let v = values
                    .iter()
                    .map(|(k, n)| (k.clone(), (*n, String::new())))
                    .collect();
                (format!("h7.svc.t.{e}"), v)
            })
            .collect()
    }
}

/// One message's or enum's record in the oracle: name to (number, type).
#[derive(Clone, Debug, Default)]
struct Entry {
    live: FieldMap,
    retired: FieldMap,
}

impl Entry {
    fn numbers(&self) -> BTreeSet<u32> {
        self.live
            .values()
            .chain(self.retired.values())
            .map(|(n, _)| *n)
            .collect()
    }

    fn to_numbers(&self, typed: bool) -> Numbers {
        let nums = |m: &FieldMap| -> BTreeMap<String, u32> {
            m.iter().map(|(k, (n, _))| (k.clone(), *n)).collect()
        };
        Numbers {
            live: nums(&self.live),
            retired: nums(&self.retired),
            types: if typed {
                self.live
                    .iter()
                    .chain(&self.retired)
                    .map(|(k, (_, t))| (k.clone(), t.clone()))
                    .collect()
            } else {
                BTreeMap::new()
            },
        }
    }
}

/// The oracle: what a lock must hold after a history.
#[derive(Clone, Debug, Default)]
struct Hist {
    msgs: BTreeMap<String, Entry>,
    enums: BTreeMap<String, Entry>,
    /// Full name to where the model wrote it, for every message ever seen.
    homes: BTreeMap<String, (Home, String)>,
}

fn roll(entries: &mut BTreeMap<String, Entry>, now: &BTreeMap<String, FieldMap>) {
    for (full, fields) in now {
        let e = entries.entry(full.clone()).or_default();
        let gone: Vec<String> = e
            .live
            .keys()
            .filter(|k| !fields.contains_key(*k))
            .cloned()
            .collect();
        for k in gone {
            if let Some(v) = e.live.remove(&k) {
                e.retired.insert(k, v);
            }
        }
        for (f, v) in fields {
            e.retired.remove(f);
            e.live.insert(f.clone(), v.clone());
        }
    }
    for (full, e) in entries.iter_mut() {
        if !now.contains_key(full) {
            let live = std::mem::take(&mut e.live);
            e.retired.extend(live);
        }
    }
}

impl Hist {
    fn step(&mut self, s: &Schema) {
        roll(&mut self.msgs, &s.messages());
        roll(&mut self.enums, &s.enum_values());
        for (name, m) in &s.msgs {
            self.homes
                .insert(full_of(m.home, name), (m.home, name.clone()));
        }
    }

    fn lock(&self) -> Lock {
        Lock {
            messages: self
                .msgs
                .iter()
                .map(|(k, e)| (k.clone(), e.to_numbers(true)))
                .collect(),
            enums: self
                .enums
                .iter()
                .map(|(k, e)| (k.clone(), e.to_numbers(false)))
                .collect(),
        }
    }
}

/// The history generator: the schema being edited, the oracle as of the
/// last accepted version, and a counter for names never used before.
#[derive(Clone, Debug)]
struct Gen {
    s: Schema,
    h: Hist,
    next: u32,
}

impl Gen {
    fn new() -> Gen {
        Gen {
            s: Schema::base(),
            h: Hist::default(),
            next: 0,
        }
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    /// A name no message, field, enum or value has had.
    fn unused(&self) -> String {
        format!("x{}", self.next + 1)
    }

    fn editable(&self) -> Vec<String> {
        self.s
            .msgs
            .keys()
            .filter(|k| *k != "Leaf")
            .cloned()
            .collect()
    }

    fn full(&self, name: &str) -> String {
        full_of(self.s.msgs[name].home, name)
    }

    fn path(&self, name: &str, field: &str) -> String {
        path_of(self.s.msgs[name].home, name, field)
    }

    fn hist_msg(&self, full: &str) -> Entry {
        self.h.msgs.get(full).cloned().unwrap_or_default()
    }

    fn hist_enum(&self, e: &str) -> Entry {
        self.h
            .enums
            .get(&format!("h7.svc.t.{e}"))
            .cloned()
            .unwrap_or_default()
    }

    fn used(&self, name: &str) -> BTreeSet<u32> {
        let mut u = self.hist_msg(&self.full(name)).numbers();
        u.extend(self.s.msgs[name].fields.values().map(|(n, _)| *n));
        u
    }

    fn used_enum(&self, e: &str) -> BTreeSet<u32> {
        let mut u = self.hist_enum(e).numbers();
        u.extend(self.s.enums[e].values().copied());
        u
    }

    /// Retired names of a message in the schema that it does not use now.
    fn retired_absent(&self, name: &str) -> Vec<(String, (u32, String))> {
        let now = &self.s.msgs[name].fields;
        self.hist_msg(&self.full(name))
            .retired
            .into_iter()
            .filter(|(k, _)| !now.contains_key(k))
            .collect()
    }

    fn retired_values(&self, e: &str) -> Vec<(String, u32)> {
        let now = &self.s.enums[e];
        self.hist_enum(e)
            .retired
            .into_iter()
            .filter(|(k, _)| !now.contains_key(k))
            .map(|(k, (n, _))| (k, n))
            .collect()
    }

    /// Messages the last version had dropped whole: (full, home, name).
    fn removed_messages(&self) -> Vec<(String, Home, String)> {
        self.h
            .homes
            .iter()
            .filter(|(full, (_, name))| {
                !self.s.msgs.contains_key(name)
                    && self.h.msgs.get(*full).is_some_and(|e| e.live.is_empty())
            })
            .map(|(f, (h, n))| (f.clone(), *h, n.clone()))
            .collect()
    }

    fn removed_enums(&self) -> Vec<String> {
        self.h
            .enums
            .iter()
            .filter_map(|(full, e)| {
                let name = full.strip_prefix("h7.svc.t.")?;
                (!self.s.enums.contains_key(name) && e.live.is_empty() && !e.retired.is_empty())
                    .then(|| name.to_string())
            })
            .collect()
    }

    fn apply(&mut self, (k, a, b, c): Op) {
        let done = match k % 13 {
            1 => self.remove_message(a),
            2 => self.revive_message(a, b),
            3 => self.add_optional(a, b, c),
            4 => self.remove_field(a, b),
            5 => self.revive_field(a, b),
            6 => self.make_optional(a, b),
            7 => self.add_enum(b, c),
            8 => self.remove_enum(a),
            9 => self.add_value(a, c),
            10 => self.remove_value(a, b),
            11 => self.revive_value(a, b),
            12 => self.revive_enum(a, b),
            _ => false,
        };
        if !done {
            self.add_message(a, b, c);
        }
    }

    fn add_message(&mut self, a: u16, b: u16, c: u16) {
        let id = self.id();
        let home = if a.is_multiple_of(2) {
            Home::Type
        } else {
            Home::Call
        };
        let name = match home {
            Home::Type => format!("M{id}"),
            Home::Call => format!("c{id}"),
        };
        let types = all_types();
        let mut used = BTreeSet::new();
        let mut fields = FieldMap::new();
        for i in 0..(b % 4) {
            let ty = types[(usize::from(c) + usize::from(i) * 7) % types.len()].clone();
            let n = fresh_number(&used, c.wrapping_add(i * 5));
            used.insert(n);
            let f = format!("f{}", self.id());
            fields.insert(f, (n, ty));
        }
        self.s.msgs.insert(name, Msg { home, fields });
    }

    fn remove_message(&mut self, a: u16) -> bool {
        let Some(name) = pick(&self.editable(), a) else {
            return false;
        };
        self.s.msgs.remove(&name);
        true
    }

    fn revive_message(&mut self, a: u16, b: u16) -> bool {
        let Some((full, home, name)) = pick(&self.removed_messages(), a) else {
            return false;
        };
        let mut fields = FieldMap::new();
        for (i, (f, (n, ty))) in self.h.msgs[&full].retired.iter().enumerate() {
            if (b >> (i % 16)) & 1 == 1 {
                fields.insert(f.clone(), (*n, optionalize(ty)));
            }
        }
        self.s.msgs.insert(name, Msg { home, fields });
        true
    }

    fn add_optional(&mut self, a: u16, b: u16, c: u16) -> bool {
        let Some(name) = pick(&self.editable(), a) else {
            return false;
        };
        let ty = pick(&absent_types(), b).unwrap();
        let n = fresh_number(&self.used(&name), c);
        let f = format!("f{}", self.id());
        self.s
            .msgs
            .get_mut(&name)
            .unwrap()
            .fields
            .insert(f, (n, ty));
        true
    }

    fn remove_field(&mut self, a: u16, b: u16) -> bool {
        let ms: Vec<String> = self
            .editable()
            .into_iter()
            .filter(|m| !self.s.msgs[m].fields.is_empty())
            .collect();
        let Some(name) = pick(&ms, a) else {
            return false;
        };
        let fs: Vec<String> = self.s.msgs[&name].fields.keys().cloned().collect();
        let f = pick(&fs, b).unwrap();
        self.s.msgs.get_mut(&name).unwrap().fields.remove(&f);
        true
    }

    fn revive_field(&mut self, a: u16, b: u16) -> bool {
        let ms: Vec<String> = self
            .editable()
            .into_iter()
            .filter(|m| !self.retired_absent(m).is_empty())
            .collect();
        let Some(name) = pick(&ms, a) else {
            return false;
        };
        let (f, (n, ty)) = pick(&self.retired_absent(&name), b).unwrap();
        self.s
            .msgs
            .get_mut(&name)
            .unwrap()
            .fields
            .insert(f, (n, optionalize(&ty)));
        true
    }

    fn make_optional(&mut self, a: u16, b: u16) -> bool {
        let required = |m: &Msg| -> Vec<String> {
            m.fields
                .iter()
                .filter(|(_, (_, t))| !absent_ok(t))
                .map(|(k, _)| k.clone())
                .collect()
        };
        let ms: Vec<String> = self
            .editable()
            .into_iter()
            .filter(|m| !required(&self.s.msgs[m]).is_empty())
            .collect();
        let Some(name) = pick(&ms, a) else {
            return false;
        };
        let f = pick(&required(&self.s.msgs[&name]), b).unwrap();
        let field = self
            .s
            .msgs
            .get_mut(&name)
            .unwrap()
            .fields
            .get_mut(&f)
            .unwrap();
        field.1 = format!("{}?", field.1);
        true
    }

    fn add_enum(&mut self, b: u16, c: u16) -> bool {
        let name = format!("E{}", self.id());
        let mut used = BTreeSet::new();
        let mut values = BTreeMap::new();
        for i in 0..=(b % 3) {
            let n = fresh_number(&used, c.wrapping_add(i * 3));
            used.insert(n);
            values.insert(format!("v{}", self.id()), n);
        }
        self.s.enums.insert(name, values);
        true
    }

    fn remove_enum(&mut self, a: u16) -> bool {
        let es: Vec<String> = self
            .s
            .enums
            .keys()
            .filter(|e| *e != "Kind")
            .cloned()
            .collect();
        let Some(e) = pick(&es, a) else {
            return false;
        };
        self.s.enums.remove(&e);
        true
    }

    fn add_value(&mut self, a: u16, c: u16) -> bool {
        let es: Vec<String> = self.s.enums.keys().cloned().collect();
        let e = pick(&es, a).unwrap();
        let n = fresh_number(&self.used_enum(&e), c);
        let v = format!("v{}", self.id());
        self.s.enums.get_mut(&e).unwrap().insert(v, n);
        true
    }

    fn remove_value(&mut self, a: u16, b: u16) -> bool {
        let es: Vec<String> = self
            .s
            .enums
            .iter()
            .filter(|(_, v)| v.len() >= 2)
            .map(|(k, _)| k.clone())
            .collect();
        let Some(e) = pick(&es, a) else {
            return false;
        };
        let vs: Vec<String> = self.s.enums[&e].keys().cloned().collect();
        let v = pick(&vs, b).unwrap();
        self.s.enums.get_mut(&e).unwrap().remove(&v);
        true
    }

    fn revive_value(&mut self, a: u16, b: u16) -> bool {
        let es: Vec<String> = self
            .s
            .enums
            .keys()
            .filter(|e| !self.retired_values(e).is_empty())
            .cloned()
            .collect();
        let Some(e) = pick(&es, a) else {
            return false;
        };
        let (v, n) = pick(&self.retired_values(&e), b).unwrap();
        self.s.enums.get_mut(&e).unwrap().insert(v, n);
        true
    }

    fn revive_enum(&mut self, a: u16, b: u16) -> bool {
        let Some(e) = pick(&self.removed_enums(), a) else {
            return false;
        };
        let retired = self.hist_enum(&e).retired;
        let mut values: BTreeMap<String, u32> = retired
            .iter()
            .enumerate()
            .filter(|(i, _)| (b >> (i % 16)) & 1 == 1)
            .map(|(_, (k, (n, _)))| (k.clone(), *n))
            .collect();
        if values.is_empty()
            && let Some((k, (n, _))) = retired.iter().next()
        {
            values.insert(k.clone(), *n);
        }
        self.s.enums.insert(e, values);
        true
    }
}

fn history() -> impl Strategy<Value = Vec<Vec<Op>>> {
    prop::collection::vec(prop::collection::vec(any::<Op>(), 1..=4), 2..=8)
}

/// Every number a lock entry holds, live or retired.
fn held(n: &Numbers) -> BTreeSet<u32> {
    n.live.values().chain(n.retired.values()).copied().collect()
}

/// No number maps to two names and no name is both live and retired.
fn one_name_per_number(lock: &Lock) -> Result<(), String> {
    for (section, entries) in [("messages", &lock.messages), ("enums", &lock.enums)] {
        for (full, n) in entries {
            let mut holders: BTreeMap<u32, &str> = BTreeMap::new();
            for (name, num) in n.live.iter().chain(&n.retired) {
                if let Some(other) = holders.insert(*num, name) {
                    return Err(format!(
                        "{section}.{full}: number {num} maps to `{other}` and `{name}`"
                    ));
                }
            }
            if let Some(k) = n.live.keys().find(|k| n.retired.contains_key(*k)) {
                return Err(format!("{section}.{full}: `{k}` is live and retired"));
            }
        }
    }
    Ok(())
}

/// The lock never loses an entry, a name, or a name's number.
fn monotonic(prev: &Lock, next: &Lock) {
    for (section, a, b) in [
        ("messages", &prev.messages, &next.messages),
        ("enums", &prev.enums, &next.enums),
    ] {
        for (full, old) in a {
            let new = b
                .get(full)
                .unwrap_or_else(|| panic!("{section}.{full} left the lock"));
            for (name, n) in old.live.iter().chain(&old.retired) {
                let now = new.live.get(name).or_else(|| new.retired.get(name));
                assert_eq!(now, Some(n), "{section}.{full}.{name} lost its number");
            }
        }
    }
    one_name_per_number(next).unwrap();
}

/// After `apply`, each message and enum reserves exactly its retired numbers.
fn reserved_ok(ir: &Ir, lock: &Lock) {
    let want = |n: Option<&Numbers>| {
        let mut r: Vec<u32> = n
            .map(|n| n.retired.values().copied().collect())
            .unwrap_or_default();
        r.sort_unstable();
        r
    };
    for s in &ir.services {
        for m in &s.messages {
            assert_eq!(m.reserved, want(lock.messages.get(&m.full)), "{}", m.full);
            for f in &m.fields {
                assert!(
                    !m.reserved.contains(&f.n),
                    "{} reserves live {}",
                    m.full,
                    f.n
                );
            }
        }
        for e in &s.enums {
            assert_eq!(e.reserved, want(lock.enums.get(&e.full)), "{}", e.full);
            for v in &e.values {
                assert!(
                    !e.reserved.contains(&v.n),
                    "{} reserves live {}",
                    e.full,
                    v.n
                );
            }
        }
    }
}

/// Runs a history: every version must lock, match the oracle, be a
/// fixpoint, round-trip as text, reserve its retired numbers, and keep
/// every number the last lock held. Returns each version's state and lock.
fn run(versions: &[Vec<Op>]) -> Vec<(Gen, Lock)> {
    let mut g = Gen::new();
    let mut prev = Lock::default();
    let mut out = Vec::new();
    for ops in versions {
        for op in ops {
            g.apply(*op);
        }
        let mut ir = g.s.ir();
        let next = lock::check(&ir, &prev)
            .unwrap_or_else(|d| panic!("an allowed change was refused: {d:#?}\n{}", g.s.text()));
        g.h.step(&g.s);
        assert_eq!(next, g.h.lock(), "the lock is not what the history implies");
        assert!(
            lock::check(&ir, &next) == Ok(next.clone()),
            "not a fixpoint"
        );
        monotonic(&prev, &next);
        let text = lock::render(&next).unwrap();
        assert_eq!(lock::parse("fields.lock", &text).unwrap(), next, "{text}");
        lock::apply(&mut ir, &next);
        reserved_ok(&ir, &next);
        prev = next.clone();
        out.push((g.clone(), next));
    }
    out
}

/// One forbidden change to the schema at `g`: the bad schema, the path the
/// refusal must name, and a phrase its message must hold.
type Forbidden = (Schema, String, String);

fn forbid(g: &Gen, (kind, a, b, c): Op) -> Forbidden {
    for k in 0..9u8 {
        if let Some(x) = forbid_kind(g, (kind % 9 + k) % 9, a, b, c) {
            return x;
        }
    }
    unreachable!("an enum value can always be renumbered: Kind always has one")
}

fn fields_of(g: &Gen, m: &str) -> Vec<(String, (u32, String))> {
    g.s.msgs[m]
        .fields
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn forbid_kind(g: &Gen, k: u8, a: u16, b: u16, c: u16) -> Option<Forbidden> {
    let x = g.unused();
    // Leaf stays as it is: some of these changes would make it hold itself.
    let with_fields: Vec<String> = g
        .editable()
        .into_iter()
        .filter(|m| !g.s.msgs[m].fields.is_empty())
        .collect();
    let with_retired: Vec<String> = g
        .editable()
        .into_iter()
        .filter(|m| !g.retired_absent(m).is_empty())
        .collect();
    let mut s = g.s.clone();
    match k {
        // A new field takes a retired number.
        0 => {
            let m = pick(&with_retired, a)?;
            let (r, (n, _)) = pick(&g.retired_absent(&m), b)?;
            let ty = pick(&absent_types(), c)?;
            s.msgs.get_mut(&m)?.fields.insert(x.clone(), (n, ty));
            Some((s, g.path(&m, &x), format!("number {n} was used by `{r}`")))
        }
        // A live number moves to another field: a rename, or two fields swap.
        1 => {
            let m = pick(&with_fields, a)?;
            let fs = fields_of(g, &m);
            let (fa, (na, _)) = pick(&fs, b)?;
            if c % 2 == 1
                && let Some((fb, (nb, _))) = fs.iter().find(|(k, _)| *k != fa).cloned()
            {
                let msg = s.msgs.get_mut(&m)?;
                msg.fields.get_mut(&fa)?.0 = nb;
                msg.fields.get_mut(&fb)?.0 = na;
                return Some((s, g.path(&m, &fa), format!("was number {na}")));
            }
            let ty = pick(&absent_types(), c)?;
            let msg = s.msgs.get_mut(&m)?;
            msg.fields.remove(&fa);
            msg.fields.insert(x.clone(), (na, ty));
            Some((s, g.path(&m, &x), format!("number {na} was used by `{fa}`")))
        }
        // An existing field is renumbered.
        2 => {
            let m = pick(&with_fields, a)?;
            let (fa, (na, _)) = pick(&fields_of(g, &m), b)?;
            let n2 = fresh_number(&g.used(&m), c);
            s.msgs.get_mut(&m)?.fields.get_mut(&fa)?.0 = n2;
            Some((s, g.path(&m, &fa), format!("was number {na}")))
        }
        // A retired name comes back with another number.
        3 => {
            let m = pick(&with_retired, a)?;
            let (r, (n, ty)) = pick(&g.retired_absent(&m), b)?;
            let n2 = fresh_number(&g.used(&m), c);
            s.msgs
                .get_mut(&m)?
                .fields
                .insert(r.clone(), (n2, optionalize(&ty)));
            Some((s, g.path(&m, &r), format!("was retired as number {n}")))
        }
        // A field's type changes, live or as it comes back.
        4 => {
            let bad = |t: &str| -> Vec<String> {
                all_types()
                    .into_iter()
                    .filter(|x| !change_ok(t, x))
                    .collect()
            };
            if c % 2 == 1
                && let Some(m) = pick(&with_retired, a)
            {
                let (r, (n, t)) = pick(&g.retired_absent(&m), b)?;
                let t2 = pick(&bad(&t), c)?;
                s.msgs.get_mut(&m)?.fields.insert(r.clone(), (n, t2));
                return Some((s, g.path(&m, &r), format!("was `{t}`")));
            }
            let m = pick(&with_fields, a)?;
            let (fa, (n, t)) = pick(&fields_of(g, &m), b)?;
            let t2 = pick(&bad(&t), c)?;
            s.msgs.get_mut(&m)?.fields.insert(fa.clone(), (n, t2));
            Some((s, g.path(&m, &fa), format!("was `{t}`")))
        }
        // A locked message gets a field an older peer could not leave out.
        5 => {
            if c % 2 == 1 {
                let cands: Vec<(String, String, u32, String)> = with_retired
                    .iter()
                    .flat_map(|m| {
                        g.retired_absent(m)
                            .into_iter()
                            .filter(|(_, (_, t))| !absent_ok(t))
                            .map(move |(r, (n, t))| (m.clone(), r, n, t))
                    })
                    .collect();
                if let Some((m, r, n, t)) = pick(&cands, a) {
                    s.msgs.get_mut(&m)?.fields.insert(r.clone(), (n, t));
                    return Some((s, g.path(&m, &r), "must be optional".into()));
                }
            }
            let m = pick(&g.editable(), a)?;
            let n = fresh_number(&g.used(&m), c);
            let ty = pick(&required_types(), b)?;
            s.msgs.get_mut(&m)?.fields.insert(x.clone(), (n, ty));
            Some((s, g.path(&m, &x), "must be optional".into()))
        }
        // An enum value number is reused or renumbered.
        6 => {
            let es: Vec<String> = g.s.enums.keys().cloned().collect();
            let e = pick(&es, a)?;
            let ret = g.retired_values(&e);
            let cur: Vec<(String, u32)> =
                g.s.enums[&e].iter().map(|(k, n)| (k.clone(), *n)).collect();
            let at = |v: &str| format!("enums.{e}.values.{v}");
            for variant in 0..4u16 {
                match c.wrapping_add(variant) % 4 {
                    0 if !ret.is_empty() => {
                        let (r, n) = pick(&ret, b)?;
                        s.enums.get_mut(&e)?.insert(x.clone(), n);
                        return Some((s, at(&x), format!("number {n} was used by `{r}`")));
                    }
                    1 if !cur.is_empty() => {
                        let (va, n) = pick(&cur, b)?;
                        let vals = s.enums.get_mut(&e)?;
                        vals.remove(&va);
                        vals.insert(x.clone(), n);
                        return Some((s, at(&x), format!("number {n} was used by `{va}`")));
                    }
                    2 if !cur.is_empty() => {
                        let (va, n) = pick(&cur, b)?;
                        let n2 = fresh_number(&g.used_enum(&e), c);
                        s.enums.get_mut(&e)?.insert(va.clone(), n2);
                        return Some((s, at(&va), format!("was number {n}")));
                    }
                    3 if !ret.is_empty() => {
                        let (r, n) = pick(&ret, b)?;
                        let n2 = fresh_number(&g.used_enum(&e), c);
                        s.enums.get_mut(&e)?.insert(r.clone(), n2);
                        return Some((s, at(&r), format!("was retired as number {n}")));
                    }
                    _ => {}
                }
            }
            None
        }
        // A removed message comes back and recycles a number, or comes back
        // with a field an older peer could not leave out.
        7 => {
            let removed: Vec<(String, Home, String)> = g
                .removed_messages()
                .into_iter()
                .filter(|(full, _, _)| !g.hist_msg(full).retired.is_empty())
                .collect();
            let (full, home, name) = pick(&removed, a)?;
            let old = g.hist_msg(&full);
            let ret: Vec<(String, (u32, String))> = old.retired.clone().into_iter().collect();
            let path = path_of(home, &name, &x);
            if c.is_multiple_of(2) {
                let (r, (n, _)) = pick(&ret, b)?;
                let fields = [(x.clone(), (n, pick(&absent_types(), c)?))].into();
                s.msgs.insert(name, Msg { home, fields });
                Some((s, path, format!("number {n} was used by `{r}`")))
            } else {
                let n = fresh_number(&old.numbers(), c);
                let fields = [(x.clone(), (n, pick(&required_types(), b)?))].into();
                s.msgs.insert(name, Msg { home, fields });
                Some((s, path, "must be optional".into()))
            }
        }
        // A removed type comes back as an enum, or a removed enum as a type:
        // a field naming it would change wire type with the same type text.
        _ => {
            let types: Vec<String> = g
                .removed_messages()
                .into_iter()
                .filter(|(_, h, _)| *h == Home::Type)
                .map(|(_, _, n)| n)
                .collect();
            let enums = g.removed_enums();
            for variant in 0..2u16 {
                if c.wrapping_add(variant).is_multiple_of(2) {
                    if let Some(t) = pick(&types, a) {
                        s.enums.insert(t.clone(), [("one".to_string(), 1)].into());
                        return Some((s, format!("enums.{t}"), "was a message".into()));
                    }
                } else if let Some(e) = pick(&enums, a) {
                    s.msgs.insert(
                        e.clone(),
                        Msg {
                            home: Home::Type,
                            fields: FieldMap::new(),
                        },
                    );
                    return Some((s, format!("types.{e}.fields"), "was an enum".into()));
                }
            }
            None
        }
    }
}

/// What a hand edit of the lock must lead to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    /// The edit makes one number mean two names: parse or check must fail.
    MustFail,
    /// Fail, or check returns a lock that still holds every number.
    FailOrKeep,
    /// A retired number changed or vanished with nothing left to show it:
    /// the lock cannot tell (see the notes on owner decisions).
    Blind,
}

#[derive(Clone, Debug)]
struct LockLine {
    idx: usize,
    section: String,
    full: String,
    table: String,
    key: String,
    value: String,
}

/// Where each table header sits: (section, full name, table) to line index.
type Headers = BTreeMap<(String, String, String), usize>;

fn lock_lines(text: &str) -> (Vec<String>, Vec<LockLine>, Headers) {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut cur: Option<(String, String, String)> = None;
    let mut out = Vec::new();
    let mut headers = BTreeMap::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(h) = l.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            cur = h.split_once(".\"").and_then(|(section, rest)| {
                rest.rsplit_once("\".")
                    .map(|(full, table)| (section.to_string(), full.to_string(), table.to_string()))
            });
            if let Some(p) = &cur {
                headers.insert(p.clone(), i);
            }
        } else if let (Some((s, f, t)), Some((k, v))) = (&cur, l.split_once(" = ")) {
            out.push(LockLine {
                idx: i,
                section: s.clone(),
                full: f.clone(),
                table: t.clone(),
                key: k.to_string(),
                value: v.to_string(),
            });
        }
    }
    (lines, out, headers)
}

/// One line edit of a rendered lock, or None when the lock has nothing to edit.
fn hand_edit(text: &str, (kind, p, q): (u8, u16, u16)) -> Option<(String, Expect)> {
    let (mut lines, all, headers) = lock_lines(text);
    let nums: Vec<LockLine> = all.iter().filter(|l| l.table != "types").cloned().collect();
    let types: Vec<LockLine> = all.iter().filter(|l| l.table == "types").cloned().collect();
    let l = pick(&nums, p)?;
    let others: Vec<LockLine> = nums
        .iter()
        .filter(|o| o.section == l.section && o.full == l.full && o.value != l.value)
        .cloned()
        .collect();
    let expect = match kind % 8 {
        // Set a number to one another name of the entry holds.
        0 => {
            let o = pick(&others, q)?;
            lines[l.idx] = format!("{} = {}", l.key, o.value);
            Expect::MustFail
        }
        // Copy a line under a new name.
        1 => {
            lines.insert(l.idx + 1, format!("dup_{q} = {}", l.value));
            Expect::MustFail
        }
        // Copy a line into the other table (live to retired, or back).
        2 => {
            let other = if l.table == "live" { "retired" } else { "live" };
            let h = *headers.get(&(l.section.clone(), l.full.clone(), other.to_string()))?;
            lines.insert(h + 1, format!("{} = {}", l.key, l.value));
            Expect::MustFail
        }
        // Delete a line.
        3 => {
            lines.remove(l.idx);
            if l.section == "enums" && l.table == "retired" {
                Expect::Blind
            } else {
                Expect::FailOrKeep
            }
        }
        // Change a number to one nothing holds.
        4 => {
            lines[l.idx] = format!("{} = {}", l.key, 900_000 + u32::from(q));
            if l.table == "retired" {
                Expect::Blind
            } else {
                Expect::FailOrKeep
            }
        }
        // Rename a key.
        5 => {
            lines[l.idx] = format!("renamed_{q} = {}", l.value);
            Expect::FailOrKeep
        }
        // Delete a type line.
        6 => {
            let t = pick(&types, q)?;
            lines.remove(t.idx);
            Expect::FailOrKeep
        }
        // Swap two numbers of one table.
        _ => {
            let same: Vec<LockLine> = others.into_iter().filter(|o| o.table == l.table).collect();
            let o = pick(&same, q)?;
            lines[l.idx] = format!("{} = {}", l.key, o.value);
            lines[o.idx] = format!("{} = {}", o.key, l.value);
            if l.table == "retired" {
                Expect::Blind
            } else {
                Expect::FailOrKeep
            }
        }
    };
    Some((lines.join("\n") + "\n", expect))
}

/// Every number `old` held is still held by the same entry of `new`.
fn keeps_numbers(old: &Lock, new: &Lock) -> Result<(), String> {
    for (section, a, b) in [
        ("messages", &old.messages, &new.messages),
        ("enums", &old.enums, &new.enums),
    ] {
        for (full, n) in a {
            let now = b.get(full).map(held).unwrap_or_default();
            let lost: Vec<u32> = held(n).difference(&now).copied().collect();
            if !lost.is_empty() {
                return Err(format!("{section}.{full} lost {lost:?}"));
            }
        }
    }
    one_name_per_number(new)
}

/// A change that commutes with the others picked with it.
#[derive(Clone, Debug)]
enum Edit {
    AddField(String, String, u32, String),
    RemoveField(String, String),
    ReviveField(String, String, u32, String),
    MakeOptional(String, String),
    RemoveMessage(String),
    AddMessage(String, Msg),
    AddValue(String, String, u32),
    RemoveValue(String, String),
    ReviveValue(String, String, u32),
}

impl Edit {
    /// (what it edits, which part); `*` is the whole message.
    fn target(&self) -> (String, String) {
        match self {
            Edit::AddField(m, f, ..)
            | Edit::RemoveField(m, f)
            | Edit::ReviveField(m, f, ..)
            | Edit::MakeOptional(m, f) => (format!("m:{m}"), f.clone()),
            Edit::RemoveMessage(m) | Edit::AddMessage(m, _) => (format!("m:{m}"), "*".into()),
            Edit::AddValue(e, v, _) | Edit::ReviveValue(e, v, _) => (format!("e:{e}"), v.clone()),
            // One removal per enum, so it keeps a value.
            Edit::RemoveValue(e, _) => (format!("e:{e}"), "-".into()),
        }
    }

    fn apply(&self, s: &mut Schema) {
        match self {
            Edit::AddField(m, f, n, t) | Edit::ReviveField(m, f, n, t) => {
                s.msgs
                    .get_mut(m)
                    .unwrap()
                    .fields
                    .insert(f.clone(), (*n, t.clone()));
            }
            Edit::RemoveField(m, f) => {
                s.msgs.get_mut(m).unwrap().fields.remove(f);
            }
            Edit::MakeOptional(m, f) => {
                let x = s.msgs.get_mut(m).unwrap().fields.get_mut(f).unwrap();
                x.1 = format!("{}?", x.1);
            }
            Edit::RemoveMessage(m) => {
                s.msgs.remove(m);
            }
            Edit::AddMessage(m, msg) => {
                s.msgs.insert(m.clone(), msg.clone());
            }
            Edit::AddValue(e, v, n) | Edit::ReviveValue(e, v, n) => {
                s.enums.get_mut(e).unwrap().insert(v.clone(), *n);
            }
            Edit::RemoveValue(e, v) => {
                s.enums.get_mut(e).unwrap().remove(v);
            }
        }
    }
}

fn conflicts(a: &(String, String), b: &(String, String)) -> bool {
    a.0 == b.0 && (a.1 == b.1 || a.1 == "*" || b.1 == "*")
}

fn candidates(g: &Gen) -> Vec<Edit> {
    let mut next = g.next;
    let mut fresh = || {
        next += 1;
        next
    };
    let mut v = Vec::new();
    let absent = absent_types();
    for m in g.editable() {
        for (f, (_, ty)) in &g.s.msgs[&m].fields {
            v.push(Edit::RemoveField(m.clone(), f.clone()));
            if !absent_ok(ty) {
                v.push(Edit::MakeOptional(m.clone(), f.clone()));
            }
        }
        for (r, (n, ty)) in g.retired_absent(&m) {
            v.push(Edit::ReviveField(m.clone(), r, n, optionalize(&ty)));
        }
        let mut used = g.used(&m);
        for i in 0..2u16 {
            let n = fresh_number(&used, i * 3 + 1);
            used.insert(n);
            let ty = absent[usize::from(i) * 5 % absent.len()].clone();
            v.push(Edit::AddField(m.clone(), format!("f{}", fresh()), n, ty));
        }
        v.push(Edit::RemoveMessage(m.clone()));
    }
    for (e, vals) in &g.s.enums {
        let mut used = g.used_enum(e);
        for i in 0..2u16 {
            let n = fresh_number(&used, i * 3 + 1);
            used.insert(n);
            v.push(Edit::AddValue(e.clone(), format!("v{}", fresh()), n));
        }
        if vals.len() >= 2 {
            for k in vals.keys() {
                v.push(Edit::RemoveValue(e.clone(), k.clone()));
            }
        }
        for (r, n) in g.retired_values(e) {
            v.push(Edit::ReviveValue(e.clone(), r, n));
        }
    }
    let (m, f) = (fresh(), fresh());
    let fields = [(format!("f{f}"), (1, "u32".to_string()))].into();
    v.push(Edit::AddMessage(
        format!("M{m}"),
        Msg {
            home: Home::Type,
            fields,
        },
    ));
    v
}

/// Applies edits one version each, checking every version against the last lock.
fn one_by_one(g: &Gen, start: &Lock, edits: &[&Edit]) -> (Schema, Lock) {
    let mut s = g.s.clone();
    let mut l = start.clone();
    for e in edits {
        e.apply(&mut s);
        l = lock::check(&s.ir(), &l)
            .unwrap_or_else(|d| panic!("{e:?} was refused: {d:#?}\n{}", s.text()));
    }
    (s, l)
}

fn ordered<'a>(edits: &'a [Edit], keys: &[u32]) -> Vec<&'a Edit> {
    let mut idx: Vec<usize> = (0..edits.len()).collect();
    idx.sort_by_key(|i| (keys[i % keys.len()], *i));
    idx.into_iter().map(|i| &edits[i]).collect()
}

proptest! {
    /// Properties 2 and 3: every allowed history locks at each version, the
    /// lock is exactly what the history implies, never loses a number, never
    /// maps a number to two names, is a fixpoint, and writes back to itself.
    #[test]
    fn allowed_histories_lock(versions in history()) {
        run(&versions);
    }

    /// Property 1: one forbidden change at any version is refused, by a
    /// diagnostic that names the changed field and says why.
    #[test]
    fn every_reuse_is_refused(versions in history(), at in any::<u16>(), bad in any::<Op>()) {
        let states = run(&versions);
        let (g, l) = &states[usize::from(at) % states.len()];
        let (schema, path, needle) = forbid(g, bad);
        let ir = schema.ir();
        match lock::check(&ir, l) {
            Ok(_) => prop_assert!(false, "accepted: {path}: {needle}\n{}", schema.text()),
            Err(d) => prop_assert!(
                d.iter().any(|x| x.file == "t.toml" && x.path == path && x.message.contains(&needle)),
                "wanted {path}: {needle}; got {d:#?}\n{}", schema.text()
            ),
        }
    }

    /// Property 4: a line edit that makes a number mean two names fails parse
    /// or check; any other accepted edit still holds every number.
    #[test]
    fn hand_edits_never_hide_a_reuse(versions in history(), edit in any::<(u8, u16, u16)>()) {
        let states = run(&versions);
        let (g, l) = states.last().unwrap();
        let text = lock::render(l).unwrap();
        let Some((edited, expect)) = hand_edit(&text, edit) else {
            return Ok(());
        };
        let ir = g.s.ir();
        let outcome = lock::parse("fields.lock", &edited).ok().map(|e| lock::check(&ir, &e));
        match (expect, outcome) {
            (_, None | Some(Err(_))) | (Expect::Blind, Some(Ok(_))) => {}
            (Expect::MustFail, Some(Ok(_))) => {
                prop_assert!(false, "a lock that reuses a number passed:\n{edited}");
            }
            (Expect::FailOrKeep, Some(Ok(next))) => {
                let kept = keeps_numbers(l, &next);
                prop_assert!(kept.is_ok(), "{}:\n{edited}", kept.unwrap_err());
            }
        }
    }

    /// Property 5: the same final schema reached by independent edits in any
    /// order, or all in one version, gives the same lock.
    #[test]
    fn edit_order_does_not_matter(
        versions in history(),
        picks in prop::collection::vec(any::<u16>(), 2..=6),
        keys_a in prop::collection::vec(any::<u32>(), 6),
        keys_b in prop::collection::vec(any::<u32>(), 6),
    ) {
        let states = run(&versions);
        let (g, l) = states.last().unwrap();
        let cands = candidates(g);
        let mut chosen: Vec<Edit> = Vec::new();
        for p in picks {
            let e = pick(&cands, p).unwrap();
            if chosen.iter().all(|c| !conflicts(&c.target(), &e.target())) {
                chosen.push(e);
            }
        }
        let (sa, la) = one_by_one(g, l, &ordered(&chosen, &keys_a));
        let (sb, lb) = one_by_one(g, l, &ordered(&chosen, &keys_b));
        let mut all = g.s.clone();
        for e in &chosen {
            e.apply(&mut all);
        }
        let lall = lock::check(&all.ir(), l).unwrap_or_else(|d| panic!("{d:#?}"));
        prop_assert_eq!(&sa, &sb);
        prop_assert_eq!(&sa, &all);
        prop_assert_eq!(&la, &lb);
        prop_assert_eq!(&la, &lall);
    }
}

fn one_message(ty: Option<&str>) -> Schema {
    let mut s = Schema::base();
    let fields = ty
        .map(|t| [("x".to_string(), (1, t.to_string()))].into())
        .unwrap_or_default();
    s.msgs.insert(
        "A".into(),
        Msg {
            home: Home::Type,
            fields,
        },
    );
    s
}

/// Whether a diagnostic names field `x` of `A` and holds `phrase`.
fn names(d: &[h7_services_gen::Diag], phrase: &str) -> bool {
    d.iter()
        .any(|x| x.path == "types.A.fields.x" && x.message.contains(phrase))
}

/// Every pair of field types, live and coming back from retirement: only
/// the same type, or the same type made optional, is accepted.
#[test]
fn every_type_change_but_making_optional_is_refused() {
    let types = all_types();
    for old in &types {
        let l1 = lock::check(&one_message(Some(old.as_str())).ir(), &Lock::default()).unwrap();
        let l2 = lock::check(&one_message(None).ir(), &l1).unwrap();
        for new in &types {
            let ir = one_message(Some(new.as_str())).ir();
            let was = format!("was `{old}`");
            match lock::check(&ir, &l1) {
                Ok(_) => assert!(change_ok(old, new), "{old} -> {new} was accepted"),
                Err(d) => assert!(
                    !change_ok(old, new) && names(&d, &was),
                    "{old} -> {new}: {d:#?}"
                ),
            }
            match lock::check(&ir, &l2) {
                Ok(_) => assert!(
                    change_ok(old, new) && absent_ok(new),
                    "retired {old} back as {new} was accepted"
                ),
                Err(d) if change_ok(old, new) => {
                    assert!(!absent_ok(new) && names(&d, "must be optional"), "{d:#?}")
                }
                Err(d) => assert!(names(&d, &was), "retired {old} back as {new}: {d:#?}"),
            }
        }
    }
}

fn ir_of(body: &str) -> Ir {
    let f = load::parse_str("t.toml", &format!("{T_HEAD}{body}")).unwrap();
    let ir = ir::lower(&[f]).unwrap();
    assert!(validate::validate(&ir).is_empty());
    ir
}

/// Found by `every_reuse_is_refused`: a type removed and brought back as an
/// enum of the same name kept every field that names it (`x: Foo`) with the
/// same type text, so the lock accepted a change from a message on the wire
/// to a varint.
#[test]
fn a_removed_type_does_not_come_back_as_an_enum() {
    let v1 = "[types.Foo.fields]\na = { n = 1, type = \"string\" }\n[types.A.fields]\nx = { n = 1, type = \"Foo\" }\n";
    let v2 = "[enums.Foo]\nvalues = { one = 1 }\n[types.A.fields]\nx = { n = 1, type = \"Foo\" }\n";
    let l1 = lock::check(&ir_of(v1), &Lock::default()).unwrap();
    let d = lock::check(&ir_of(v2), &l1).unwrap_err();
    assert!(
        d.iter()
            .any(|x| x.path == "enums.Foo" && x.message.contains("was a message")),
        "{d:#?}"
    );
}

#[test]
fn a_removed_enum_does_not_come_back_as_a_type() {
    let v1 = "[enums.Foo]\nvalues = { one = 1 }\n[types.A.fields]\nx = { n = 1, type = \"Foo\" }\n";
    let v2 = "[types.Foo.fields]\na = { n = 1, type = \"string\" }\n[types.A.fields]\nx = { n = 1, type = \"Foo\" }\n";
    let l1 = lock::check(&ir_of(v1), &Lock::default()).unwrap();
    let d = lock::check(&ir_of(v2), &l1).unwrap_err();
    assert!(
        d.iter()
            .any(|x| x.path == "types.Foo.fields" && x.message.contains("was an enum")),
        "{d:#?}"
    );
}

#[test]
fn a_lock_with_a_name_as_both_message_and_enum_is_refused() {
    let bad = lock::parse(
        "fields.lock",
        "[messages.\"h7.svc.t.Foo\".live]\n[enums.\"h7.svc.t.Foo\".live]\n",
    )
    .unwrap();
    let d = lock::check(&ir_of(""), &bad).unwrap_err();
    assert!(
        d.iter().any(|x| x.file == "fields.lock"
            && x.path == "messages.h7.svc.t.Foo"
            && x.message.contains("both a message and an enum")),
        "{d:#?}"
    );
}

/// Found by `hand_edits_never_hide_a_reuse`: deleting a retired field's
/// number line left its type line behind, the lock passed, and the number
/// was free for any new field.
#[test]
fn a_deleted_retired_line_is_refused() {
    let l1 = lock::check(
        &ir_of("[types.A.fields]\nx = { n = 1, type = \"u32\" }\n"),
        &Lock::default(),
    )
    .unwrap();
    let mut l2 = lock::check(&ir_of("[types.A]\n"), &l1).unwrap();
    let text = lock::render(&l2).unwrap();
    let edited: String = text
        .lines()
        .filter(|l| *l != "x = 1")
        .map(|l| format!("{l}\n"))
        .collect();
    let hand = lock::parse("fields.lock", &edited).unwrap();
    l2.messages.get_mut("h7.svc.t.A").unwrap().retired.clear();
    assert_eq!(hand, l2);
    let reuse = ir_of("[types.A.fields]\nz = { n = 1, type = \"string?\" }\n");
    let d = lock::check(&reuse, &hand).unwrap_err();
    assert!(
        d.iter().any(|x| x.file == "fields.lock"
            && x.path == "messages.h7.svc.t.A"
            && x.message.contains("`x` has a type but no number")),
        "{d:#?}"
    );
}
