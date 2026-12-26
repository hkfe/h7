//! Valid-by-construction schemas and payloads for property tests.
//!
//! Other test files use it with `#[path = "arb/mod.rs"] mod arb;`.
//!
//! [`schema`] draws 1 to 4 services and maybe a shared errors file. Every
//! schema it makes validates: the builder only makes valid choices, it never
//! filters. It uses every field shape (scalar, `scalar?`, `Name`, `Name?`,
//! `key.Name`, `key.Name?`, `list<T>`, `map<string, T>`, enums), with
//! services naming each other's types only along a DAG (service `i` names
//! only services before it, so no import cycle) and a type holding an own
//! type outside a list or map only when that type comes earlier (no cycle).
//! It avoids the forms the generator refuses or cannot build (PR #1118):
//! `self`/`super`/`crate`/`Self` names, keyword names on `map<string, Enum>`
//! fields, enum numbers above `i32::MAX`, line breaks other than `\n`.
//!
//! [`message_value`] draws payloads for any message of a schema from the
//! protox-compiled `.proto` files, and [`edit`] changes a schema in one of
//! the ways a schema evolves (some of which the lock refuses).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use h7_services_gen::emit::{proto, rust_ident};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::lock::{self, Lock};
use h7_services_gen::model::{
    CallDef, Coalesce, Direction, EnumDef, ErrorDef, EventDef, Field, Fields, Isolation, NodeDef,
    Prop, RemoteDef, RemoteKind, Requires, SchemaFile, ServiceHeader, TypeDef, Visibility,
    WorkspaceAccess,
};
use h7_services_gen::types::Scalar;
use h7_services_gen::{load, validate};
use heck::ToUpperCamelCase;
use proptest::prelude::*;
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor,
    ReflectMessage, Value,
};

/// One generated schema: its files as TOML, and the IR they lower to
/// (validated; no lock applied, so `reserved` is empty everywhere).
#[derive(Debug, Clone)]
pub struct Arb {
    /// (file name, TOML text), sorted by file name.
    pub files: Vec<(String, String)>,
    pub ir: Ir,
}

#[derive(Debug, Clone)]
pub struct ArbConfig {
    /// How many service files (clamped to 1..=4).
    pub services: RangeInclusive<usize>,
    /// The most fields one message gets.
    pub max_fields: usize,
    /// Keyword, prelude and near-colliding names the format allows.
    pub awkward_names: bool,
    pub remotes: bool,
    pub nodes: bool,
}

impl Default for ArbConfig {
    fn default() -> Self {
        ArbConfig {
            services: 1..=4,
            max_fields: 8,
            awkward_names: true,
            remotes: true,
            nodes: true,
        }
    }
}

/// A valid schema with the default [`ArbConfig`].
pub fn schema() -> impl Strategy<Value = Arb> + use<> {
    schema_with(ArbConfig::default())
}

/// A valid schema. Whatever the config, service 0 has at least one type
/// with a field, one enum with two values and one call, so every [`Edit`]
/// applies to it.
pub fn schema_with(cfg: ArbConfig) -> impl Strategy<Value = Arb> + use<> {
    proptest::collection::vec(any::<u32>(), 0..1536).prop_map(move |v| {
        let mut d = Draw { v, i: 0 };
        arb_of(build(&mut d, &cfg))
    })
}

/// Writes the schema files into `dir` (created if missing) and a fresh
/// `fields.lock` beside them: `lock::check` on an empty lock, rendered with
/// `lock::render`. Returns the lock's path.
pub fn write(dir: &Path, arb: &Arb) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    for (name, text) in &arb.files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let path = dir.join("fields.lock");
    std::fs::write(&path, lock::render(&fresh_lock(&arb.ir)).unwrap()).unwrap();
    path
}

/// The lock a schema gets when it is locked for the first time.
pub fn fresh_lock(ir: &Ir) -> Lock {
    lock::check(ir, &Lock::default()).unwrap_or_else(|d| panic!("a fresh lock is refused: {d:#?}"))
}

/// Every message of the schema by full name (`h7.svc.<key>.<Name>`).
pub fn messages(ir: &Ir) -> Vec<String> {
    ir.services
        .iter()
        .flat_map(|s| s.messages.iter().map(|m| m.full.clone()))
        .collect()
}

/// Lowers and validates schema files, panicking with every problem.
fn arb_of(models: Vec<(String, SchemaFile)>) -> Arb {
    let files: Vec<(String, String)> = models
        .iter()
        .map(|(name, f)| (name.clone(), render(f)))
        .collect();
    let parsed: Vec<(String, SchemaFile)> = files
        .iter()
        .map(|(name, text)| load::parse_str(name, text).unwrap_or_else(|e| panic!("{e}\n{text}")))
        .collect();
    for ((name, want), (_, got)) in models.iter().zip(&parsed) {
        assert_eq!(want, got, "{name} does not render to TOML and back");
    }
    let ir = ir::lower(&parsed).unwrap_or_else(|d| {
        panic!(
            "arb made a schema that does not lower: {d:#?}\n{}",
            show(&files)
        )
    });
    let problems = validate::validate(&ir);
    assert!(
        problems.is_empty(),
        "arb made a schema that does not validate: {problems:#?}\n{}",
        show(&files)
    );
    Arb { files, ir }
}

/// The files, for a failure message.
pub fn show(files: &[(String, String)]) -> String {
    files
        .iter()
        .map(|(n, t)| format!("--- {n}\n{t}"))
        .collect::<Vec<_>>()
        .join("\n")
}

// ------------------------------------------------------------------ draws

/// A stream of choices. Past its end every choice is 0, the simplest one,
/// so proptest shrinks a schema by shortening the stream and lowering it.
struct Draw {
    v: Vec<u32>,
    i: usize,
}

impl Draw {
    fn next(&mut self) -> u32 {
        let x = self.v.get(self.i).copied().unwrap_or(0);
        self.i += 1;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        let x = self.next() as usize;
        if n <= 1 { 0 } else { x % n }
    }

    fn range(&mut self, r: RangeInclusive<usize>) -> usize {
        let (lo, hi) = (*r.start(), *r.end());
        if hi <= lo {
            self.next();
            lo
        } else {
            lo + self.below(hi - lo + 1)
        }
    }

    /// True with `pct` percent; a 0 choice is false.
    fn chance(&mut self, pct: u32) -> bool {
        self.next() % 100 >= 100 - pct.min(100)
    }

    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }

    /// Up to `n` distinct items of `xs`, in draw order.
    fn some<T: Clone>(&mut self, xs: &[T], n: usize) -> Vec<T> {
        let mut pool = xs.to_vec();
        let mut out = Vec::new();
        for _ in 0..n.min(pool.len()) {
            let i = self.below(pool.len());
            out.push(pool.remove(i));
        }
        out
    }
}

// ------------------------------------------------------------------ names

const KEYS: &[&str] = &["alpha", "beta", "gamma", "delta", "omega", "kappa"];
/// No service name is a prefix of another, so flat Luau names cannot collide.
const AWKWARD_KEYS: &[&str] = &["item", "a1", "core", "std"];

