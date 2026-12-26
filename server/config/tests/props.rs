#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Property tests for loading `[limits]` and `[isolation]`.
//!
//! The model below is written from plan 11a Decisions 3, 4 and 5 and spec
//! 10.1, not from the crate's constants, so a changed bound or default in
//! `src/` shows up here as a failure.
//!
//! `PROPTEST_CASES=20000 cargo test -p h7-config --test props` runs the long
//! version.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::panic::{AssertUnwindSafe, catch_unwind};

use h7_config::rate::RateLimit;
use h7_config::{CONFIG_INVALID, Config, ConfigError, Host, HotMemory, Layer, Level, Source};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// The model (plan 11a Decision 4, spec 10.1 defaults)

#[derive(Clone, Copy, Debug)]
struct NumKey {
    key: &'static str,
    min: u32,
    max: u32,
    default: u32,
}

const fn nk(key: &'static str, min: u32, max: u32, default: u32) -> NumKey {
    NumKey {
        key,
        min,
        max,
        default,
    }
}

/// Every number in `[limits]` but `hot_memory_mb`, with its inclusive range
/// and spec default.
const NUMS: [NumKey; 8] = [
    nk("warm_threads", 0, 1_000_000, 500),
    nk("mailbox", 1, 1_048_576, 1024),
    nk("helper_queue", 1, 65_536, 32),
    nk("helper_timeout_s", 1, 3_600, 30),
    nk("plugin_agents", 0, 64, 3),
    nk("sync_window_ms", 1, 5_000, 50),
    nk("log_size_mb", 1, 1_024, 10),
    nk("log_files", 1, 100, 5),
];

const HOT_MIN: u64 = 256;
const I64_MAX: u64 = i64::MAX as u64;
const RATE_MAX: u32 = 1_000_000;
const ISO_KEYS: [&str; 3] = ["default", "swarm_workers", "max"];
const LIMIT_KEYS: [&str; 10] = [
    "hot_memory_mb",
    "warm_threads",
    "mailbox",
    "helper_queue",
    "helper_timeout_s",
    "plugin_agents",
    "sync_window_ms",
    "log_size_mb",
    "log_files",
    "rate",
];

/// `"auto"`: 2048 when RAM is unknown, else 40% of RAM, never below 256.
fn model_auto(ram: u64) -> u64 {
    if ram == 0 {
        return 2048;
    }
    (ram.saturating_mul(40) / 100).max(HOT_MIN)
}

/// The largest `hot_memory_mb` number a host allows (`resolve` in
/// `partial.rs`): its RAM, but never below the minimum; unlimited when RAM
/// is unknown.
fn model_hot_max(ram: u64) -> u64 {
    if ram == 0 { u64::MAX } else { ram.max(HOT_MIN) }
}

fn level(n: u8) -> Level {
    Level::from_level(n).unwrap()
}

#[derive(Clone, Debug, PartialEq)]
enum RateVal {
    Num(u32),
    Table { per_minute: u32, burst: Option<u32> },
}

impl RateVal {
    fn resolved(&self) -> RateLimit {
        match *self {
            RateVal::Num(n) => RateLimit {
                per_minute: n,
                burst: n,
            },
            RateVal::Table { per_minute, burst } => RateLimit {
                per_minute,
                burst: burst.unwrap_or(per_minute),
            },
        }
    }

    fn inline(&self, t: &mut Tape) -> String {
        match *self {
            RateVal::Num(n) => int(u64::from(n), t),
            RateVal::Table {
                per_minute,
                burst: None,
            } => format!("{{ per_minute = {} }}", int(u64::from(per_minute), t)),
            RateVal::Table {
                per_minute,
                burst: Some(b),
            } => {
                let (p, b) = (int(u64::from(per_minute), t), int(u64::from(b), t));
                if t.bit() {
                    format!("{{ per_minute = {p}, burst = {b} }}")
                } else {
                    format!("{{ burst = {b}, per_minute = {p} }}")
                }
            }
        }
    }
}

/// What one layer sets. `None` is "not set".
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
    hot: Option<HotMemory>,
    nums: [Option<u32>; 8],
    rate: BTreeMap<String, RateVal>,
    iso: [Option<Level>; 3],
}

impl Model {
    /// Lays `top` over `self`, key by key; `[limits.rate]` entry by entry.
    fn merge(&mut self, top: &Model) {
        if top.hot.is_some() {
            self.hot = top.hot;
        }
        for i in 0..NUMS.len() {
            if top.nums[i].is_some() {
                self.nums[i] = top.nums[i];
            }
        }
        for (k, v) in &top.rate {
            self.rate.insert(k.clone(), v.clone());
        }
        for i in 0..3 {
            if top.iso[i].is_some() {
                self.iso[i] = top.iso[i];
            }
        }
    }

    /// Every `Origins` key this layer sets.
    fn set_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.hot.is_some() {
            out.push("limits.hot_memory_mb".to_string());
        }
        for (i, k) in NUMS.iter().enumerate() {
            if self.nums[i].is_some() {
                out.push(format!("limits.{}", k.key));
            }
        }
        for k in self.rate.keys() {
            out.push(format!("limits.rate.{k}"));
        }
        for (i, k) in ISO_KEYS.iter().enumerate() {
            if self.iso[i].is_some() {
                out.push(format!("isolation.{k}"));
            }
        }
        out
    }
}

/// Every key the tests know, for checking that unset ones are defaults.
fn all_keys(rate: &BTreeMap<String, RateVal>) -> Vec<String> {
    let mut out: Vec<String> = LIMIT_KEYS[..9]
        .iter()
        .map(|k| format!("limits.{k}"))
        .collect();
    out.extend(ISO_KEYS.iter().map(|k| format!("isolation.{k}")));
    out.extend(rate.keys().map(|k| format!("limits.rate.{k}")));
    out.push("limits.rate.never/set".to_string());
    out
}

/// The resolved values the model predicts for merged settings `m`.
#[derive(Debug, PartialEq)]
struct Want {
    hot: HotMemory,
    hot_mb: u64,
    nums: [u32; 8],
    rate: BTreeMap<String, RateLimit>,
    iso: [Level; 3],
}

/// Decision 5 for merged settings: `Ok` with the levels, or the key that
/// is above `max` (checked `default` first).
fn model_iso(m: &Model) -> Result<[Level; 3], (usize, Level, Level)> {
    let max = m.iso[2].unwrap_or(Level::I3);
    let default = m.iso[0].unwrap_or(Level::I0);
    let swarm = m.iso[1].unwrap_or(if max < Level::I2 { max } else { Level::I2 });
    for (i, l) in [(0, default), (1, swarm)] {
        if l > max {
            return Err((i, l, max));
        }
    }
    Ok([default, swarm, max])
}

