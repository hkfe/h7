//! Security track, item attenuation-props: grant limits can only narrow.
//!
//! Part A checks `Limits::meet` and `Limits::is_within` one frozen fact at
//! a time against a reference written here from the spec, not from
//! `limits.rs`: owner, tools, workspace presence, handle, pinned revision,
//! subdir, read-only, token budget, wall budget, concurrency, isolation
//! level and expiry. `is_within` must be exactly the AND of the per-fact
//! checks, so it can never pass while one fact is wider. The reference
//! ranks isolation levels by name (I0 loosest, I4 strictest) and treats a
//! missing budget as unlimited, so an ordering bug in `h7_config` or a
//! flipped `None` rule shows up here.
//!
//! Case counts follow `PROPTEST_CASES` (default 2048); the deep run uses
//! `PROPTEST_CASES=200000`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_identity::{ALL_LEVELS, Level, Limits, Tools, WorkspaceScope};
use h7_kernel::WorkspaceRef;
use proptest::prelude::*;
use std::collections::BTreeSet;
use support::{OWNER, arb_limits};

// ---------------------------------------------------------------------
// Case count
// ---------------------------------------------------------------------

fn config() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2048);
    ProptestConfig {
        cases,
        max_shrink_iters: 4096,
        ..ProptestConfig::default()
    }
}