const TYPES: &[&str] = &[
    "Item", "Blob", "Card", "Board", "Note", "Tag", "Thing", "Slot",
];
const AWKWARD_TYPES: &[&str] = &[
    "Option",
    "Result",
    "String",
    "Vec",
    "Box",
    "Some",
    "None",
    "Default",
    "Message",
    "Error",
    "Value",
    "Any",
    "Duration",
    "Timestamp",
    "Bytes",
    "Type",
    "Future",
    "Stream",
];
const ENUMS: &[&str] = &["Phase", "Color", "Mode", "Level"];
const AWKWARD_ENUMS: &[&str] = &["Kind", "Status", "Ordering", "Unit"];
const NODES: &[&str] = &["Room", "Desk", "Seat"];

// Calls, events and remotes come from disjoint pools: no shared tool, Luau
// member, TS member or registry static. None starts with `on_`, `fire_`,
// `invoke_`, `listen_`, `event_`, `remote_` or `node_`.
const CALLS: &[&str] = &["get", "put_item", "list_all", "watch", "remove", "touch"];
const AWKWARD_CALLS: &[&str] = &[
    "type", "match", "fn", "end", "new", "delete", "default", "loop", "then", "yield",
];
const EVENTS: &[&str] = &["renamed", "moved", "closed", "opened", "ticked"];
const AWKWARD_EVENTS: &[&str] = &["until", "local", "nil", "function"];
const REMOTES: &[&str] = &["ping", "typing", "cursor", "measure", "nudge"];
const AWKWARD_REMOTES: &[&str] = &["repeat", "elseif", "not"];
const ERROR_BASES: &[&str] = &["missing", "conflict", "stale", "gone"];

const FIELDS: &[&str] = &[
    "id", "name", "count", "at", "note", "items", "value", "flag", "size", "owner", "tags",
    "ratio", "data", "title", "prefix", "total",
];
const AWKWARD_FIELDS: &[&str] = &[
    "type",
    "match",
    "fn",
    "async",
    "gen",
    "end",
    "local",
    "function",
    "nil",
    "default",
    "message",
    "key",
    "string",
    "bytes",
    "map",
    "option",
    "package",
    "reserved",
    "syntax",
    "oneof",
    "returns",
    "stream",
    "encode",
    "decode",
    "clear",
    "merge",
    "to_string",
    "constructor",
    "prototype",
    "foo_1",
    "foo1",
    "new",
    "delete",
    "class",
    "enum",
];
/// Error details become Rust struct fields beside thiserror's: no keywords.
const ERROR_FIELDS: &[&str] = &["id", "name", "count", "at", "why", "limit"];
const VALUES: &[&str] = &["one", "two", "three", "red", "green", "idle", "done"];
const AWKWARD_VALUES: &[&str] = &[
    "type", "end", "none", "some", "default", "ok", "err", "value",
];

const BUILTIN_CODES: &[&str] = &["h7/busy", "h7/denied", "h7/internal", "h7/bad_request"];

const DOCS: &[&str] = &[
    "",
    "Plain words.",
    "Two lines.\nThe second one.",
    "Non-ASCII: é ü ß 日本 👍",
    "Marks: `code`, *stars*, <tags> & \"quotes\" {braces}.",
];

const MAX_FIELD: u32 = 536_870_911;
const MAX_ENUM: u32 = 2_147_483_647;

fn names(
    d: &mut Draw,
    plain: &[&'static str],
    awkward: &[&'static str],
    on: bool,
) -> Vec<&'static str> {
    let mut v = plain.to_vec();
    if on && d.chance(60) {
        v.extend_from_slice(awkward);
    }
    v
}

fn doc(d: &mut Draw) -> String {
    d.pick(DOCS).to_string()
}

/// `want`, or the next number up that is unused and allowed (1..=max, and
/// outside 19000..=19999 for fields).
fn free(mut n: u32, used: &BTreeSet<u32>, max: u32, fields: bool) -> u32 {
    loop {
        if n == 0 || n > max {
            n = 1;
        }
        if fields && (19_000..=19_999).contains(&n) {
            n = 20_000;
        }
        if !used.contains(&n) {
            return n;
        }
        n += 1;
    }
}

/// Mostly the position (1, 2, 3...), sometimes one past the largest so far
/// or a number near a boundary.
fn number(d: &mut Draw, i: usize, used: &BTreeSet<u32>, max: u32, fields: bool) -> u32 {
    const SPECIAL: &[u32] = &[
        16,
        2047,
        2048,
        18_999,
        20_000,
        1 << 20,
        536_870_911,
        2_147_483_647,
    ];
    let seq = u32::try_from(i).unwrap_or(0) + 1;
    let want = match d.below(10) {
        0..=6 => seq,
        7 => used.last().map_or(1, |m| m.saturating_add(1)),
        _ => *d.pick(SPECIAL),
    };
    free(want, used, max, fields)
}

// ---------------------------------------------------------------- builder

/// A type a field can name: its text in the naming file and whether it is an enum.
#[derive(Clone)]
struct Named {
    text: String,
    is_enum: bool,
}

/// What a field in one message may name.
struct Scope {
    /// Own types and enums a field may hold directly (outside a list or map).
    direct: Vec<Named>,
    /// Own types and enums a list or map may hold (every one, itself included).
    any_own: Vec<Named>,
    /// Types and enums of earlier services.
    foreign: Vec<Named>,
}

struct Plan {
    key: String,
    name: String,
    types: Vec<String>,
    enums: Vec<String>,
}

fn build(d: &mut Draw, cfg: &ArbConfig) -> Vec<(String, SchemaFile)> {
    let lo = (*cfg.services.start()).clamp(1, 4);
    let hi = (*cfg.services.end()).clamp(lo, 4);
    let n = d.range(lo..=hi);
    let key_pool = names(d, KEYS, AWKWARD_KEYS, cfg.awkward_names);
    let keys = d.some(&key_pool, n);
    let type_pool = names(d, TYPES, AWKWARD_TYPES, cfg.awkward_names);
    let enum_pool = names(d, ENUMS, AWKWARD_ENUMS, cfg.awkward_names);
    let mut plans = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        let name = key.to_upper_camel_case();
        assert!(validate::is_pascal(&name), "service name {name}");
        let own: Vec<&str> = type_pool.iter().copied().filter(|t| *t != name).collect();
        let want = d.range(usize::from(i == 0)..=4);
        let types = d.some(&own, want).into_iter().map(String::from).collect();
        let want = d.range(usize::from(i == 0)..=2);
        let enums = d
            .some(&enum_pool, want)
            .into_iter()
            .map(String::from)
            .collect();
        plans.push(Plan {
            key: key.to_string(),
            name,
            types,
            enums,
        });
    }

    let shared: Option<BTreeMap<String, ErrorDef>> = if d.chance(50) {
        let count = d.range(1..=2);
        let bases = d.some(ERROR_BASES, count);
        let mut errors = BTreeMap::new();
        for b in bases {
            let name = format!("shared_{b}");
            let code = d.chance(30).then(|| format!("h7/{name}_code"));
            let def = ErrorDef {
                code,
                message: "a shared failure".to_string(),
                next: "try again later".to_string(),
                doc: doc(d),
                fields: Fields::new(),
            };
            errors.insert(name, def);
        }
        Some(errors)
    } else {
        None
    };
    let mut codes: Vec<String> = shared.iter().flat_map(codes_of).collect();

    let mut files = Vec::new();
    for (i, p) in plans.iter().enumerate() {
        let mut foreign = Vec::new();
        for q in &plans[..i] {
            for t in &q.types {
                foreign.push(Named {
                    text: format!("{}.{t}", q.key),
                    is_enum: false,
                });
            }
            for e in &q.enums {
                foreign.push(Named {
                    text: format!("{}.{e}", q.key),
                    is_enum: true,
                });
            }
        }
        let f = service_file(d, cfg, i, p, foreign, &codes);
        codes.extend(codes_of(&f.errors));
        files.push((format!("s{i}.toml"), f));
    }
    if let Some(errors) = shared {
        files.push((
            "zz_shared.toml".to_string(),
            SchemaFile {
                service: None,
                types: BTreeMap::new(),
                enums: BTreeMap::new(),
                calls: BTreeMap::new(),
                events: BTreeMap::new(),
                errors,
                remotes: BTreeMap::new(),
                nodes: BTreeMap::new(),
            },
        ));
    }
    files
}