fn want(m: &Model, ram: u64) -> Want {
    let hot = m.hot.unwrap_or(HotMemory::Auto);
    let hot_mb = match hot {
        HotMemory::Auto => model_auto(ram),
        HotMemory::Mb(n) => n,
    };
    let mut nums = [0; 8];
    for (i, k) in NUMS.iter().enumerate() {
        nums[i] = m.nums[i].unwrap_or(k.default);
    }
    Want {
        hot,
        hot_mb,
        nums,
        rate: m
            .rate
            .iter()
            .map(|(k, v)| (k.clone(), v.resolved()))
            .collect(),
        iso: model_iso(m).expect("the generator only makes valid isolation"),
    }
}

fn got(c: &Config) -> Want {
    let l = c.limits();
    let i = c.isolation();
    Want {
        hot: l.hot_memory,
        hot_mb: l.hot_memory_mb,
        nums: [
            l.warm_threads,
            l.mailbox,
            l.helper_queue,
            l.helper_timeout_s,
            l.plugin_agents,
            l.sync_window_ms,
            l.log_size_mb,
            l.log_files,
        ],
        rate: l.rate().iter().map(|(k, v)| (k.to_string(), v)).collect(),
        iso: [i.default, i.swarm_workers, i.max],
    }
}

// ---------------------------------------------------------------------------
// Rendering a model as config.toml text

/// Random choices for layout (order, comments, blank lines), read in turn.
struct Tape<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Tape<'a> {
    fn new(bytes: &'a [u8]) -> Tape<'a> {
        Tape { bytes, at: 0 }
    }

    fn next(&mut self) -> u8 {
        if self.bytes.is_empty() {
            return 0;
        }
        let b = self.bytes[self.at % self.bytes.len()];
        self.at += 1;
        b
    }

    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }

    /// True about one time in `n`.
    fn one_in(&mut self, n: u8) -> bool {
        self.next().is_multiple_of(n)
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            usize::from(self.next()) % n
        }
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// An integer as TOML, sometimes with `_` between digit groups.
fn int(n: u64, t: &mut Tape) -> String {
    let plain = n.to_string();
    if plain.len() < 4 || !t.one_in(4) {
        return plain;
    }
    let mut out = String::new();
    for (i, c) in plain.chars().enumerate() {
        if i > 0 && (plain.len() - i).is_multiple_of(3) {
            out.push('_');
        }
        out.push(c);
    }
    out
}

fn quoted(s: &str, t: &mut Tape) -> String {
    if t.bit() {
        format!("\"{s}\"")
    } else {
        format!("'{s}'")
    }
}

const COMMENTS: [&str; 7] = [
    "#",
    "# a note",
    "# [isolation]",
    "# max = \"I4\"",
    "# limits.mailbox = 0",
    "## ünïcode ✓ [limits.rate] \"a/b\" = 0",
    "#[limits]",
];

fn comment(t: &mut Tape) -> String {
    COMMENTS[t.below(COMMENTS.len())].to_string()
}

/// One rendered line; `true` marks the injected fault.
type Line = (String, bool);

fn push(out: &mut Vec<Line>, text: String, fault: bool, t: &mut Tape) {
    match t.next() % 10 {
        0 => out.push((String::new(), false)),
        1 => out.push((comment(t), false)),
        _ => {}
    }
    let indent = if t.one_in(7) { "  " } else { "" };
    let tail = if !fault && t.one_in(6) {
        format!("   {}", comment(t))
    } else {
        String::new()
    };
    out.push((format!("{indent}{text}{tail}"), fault));
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Top,
    Limits,
    Rate,
    Isolation,
    Anywhere,
}

/// A line that makes a valid file invalid, and where it goes.
#[derive(Clone, Debug)]
struct Injected {
    place: Place,
    line: String,
}

const EXTRA_TABLES: [&str; 8] = [
    "[ui]",
    "[server]",
    "[plugins.git]",
    "[plugins.limits]",
    "[backends.claude]",
    "[limits_extra]",
    "[isolationx]",
    "[[agents]]",
];
const EXTRA_VALUES: [&str; 8] = [
    "1",
    "\"x\"",
    "true",
    "[1, 2]",
    "{ a = 1 }",
    "1979-05-27",
    "\"I4\"",
    "-5",
];