// ---------------------------------------------------------------------
// Reference: one check per frozen fact, written from the spec
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fact {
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

const FACTS: [Fact; 12] = [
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

/// Strictness by name, from spec 8: I0 trusted (loosest) to I4 remote
/// (strictest). Deliberately not `Ord` and not `Level::level`.
fn rank(l: Level) -> u8 {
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

fn tools_within(c: &Tools, p: &Tools) -> bool {
    match (c, p) {
        (_, Tools::All) => true,
        (Tools::All, Tools::Only(_)) => false,
        (Tools::Only(c), Tools::Only(p)) => c.iter().all(|t| p.contains(t)),
    }
}

/// Whether the child's `fact` is at most the parent's. Facts that live
/// inside the workspace hold vacuously when either side has none (the
/// presence fact covers that case).
fn fact_within(f: Fact, c: &Limits, p: &Limits) -> bool {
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

fn wider_facts(c: &Limits, p: &Limits) -> Vec<Fact> {
    FACTS
        .into_iter()
        .filter(|f| !fact_within(*f, c, p))
        .collect()
}

// ---------------------------------------------------------------------
// Generators (wider than support::arb_limits: other owners, nodes, revs,
// deeper folders, boundary numbers)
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

fn arb_limits_wide() -> impl Strategy<Value = Limits> {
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
fn arb_pair() -> impl Strategy<Value = (Limits, Limits)> {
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
fn narrow_fact(f: Fact, c: &mut Limits, p: &Limits, r: u64) {
    match f {
        Fact::Owner => c.owner = p.owner.clone(),
        Fact::Tools => {
            let all: BTreeSet<String> = match &p.tools {
                Tools::All => TOOL_POOL.iter().map(|s| (*s).to_owned()).collect(),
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
fn widen_fact(f: Fact, c: &mut Limits, p: &Limits, r: u64) -> bool {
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
            Tools::All => false,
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

// ---------------------------------------------------------------------
// Part A properties
// ---------------------------------------------------------------------

proptest! {
    #![proptest_config(config())]

    /// meet(parent, child) is never wider than the parent on any fact,
    /// nor wider than the child on any fact but the owner (meet keeps the
    /// parent's owner), and is_within(parent) holds.
    #[test]
    fn meet_is_never_wider_on_any_fact(p in arb_limits_wide(), c in arb_limits_wide()) {
        let m = p.meet(&c);
        prop_assert_eq!(wider_facts(&m, &p), Vec::<Fact>::new(), "meet wider than parent");
        let vs_child: Vec<Fact> = wider_facts(&m, &c).into_iter().filter(|f| *f != Fact::Owner).collect();
        prop_assert_eq!(vs_child, Vec::<Fact>::new(), "meet wider than child");
        prop_assert!(m.is_within(&p));
        prop_assert_eq!(&m.owner, &p.owner);
    }

    /// The same on correlated pairs, where children often sit inside.
    #[test]
    fn meet_of_related_pairs_is_never_wider((p, c) in arb_pair()) {
        let m = p.meet(&c);
        prop_assert_eq!(wider_facts(&m, &p), Vec::<Fact>::new());
        prop_assert!(m.is_within(&p));
        if c.owner == p.owner {
            prop_assert!(m.is_within(&c));
        }
    }

    /// is_within is exactly the AND of the per-fact checks.
    #[test]
    fn is_within_is_the_per_fact_checks((p, c) in arb_pair()) {
        let wider = wider_facts(&c, &p);
        prop_assert_eq!(c.is_within(&p), wider.is_empty(), "wider facts: {:?}", wider);
    }

    /// Same equivalence on unrelated random pairs, both generators.
    #[test]
    fn is_within_is_the_per_fact_checks_raw(
        p in arb_limits_wide(),
        c in arb_limits_wide(),
        sp in arb_limits(),
        sc in arb_limits(),
    ) {
        prop_assert_eq!(c.is_within(&p), wider_facts(&c, &p).is_empty());
        prop_assert_eq!(sc.is_within(&sp), wider_facts(&sc, &sp).is_empty());
    }

    /// Widening exactly one fact always makes the child not within, and
    /// the meet with the parent never keeps the widening.
    #[test]
    fn one_wider_fact_is_never_within(p in arb_limits_wide(), which in 0..FACTS.len(), r in any::<u64>()) {
        let f = FACTS[which];
        let mut c = p.clone();
        if widen_fact(f, &mut c, &p, r) {
            prop_assert_eq!(wider_facts(&c, &p), vec![f]);
            prop_assert!(!c.is_within(&p), "{:?} widened yet within", f);
            let m = p.meet(&c);
            prop_assert!(fact_within(f, &m, &p));
            prop_assert!(m.is_within(&p));
        }
    }

    /// Narrowing any set of facts keeps the child within, and the meet
    /// with the parent gives back exactly the child.
    #[test]
    fn narrowed_facts_are_within(
        p in arb_limits_wide(),
        mask in any::<u16>(),
        r in any::<u64>(),
    ) {
        let mut c = p.clone();
        for (i, f) in FACTS.iter().enumerate() {
            if (mask >> i) & 1 == 1 {
                narrow_fact(*f, &mut c, &p, r.rotate_left(i as u32 * 7));
            }
        }
        prop_assert_eq!(wider_facts(&c, &p), Vec::<Fact>::new());
        prop_assert!(c.is_within(&p));
        prop_assert_eq!(p.meet(&c), c.clone());
        prop_assert_eq!(c.meet(&p), c);
    }

    /// A chain of meets only ever narrows, at every step and against the
    /// root, on every fact.
    #[test]
    fn folded_meets_stay_within_every_level(
        root in arb_limits_wide(),
        steps in prop::collection::vec(arb_limits_wide(), 1..32),
    ) {
        let mut levels = vec![root.clone()];
        for s in &steps {
            let next = levels.last().unwrap().meet(s);
            levels.push(next);
        }
        for w in levels.windows(2) {
            prop_assert_eq!(wider_facts(&w[1], &w[0]), Vec::<Fact>::new());
        }
        let last = levels.last().unwrap();
        for l in &levels {
            prop_assert!(last.is_within(l));
        }
    }
}

// ---------------------------------------------------------------------
// The generators reach both sides
// ---------------------------------------------------------------------

/// The equivalence test is only as good as its pairs: check that the
/// pair generator gives children within and not within, and that every
/// fact is the only wider one in some pair.
#[test]
fn the_pair_generator_hits_both_sides_and_every_fact() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let strategy = arb_pair();
    let n = 4000;
    let mut within = 0;
    let mut alone = [0u32; FACTS.len()];
    for _ in 0..n {
        let (p, c) = strategy.new_tree(&mut runner).unwrap().current();
        let wider = wider_facts(&c, &p);
        if wider.is_empty() {
            within += 1;
        } else if let [f] = wider[..] {
            alone[FACTS.iter().position(|x| *x == f).unwrap()] += 1;
        }
    }
    assert!(within > n / 20, "only {within} of {n} pairs are within");
    assert!(within < n - n / 20, "{within} of {n} pairs are within");
    for (f, count) in FACTS.iter().zip(alone) {
        assert!(count > 0, "{f:?} is never the only wider fact");
    }
}

// ---------------------------------------------------------------------
// Exhaustive and boundary checks
// ---------------------------------------------------------------------

fn base() -> Limits {
    Limits {
        owner: OWNER.to_owned(),
        tools: Tools::All,
        workspace: Some(ws("ws://you/laptop/h7", vec![], false)),
        token_budget: Some(1000),
        wall_budget_ms: Some(1000),
        concurrency: Some(3),
        isolation: Level::I0,
        expires_at: 10_000,
    }
}

/// Every pair of levels: within means stricter or equal by name, the meet
/// is the stricter, and the Biscuit number agrees with the order.
#[test]
fn isolation_order_matches_the_spec_for_every_pair() {
    for (i, l) in ALL_LEVELS.iter().enumerate() {
        assert_eq!(usize::from(rank(*l)), i, "ALL_LEVELS is loosest first");
        assert_eq!(l.level(), rank(*l), "isolation($n) number of {l}");
        assert_eq!(Level::from_level(rank(*l)), Some(*l));
    }
    assert_eq!(Level::from_level(5), None);
    for p in ALL_LEVELS {
        for c in ALL_LEVELS {
            let mut pl = base();
            pl.isolation = p;
            let mut cl = base();
            cl.isolation = c;
            assert_eq!(
                cl.is_within(&pl),
                rank(c) >= rank(p),
                "child {c} parent {p}"
            );
            let m = pl.meet(&cl);
            assert_eq!(rank(m.isolation), rank(p).max(rank(c)), "meet {p} {c}");
        }
    }
}

/// None is unlimited on all three budgets: any number fits under it, it
/// fits under no number, and the meet of None with n is n.
#[test]
fn none_is_unlimited_on_every_budget() {
    type Set = fn(&mut Limits, Option<u64>);
    let setters: [(&str, Set); 3] = [
        ("token_budget", |l, v| l.token_budget = v),
        ("wall_budget_ms", |l, v| l.wall_budget_ms = v),
        ("concurrency", |l, v| {
            l.concurrency = v.map(|n| u32::try_from(n).unwrap())
        }),
    ];
    for (name, set) in setters {
        for n in [0u64, 1, 7, u64::from(u32::MAX)] {
            let mut unlimited = base();
            set(&mut unlimited, None);
            let mut limited = base();
            set(&mut limited, Some(n));
            assert!(
                limited.is_within(&unlimited),
                "{name}: {n} within unlimited"
            );
            assert!(
                !unlimited.is_within(&limited),
                "{name}: unlimited within {n}"
            );
            assert_eq!(unlimited.meet(&limited), limited, "{name}: meet(None, {n})");
            assert_eq!(limited.meet(&unlimited), limited, "{name}: meet({n}, None)");
        }
    }
    let mut zero = base();
    zero.token_budget = Some(0);
    let mut big = base();
    big.token_budget = Some(u64::MAX);
    assert!(zero.is_within(&big) && !big.is_within(&zero));
}

/// Workspace facts one at a time, including the pinned-rev rule both ways.
#[test]
fn workspace_facts_each_narrow_one_way() {
    type Case = (
        &'static str,
        &'static [&'static str],
        bool,
        &'static str,
        &'static [&'static str],
        bool,
        bool,
    );
    let cases: [Case; 12] = [
        // (parent handle, subdir, ro, child handle, subdir, ro, within)
        (
            "ws://you/laptop/h7",
            &[],
            false,
            "ws://you/laptop/h7@3",
            &[],
            false,
            true,
        ),
        (
            "ws://you/laptop/h7@3",
            &[],
            false,
            "ws://you/laptop/h7",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7@3",
            &[],
            false,
            "ws://you/laptop/h7@4",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7@3",
            &[],
            false,
            "ws://you/laptop/h7@3",
            &["a"],
            false,
            true,
        ),
        (
            "ws://you/laptop/h7",
            &[],
            false,
            "ws://you/desk/h7",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &[],
            false,
            "ws://mallory/laptop/h7",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &["a"],
            false,
            "ws://you/laptop/h7",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &["a"],
            false,
            "ws://you/laptop/h7",
            &["b"],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &["a"],
            false,
            "ws://you/laptop/h7",
            &["a", "b"],
            false,
            true,
        ),
        (
            "ws://you/laptop/h7",
            &["a", "b"],
            false,
            "ws://you/laptop/h7",
            &["ab"],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &[],
            true,
            "ws://you/laptop/h7",
            &[],
            false,
            false,
        ),
        (
            "ws://you/laptop/h7",
            &[],
            false,
            "ws://you/laptop/h7",
            &[],
            true,
            true,
        ),
    ];
    for (ph, ps, pro, ch, cs, cro, within) in cases {
        let mut p = base();
        p.workspace = Some(ws(ph, ps.iter().map(|s| (*s).to_owned()).collect(), pro));
        let mut c = base();
        c.workspace = Some(ws(ch, cs.iter().map(|s| (*s).to_owned()).collect(), cro));
        assert_eq!(
            c.is_within(&p),
            within,
            "{ph} {ps:?} {pro} > {ch} {cs:?} {cro}"
        );
        assert_eq!(wider_facts(&c, &p).is_empty(), within, "reference {ch}");
        let m = p.meet(&c);
        assert!(m.is_within(&p) && m.is_within(&c), "meet {ch}");
    }
    let mut none = base();
    none.workspace = None;
    assert!(none.is_within(&base()) && !base().is_within(&none));
}

/// The owner is never narrowed or widened: another owner is not within,
/// and meet keeps the receiver's owner (callers refuse the mismatch).
#[test]
fn the_owner_never_changes_through_a_meet() {
    let mut other = base();
    other.owner = "mallory".into();
    assert!(!other.is_within(&base()));
    assert!(!base().is_within(&other));
    assert_eq!(base().meet(&other).owner, OWNER);
    assert!(base().meet(&other).is_within(&base()));
    assert!(
        !other.meet(&base()).is_within(&base()),
        "meet keeps self.owner"
    );
}