fn codes_of(errors: &BTreeMap<String, ErrorDef>) -> Vec<String> {
    errors
        .iter()
        .map(|(n, e)| e.code.clone().unwrap_or_else(|| format!("h7/{n}")))
        .collect()
}

/// One service file. `codes` are the errors its calls may name besides its
/// own: shared ones and earlier services'.
fn service_file(
    d: &mut Draw,
    cfg: &ArbConfig,
    i: usize,
    p: &Plan,
    foreign: Vec<Named>,
    codes: &[String],
) -> SchemaFile {
    let awk = cfg.awkward_names;
    let field_pool = names(d, FIELDS, AWKWARD_FIELDS, awk);
    let named = |t: &String, is_enum: bool| Named {
        text: t.clone(),
        is_enum,
    };
    let own_enums: Vec<Named> = p.enums.iter().map(|e| named(e, true)).collect();
    let any_own: Vec<Named> = p
        .types
        .iter()
        .map(|t| named(t, false))
        .chain(own_enums.iter().cloned())
        .collect();
    let max = cfg.max_fields;

    let mut types = BTreeMap::new();
    for (ti, t) in p.types.iter().enumerate() {
        let scope = Scope {
            direct: p.types[..ti]
                .iter()
                .map(|t| named(t, false))
                .chain(own_enums.iter().cloned())
                .collect(),
            any_own: any_own.clone(),
            foreign: foreign.clone(),
        };
        let min = usize::from(i == 0 && ti == 0);
        let fields = fields(d, &field_pool, &scope, min..=max.max(min));
        types.insert(
            t.clone(),
            TypeDef {
                doc: doc(d),
                fields,
            },
        );
    }

    let mut enums = BTreeMap::new();
    let value_pool = names(d, VALUES, AWKWARD_VALUES, awk);
    for (ei, e) in p.enums.iter().enumerate() {
        let min = if i == 0 && ei == 0 { 2 } else { 1 };
        let count = d.range(min..=4);
        let picked = d.some(&value_pool, count);
        let mut used = BTreeSet::new();
        let mut values = BTreeMap::new();
        for (vi, v) in picked.into_iter().enumerate() {
            let n = number(d, vi, &used, MAX_ENUM, false);
            used.insert(n);
            values.insert(v.to_string(), n);
        }
        enums.insert(
            e.clone(),
            EnumDef {
                doc: doc(d),
                values,
            },
        );
    }

    // Every message but a type's may hold any own type.
    let open = Scope {
        direct: any_own.clone(),
        any_own: any_own.clone(),
        foreign: foreign.clone(),
    };

    let mut errors = BTreeMap::new();
    let count = d.range(0..=2);
    for b in d.some(ERROR_BASES, count) {
        let name = format!("{}_{b}", p.key);
        let fields = error_fields(d);
        let hole = fields
            .iter()
            .find(|(_, f)| !f.ty.ends_with('?') && f.ty != "bytes")
            .map(|(n, _)| n.clone());
        let message = match hole {
            Some(h) if d.chance(60) => format!("no {{{h}}} here"),
            _ => "it failed".to_string(),
        };
        let code = d.chance(30).then(|| format!("h7/{name}_code"));
        errors.insert(
            name,
            ErrorDef {
                code,
                message,
                next: "check the input and retry".to_string(),
                doc: doc(d),
                fields,
            },
        );
    }
    let mut can_list: Vec<String> = codes_of(&errors);
    can_list.extend(codes.iter().cloned());
    can_list.extend(BUILTIN_CODES.iter().map(|c| c.to_string()));

    let mut calls = BTreeMap::new();
    let call_pool = names(d, CALLS, AWKWARD_CALLS, awk);
    let count = d.range(usize::from(i == 0)..=3);
    for c in d.some(&call_pool, count) {
        let vault = d.chance(15);
        let mut args = fields(d, &field_pool, &open, 0..=max);
        if vault && d.chance(70) {
            let mut used: BTreeSet<u32> = args.values().map(|f| f.n).collect();
            let n = free(used.last().map_or(1, |m| m + 1), &used, MAX_FIELD, true);
            used.insert(n);
            let name = fresh(&args, "secret_value");
            args.insert(
                name,
                Field {
                    n,
                    ty: "string".to_string(),
                    doc: "Held in the vault.".to_string(),
                    secret: true,
                },
            );
        }
        let returns = fields(d, &field_pool, &open, 0..=max);
        let count = d.range(0..=2);
        let errors = d.some(&can_list, count);
        let tool = match d.below(4) {
            1 => Some(format!("{}:write", p.key)),
            2 => Some(format!("{}:{c}.admin", p.key)),
            _ => None,
        };
        calls.insert(
            c.to_string(),
            CallDef {
                doc: doc(d),
                args,
                returns,
                requires: requires(d, tool),
                errors,
                stream: d.chance(25),
                vault,
            },
        );
    }

    let mut events = BTreeMap::new();
    let event_pool = names(d, EVENTS, AWKWARD_EVENTS, awk);
    let count = d.range(0..=2);
    for e in d.some(&event_pool, count) {
        let fields = fields(d, &field_pool, &open, 0..=max);
        events.insert(
            e.to_string(),
            EventDef {
                doc: doc(d),
                fields,
                visibility: visibility(d),
                log: d.chance(50),
            },
        );
    }

    let mut remotes = BTreeMap::new();
    if cfg.remotes {
        let remote_pool = names(d, REMOTES, AWKWARD_REMOTES, awk);
        let count = d.range(0..=2);
        for r in d.some(&remote_pool, count) {
            let kind = *d.pick(&[
                RemoteKind::Event,
                RemoteKind::Function,
                RemoteKind::Unreliable,
            ]);
            let direction = (kind != RemoteKind::Function).then(|| {
                *d.pick(&[
                    Direction::ClientToServer,
                    Direction::ServerToClient,
                    Direction::Both,
                ])
            });
            let args = fields(d, &field_pool, &open, 0..=max);
            let returns = if kind == RemoteKind::Function {
                fields(d, &field_pool, &open, 0..=max)
            } else {
                Fields::new()
            };
            let coalesce = (kind == RemoteKind::Unreliable)
                .then(|| *d.pick(&[Coalesce::Latest, Coalesce::Drop]));
            let rate = format!("{}/{}", 1 + d.below(1000), d.pick(&["s", "m"]));
            let tool = d.chance(30).then(|| format!("{}:remote.{r}", p.key));
            remotes.insert(
                r.to_string(),
                RemoteDef {
                    doc: doc(d),
                    kind,
                    direction,
                    args,
                    returns,
                    requires: requires(d, tool),
                    rate,
                    coalesce,
                },
            );
        }
    }

    let mut nodes = BTreeMap::new();
    if cfg.nodes {
        let count = d.range(0..=2);
        let picked = d.some(NODES, count);
        for nd in &picked {
            let kind = format!("{}_{}", p.key, nd.to_lowercase());
            let path = match d.below(3) {
                0 => format!("{kind}/{{id}}"),
                1 => format!("{kind}/1"),
                _ => format!("{kind}/{{id}}/part/{{n}}"),
            };
            let visibility = visibility(d);
            let fields = fields(d, &field_pool, &open, 0..=max);
            let props = fields
                .into_iter()
                .map(|(name, f)| {
                    let v = if visibility == Visibility::ServerOnly {
                        Visibility::ServerOnly
                    } else {
                        self::visibility(d)
                    };
                    let prop = Prop {
                        n: f.n,
                        ty: f.ty,
                        doc: f.doc,
                        visibility: v,
                        coalesce: d.chance(30),
                    };
                    (name, prop)
                })
                .collect();
            let count = d.range(0..=2);
            let children = d
                .some(&picked, count)
                .into_iter()
                .map(String::from)
                .collect();
            nodes.insert(
                nd.to_string(),
                NodeDef {
                    doc: doc(d),
                    path,
                    visibility,
                    children,
                    props,
                },
            );
        }
    }

    let version = d.pick(&["1.0.0", "0.1.0", "2.3.4-beta.1"]).to_string();
    SchemaFile {
        service: Some(ServiceHeader {
            name: p.name.clone(),
            key: p.key.clone(),
            version,
            doc: doc(d),
        }),
        types,
        enums,
        calls,
        events,
        errors,
        remotes,
        nodes,
    }
}