/// `m` as config.toml text, laid out by `tape`, with `inj` placed in it.
/// Returns the text and the 1-based line of the injected fault.
fn render(m: &Model, inj: Option<&Injected>, tape: &[u8]) -> (String, Option<usize>) {
    let t = &mut Tape::new(tape);
    let want_fault = |place: Place| inj.filter(|i| i.place == place);

    // Top-level keys come before every table header.
    let mut top: Vec<(String, bool)> = Vec::new();
    for i in 0..t.below(3) {
        let v = EXTRA_VALUES[t.below(EXTRA_VALUES.len())];
        top.push((format!("top_{i} = {v}"), false));
    }
    if let Some(f) = want_fault(Place::Top) {
        top.push((f.line.clone(), true));
    }
    t.shuffle(&mut top);

    let mut lim: Vec<(String, bool)> = Vec::new();
    if let Some(h) = m.hot {
        let v = match h {
            HotMemory::Auto => quoted("auto", t),
            HotMemory::Mb(n) => int(n, t),
        };
        lim.push((format!("hot_memory_mb = {v}"), false));
    }
    for (i, k) in NUMS.iter().enumerate() {
        if let Some(n) = m.nums[i] {
            lim.push((format!("{} = {}", k.key, int(u64::from(n), t)), false));
        }
    }
    if let Some(f) = want_fault(Place::Limits) {
        lim.push((f.line.clone(), true));
    }

    // [limits.rate]: inline in [limits], or a table of simple entries
    // plus one sub-table per entry for some.
    let rate_fault = want_fault(Place::Rate);
    let mut rate: Vec<(String, bool)> = Vec::new();
    let mut rate_subs: Vec<Vec<(String, bool)>> = Vec::new();
    let rate_inline = !m.rate.is_empty() && rate_fault.is_none() && t.one_in(4);
    if rate_inline {
        let parts: Vec<String> = m
            .rate
            .iter()
            .map(|(k, v)| format!("\"{k}\" = {}", v.inline(t)))
            .collect();
        lim.push((format!("rate = {{ {} }}", parts.join(", ")), false));
    } else {
        for (k, v) in &m.rate {
            let as_sub = t.one_in(3);
            match v {
                RateVal::Table { per_minute, burst } if as_sub => {
                    let mut sub = vec![(format!("[limits.rate.\"{k}\"]"), false)];
                    sub.push((
                        format!("per_minute = {}", int(u64::from(*per_minute), t)),
                        false,
                    ));
                    if let Some(b) = burst {
                        sub.push((format!("burst = {}", int(u64::from(*b), t)), false));
                    }
                    rate_subs.push(sub);
                }
                _ => rate.push((format!("\"{k}\" = {}", v.inline(t)), false)),
            }
        }
        if let Some(f) = rate_fault {
            rate.push((f.line.clone(), true));
        }
    }
    t.shuffle(&mut lim);
    t.shuffle(&mut rate);

    let mut iso: Vec<(String, bool)> = Vec::new();
    for (i, k) in ISO_KEYS.iter().enumerate() {
        if let Some(l) = m.iso[i] {
            iso.push((format!("{k} = {}", quoted(&l.to_string(), t)), false));
        }
    }
    if let Some(f) = want_fault(Place::Isolation) {
        iso.push((f.line.clone(), true));
    }
    t.shuffle(&mut iso);

    // Blocks: [limits] (with its rate parts), [isolation], extra tables.
    let mut blocks: Vec<Vec<(String, bool)>> = Vec::new();
    let mut b = Vec::new();
    // An empty header only in a clean file: it would clash with an
    // injected `limits = 5`.
    if !lim.is_empty() || (inj.is_none() && t.one_in(3)) {
        push(&mut b, "[limits]".to_string(), false, t);
        for (l, f) in lim {
            push(&mut b, l, f, t);
        }
    }
    // An empty [limits.rate] is valid, but would clash with `rate = ...`.
    if !rate.is_empty() || (!rate_inline && inj.is_none() && t.one_in(5)) {
        push(&mut b, "[limits.rate]".to_string(), false, t);
        for (l, f) in rate {
            push(&mut b, l, f, t);
        }
    }
    for sub in rate_subs {
        for (l, f) in sub {
            push(&mut b, l, f, t);
        }
    }
    blocks.push(b);
    let mut b = Vec::new();
    if !iso.is_empty() || (inj.is_none() && t.one_in(3)) {
        push(&mut b, "[isolation]".to_string(), false, t);
        for (l, f) in iso {
            push(&mut b, l, f, t);
        }
    }
    blocks.push(b);
    let mut names = EXTRA_TABLES.to_vec();
    t.shuffle(&mut names);
    for name in names.iter().take(t.below(4)) {
        let mut b = Vec::new();
        push(&mut b, (*name).to_string(), false, t);
        for i in 0..t.below(3) {
            let v = EXTRA_VALUES[t.below(EXTRA_VALUES.len())];
            push(&mut b, format!("k{i} = {v}"), false, t);
        }
        blocks.push(b);
    }
    t.shuffle(&mut blocks);
    let mut top_block = Vec::new();
    for (l, f) in top {
        push(&mut top_block, l, f, t);
    }
    blocks.insert(0, top_block);

    if let Some(f) = want_fault(Place::Anywhere) {
        let bi = t.below(blocks.len());
        let at = t.below(blocks[bi].len() + 1);
        blocks[bi].insert(at, (f.line.clone(), true));
    }

    let lines: Vec<(String, bool)> = blocks.into_iter().flatten().collect();
    let fault_line = lines.iter().position(|(_, f)| *f).map(|i| i + 1);
    let eol = if t.one_in(4) { "\r\n" } else { "\n" };
    let mut text = lines
        .into_iter()
        .map(|(l, _)| l)
        .collect::<Vec<_>>()
        .join(eol);
    if t.bit() {
        text.push_str(eol);
    }
    (text, fault_line)
}

// ---------------------------------------------------------------------------
// Strategies

fn host_ram() -> impl Strategy<Value = u64> {
    prop_oneof![
        Just(0u64),
        1u64..HOT_MIN,
        Just(HOT_MIN),
        HOT_MIN..=(1 << 22),
        Just(I64_MAX),
        any::<u64>(),
    ]
}

fn num_value(k: NumKey) -> impl Strategy<Value = u32> {
    prop_oneof![Just(k.min), Just(k.max), k.min..=k.max]
}

fn hot_value(ram: u64) -> impl Strategy<Value = HotMemory> {
    // TOML integers are i64, so nothing above i64::MAX can be written.
    let hi = model_hot_max(ram).min(I64_MAX);
    prop_oneof![
        Just(HotMemory::Auto),
        Just(HotMemory::Mb(HOT_MIN)),
        Just(HotMemory::Mb(hi)),
        (HOT_MIN..=hi).prop_map(HotMemory::Mb),
    ]
}

fn rate_number() -> impl Strategy<Value = u32> {
    prop_oneof![Just(1u32), Just(RATE_MAX), 1..=RATE_MAX]
}

fn rate_value() -> impl Strategy<Value = RateVal> {
    prop_oneof![
        rate_number().prop_map(RateVal::Num),
        (rate_number(), prop::option::of(rate_number()))
            .prop_map(|(per_minute, burst)| RateVal::Table { per_minute, burst }),
    ]
}

fn rate_key() -> impl Strategy<Value = String> {
    ("[a-zA-Z0-9_ .é-]{1,6}", "[a-zA-Z0-9_ .:-]{1,8}").prop_map(|(a, m)| format!("{a}/{m}"))
}

/// `[isolation]` with `default` and `swarm_workers` at or below `max`, all
/// in I0..I2.
fn iso_value() -> impl Strategy<Value = [Option<Level>; 3]> {
    prop::option::of(0u8..=2).prop_flat_map(|max| {
        let cap = max.unwrap_or(2);
        (
            prop::option::of(0..=cap),
            prop::option::of(0..=cap),
            Just(max),
        )
            .prop_map(|(d, s, m)| [d.map(level), s.map(level), m.map(level)])
    })
}

fn model(ram: u64) -> impl Strategy<Value = Model> {
    let nums: Vec<_> = NUMS
        .iter()
        .map(|k| prop::option::of(num_value(*k)))
        .collect();
    (
        prop::option::of(hot_value(ram)),
        nums,
        prop::collection::btree_map(rate_key(), rate_value(), 0..4),
        iso_value(),
    )
        .prop_map(|(hot, nums, rate, iso)| Model {
            hot,
            nums: nums.try_into().unwrap(),
            rate,
            iso,
        })
}

fn tape() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..96)
}

fn host_and_model() -> impl Strategy<Value = (u64, Model)> {
    host_ram().prop_flat_map(|ram| (Just(ram), model(ram)))
}

