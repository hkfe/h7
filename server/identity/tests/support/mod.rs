//! Shared by the identity tests: proptest strategies, the case count, and
//! a reference model of grant attenuation written from the spec (not from
//! `limits.rs`), one check per frozen fact.
#![allow(dead_code)]

use std::collections::BTreeSet;

use h7_identity::{ALL_LEVELS, Level, Limits, Tools, WorkspaceScope};
use h7_kernel::WorkspaceRef;
use proptest::prelude::*;

pub const OWNER: &str = "you";

/// Property case count: `PROPTEST_CASES` when set (the nightly job sets
/// it high), else `n`.
pub fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

pub fn arb_isolation() -> impl Strategy<Value = Level> {
    prop::sample::select(ALL_LEVELS.to_vec())
}

pub fn arb_tools() -> impl Strategy<Value = Tools> {
    prop_oneof![
        Just(Tools::All),
        prop::collection::btree_set(
            prop::sample::select(vec!["Read", "Write", "Bash", "Grep", "WebFetch"])
                .prop_map(String::from),
            0..5
        )
        .prop_map(Tools::Only),
    ]
}

pub fn arb_workspace() -> impl Strategy<Value = Option<WorkspaceScope>> {
    prop_oneof![
        Just(None),
        (
            prop::sample::select(vec![
                "ws://you/laptop/h7",
                "ws://you/laptop/h7@3",
                "ws://you/laptop/h7@4",
                "ws://you/laptop/other",
            ]),
            prop::collection::vec(prop::sample::select(vec!["a", "b"]), 0..3),
            any::<bool>(),
        )
            .prop_map(|(handle, subdir, read_only)| Some(WorkspaceScope {
                handle: handle.parse().unwrap(),
                subdir: subdir.into_iter().map(String::from).collect(),
                read_only,
            })),
    ]
}

pub fn arb_limits() -> impl Strategy<Value = Limits> {
    (
        arb_tools(),
        arb_workspace(),
        prop::option::of(0u64..1_000_000),
        prop::option::of(0u64..1_000_000),
        prop::option::of(0u32..16),
        arb_isolation(),
        1_000u64..4_000_000_000,
    )
        .prop_map(
            |(
                tools,
                workspace,
                token_budget,
                wall_budget_ms,
                concurrency,
                isolation,
                expires_at,
            )| {
                Limits {
                    owner: OWNER.to_owned(),
                    tools,
                    workspace,
                    token_budget,
                    wall_budget_ms,
                    concurrency,
                    isolation,
                    expires_at,
                }
            },
        )
}

// ---------------------------------------------------------------------
// Reference model: one check per frozen fact, from the spec
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact {
    Owner,
    Tools,
    /// Some workspace versus none (none means no file access).
    Workspace,
    /// The workspace itself: owner, node and name of the handle.
    Handle,
    /// The `@rev` of the handle: a pinned rev is within the live one.
    Rev,
    Subdir,
    ReadOnly,
    TokenBudget,
    WallBudget,
    Concurrency,
    Isolation,
    Expiry,
}

pub const FACTS: [Fact; 12] = [
    Fact::Owner,
    Fact::Tools,
    Fact::Workspace,
    Fact::Handle,
    Fact::Rev,
    Fact::Subdir,
    Fact::ReadOnly,
    Fact::TokenBudget,
    Fact::WallBudget,
    Fact::Concurrency,
    Fact::Isolation,
    Fact::Expiry,
];

/// Strictness by name, from the spec: I0 trusted (loosest) to I4 remote
/// (strictest). Deliberately not `Ord` and not `Level::level`.
pub fn rank(l: Level) -> u8 {
    match l {
        Level::I0 => 0,
        Level::I1 => 1,
        Level::I2 => 2,
        Level::I3 => 3,
        Level::I4 => 4,
    }
}

/// `None` is unlimited: anything fits under it, and it fits under nothing
/// but itself.
fn budget_within<T: PartialOrd>(c: Option<T>, p: Option<T>) -> bool {
    match (c, p) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(c), Some(p)) => c <= p,
    }
}