fn visibility(d: &mut Draw) -> Visibility {
    *d.pick(&[Visibility::Replicated, Visibility::ServerOnly])
}

fn requires(d: &mut Draw, tool: Option<String>) -> Requires {
    Requires {
        tool,
        workspace: *d.pick(&[
            WorkspaceAccess::None,
            WorkspaceAccess::Read,
            WorkspaceAccess::Write,
        ]),
        tokens: d.chance(30),
        wall_clock: d.chance(30),
        spawns: d.chance(30),
        isolation: *d.pick(&[
            Isolation::I4,
            Isolation::I0,
            Isolation::I1,
            Isolation::I2,
            Isolation::I3,
        ]),
    }
}

/// `base`, or `base_2`, `base_3`... whichever no field (by PascalCase) has.
fn fresh(fields: &Fields, base: &str) -> String {
    let taken: BTreeSet<String> = fields.keys().map(|k| k.to_upper_camel_case()).collect();
    let mut name = base.to_string();
    let mut k = 2;
    while taken.contains(&name.to_upper_camel_case()) {
        name = format!("{base}_{k}");
        k += 1;
    }
    name
}

/// The fields of one message: distinct names (also once PascalCased),
/// distinct allowed numbers, any field shape `scope` allows. No secrets.
fn fields(
    d: &mut Draw,
    pool: &[&'static str],
    scope: &Scope,
    count: RangeInclusive<usize>,
) -> Fields {
    let count = d.range(count);
    let mut out = Fields::new();
    let mut pascal = BTreeSet::new();
    let mut used = BTreeSet::new();
    for i in 0..count {
        let (mut ty, map_of_enum) = field_type(d, scope);
        let mut name = d.pick(pool).to_string();
        if !pascal.insert(name.to_upper_camel_case()) {
            // Taken: the plain names spelled with the position never collide.
            name = format!("f{i}_{}", FIELDS[i % FIELDS.len()]);
            pascal.insert(name.to_upper_camel_case());
        }
        if map_of_enum && rust_ident(&name) != name {
            // prost-derive cannot build `map<string, Enum>` under a keyword name (PR #1118).
            ty = ty.replacen("map<string, ", "list<", 1);
        }
        let n = number(d, i, &used, MAX_FIELD, true);
        used.insert(n);
        out.insert(
            name,
            Field {
                n,
                ty,
                doc: doc(d),
                secret: false,
            },
        );
    }
    out
}

/// Error details: scalars only, names that are not Rust keywords.
fn error_fields(d: &mut Draw) -> Fields {
    let count = d.range(0..=3);
    let mut out = Fields::new();
    for (i, name) in d.some(ERROR_FIELDS, count).into_iter().enumerate() {
        let s = d.pick(&Scalar::ALL).as_str();
        let ty = if d.chance(25) {
            format!("{s}?")
        } else {
            s.to_string()
        };
        out.insert(
            name.to_string(),
            Field {
                n: u32::try_from(i).unwrap_or(0) + 1,
                ty,
                doc: doc(d),
                secret: false,
            },
        );
    }
    out
}

/// A field type and whether it is `map<string, Enum>`.
fn field_type(d: &mut Draw, scope: &Scope) -> (String, bool) {
    let scalar = |d: &mut Draw| d.pick(&Scalar::ALL).as_str().to_string();
    let opt = |s: String, o: bool| if o { format!("{s}?") } else { s };
    match d.below(8) {
        0 => (scalar(d), false),
        1 => (format!("{}?", scalar(d)), false),
        k @ (2 | 3) if !scope.direct.is_empty() => {
            (opt(d.pick(&scope.direct).text.clone(), k == 3), false)
        }
        k @ (4 | 5) if !scope.foreign.is_empty() => {
            (opt(d.pick(&scope.foreign).text.clone(), k == 5), false)
        }
        6 => (format!("list<{}>", element(d, scope).0), false),
        7 => {
            let (e, is_enum) = element(d, scope);
            (format!("map<string, {e}>"), is_enum)
        }
        _ => (scalar(d), false),
    }
}

/// What a list or map holds: a scalar, any own type or enum, or an earlier service's.
fn element(d: &mut Draw, scope: &Scope) -> (String, bool) {
    match d.below(3) {
        1 if !scope.any_own.is_empty() => {
            let n = d.pick(&scope.any_own);
            (n.text.clone(), n.is_enum)
        }
        2 if !scope.foreign.is_empty() => {
            let n = d.pick(&scope.foreign);
            (n.text.clone(), n.is_enum)
        }
        _ => (d.pick(&Scalar::ALL).as_str().to_string(), false),
    }
}

// ------------------------------------------------------------ TOML output

fn s(x: &str) -> toml::Value {
    toml::Value::String(x.to_string())
}

fn table<'a>(pairs: impl IntoIterator<Item = (&'a str, toml::Value)>) -> toml::Value {
    toml::Value::Table(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn field_table(fields: &Fields) -> toml::Value {
    toml::Value::Table(
        fields
            .iter()
            .map(|(name, f)| {
                let t = table([
                    ("n", toml::Value::Integer(i64::from(f.n))),
                    ("type", s(&f.ty)),
                    ("doc", s(&f.doc)),
                    ("secret", toml::Value::Boolean(f.secret)),
                ]);
                (name.clone(), t)
            })
            .collect(),
    )
}

fn requires_table(r: &Requires) -> toml::Value {
    let mut t = toml::Table::new();
    if let Some(tool) = &r.tool {
        t.insert("tool".into(), s(tool));
    }
    let ws = match r.workspace {
        WorkspaceAccess::None => "none",
        WorkspaceAccess::Read => "read",
        WorkspaceAccess::Write => "write",
    };
    t.insert("workspace".into(), s(ws));
    t.insert("tokens".into(), toml::Value::Boolean(r.tokens));
    t.insert("wall_clock".into(), toml::Value::Boolean(r.wall_clock));
    t.insert("spawns".into(), toml::Value::Boolean(r.spawns));
    t.insert("isolation".into(), s(&format!("{:?}", r.isolation)));
    toml::Value::Table(t)
}

fn vis(v: Visibility) -> toml::Value {
    s(match v {
        Visibility::Replicated => "replicated",
        Visibility::ServerOnly => "server-only",
    })
}

fn each<T>(m: &BTreeMap<String, T>, f: impl Fn(&T) -> toml::Value) -> toml::Value {
    toml::Value::Table(m.iter().map(|(k, v)| (k.clone(), f(v))).collect())
}

/// A schema file as TOML that parses back to the same [`SchemaFile`].
pub fn render(f: &SchemaFile) -> String {
    let mut root = toml::Table::new();
    if let Some(h) = &f.service {
        root.insert(
            "service".into(),
            table([
                ("name", s(&h.name)),
                ("key", s(&h.key)),
                ("version", s(&h.version)),
                ("doc", s(&h.doc)),
            ]),
        );
    }
    let mut put = |k: &str, v: toml::Value| {
        if v.as_table().is_some_and(|t| !t.is_empty()) {
            root.insert(k.to_string(), v);
        }
    };
    put(
        "types",
        each(&f.types, |t| {
            table([("doc", s(&t.doc)), ("fields", field_table(&t.fields))])
        }),
    );
    put(
        "enums",
        each(&f.enums, |e| {
            let values = toml::Value::Table(
                e.values
                    .iter()
                    .map(|(k, n)| (k.clone(), toml::Value::Integer(i64::from(*n))))
                    .collect(),
            );
            table([("doc", s(&e.doc)), ("values", values)])
        }),
    );
    put(
        "calls",
        each(&f.calls, |c| {
            table([
                ("doc", s(&c.doc)),
                ("args", field_table(&c.args)),
                ("returns", field_table(&c.returns)),
                ("requires", requires_table(&c.requires)),
                (
                    "errors",
                    toml::Value::Array(c.errors.iter().map(|e| s(e)).collect()),
                ),
                ("stream", toml::Value::Boolean(c.stream)),
                ("vault", toml::Value::Boolean(c.vault)),
            ])
        }),
    );
    put(
        "events",
        each(&f.events, |e| {
            table([
                ("doc", s(&e.doc)),
                ("fields", field_table(&e.fields)),
                ("visibility", vis(e.visibility)),
                ("log", toml::Value::Boolean(e.log)),
            ])
        }),
    );
    put(
        "errors",
        each(&f.errors, |e| {
            let mut t = toml::Table::new();
            if let Some(c) = &e.code {
                t.insert("code".into(), s(c));
            }
            t.insert("message".into(), s(&e.message));
            t.insert("next".into(), s(&e.next));
            t.insert("doc".into(), s(&e.doc));
            t.insert("fields".into(), field_table(&e.fields));
            toml::Value::Table(t)
        }),
    );
    put(
        "remotes",
        each(&f.remotes, |r| {
            let mut t = toml::Table::new();
            t.insert("doc".into(), s(&r.doc));
            let kind = match r.kind {
                RemoteKind::Event => "event",
                RemoteKind::Function => "function",
                RemoteKind::Unreliable => "unreliable",
            };
            t.insert("kind".into(), s(kind));
            if let Some(dir) = r.direction {
                let dir = match dir {
                    Direction::ClientToServer => "client-to-server",
                    Direction::ServerToClient => "server-to-client",
                    Direction::Both => "both",
                };
                t.insert("direction".into(), s(dir));
            }
            t.insert("args".into(), field_table(&r.args));
            t.insert("returns".into(), field_table(&r.returns));
            t.insert("requires".into(), requires_table(&r.requires));
            t.insert("rate".into(), s(&r.rate));
            if let Some(c) = r.coalesce {
                let c = match c {
                    Coalesce::Latest => "latest",
                    Coalesce::Drop => "drop",
                };
                t.insert("coalesce".into(), s(c));
            }
            toml::Value::Table(t)
        }),
    );
    put(
        "nodes",
        each(&f.nodes, |n| {
            let props = toml::Value::Table(
                n.props
                    .iter()
                    .map(|(name, p)| {
                        let t = table([
                            ("n", toml::Value::Integer(i64::from(p.n))),
                            ("type", s(&p.ty)),
                            ("doc", s(&p.doc)),
                            ("visibility", vis(p.visibility)),
                            ("coalesce", toml::Value::Boolean(p.coalesce)),
                        ]);
                        (name.clone(), t)
                    })
                    .collect(),
            );
            table([
                ("doc", s(&n.doc)),
                ("path", s(&n.path)),
                ("visibility", vis(n.visibility)),
                (
                    "children",
                    toml::Value::Array(n.children.iter().map(|c| s(c)).collect()),
                ),
                ("props", props),
            ])
        }),
    );
    toml::to_string(&root).unwrap()
}

// ---------------------------------------------------------------- payloads

/// Options for [`message_value_with`].
#[derive(Debug, Clone, Copy)]
pub struct ValueConfig {
    /// Enum fields may hold numbers the enum does not declare (open enums).
    pub unknown_enums: bool,
    /// How deep messages nest before nested message fields stay empty.
    pub max_depth: u32,
}

impl Default for ValueConfig {
    fn default() -> Self {
        ValueConfig {
            unknown_enums: false,
            max_depth: 3,
        }
    }
}

/// The schema's `.proto` files compiled with protox, as a descriptor pool.
pub fn pool(ir: &Ir) -> DescriptorPool {
    let dir = tempfile::tempdir().unwrap();
    let mut names = Vec::new();
    for f in proto::emit(ir) {
        let rel = f.path.strip_prefix("proto/").unwrap().to_string();
        let p = dir.path().join(&rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, &f.contents).unwrap();
        names.push(rel);
    }
    let fds = protox::compile(&names, [dir.path()])
        .unwrap_or_else(|e| panic!("protox refuses the generated protos: {e:?}"));
    DescriptorPool::from_file_descriptor_set(fds).unwrap()
}

/// Random payloads of message `full_name` (`h7.svc.<key>.<Name>`).
pub fn message_value(ir: &Ir, full_name: &str) -> impl Strategy<Value = DynamicMessage> + use<> {
    message_value_with(ir, full_name, ValueConfig::default())
}

pub fn message_value_with(
    ir: &Ir,
    full_name: &str,
    cfg: ValueConfig,
) -> impl Strategy<Value = DynamicMessage> + use<> {
    let desc = pool(ir)
        .get_message_by_name(full_name)
        .unwrap_or_else(|| panic!("no message {full_name}"));
    value_of(desc, cfg)
}

/// Random payloads of a message from a pool [`pool`] built.
pub fn value_of(desc: MessageDescriptor, cfg: ValueConfig) -> BoxedStrategy<DynamicMessage> {
    message_strategy(desc, 0, cfg)
}

fn message_strategy(
    desc: MessageDescriptor,
    depth: u32,
    cfg: ValueConfig,
) -> BoxedStrategy<DynamicMessage> {
    let fields: Vec<FieldDescriptor> = desc.fields().collect();
    let parts: Vec<BoxedStrategy<Option<Value>>> = fields
        .iter()
        .map(|f| field_strategy(f, depth, cfg))
        .collect();
    parts
        .prop_map(move |values| {
            let mut m = DynamicMessage::new(desc.clone());
            for (f, v) in fields.iter().zip(values) {
                if let Some(v) = v {
                    m.set_field(f, v);
                }
            }
            m
        })
        .boxed()
}

fn field_strategy(
    f: &FieldDescriptor,
    depth: u32,
    cfg: ValueConfig,
) -> BoxedStrategy<Option<Value>> {
    let deep = depth + 1 >= cfg.max_depth;
    let kind = f.kind();
    if f.is_map() {
        let Kind::Message(entry) = kind else {
            unreachable!("a map field's kind is its entry message")
        };
        let value_kind = entry.map_entry_value_field().kind();
        if deep && matches!(value_kind, Kind::Message(_)) {
            return Just(Some(Value::Map(HashMap::new()))).boxed();
        }
        let v = kind_strategy(&value_kind, depth, cfg);
        return proptest::collection::vec((string(), v), 0..4)
            .prop_map(|kv| {
                Some(Value::Map(
                    kv.into_iter()
                        .map(|(k, v)| (MapKey::String(k), v))
                        .collect(),
                ))
            })
            .boxed();
    }
    if deep && matches!(kind, Kind::Message(_)) {
        return if f.is_list() {
            Just(Some(Value::List(Vec::new()))).boxed()
        } else {
            Just(None).boxed()
        };
    }
    let v = kind_strategy(&kind, depth, cfg);
    if f.is_list() {
        return proptest::collection::vec(v, 0..4)
            .prop_map(|xs| Some(Value::List(xs)))
            .boxed();
    }
    if f.supports_presence() {
        prop_oneof![1 => Just(None), 3 => v.prop_map(Some)].boxed()
    } else {
        v.prop_map(Some).boxed()
    }
}

fn kind_strategy(kind: &Kind, depth: u32, cfg: ValueConfig) -> BoxedStrategy<Value> {
    match kind {
        Kind::Double => f64s().prop_map(Value::F64).boxed(),
        Kind::Float => any::<f32>().prop_map(Value::F32).boxed(),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => i32s().prop_map(Value::I32).boxed(),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => i64s().prop_map(Value::I64).boxed(),
        Kind::Uint32 | Kind::Fixed32 => u32s().prop_map(Value::U32).boxed(),
        Kind::Uint64 | Kind::Fixed64 => u64s().prop_map(Value::U64).boxed(),
        Kind::Bool => any::<bool>().prop_map(Value::Bool).boxed(),
        Kind::String => string().prop_map(Value::String).boxed(),
        Kind::Bytes => prop_oneof![
            Just(Vec::new()),
            proptest::collection::vec(any::<u8>(), 0..40),
        ]
        .prop_map(|b| Value::Bytes(b.into()))
        .boxed(),
        Kind::Enum(e) => {
            let known: Vec<i32> = e.values().map(|v| v.number()).collect();
            if cfg.unknown_enums {
                prop_oneof![
                    3 => proptest::sample::select(known),
                    1 => any::<i32>(),
                ]
                .prop_map(Value::EnumNumber)
                .boxed()
            } else {
                proptest::sample::select(known)
                    .prop_map(Value::EnumNumber)
                    .boxed()
            }
        }
        Kind::Message(m) => message_strategy(m.clone(), depth + 1, cfg)
            .prop_map(Value::Message)
            .boxed(),
    }
}

/// Doubles: every class, with the edges spelled out.
pub fn f64s() -> impl Strategy<Value = f64> {
    let edges = proptest::sample::select(vec![
        0.0,
        -0.0,
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0001), // a quiet NaN with a payload
        f64::from_bits(0x7ff0_0000_0000_0001), // a signalling NaN
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN_POSITIVE,
        f64::from_bits(1),                     // the smallest subnormal
        f64::from_bits(0x000f_ffff_ffff_ffff), // the largest subnormal
        -f64::from_bits(1),
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        0.1,
        9_007_199_254_740_992.0,               // 2^53
        f64::from_bits(0x4340_0000_0000_0001), // 2^53 + 2, the next double
        1e300,
    ]);
    prop_oneof![
        2 => edges,
        1 => any::<f64>(),
        1 => any::<u64>().prop_map(f64::from_bits),
    ]
}

const TWO_53: i64 = 1 << 53;

pub fn i64s() -> impl Strategy<Value = i64> {
    prop_oneof![
        2 => proptest::sample::select(vec![
            0, 1, -1, i64::MIN, i64::MAX, TWO_53, TWO_53 + 1, -TWO_53 - 1, i64::MIN + 1,
        ]),
        1 => any::<i64>(),
    ]
}

pub fn u64s() -> impl Strategy<Value = u64> {
    let t = TWO_53.unsigned_abs();
    prop_oneof![
        2 => proptest::sample::select(vec![0, 1, t, t + 1, u64::MAX, u64::MAX - 1, 1 << 63]),
        1 => any::<u64>(),
    ]
}

pub fn i32s() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => proptest::sample::select(vec![0, 1, -1, i32::MIN, i32::MAX]),
        1 => any::<i32>(),
    ]
}