// ---------------------------------------------------------------------------
// Faults

#[derive(Clone, Copy, Debug)]
enum Off {
    Below,
    Above,
    U64Max,
    PastU32,
}

#[derive(Clone, Copy, Debug)]
enum HotOff {
    Below(u64),
    Above,
    U64Max,
}

#[derive(Clone, Debug)]
enum Fault {
    Num(usize, Off),
    Hot(HotOff),
    Unknown {
        isolation: bool,
        name: String,
    },
    WrongType {
        target: usize,
        pick: usize,
    },
    Unenforceable {
        key: usize,
        level: Level,
        max: Level,
    },
    AboveMax {
        key: usize,
        level: Level,
        max: Level,
    },
    NotATable {
        isolation: bool,
        pick: usize,
    },
    RateKey(&'static str),
    RateValue(&'static str),
    Syntax(&'static str),
}

const NUM_BAD: [&str; 7] = [
    "\"10\"",
    "true",
    "1.5",
    "[1]",
    "{ a = 1 }",
    "1979-05-27",
    "\"auto\"",
];
const HOT_BAD: [&str; 8] = [
    "\"10\"",
    "\"AUTO\"",
    "\"auto \"",
    "true",
    "1.5",
    "[256]",
    "-1",
    "{ a = 1 }",
];
const ISO_BAD: [&str; 8] = [
    "3", "true", "\"I5\"", "\"i1\"", "\"I1 \"", "\"\"", "[\"I1\"]", "1.0",
];
const RATE_TABLE_BAD: [&str; 4] = ["5", "\"x\"", "[1]", "true"];
const NOT_A_TABLE: [&str; 6] = ["5", "\"x\"", "[1, 2]", "true", "[]", "1979-05-27"];
const RATE_BAD_KEYS: [&str; 5] = ["noslash", "/opus", "work/", "/", ""];
const RATE_BAD_VALUES: [&str; 18] = [
    "0",
    "1000001",
    "-1",
    "9223372036854775807",
    "4294967297",
    "\"x\"",
    "true",
    "1.5",
    "[1]",
    "{ per_minute = 0 }",
    "{ per_minute = 1000001 }",
    "{ per_minute = 5, burst = 0 }",
    "{ per_minute = 5, burst = 1000001 }",
    "{ burst = 5 }",
    "{ per_minute = 5, extra = 1 }",
    "{ per_minute = \"5\" }",
    "{ per_minute = 5, burst = \"x\" }",
    "{}",
];
const SYNTAX: [&str; 8] = [
    "broken =",
    "broken = \"open",
    "broken = 'open",
    "[broken",
    "= 1",
    "broken = 1 2",
    "broken = tru",
    "[[]]",
];
const TYPOS: [&str; 9] = [
    "mailboxes",
    "Mailbox",
    "hot_memory",
    "max_threads",
    "defaults",
    "Max",
    "swarm",
    "rates",
    "log-files",
];

fn fault() -> impl Strategy<Value = Fault> {
    let off = prop_oneof![
        Just(Off::Below),
        Just(Off::Above),
        Just(Off::U64Max),
        Just(Off::PastU32)
    ];
    let hot = prop_oneof![
        prop::sample::select(vec![0u64, 1, 255]).prop_map(HotOff::Below),
        Just(HotOff::Above),
        Just(HotOff::U64Max),
    ];
    let name = prop_oneof![
        "[a-z_][a-z0-9_-]{0,11}".prop_map(|s| s),
        prop::sample::select(TYPOS.to_vec()).prop_map(str::to_string),
    ];
    prop_oneof![
        (0..NUMS.len(), off).prop_map(|(k, o)| Fault::Num(k, o)),
        hot.prop_map(Fault::Hot),
        (any::<bool>(), name).prop_map(|(isolation, name)| Fault::Unknown { isolation, name }),
        (0usize..13, any::<usize>()).prop_map(|(target, pick)| Fault::WrongType { target, pick }),
        (0usize..2, 3u8..=4, any::<bool>()).prop_map(|(key, l, raise)| Fault::Unenforceable {
            key,
            level: level(l),
            max: if raise { Level::I4 } else { level(l) },
        }),
        (0usize..2, 0u8..=3)
            .prop_flat_map(|(key, m)| (Just(key), Just(m), (m + 1)..=4))
            .prop_map(|(key, m, l)| Fault::AboveMax {
                key,
                level: level(l),
                max: level(m),
            }),
        (any::<bool>(), any::<usize>())
            .prop_map(|(isolation, pick)| Fault::NotATable { isolation, pick }),
        prop::sample::select(RATE_BAD_KEYS.to_vec()).prop_map(Fault::RateKey),
        prop::sample::select(RATE_BAD_VALUES.to_vec()).prop_map(Fault::RateValue),
        prop::sample::select(SYNTAX.to_vec()).prop_map(Fault::Syntax),
    ]
}

/// The error a fault must give.
#[derive(Clone, Debug, PartialEq)]
enum WantErr {
    Toml,
    Shape(&'static str),
    /// u64::MAX does not fit TOML's i64: either is fine, both carry a line.
    TomlOrShape,
    NotATable(&'static str),
    Range(&'static str, u64),
    Rate(String),
    AboveMax {
        key: &'static str,
        level: Level,
        max: Level,
    },
    Unenforceable {
        key: &'static str,
        level: Level,
    },
}

/// Applies `f` to a valid `m`: clears what it would clash with and returns
/// the line to inject and the error it must give.
fn apply(f: &Fault, m: &mut Model, ram: u64) -> (Injected, WantErr) {
    let at = |place, line: String| Injected { place, line };
    match f {
        Fault::Num(k, off) => {
            let n = NUMS[*k];
            m.nums[*k] = None;
            let (v, w) = match off {
                Off::Below if n.min == 0 => ("-1".to_string(), WantErr::Shape("limits")),
                Off::Below => {
                    let v = u64::from(n.min) - 1;
                    (v.to_string(), WantErr::Range(n.key, v))
                }
                Off::Above => {
                    let v = u64::from(n.max) + 1;
                    (v.to_string(), WantErr::Range(n.key, v))
                }
                Off::U64Max => (u64::MAX.to_string(), WantErr::TomlOrShape),
                Off::PastU32 => (
                    (u64::from(u32::MAX) + 1).to_string(),
                    WantErr::Shape("limits"),
                ),
            };
            (at(Place::Limits, format!("{} = {v}", n.key)), w)
        }
        Fault::Hot(off) => {
            m.hot = None;
            let below = |v: u64| (v.to_string(), WantErr::Range("hot_memory_mb", v));
            let (v, w) = match *off {
                HotOff::Below(v) => below(v),
                HotOff::Above if ram == 0 || ram >= I64_MAX => below(255),
                HotOff::Above => {
                    let v = model_hot_max(ram) + 1;
                    (v.to_string(), WantErr::Range("hot_memory_mb", v))
                }
                HotOff::U64Max => (u64::MAX.to_string(), WantErr::TomlOrShape),
            };
            (at(Place::Limits, format!("hot_memory_mb = {v}")), w)
        }
        Fault::Unknown { isolation, name } => {
            let known: &[&str] = if *isolation { &ISO_KEYS } else { &LIMIT_KEYS };
            let name = if known.contains(&name.as_str()) {
                format!("{name}_x")
            } else {
                name.clone()
            };
            let (place, section) = if *isolation {
                (Place::Isolation, "isolation")
            } else {
                (Place::Limits, "limits")
            };
            (at(place, format!("{name} = 1")), WantErr::Shape(section))
        }
        Fault::WrongType { target, pick } => match *target {
            t @ 0..=7 => {
                m.nums[t] = None;
                let v = NUM_BAD[pick % NUM_BAD.len()];
                (
                    at(Place::Limits, format!("{} = {v}", NUMS[t].key)),
                    WantErr::Shape("limits"),
                )
            }
            8 => {
                m.hot = None;
                let v = HOT_BAD[pick % HOT_BAD.len()];
                (
                    at(Place::Limits, format!("hot_memory_mb = {v}")),
                    WantErr::Shape("limits"),
                )
            }
            t @ 9..=11 => {
                m.iso[t - 9] = None;
                let v = ISO_BAD[pick % ISO_BAD.len()];
                (
                    at(Place::Isolation, format!("{} = {v}", ISO_KEYS[t - 9])),
                    WantErr::Shape("isolation"),
                )
            }
            _ => {
                m.rate.clear();
                let v = RATE_TABLE_BAD[pick % RATE_TABLE_BAD.len()];
                (
                    at(Place::Limits, format!("rate = {v}")),
                    WantErr::Shape("limits"),
                )
            }
        },
        Fault::Unenforceable { key, level, max } => {
            m.iso[*key] = None;
            m.iso[2] = Some(*max);
            (
                at(
                    Place::Isolation,
                    format!("{} = \"{level}\"", ISO_KEYS[*key]),
                ),
                WantErr::Unenforceable {
                    key: ISO_KEYS[*key],
                    level: *level,
                },
            )
        }
        Fault::AboveMax { key, level, max } => {
            m.iso[*key] = None;
            m.iso[2] = Some(*max);
            let other = 1 - key;
            m.iso[other] = m.iso[other].map(|l| l.min(*max));
            (
                at(
                    Place::Isolation,
                    format!("{} = \"{level}\"", ISO_KEYS[*key]),
                ),
                WantErr::AboveMax {
                    key: ISO_KEYS[*key],
                    level: *level,
                    max: *max,
                },
            )
        }
        Fault::NotATable { isolation, pick } => {
            let section = if *isolation {
                m.iso = [None; 3];
                "isolation"
            } else {
                m.hot = None;
                m.nums = [None; 8];
                m.rate.clear();
                "limits"
            };
            let v = NOT_A_TABLE[pick % NOT_A_TABLE.len()];
            (
                at(Place::Top, format!("{section} = {v}")),
                WantErr::NotATable(section),
            )
        }
        Fault::RateKey(key) => (
            at(Place::Rate, format!("\"{key}\" = 5")),
            WantErr::Rate((*key).to_string()),
        ),
        Fault::RateValue(v) => {
            m.rate.remove("bad/value");
            (
                at(Place::Rate, format!("\"bad/value\" = {v}")),
                WantErr::Rate("bad/value".to_string()),
            )
        }
        Fault::Syntax(line) => (at(Place::Anywhere, (*line).to_string()), WantErr::Toml),
    }
}

// ---------------------------------------------------------------------------
// Helpers

/// The error and every source under it, as text.
fn chain(e: &ConfigError) -> String {
    let mut out = e.to_string();
    let mut next = std::error::Error::source(e);
    while let Some(s) = next {
        out.push_str("\n<- ");
        out.push_str(&s.to_string());
        next = s.source();
    }
    out
}

fn mentions_line(text: &str, n: usize) -> bool {
    text.contains(&format!("line {n},")) || text.contains(&format!("line {n}\n"))
}

/// Loads `text` as one inline layer; a TOML error comes from `inline`.
fn load(name: &'static str, text: &str, host: Host) -> Result<Config, ConfigError> {
    let layer = Layer::inline(name, text)?;
    Config::from_layers(&[layer], host)
}

fn no_panic<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, TestCaseError> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| TestCaseError::fail(format!("panicked: {what}")))
}

const P: &str = "p";
const FAULT: &str = "fault-layer";
const NAMES: [&str; 4] = ["layer-0", "layer-1", "layer-2", "layer-3"];

// ---------------------------------------------------------------------------
// (4) layering, (3) env helpers

#[derive(Clone, Debug)]
enum Kind {
    Inline,
    Env,
}

const PREFIX_LIMITS: [&str; 3] = ["H7_LIMITS_", "h7_limits_", "H7_Limits_"];
const PREFIX_ISO: [&str; 3] = ["H7_ISOLATION_", "h7_isolation_", "H7_iSoLaTiOn_"];

fn cased(s: &str, t: &mut Tape) -> String {
    match t.next() % 3 {
        0 => s.to_ascii_uppercase(),
        1 => s.to_ascii_lowercase(),
        _ => s
            .chars()
            .map(|c| if t.bit() { c.to_ascii_uppercase() } else { c })
            .collect(),
    }
}

/// `m` (no `[limits.rate]`) as environment variables, with the `Origins`
/// key each sets.
fn env_vars(m: &Model, tape: &[u8]) -> Vec<(String, String, String)> {
    let t = &mut Tape::new(tape);
    let mut out = Vec::new();
    let lim = |key: &str, t: &mut Tape| {
        let p = PREFIX_LIMITS[t.below(3)];
        format!("{p}{}", cased(key, t))
    };
    if let Some(h) = m.hot {
        let bare = t.bit();
        let v = match h {
            HotMemory::Auto if bare => "auto".to_string(),
            HotMemory::Auto => "\"auto\"".to_string(),
            HotMemory::Mb(n) => n.to_string(),
        };
        out.push((
            lim("hot_memory_mb", t),
            v,
            "limits.hot_memory_mb".to_string(),
        ));
    }
    for (i, k) in NUMS.iter().enumerate() {
        if let Some(n) = m.nums[i] {
            out.push((lim(k.key, t), n.to_string(), format!("limits.{}", k.key)));
        }
    }
    for (i, k) in ISO_KEYS.iter().enumerate() {
        if let Some(l) = m.iso[i] {
            let p = PREFIX_ISO[t.below(3)];
            let v = match t.next() % 3 {
                0 => l.to_string(),
                1 => format!("\"{l}\""),
                _ => format!("'{l}'"),
            };
            out.push((format!("{p}{}", cased(k, t)), v, format!("isolation.{k}")));
        }
    }
    out
}

#[cfg(unix)]
fn os(bytes: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes)
}

#[cfg(not(unix))]
fn os(bytes: Vec<u8>) -> OsString {
    OsString::from(String::from_utf8_lossy(&bytes).into_owned())
}

fn env_name() -> impl Strategy<Value = OsString> {
    let prefix = prop::sample::select(vec![
        "H7_LIMITS_",
        "h7_limits_",
        "H7_ISOLATION_",
        "H7_iSoLaTiOn_",
        "H7_LIMITS",
        "H7_",
        "",
    ]);
    let suffix = prop_oneof![
        prop::sample::select(
            LIMIT_KEYS
                .iter()
                .chain(ISO_KEYS.iter())
                .map(|k| k.to_string())
                .collect::<Vec<_>>()
        )
        .prop_map(String::into_bytes),
        prop::collection::vec(any::<u8>(), 0..12),
        ".{0,12}".prop_map(String::into_bytes),
    ];
    (prefix, suffix).prop_map(|(p, s)| {
        let mut b = p.as_bytes().to_vec();
        b.extend(s);
        os(b)
    })
}

fn env_value() -> impl Strategy<Value = OsString> {
    prop_oneof![
        prop::sample::select(vec![
            "",
            "0",
            "1",
            "auto",
            "\"auto\"",
            "I0",
            "I2",
            "I4",
            "'I1'",
            "2048",
            "-1",
            "1\nfoo = 2",
            "{ per_minute = 1 }",
            "[1]",
            "18446744073709551615",
        ])
        .prop_map(OsString::from),
        ".{0,24}".prop_map(OsString::from),
        prop::collection::vec(any::<u8>(), 0..24).prop_map(os),
    ]
}

/// Text built from TOML-ish pieces, more likely than random text to get
/// past the parser.
fn tomlish() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "[limits]",
        "[isolation]",
        "[limits.rate]",
        "[[limits]]",
        "limits",
        "isolation",
        "rate",
        "hot_memory_mb",
        "mailbox",
        "warm_threads",
        "default",
        "swarm_workers",
        "max",
        "\"a/b\"",
        "\"/\"",
        "per_minute",
        "burst",
        " = ",
        "=",
        ".",
        ",",
        "{",
        "}",
        "[",
        "]",
        "\"",
        "'",
        "\"auto\"",
        "\"I0\"",
        "\"I2\"",
        "\"I3\"",
        "\"I4\"",
        "0",
        "1",
        "255",
        "256",
        "-1",
        "1000001",
        "4294967296",
        "9223372036854775807",
        "18446744073709551615",
        "1.5",
        "true",
        "1979-05-27",
        "#",
        "\n",
        "\r\n",
        " ",
    ]);
    prop::collection::vec(piece, 0..48).prop_map(|v| v.concat())
}

