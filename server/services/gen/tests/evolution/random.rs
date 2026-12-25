//! Random schema evolutions: a valid v1 schema, then only the changes the
//! lock allows (add an optional field, list or map of any shape, remove a
//! field, add or remove an enum value, add a message or enum). Test-local
//! until the shared `tests/arb` strategy lands on core-0.6.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::support::Rng;

const SCALARS: &[&str] = &[
    "bool", "i32", "i64", "u32", "u64", "f64", "string", "bytes", "address", "time",
];

#[derive(Debug, Clone)]
pub struct Field {
    pub n: u32,
    pub ty: String,
}

#[derive(Debug, Clone, Default)]
pub struct Msg {
    pub name: String,
    pub fields: BTreeMap<u32, Field>,
    /// Every number ever used, removed ones too: numbers are never reused.
    used: BTreeSet<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Enum {
    pub name: String,
    pub values: BTreeSet<u32>,
    used: BTreeSet<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    AddOptional,
    AddList,
    AddMap,
    RemoveField,
    AddEnumValue,
    RemoveEnumValue,
    AddMessage,
    AddEnum,
}

pub const ALLOWED: &[Edit] = &[
    Edit::AddOptional,
    Edit::AddList,
    Edit::AddMap,
    Edit::RemoveField,
    Edit::AddEnumValue,
    Edit::RemoveEnumValue,
    Edit::AddMessage,
    Edit::AddEnum,
];

#[derive(Debug, Clone, Default)]
pub struct Schema {
    /// Service `evo`. A message holds a lower-index message outside a list
    /// or map, never a higher one, so no type holds itself.
    pub msgs: Vec<Msg>,
    pub enums: Vec<Enum>,
    /// Service `ext`: scalar fields only; `evo` may use them.
    pub ext: Vec<Msg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Plain,
    Optional,
    List,
    Map,
}

fn number(rng: &mut Rng, used: &BTreeSet<u32>) -> u32 {
    loop {
        let n = if rng.chance(6) {
            // Big numbers: longer tags, and the very top of the range.
            let n = rng.pick(&[536_870_911, 18_999, 20_000, 2047, 2048, 262_143]);
            if rng.chance(50) {
                n
            } else {
                1000 + rng.below(500_000_000) as u32
            }
        } else {
            1 + rng.below(40) as u32
        };
        if !(19_000..=19_999).contains(&n) && !used.contains(&n) {
            return n;
        }
    }
}

impl Schema {
    pub fn random(rng: &mut Rng) -> Schema {
        let mut s = Schema::default();
        for i in 0..rng.below(3) {
            let mut m = Msg {
                name: format!("X{i}"),
                ..Msg::default()
            };
            for _ in 0..1 + rng.below(3) {
                let n = number(rng, &m.used);
                m.used.insert(n);
                let ty = rng.pick(SCALARS).to_string();
                m.fields.insert(n, Field { n, ty });
            }
            s.ext.push(m);
        }
        for _ in 0..rng.below(3) {
            s.add_enum(rng);
        }
        for _ in 0..1 + rng.below(4) {
            s.add_message(rng, false);
        }
        s
    }

    fn add_enum(&mut self, rng: &mut Rng) -> usize {
        let mut e = Enum {
            name: format!("E{}", self.enums.len()),
            ..Enum::default()
        };
        for _ in 0..1 + rng.below(4) {
            let v = 1 + rng.below(12) as u32;
            e.used.insert(v);
            e.values.insert(v);
        }
        self.enums.push(e);
        self.enums.len() - 1
    }

    /// A field type for message `owner`. `absent_ok` asks for `T?`, a list or a map.
    fn field_type(&self, rng: &mut Rng, owner: usize, absent_ok: bool) -> String {
        let shape = if absent_ok {
            rng.pick(&[Shape::Optional, Shape::List, Shape::Map])
        } else {
            rng.pick(&[Shape::Plain, Shape::Optional, Shape::List, Shape::Map])
        };
        let collection = matches!(shape, Shape::List | Shape::Map);
        let mut elems: Vec<String> = SCALARS.iter().map(|s| s.to_string()).collect();
        elems.extend(self.enums.iter().map(|e| e.name.clone()));
        elems.extend(self.ext.iter().map(|m| format!("ext.{}", m.name)));
        let reach = if collection { self.msgs.len() } else { owner };
        elems.extend(self.msgs.iter().take(reach).map(|m| m.name.clone()));
        let e = rng.pick(&elems);
        match shape {
            Shape::Plain => e,
            Shape::Optional => format!("{e}?"),
            Shape::List => format!("list<{e}>"),
            Shape::Map => format!("map<string, {e}>"),
        }
    }

    fn add_field(&mut self, rng: &mut Rng, owner: usize, ty: String) {
        let m = &mut self.msgs[owner];
        let n = number(rng, &m.used);
        m.used.insert(n);
        m.fields.insert(n, Field { n, ty });
    }