pub fn u32s() -> impl Strategy<Value = u32> {
    prop_oneof![
        1 => proptest::sample::select(vec![0, 1, u32::MAX, u32::MAX - 1]),
        1 => any::<u32>(),
    ]
}

/// Strings: empty, non-ASCII, NUL, BOM, the last code point, and any text.
pub fn string() -> impl Strategy<Value = String> {
    prop_oneof![
        2 => proptest::sample::select(vec![
            "", "é", "日本語", "👍🏽", "\u{0}", "a\u{0}b", "\u{feff}", "\u{10ffff}", "\r\n", "\u{2028}",
        ])
        .prop_map(String::from),
        1 => "[a-z]{1,8}",
        2 => any::<String>(),
    ]
}

/// Whether two messages hold the same values: doubles bit for bit (so NaN
/// equals the same NaN), a field without presence unset equal to its
/// default, maps by key. Protobuf drops a default value in a field without
/// presence, and prost-reflect takes -0.0 for that default (like prost), so
/// there and in map values -0.0 and 0.0 count as the same.
pub fn same(a: &DynamicMessage, b: &DynamicMessage) -> bool {
    a.descriptor() == b.descriptor()
        && a.descriptor().fields().all(|f| {
            if f.supports_presence() && a.has_field(&f) != b.has_field(&f) {
                return false;
            }
            let implicit = !f.supports_presence() && !f.is_list();
            same_value(&a.get_field(&f), &b.get_field(&f), implicit)
        })
}