// ---------------------------------------------------------------------------
// The properties

proptest! {
    /// (1) Every valid file loads to the modelled values, and each key's
    /// origin is the layer when set and the default otherwise.
    #[test]
    fn valid_files_load_to_the_model((ram, m) in host_and_model(), tape in tape()) {
        let (text, _) = render(&m, None, &tape);
        let host = Host { total_ram_mb: ram };
        let c = no_panic(&text, || load(P, &text, host))?;
        let c = match c {
            Ok(c) => c,
            Err(e) => return Err(TestCaseError::fail(format!("{}\n--- text ---\n{text}", chain(&e)))),
        };
        prop_assert_eq!(got(&c), want(&m, ram), "text:\n{}", text);
        let set = m.set_keys();
        for key in all_keys(&m.rate) {
            let want_at = if set.contains(&key) { Source::Inline(P) } else { Source::Default };
            prop_assert_eq!(c.origin(&key), want_at, "{} in\n{}", key, text);
        }
        for (k, v) in &m.rate {
            let (a, model) = k.split_once('/').unwrap();
            prop_assert_eq!(c.limits().rate().get(a, model), Some(v.resolved()));
        }
        prop_assert_eq!(c.limits().rate().len(), m.rate.len());
        prop_assert_eq!(c.limits().rate().is_empty(), m.rate.is_empty());
    }

    /// (2) A valid file with one fault is `h7/config_invalid`, names the
    /// layer, says what to do, and is the error the fault should give. TOML
    /// and shape errors carry the fault's line.
    #[test]
    fn one_fault_is_the_right_coded_error(
        (ram, m) in host_and_model(),
        f in fault(),
        tape in tape(),
    ) {
        let mut m = m;
        let (inj, want_err) = apply(&f, &mut m, ram);
        let (text, line) = render(&m, Some(&inj), &tape);
        let line = line.expect("the fault is in the text");
        let host = Host { total_ram_mb: ram };
        let e = match no_panic(&text, || load(FAULT, &text, host))? {
            Ok(_) => return Err(TestCaseError::fail(format!("loaded, want {want_err:?}\n--- text ---\n{text}"))),
            Err(e) => e,
        };
        let ctx = format!("want {want_err:?}, got {}\n--- line {line} ---\n{text}", chain(&e));
        prop_assert_eq!(e.code(), CONFIG_INVALID);
        prop_assert!(!e.next_step().trim().is_empty(), "{}", ctx);
        prop_assert!(e.to_string().contains(FAULT), "Display names the layer: {}", ctx);
        let me = Source::Inline(FAULT);
        let mut needs_line = false;
        match (&want_err, &e) {
            (WantErr::Toml, ConfigError::Toml { at, .. })
            | (WantErr::TomlOrShape, ConfigError::Toml { at, .. }) => {
                prop_assert_eq!(at, &me);
                needs_line = true;
            }
            (WantErr::Shape(s), ConfigError::Shape { at, section, .. }) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!(section, s, "{}", ctx);
                needs_line = true;
            }
            (WantErr::TomlOrShape, ConfigError::Shape { at, .. }) => {
                prop_assert_eq!(at, &me);
                needs_line = true;
            }
            (WantErr::NotATable(s), ConfigError::NotATable { at, section }) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!(section, s, "{}", ctx);
            }
            (WantErr::Range(k, v), ConfigError::Range { at, key, value, min, max }) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!((key, value), (k, v), "{}", ctx);
                prop_assert!(!(min..=max).contains(&value), "{}", ctx);
            }
            (WantErr::Rate(k), ConfigError::Rate { at, key, problem }) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!(key, k, "{}", ctx);
                prop_assert!(!problem.is_empty());
            }
            (
                WantErr::AboveMax { key: k, level: l, max: mx },
                ConfigError::AboveMax { at, key, level, max, max_at },
            ) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!(max_at, &me);
                prop_assert_eq!((key, level, max), (k, l, mx), "{}", ctx);
            }
            (
                WantErr::Unenforceable { key: k, level: l },
                ConfigError::Unenforceable { at, key, level },
            ) => {
                prop_assert_eq!(at, &me);
                prop_assert_eq!((key, level), (k, l), "{}", ctx);
            }
            _ => return Err(TestCaseError::fail(format!("wrong error: {ctx}"))),
        }
        if needs_line {
            prop_assert!(mentions_line(&chain(&e), line), "the error must name line {}: {}", line, ctx);
        }
    }

    /// (3a) Any text: never a panic; every error is `h7/config_invalid`.
    #[test]
    fn any_text_never_panics(text in any::<String>(), ram in host_ram()) {
        let r = no_panic(&text, || load("fuzz", &text, Host { total_ram_mb: ram }))?;
        if let Err(e) = r {
            prop_assert_eq!(e.code(), CONFIG_INVALID);
            prop_assert!(!e.next_step().is_empty());
        }
    }

    /// (3b) Any bytes, read as lossy UTF-8.
    #[test]
    fn any_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..512), ram in host_ram()) {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let r = no_panic(&text, || load("fuzz", &text, Host { total_ram_mb: ram }))?;
        if let Err(e) = r {
            prop_assert_eq!(e.code(), CONFIG_INVALID);
        }
    }

    /// (3c) TOML-like fragments, which reach past the parser more often.
    #[test]
    fn toml_fragments_never_panic(text in tomlish(), ram in host_ram()) {
        let r = no_panic(&text, || load("fuzz", &text, Host { total_ram_mb: ram }))?;
        if let Err(e) = r {
            prop_assert_eq!(e.code(), CONFIG_INVALID);
            prop_assert!(!e.next_step().is_empty());
        }
    }

    /// (3d) Any variables, text or not, through `Layer::env` and
    /// `from_layers`.
    #[test]
    fn any_env_vars_never_panic(
        vars in prop::collection::vec((env_name(), env_value()), 0..6),
        ram in host_ram(),
    ) {
        let what = format!("{vars:?}");
        let r = no_panic(&what, || -> Result<Config, ConfigError> {
            let layers = Layer::env(vars)?;
            Config::from_layers(&layers, Host { total_ram_mb: ram })
        })?;
        if let Err(e) = r {
            prop_assert_eq!(e.code(), CONFIG_INVALID);
            prop_assert!(!e.next_step().is_empty());
        }
    }

    /// (4) 2 to 4 valid layers (inline TOML or environment variables): each
    /// key has the last value set, and `origin` names that layer. Merged
    /// isolation above `max` is refused, naming both layers.
    #[test]
    fn later_layers_win_key_by_key(
        (ram, layers) in host_ram().prop_flat_map(|ram| (
            Just(ram),
            prop::collection::vec(
                (model(ram), prop_oneof![Just(Kind::Inline), Just(Kind::Env)], tape()),
                2..=4,
            ),
        )),
    ) {
        let host = Host { total_ram_mb: ram };
        let mut merged = Model::default();
        let mut origins: BTreeMap<String, Source> = BTreeMap::new();
        let mut built = Vec::new();
        let mut texts = String::new();
        for (i, (m, kind, tape)) in layers.into_iter().enumerate() {
            let mut m = m;
            match kind {
                Kind::Inline => {
                    let (text, _) = render(&m, None, &tape);
                    for key in m.set_keys() {
                        origins.insert(key, Source::Inline(NAMES[i]));
                    }
                    built.push(Layer::inline(NAMES[i], &text).unwrap());
                    texts.push_str(&format!("--- {} ---\n{text}\n", NAMES[i]));
                }
                Kind::Env => {
                    m.rate.clear();
                    let vars = env_vars(&m, &tape);
                    for (name, _, key) in &vars {
                        origins.insert(key.clone(), Source::Env(name.clone()));
                    }
                    texts.push_str(&format!("--- env {i} ---\n{vars:?}\n"));
                    let os_vars = vars.into_iter().map(|(n, v, _)| (OsString::from(n), OsString::from(v)));
                    built.extend(Layer::env(os_vars).unwrap());
                }
            }
            merged.merge(&m);
        }
        let r = no_panic(&texts, || Config::from_layers(&built, host))?;
        let at = |key: &str| origins.get(key).cloned().unwrap_or(Source::Default);
        match (model_iso(&merged), r) {
            (Ok(_), Ok(c)) => {
                prop_assert_eq!(got(&c), want(&merged, ram), "{}", texts);
                for key in all_keys(&merged.rate) {
                    prop_assert_eq!(c.origin(&key), at(&key), "{} in\n{}", key, texts);
                }
            }
            (Err((i, l, mx)), Err(e)) => {
                let ConfigError::AboveMax { at: a, key, level, max, max_at } = &e else {
                    return Err(TestCaseError::fail(format!("want AboveMax, got {}\n{texts}", chain(&e))));
                };
                prop_assert_eq!((*key, *level, *max), (ISO_KEYS[i], l, mx), "{}", texts);
                prop_assert_eq!(a, &at(&format!("isolation.{}", ISO_KEYS[i])));
                prop_assert_eq!(max_at, &at("isolation.max"));
                let shown = e.to_string();
                prop_assert!(shown.contains(&a.to_string()) && shown.contains(&max_at.to_string()), "{}", shown);
                prop_assert_eq!(e.code(), CONFIG_INVALID);
            }
            (w, r) => {
                let r = r.map_err(|e| chain(&e)).map(|c| got(&c));
                return Err(TestCaseError::fail(format!("model {w:?}, got {r:?}\n{texts}")));
            }
        }
    }

    /// (5b) `"auto"` on any host.
    #[test]
    fn hot_memory_on_any_host(ram in any::<u64>()) {
        check_hot(ram)?;
    }
}