/// `*` covers every tool but the named-only ones; `AllAnd` adds some back.
fn tools_within(c: &Tools, p: &Tools) -> bool {
    let named_only = |t: &String| h7_identity::NAMED_ONLY_TOOLS.contains(&t.as_str());
    match (c, p) {
        (Tools::Only(c), Tools::All) => !c.iter().any(named_only),
        (Tools::Only(c), Tools::AllAnd(x)) => c.iter().all(|t| !named_only(t) || x.contains(t)),
        (Tools::Only(c), Tools::Only(p)) => c.iter().all(|t| p.contains(t)),
        (Tools::All, Tools::All | Tools::AllAnd(_)) => true,
        (Tools::AllAnd(c), Tools::All) => c.is_empty(),
        (Tools::AllAnd(c), Tools::AllAnd(p)) => c.iter().all(|t| p.contains(t)),
        (Tools::All | Tools::AllAnd(_), Tools::Only(_)) => false,
    }
}

/// Whether the child's `fact` is at most the parent's. Facts that live
/// inside the workspace hold vacuously when either side has none (the
/// presence fact covers that case).
pub fn fact_within(f: Fact, c: &Limits, p: &Limits) -> bool {
    let both = match (&c.workspace, &p.workspace) {
        (Some(c), Some(p)) => Some((c, p)),
        _ => None,
    };
    match f {
        Fact::Owner => c.owner == p.owner,
        Fact::Tools => tools_within(&c.tools, &p.tools),
        Fact::Workspace => !(c.workspace.is_some() && p.workspace.is_none()),
        Fact::Handle => both.is_none_or(|(c, p)| {
            c.handle.owner() == p.handle.owner()
                && c.handle.node() == p.handle.node()
                && c.handle.name() == p.handle.name()
        }),
        Fact::Rev => both.is_none_or(|(c, p)| match p.handle.rev() {
            None => true,
            Some(r) => c.handle.rev() == Some(r),
        }),
        Fact::Subdir => both.is_none_or(|(c, p)| {
            c.subdir.len() >= p.subdir.len() && c.subdir.iter().zip(&p.subdir).all(|(a, b)| a == b)
        }),
        Fact::ReadOnly => both.is_none_or(|(c, p)| c.read_only || !p.read_only),
        Fact::TokenBudget => budget_within(c.token_budget, p.token_budget),
        Fact::WallBudget => budget_within(c.wall_budget_ms, p.wall_budget_ms),
        Fact::Concurrency => budget_within(c.concurrency, p.concurrency),
        Fact::Isolation => rank(c.isolation) >= rank(p.isolation),
        Fact::Expiry => c.expires_at <= p.expires_at,
    }
}

/// The facts on which the child is wider than the parent.
pub fn wider_facts(c: &Limits, p: &Limits) -> Vec<Fact> {
    FACTS
        .into_iter()
        .filter(|f| !fact_within(*f, c, p))
        .collect()
}

// ---------------------------------------------------------------------
// Wide generators: other owners, nodes, revs, deeper folders, boundary
// numbers
// ---------------------------------------------------------------------

const TOOL_POOL: [&str; 7] = [
    "Read",
    "Write",
    "Bash",
    "Grep",
    "WebFetch",
    "Edit",
    "mcp__x__y",
];
const HANDLES: [&str; 9] = [
    "ws://you/laptop/h7",
    "ws://you/laptop/h7@3",
    "ws://you/laptop/h7@4",
    "ws://you/laptop/h7@abc",
    "ws://you/laptop/other",
    "ws://you/desk/h7",
    "ws://you/desk/h7@3",
    "ws://mallory/laptop/h7",
    "ws://mallory/laptop/h7@3",
];
const SEGS: [&str; 3] = ["a", "b", "c"];
const OWNERS: [&str; 2] = [OWNER, "mallory"];

fn arb_tools_wide() -> impl Strategy<Value = Tools> {
    prop_oneof![
        1 => Just(Tools::All),
        3 => any::<u8>().prop_map(|bits| Tools::Only(
            TOOL_POOL
                .iter()
                .enumerate()
                .filter(|(i, _)| (bits >> i) & 1 == 1)
                .map(|(_, t)| (*t).to_owned())
                .collect(),
        )),
    ]
}