fn same_value(a: &Value, b: &Value, implicit: bool) -> bool {
    match (a, b) {
        (Value::F64(x), Value::F64(y)) => {
            x.to_bits() == y.to_bits() || (implicit && *x == 0.0 && *y == 0.0)
        }
        (Value::F32(x), Value::F32(y)) => {
            x.to_bits() == y.to_bits() || (implicit && *x == 0.0 && *y == 0.0)
        }
        (Value::List(x), Value::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_value(x, y, false))
        }
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_value(v, w, true)))
        }
        (Value::Message(x), Value::Message(y)) => same(x, y),
        _ => a == b,
    }
}

// ------------------------------------------------------------------ edits

/// One schema change. Each leaves a schema that validates on its own; the
/// lock takes the first six ([`Edit::lock_accepts`]) and refuses the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edit {
    /// A new optional scalar or list field, numbered above the message's numbers.
    AddField,
    RemoveField,
    /// A new value, numbered above the enum's numbers.
    AddEnumValue,
    /// Removes one value of an enum that has two or more.
    RemoveEnumValue,
    /// A new type with required scalar fields.
    AddMessage,
    /// Removes a type nothing names, or else a call (its request and reply).
    RemoveMessage,
    /// A field's type becomes another one, not just optional.
    ChangeType,
    /// A field gets an unused number.
    Renumber,
    /// A field is removed and a new optional field takes its number.
    ReuseRetired,
}