// ---------------------------------------------------------------------------
// (5) hot_memory_mb

/// `"auto"` and a set of numbers on a host with `ram` MB.
fn check_hot(ram: u64) -> Result<(), TestCaseError> {
    let host = Host { total_ram_mb: ram };
    let auto = model_auto(ram);
    prop_assert_eq!(no_panic("auto", || host.auto_hot_memory_mb())?, auto);
    for text in ["", "[limits]\nhot_memory_mb = \"auto\""] {
        let c = no_panic(text, || load(P, text, host))?.unwrap();
        let l = c.limits();
        prop_assert_eq!(l.hot_memory, HotMemory::Auto);
        prop_assert_eq!(l.hot_memory_mb, auto, "ram {}", ram);
        let bytes = no_panic("bytes", || l.hot_memory_bytes())?;
        // Saturates on absurd hosts (see `hot_memory_bytes_saturates`),
        // never wraps.
        prop_assert_eq!(bytes, auto.saturating_mul(1 << 20));
        prop_assert!(bytes >= auto);
    }
    let mut numbers = vec![
        0,
        1,
        255,
        256,
        257,
        ram.saturating_sub(1),
        ram,
        ram.saturating_add(1),
        auto,
        I64_MAX,
    ];
    numbers.retain(|n| *n <= I64_MAX);
    for n in numbers {
        let text = format!("[limits]\nhot_memory_mb = {n}");
        let r = no_panic(&text, || load(P, &text, host))?;
        let ok = n >= HOT_MIN && (ram == 0 || n <= ram.max(HOT_MIN));
        match r {
            Ok(c) => {
                prop_assert!(ok, "{} MB accepted on a {} MB host", n, ram);
                prop_assert_eq!(c.limits().hot_memory, HotMemory::Mb(n));
                prop_assert_eq!(c.limits().hot_memory_mb, n);
                prop_assert_eq!(c.limits().hot_memory_bytes(), n.saturating_mul(1 << 20));
                prop_assert_eq!(c.origin("limits.hot_memory_mb"), Source::Inline(P));
            }
            Err(ConfigError::Range {
                at,
                key,
                value,
                min,
                max,
            }) => {
                prop_assert!(!ok, "{} MB refused on a {} MB host", n, ram);
                prop_assert_eq!(at, Source::Inline(P));
                prop_assert_eq!((key, value, min), ("hot_memory_mb", n, HOT_MIN));
                prop_assert_eq!(max, model_hot_max(ram));
            }
            Err(e) => return Err(TestCaseError::fail(format!("{n} on {ram}: {}", chain(&e)))),
        }
    }
    Ok(())
}