fn ws(handle: &str, subdir: Vec<String>, read_only: bool) -> WorkspaceScope {
    WorkspaceScope {
        handle: handle.parse().unwrap(),
        subdir,
        read_only,
    }
}

fn arb_scope() -> impl Strategy<Value = WorkspaceScope> {
    (
        prop::sample::select(HANDLES.to_vec()),
        prop::collection::vec(
            prop::sample::select(SEGS.to_vec()).prop_map(String::from),
            0..4,
        ),
        any::<bool>(),
    )
        .prop_map(|(h, s, ro)| ws(h, s, ro))
}

fn arb_u64_budget() -> impl Strategy<Value = Option<u64>> {
    prop::option::weighted(
        0.75,
        prop_oneof![
            Just(0u64),
            Just(1u64),
            0u64..1_000,
            Just(i64::MAX.unsigned_abs()),
            Just(u64::MAX),
            any::<u64>(),
        ],
    )
}

fn arb_concurrency() -> impl Strategy<Value = Option<u32>> {
    prop::option::weighted(
        0.75,
        prop_oneof![
            Just(0u32),
            Just(1u32),
            0u32..16,
            Just(u32::MAX),
            any::<u32>()
        ],
    )
}

fn arb_expiry() -> impl Strategy<Value = u64> {
    prop_oneof![
        Just(0u64),
        0u64..10_000,
        1_000u64..4_000_000_000,
        Just(i64::MAX.unsigned_abs()),
        Just(u64::MAX),
    ]
}

/// Limits over more owners, handles, folders and boundary numbers than
/// `arb_limits`.
pub fn arb_limits_wide() -> impl Strategy<Value = Limits> {
    (
        prop::sample::select(OWNERS.to_vec()),
        arb_tools_wide(),
        prop::option::weighted(0.8, arb_scope()),
        arb_u64_budget(),
        arb_u64_budget(),
        arb_concurrency(),
        prop::sample::select(ALL_LEVELS.to_vec()),
        arb_expiry(),
    )
        .prop_map(
            |(
                owner,
                tools,
                workspace,
                token_budget,
                wall_budget_ms,
                concurrency,
                isolation,
                expires_at,
            )| {
                Limits {
                    owner: owner.to_owned(),
                    tools,
                    workspace,
                    token_budget,
                    wall_budget_ms,
                    concurrency,
                    isolation,
                    expires_at,
                }
            },
        )
}

/// How the child's value of one fact is picked.
#[derive(Clone, Copy, Debug)]
enum Pick {
    Same,
    Raw,
    Narrower,
    Wider,
}

fn arb_pick() -> impl Strategy<Value = Pick> {
    prop_oneof![
        3 => Just(Pick::Same),
        1 => Just(Pick::Raw),
        3 => Just(Pick::Narrower),
        2 => Just(Pick::Wider),
    ]
}

/// A parent and a child built from it fact by fact, so `is_within` is
/// true often enough to test both sides of the equivalence.
pub fn arb_pair() -> impl Strategy<Value = (Limits, Limits)> {
    (
        arb_limits_wide(),
        arb_limits_wide(),
        prop::collection::vec(arb_pick(), FACTS.len()),
        any::<u64>(),
    )
        .prop_map(|(parent, raw, picks, seed)| {
            let mut child = parent.clone();
            for (i, (f, pick)) in FACTS.iter().zip(picks).enumerate() {
                let r = seed.rotate_left(i as u32 * 5);
                match pick {
                    Pick::Same => {}
                    Pick::Raw => copy_fact(*f, &mut child, &raw),
                    Pick::Narrower => narrow_fact(*f, &mut child, &parent, r),
                    Pick::Wider => {
                        widen_fact(*f, &mut child, &parent, r);
                    }
                }
            }
            (parent, child)
        })
}