impl Edit {
    pub const ALL: &[Edit] = &[
        Edit::AddField,
        Edit::RemoveField,
        Edit::AddEnumValue,
        Edit::RemoveEnumValue,
        Edit::AddMessage,
        Edit::RemoveMessage,
        Edit::ChangeType,
        Edit::Renumber,
        Edit::ReuseRetired,
    ];

    /// Whether `lock::check` takes the edited schema against the old lock.
    pub fn lock_accepts(self) -> bool {
        !matches!(self, Edit::ChangeType | Edit::Renumber | Edit::ReuseRetired)
    }
}

/// One edit from `allowed` applied to `arb`. When the drawn edit does not
/// apply (no field to remove, say) the next allowed one is tried; it panics
/// when none applies. New numbers are only fresh against this schema: a
/// caller chaining edits must track retired numbers itself.
pub fn edit(arb: &Arb, allowed: &[Edit]) -> impl Strategy<Value = (Edit, Arb)> + use<> {
    assert!(!allowed.is_empty(), "edit needs an allowed edit");
    let arb = arb.clone();
    let allowed = allowed.to_vec();
    (
        0..allowed.len(),
        proptest::collection::vec(any::<u32>(), 16),
    )
        .prop_map(move |(start, v)| {
            let mut d = Draw { v, i: 0 };
            for k in 0..allowed.len() {
                let e = allowed[(start + k) % allowed.len()];
                let mut models = models_of(&arb);
                if apply(&mut d, e, &mut models) {
                    return (e, arb_of(models));
                }
            }
            panic!("no edit of {allowed:?} applies to\n{}", show(&arb.files));
        })
}

fn models_of(arb: &Arb) -> Vec<(String, SchemaFile)> {
    arb.files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect()
}

/// Where a field lives: (file index, table, owner, args or returns).
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Type,
    Args,
    Returns,
    Event,
}

fn containers(models: &[(String, SchemaFile)]) -> Vec<(usize, Slot, String)> {
    let mut out = Vec::new();
    for (i, (_, f)) in models.iter().enumerate() {
        out.extend(f.types.keys().map(|k| (i, Slot::Type, k.clone())));
        for k in f.calls.keys() {
            out.push((i, Slot::Args, k.clone()));
            out.push((i, Slot::Returns, k.clone()));
        }
        out.extend(f.events.keys().map(|k| (i, Slot::Event, k.clone())));
    }
    out
}

fn fields_of<'a>(
    models: &'a [(String, SchemaFile)],
    (i, slot, owner): &(usize, Slot, String),
) -> &'a Fields {
    let f = &models[*i].1;
    match slot {
        Slot::Type => &f.types[owner].fields,
        Slot::Args => &f.calls[owner].args,
        Slot::Returns => &f.calls[owner].returns,
        Slot::Event => &f.events[owner].fields,
    }
}

fn fields_mut<'a>(
    models: &'a mut [(String, SchemaFile)],
    (i, slot, owner): &(usize, Slot, String),
) -> &'a mut Fields {
    let f = &mut models[*i].1;
    match slot {
        Slot::Type => &mut f.types.get_mut(owner).unwrap().fields,
        Slot::Args => &mut f.calls.get_mut(owner).unwrap().args,
        Slot::Returns => &mut f.calls.get_mut(owner).unwrap().returns,
        Slot::Event => &mut f.events.get_mut(owner).unwrap().fields,
    }
}

/// A number above every number in `used`, wrapped into the allowed range.
fn above(d: &mut Draw, used: &BTreeSet<u32>, max: u32, fields: bool) -> u32 {
    let top = used.last().copied().unwrap_or(0);
    let gap = u32::try_from(d.below(64)).unwrap_or(0) + 1;
    free(top.saturating_add(gap).min(max), used, max, fields)
}

fn optional_type(d: &mut Draw) -> String {
    d.pick(&[
        "string?",
        "i64?",
        "bytes?",
        "f64?",
        "list<u32>",
        "map<string, string>",
    ])
    .to_string()
}