#[test]
fn hot_memory_on_edge_hosts() {
    for ram in [
        0,
        1,
        255,
        256,
        639,
        640,
        641,
        u64::MAX / 100,
        u64::MAX / 40,
        u64::MAX / 40 + 1,
        I64_MAX,
        u64::MAX,
    ] {
        check_hot(ram).unwrap_or_else(|e| panic!("ram {ram}: {e}"));
    }
}

#[test]
fn auto_hot_memory_edges_are_exact() {
    let auto = |ram| Host { total_ram_mb: ram }.auto_hot_memory_mb();
    assert_eq!(auto(0), 2048);
    assert_eq!(auto(1), 256);
    assert_eq!(auto(639), 256); // 255.6 rounds down, then the floor
    assert_eq!(auto(640), 256);
    assert_eq!(auto(641), 256);
    assert_eq!(auto(643), 257);
    assert_eq!(auto(16_384), 6_553);
}

/// Documents a limit: on hosts no machine has (over about 2^44 MB of
/// RAM), `ram * 40` and then MB to bytes saturate at `u64::MAX` instead of
/// wrapping.
#[test]
fn hot_memory_bytes_saturates() {
    let host = Host {
        total_ram_mb: u64::MAX,
    };
    assert_eq!(host.auto_hot_memory_mb(), u64::MAX / 100);
    let c = load(P, "", host).unwrap();
    assert_eq!(c.limits().hot_memory_bytes(), u64::MAX);
    let c = load(
        P,
        "[limits]\nhot_memory_mb = 9223372036854775807",
        Host { total_ram_mb: 0 },
    )
    .unwrap();
    assert_eq!(c.limits().hot_memory_bytes(), u64::MAX);
}