fn copy_fact(f: Fact, c: &mut Limits, raw: &Limits) {
    match f {
        Fact::Owner => c.owner = raw.owner.clone(),
        Fact::Tools => c.tools = raw.tools.clone(),
        Fact::Workspace => c.workspace = raw.workspace.clone(),
        Fact::Handle | Fact::Rev => {
            if let (Some(cw), Some(rw)) = (&mut c.workspace, &raw.workspace) {
                cw.handle = rw.handle.clone();
            }
        }
        Fact::Subdir => {
            if let (Some(cw), Some(rw)) = (&mut c.workspace, &raw.workspace) {
                cw.subdir = rw.subdir.clone();
            }
        }
        Fact::ReadOnly => {
            if let (Some(cw), Some(rw)) = (&mut c.workspace, &raw.workspace) {
                cw.read_only = rw.read_only;
            }
        }
        Fact::TokenBudget => c.token_budget = raw.token_budget,
        Fact::WallBudget => c.wall_budget_ms = raw.wall_budget_ms,
        Fact::Concurrency => c.concurrency = raw.concurrency,
        Fact::Isolation => c.isolation = raw.isolation,
        Fact::Expiry => c.expires_at = raw.expires_at,
    }
}

fn narrow_u64(p: Option<u64>, r: u64) -> Option<u64> {
    match p {
        None => Some(r % 1_000_000),
        Some(0) => Some(0),
        Some(u64::MAX) => Some(r),
        Some(n) => Some(r % (n + 1)),
    }
}

fn narrow_u32(p: Option<u32>, r: u64) -> Option<u32> {
    narrow_u64(p.map(u64::from), r).map(|n| u32::try_from(n).unwrap())
}

/// Sets the child's `f` to something at most the parent's (equal when
/// the parent's value is already the narrowest).
pub fn narrow_fact(f: Fact, c: &mut Limits, p: &Limits, r: u64) {
    match f {
        Fact::Owner => c.owner = p.owner.clone(),
        Fact::Tools => {
            let all: BTreeSet<String> = match &p.tools {
                Tools::All => TOOL_POOL.iter().map(|s| (*s).to_owned()).collect(),
                Tools::AllAnd(x) => TOOL_POOL
                    .iter()
                    .map(|s| (*s).to_owned())
                    .chain(x.iter().cloned())
                    .collect(),
                Tools::Only(s) => s.clone(),
            };
            let keep = all
                .into_iter()
                .enumerate()
                .filter(|(i, _)| (r >> i) & 1 == 1)
                .map(|(_, t)| t)
                .collect();
            c.tools = Tools::Only(keep);
        }
        Fact::Workspace => c.workspace = None,
        Fact::Handle => {
            if let (Some(cw), Some(pw)) = (&mut c.workspace, &p.workspace) {
                cw.handle = pw.handle.clone();
            }
        }
        Fact::Rev => {
            if let (Some(cw), Some(pw)) = (&mut c.workspace, &p.workspace) {
                cw.handle = match pw.handle.rev() {
                    None => pw
                        .handle
                        .at_rev(["3", "9", "abc"][(r % 3) as usize])
                        .unwrap(),
                    Some(_) => pw.handle.clone(),
                };
            }
        }
        Fact::Subdir => {
            if let (Some(cw), Some(pw)) = (&mut c.workspace, &p.workspace) {
                let mut s = pw.subdir.clone();
                for i in 0..(r % 3) {
                    s.push(SEGS[((r >> (8 + i)) % 3) as usize].to_owned());
                }
                cw.subdir = s;
            }
        }
        Fact::ReadOnly => {
            if let (Some(cw), Some(pw)) = (&mut c.workspace, &p.workspace) {
                cw.read_only = pw.read_only || r & 1 == 1;
            }
        }
        Fact::TokenBudget => c.token_budget = narrow_u64(p.token_budget, r),
        Fact::WallBudget => c.wall_budget_ms = narrow_u64(p.wall_budget_ms, r),
        Fact::Concurrency => c.concurrency = narrow_u32(p.concurrency, r),
        Fact::Isolation => {
            let lo = rank(p.isolation);
            let pick = lo + (r % u64::from(5 - lo)) as u8;
            c.isolation = Level::from_level(pick).unwrap();
        }
        Fact::Expiry => {
            c.expires_at = match p.expires_at {
                u64::MAX => r,
                n => r % (n + 1),
            }
        }
    }
}