    /// A new message; when `link`, a field of an older message starts to use it.
    fn add_message(&mut self, rng: &mut Rng, link: bool) {
        let idx = self.msgs.len();
        self.msgs.push(Msg {
            name: format!("M{idx}"),
            ..Msg::default()
        });
        for _ in 0..rng.below(6) {
            let ty = self.field_type(rng, idx, false);
            self.add_field(rng, idx, ty);
        }
        if link && idx > 0 {
            let owner = rng.below(idx as u64) as usize;
            let name = &self.msgs[idx].name;
            let ty = if rng.chance(50) {
                format!("list<{name}>")
            } else {
                format!("map<string, {name}>")
            };
            self.add_field(rng, owner, ty);
        }
    }

    /// Applies one allowed edit; returns false when it does not apply here.
    pub fn edit(&mut self, rng: &mut Rng, edit: Edit) -> bool {
        let owner = rng.below(self.msgs.len() as u64) as usize;
        match edit {
            Edit::AddOptional | Edit::AddList | Edit::AddMap => {
                let ty = loop {
                    let ty = self.field_type(rng, owner, true);
                    let fits = match edit {
                        Edit::AddOptional => ty.ends_with('?'),
                        Edit::AddList => ty.starts_with("list<"),
                        _ => ty.starts_with("map<"),
                    };
                    if fits {
                        break ty;
                    }
                };
                self.add_field(rng, owner, ty);
            }
            Edit::RemoveField => {
                let keys: Vec<u32> = self.msgs[owner].fields.keys().copied().collect();
                if keys.is_empty() {
                    return false;
                }
                let n = rng.pick(&keys);
                self.msgs[owner].fields.remove(&n);
            }
            Edit::AddEnumValue => {
                if self.enums.is_empty() {
                    return false;
                }
                let i = rng.below(self.enums.len() as u64) as usize;
                let e = &mut self.enums[i];
                let v = (1..=20).find(|v| !e.used.contains(v)).unwrap_or(21);
                let v = if rng.chance(30) {
                    v + rng.below(5) as u32
                } else {
                    v
                };
                if e.used.contains(&v) {
                    return false;
                }
                e.used.insert(v);
                e.values.insert(v);
            }
            Edit::RemoveEnumValue => {
                let many: Vec<usize> = (0..self.enums.len())
                    .filter(|&i| self.enums[i].values.len() >= 2)
                    .collect();
                if many.is_empty() {
                    return false;
                }
                let e = &mut self.enums[rng.pick(&many)];
                let vs: Vec<u32> = e.values.iter().copied().collect();
                let v = rng.pick(&vs);
                e.values.remove(&v);
            }
            Edit::AddMessage => self.add_message(rng, true),
            Edit::AddEnum => {
                let i = self.add_enum(rng);
                let name = self.enums[i].name.clone();
                let ty = match rng.below(3) {
                    0 => format!("{name}?"),
                    1 => format!("list<{name}>"),
                    _ => format!("map<string, {name}>"),
                };
                self.add_field(rng, owner, ty);
            }
        }
        true
    }

    /// The schema files, as (file name, TOML).
    pub fn files(&self, version: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut evo = format!(
            "[service]\nname = \"Evo\"\nkey = \"evo\"\nversion = \"{version}\"\ndoc = \"A random evolution case.\"\n"
        );
        for e in &self.enums {
            let values: Vec<String> = e.values.iter().map(|v| format!("v{v} = {v}")).collect();
            let _ = write!(
                evo,
                "\n[enums.{}]\nvalues = {{ {} }}\n",
                e.name,
                values.join(", ")
            );
        }
        for m in &self.msgs {
            write_msg(&mut evo, m);
        }
        out.push(("evo.toml".to_string(), evo));
        if !self.ext.is_empty() {
            let mut ext = "[service]\nname = \"Ext\"\nkey = \"ext\"\nversion = \"1.0.0\"\ndoc = \"Types evo may use.\"\n".to_string();
            for m in &self.ext {
                write_msg(&mut ext, m);
            }
            out.push(("ext.toml".to_string(), ext));
        }
        out
    }

    /// Full names of the messages v1 and v2 both have.
    pub fn messages(&self) -> Vec<String> {
        self.msgs
            .iter()
            .map(|m| format!("h7.svc.evo.{}", m.name))
            .collect()
    }
}

fn write_msg(o: &mut String, m: &Msg) {
    let _ = write!(o, "\n[types.{}]\ndoc = \"m\"\n", m.name);
    if !m.fields.is_empty() {
        let _ = writeln!(o, "\n[types.{}.fields]", m.name);
        for f in m.fields.values() {
            let _ = writeln!(o, "f{} = {{ n = {}, type = \"{}\" }}", f.n, f.n, f.ty);
        }
    }
}

/// A random v1, then 1 to 4 allowed edits of it. Returns both and the edits.
pub fn evolution(rng: &mut Rng, allowed: &[Edit]) -> (Schema, Schema, Vec<Edit>) {
    let v1 = Schema::random(rng);
    let mut v2 = v1.clone();
    let mut done = Vec::new();
    let want = 1 + rng.below(4) as usize;
    let mut tries = 0;
    while done.len() < want && tries < 40 {
        tries += 1;
        let e = rng.pick(allowed);
        if v2.edit(rng, e) {
            done.push(e);
        }
    }
    (v1, v2, done)
}