// ---------------------------------------------------------------------------
// Self checks for the generators

#[test]
fn the_renderer_marks_the_fault_line() {
    let m = Model {
        nums: [Some(1), None, None, None, None, None, None, None],
        ..Model::default()
    };
    let inj = Injected {
        place: Place::Limits,
        line: "mailbox = 0".to_string(),
    };
    let (text, line) = render(&m, Some(&inj), &[]);
    let n = line.unwrap();
    assert_eq!(
        text.lines().nth(n - 1).map(str::trim),
        Some("mailbox = 0"),
        "{text}"
    );
}

#[test]
fn a_syntax_error_names_its_line() {
    // The baseline the property relies on: the parser reports the line.
    let e = load(
        FAULT,
        "[limits]\nmailbox = 3\nbroken = \"open\n",
        Host { total_ram_mb: 0 },
    )
    .unwrap_err();
    assert!(matches!(e, ConfigError::Toml { .. }), "{e:?}");
    assert!(mentions_line(&chain(&e), 3), "{}", chain(&e));
}

/// Regression: a bad key or type in `[limits]` or `[isolation]` was found
/// in the parsed table, which has no positions, so the error named no line
/// (found by `one_fault_is_the_right_coded_error`).
#[test]
fn a_shape_error_names_its_line() {
    let host = Host { total_ram_mb: 0 };
    for (text, line) in [
        ("[limits]\nmailbox = 3\nmailboxes = 3\n", 3),
        ("# c\n[isolation]\n\ndefault = \"I9\"", 4),
        ("[ui]\nx = 1\n[limits]\nhot_memory_mb = \"lots\"", 4),
        ("[limits]\nrate = 5\n[isolation]\nmax = \"I1\"", 2),
    ] {
        let e = load(FAULT, text, host).unwrap_err();
        assert!(matches!(e, ConfigError::Shape { .. }), "{e:?}");
        assert!(mentions_line(&chain(&e), line), "{text:?}: {}", chain(&e));
    }
    let home = tempfile::tempdir().unwrap();
    let path = h7_config::config_path(home.path());
    std::fs::write(&path, "[limits]\n\n  warm_threads = -1\n").unwrap();
    let e = Layer::file(&path).unwrap_err();
    assert!(
        matches!(&e, ConfigError::Shape { at: Source::File(p), section: "limits", .. } if *p == path),
        "{e:?}"
    );
    assert!(mentions_line(&chain(&e), 3), "{}", chain(&e));
}