/// Applies `e`, or returns false when it does not apply.
fn apply(d: &mut Draw, e: Edit, models: &mut [(String, SchemaFile)]) -> bool {
    let all = containers(models);
    let with_fields: Vec<_> = all
        .iter()
        .filter(|c| !fields_of(models, c).is_empty())
        .cloned()
        .collect();
    match e {
        Edit::AddField => {
            if all.is_empty() {
                return false;
            }
            let c = d.pick(&all).clone();
            let fl = fields_mut(models, &c);
            let used: BTreeSet<u32> = fl.values().map(|f| f.n).collect();
            let n = above(d, &used, MAX_FIELD, true);
            let name = fresh(fl, "added");
            let ty = optional_type(d);
            fl.insert(
                name,
                Field {
                    n,
                    ty,
                    doc: String::new(),
                    secret: false,
                },
            );
            true
        }
        Edit::RemoveField => {
            if with_fields.is_empty() {
                return false;
            }
            let c = d.pick(&with_fields).clone();
            let fl = fields_mut(models, &c);
            let k = d.pick(&fl.keys().cloned().collect::<Vec<_>>()).clone();
            fl.remove(&k);
            true
        }
        Edit::AddEnumValue | Edit::RemoveEnumValue => {
            let enums: Vec<(usize, String)> = models
                .iter()
                .enumerate()
                .flat_map(|(i, (_, f))| {
                    f.enums
                        .iter()
                        .filter(move |(_, v)| e == Edit::AddEnumValue || v.values.len() >= 2)
                        .map(move |(k, _)| (i, k.clone()))
                })
                .collect();
            if enums.is_empty() {
                return false;
            }
            let (i, k) = d.pick(&enums).clone();
            let values = &mut models[i].1.enums.get_mut(&k).unwrap().values;
            if e == Edit::RemoveEnumValue {
                let v = d.pick(&values.keys().cloned().collect::<Vec<_>>()).clone();
                values.remove(&v);
                return true;
            }
            let used: BTreeSet<u32> = values.values().copied().collect();
            let n = above(d, &used, MAX_ENUM, false);
            let taken: BTreeSet<String> = values.keys().map(|k| k.to_upper_camel_case()).collect();
            let name = (b'a'..=b'z')
                .map(|c| format!("added_{}", c as char))
                .find(|n| !taken.contains(&n.to_upper_camel_case()))
                .unwrap();
            values.insert(name, n);
            true
        }
        Edit::AddMessage => {
            let services: Vec<usize> = (0..models.len())
                .filter(|i| models[*i].1.service.is_some())
                .collect();
            let i = *d.pick(&services);
            let f = &mut models[i].1;
            let svc = f.service.as_ref().unwrap().name.clone();
            let name = (b'A'..=b'Z')
                .map(|c| format!("Added{}", c as char))
                .find(|n| *n != svc && !f.types.contains_key(n) && !f.enums.contains_key(n))
                .unwrap();
            let mut fields = Fields::new();
            for (k, fname) in ["id", "count"].iter().enumerate().take(1 + d.below(2)) {
                let ty = d.pick(&Scalar::ALL).as_str().to_string();
                let n = u32::try_from(k).unwrap_or(0) + 1;
                fields.insert(
                    fname.to_string(),
                    Field {
                        n,
                        ty,
                        doc: String::new(),
                        secret: false,
                    },
                );
            }
            f.types.insert(
                name,
                TypeDef {
                    doc: String::new(),
                    fields,
                },
            );
            true
        }
        Edit::RemoveMessage => {
            let named = named_types(models);
            let free_types: Vec<(usize, String)> = models
                .iter()
                .enumerate()
                .flat_map(|(i, (_, f))| {
                    let key = f
                        .service
                        .as_ref()
                        .map(|h| h.key.clone())
                        .unwrap_or_default();
                    let named = &named;
                    f.types
                        .keys()
                        .filter(move |t| !named.contains(&(key.clone(), (*t).clone())))
                        .map(move |t| (i, t.clone()))
                })
                .collect();
            if !free_types.is_empty() {
                let (i, t) = d.pick(&free_types).clone();
                models[i].1.types.remove(&t);
                return true;
            }
            let calls: Vec<(usize, String)> = models
                .iter()
                .enumerate()
                .flat_map(|(i, (_, f))| f.calls.keys().map(move |c| (i, c.clone())))
                .collect();
            if calls.is_empty() {
                return false;
            }
            let (i, c) = d.pick(&calls).clone();
            models[i].1.calls.remove(&c);
            true
        }
        Edit::ChangeType | Edit::Renumber | Edit::ReuseRetired => {
            if with_fields.is_empty() {
                return false;
            }
            let c = d.pick(&with_fields).clone();
            let fl = fields_mut(models, &c);
            let k = d.pick(&fl.keys().cloned().collect::<Vec<_>>()).clone();
            match e {
                Edit::ChangeType => {
                    let f = fl.get_mut(&k).unwrap();
                    f.ty = if f.ty == "string" { "bytes" } else { "string" }.to_string();
                }
                Edit::Renumber => {
                    let used: BTreeSet<u32> = fl.values().map(|f| f.n).collect();
                    let n = above(d, &used, MAX_FIELD, true);
                    fl.get_mut(&k).unwrap().n = n;
                }
                _ => {
                    let old = fl.remove(&k).unwrap();
                    let mut name = fresh(fl, "reused");
                    if name.to_upper_camel_case() == k.to_upper_camel_case() {
                        name = fresh(fl, "reused_x");
                    }
                    let ty = optional_type(d);
                    fl.insert(
                        name,
                        Field {
                            n: old.n,
                            ty,
                            doc: String::new(),
                            secret: false,
                        },
                    );
                }
            }
            true
        }
    }
}

/// Every (key, type) some field, property or detail names.
fn named_types(models: &[(String, SchemaFile)]) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    for (_, f) in models {
        let Some(h) = &f.service else { continue };
        let mut tys: Vec<String> = Vec::new();
        let mut add = |fields: &Fields| tys.extend(fields.values().map(|f| f.ty.clone()));
        f.types.values().for_each(|t| add(&t.fields));
        f.calls.values().for_each(|c| {
            add(&c.args);
            add(&c.returns);
        });
        f.events.values().for_each(|e| add(&e.fields));
        f.errors.values().for_each(|e| add(&e.fields));
        f.remotes.values().for_each(|r| {
            add(&r.args);
            add(&r.returns);
        });
        let props: Vec<String> = f
            .nodes
            .values()
            .flat_map(|n| n.props.values().map(|p| p.ty.clone()))
            .collect();
        tys.extend(props);
        for t in tys {
            let inner = t
                .trim_end_matches('?')
                .trim_start_matches("list<")
                .trim_start_matches("map<string, ")
                .trim_end_matches('>');
            match inner.split_once('.') {
                Some((k, n)) => out.insert((k.to_string(), n.to_string())),
                None => out.insert((h.key.clone(), inner.to_string())),
            };
        }
    }
    out
}