/// Sets the child's `f` to something wider than (or not within) the
/// parent's. Returns false when the parent's value is already the widest
/// and nothing changed.
pub fn widen_fact(f: Fact, c: &mut Limits, p: &Limits, r: u64) -> bool {
    match f {
        Fact::Owner => {
            c.owner = if p.owner == OWNER {
                "mallory".into()
            } else {
                OWNER.into()
            };
            true
        }
        Fact::Tools => match &p.tools {
            Tools::All | Tools::AllAnd(_) => false,
            Tools::Only(s) => {
                let missing: Vec<&str> = TOOL_POOL
                    .iter()
                    .copied()
                    .filter(|t| !s.contains(*t))
                    .collect();
                if missing.is_empty() || r & 1 == 0 {
                    c.tools = Tools::All;
                } else {
                    let mut more = s.clone();
                    more.insert(missing[(r as usize >> 1) % missing.len()].to_owned());
                    c.tools = Tools::Only(more);
                }
                true
            }
        },
        Fact::Workspace => match &p.workspace {
            Some(_) => false,
            None => {
                c.workspace = Some(ws(
                    HANDLES[(r % HANDLES.len() as u64) as usize],
                    vec![],
                    false,
                ));
                true
            }
        },
        Fact::Handle => match (&mut c.workspace, &p.workspace) {
            (Some(cw), Some(pw)) => {
                let h = &pw.handle;
                let other = if r & 1 == 0 {
                    WorkspaceRef::new(h.owner(), h.node(), &format!("{}x", h.name()), h.rev())
                } else {
                    WorkspaceRef::new(h.owner(), &format!("{}x", h.node()), h.name(), h.rev())
                };
                cw.handle = other.unwrap();
                true
            }
            _ => false,
        },
        Fact::Rev => match (&mut c.workspace, &p.workspace) {
            (Some(cw), Some(pw)) => match pw.handle.rev() {
                None => false,
                Some(rev) => {
                    cw.handle = if r & 1 == 0 {
                        pw.handle.latest()
                    } else {
                        pw.handle.at_rev(&format!("{rev}x")).unwrap()
                    };
                    true
                }
            },
            _ => false,
        },
        Fact::Subdir => match (&mut c.workspace, &p.workspace) {
            (Some(cw), Some(pw)) if !pw.subdir.is_empty() => {
                let mut s = pw.subdir.clone();
                if r & 1 == 0 {
                    s.pop();
                } else {
                    let last = s.len() - 1;
                    s[last] = format!("{}x", s[last]);
                }
                cw.subdir = s;
                true
            }
            _ => false,
        },
        Fact::ReadOnly => match (&mut c.workspace, &p.workspace) {
            (Some(cw), Some(pw)) if pw.read_only => {
                cw.read_only = false;
                true
            }
            _ => false,
        },
        Fact::TokenBudget => widen_u64(&mut c.token_budget, p.token_budget, r),
        Fact::WallBudget => widen_u64(&mut c.wall_budget_ms, p.wall_budget_ms, r),
        Fact::Concurrency => match p.concurrency {
            None => false,
            Some(n) => {
                c.concurrency = if r & 1 == 0 || n == u32::MAX {
                    None
                } else {
                    Some(n + 1)
                };
                true
            }
        },
        Fact::Isolation => {
            let hi = rank(p.isolation);
            if hi == 0 {
                return false;
            }
            c.isolation = Level::from_level((r % u64::from(hi)) as u8).unwrap();
            true
        }
        Fact::Expiry => {
            if p.expires_at == u64::MAX {
                return false;
            }
            c.expires_at = p.expires_at + 1 + r % (u64::MAX - p.expires_at);
            true
        }
    }
}

fn widen_u64(c: &mut Option<u64>, p: Option<u64>, r: u64) -> bool {
    match p {
        None => false,
        Some(n) => {
            *c = if r & 1 == 0 || n == u64::MAX {
                None
            } else {
                Some(n + 1)
            };
            true
        }
    }
}
