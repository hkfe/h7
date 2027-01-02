#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use h7_identity::{ALL_LEVELS, Level, Limits, LimitsError, Tools, WorkspaceScope};
use proptest::prelude::*;
use support::{
    FACTS, Fact, OWNER, arb_limits, arb_limits_wide, arb_pair, cases, fact_within, narrow_fact,
    rank, widen_fact, wider_facts,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    #[test]
    fn the_meet_is_within_both(a in arb_limits(), b in arb_limits()) {
        let m = a.meet(&b);
        prop_assert!(m.is_within(&a));
        prop_assert!(m.is_within(&b));
    }

    #[test]
    fn within_means_the_meet_changes_nothing(c in arb_limits(), p in arb_limits()) {
        prop_assert_eq!(c.is_within(&p), c.meet(&p) == c);
    }

    #[test]
    fn meet_is_commutative_and_idempotent(a in arb_limits(), b in arb_limits()) {
        prop_assert_eq!(a.meet(&b), b.meet(&a));
        prop_assert_eq!(a.meet(&a), a.clone());
        prop_assert!(a.is_within(&a));
    }

    #[test]
    fn within_is_transitive(x in arb_limits(), y in arb_limits(), z in arb_limits()) {
        // Build a within b within c from random parts so the premise holds,
        // then also try the raw triple.
        let c = z;
        let b = y.meet(&c);
        let a = x.meet(&b);
        prop_assert!(a.is_within(&b) && b.is_within(&c));
        prop_assert!(a.is_within(&c));
        if x.is_within(&y) && y.is_within(&c) {
            prop_assert!(x.is_within(&c));
        }
    }

    #[test]
    fn limits_round_trip_through_json(a in arb_limits()) {
        let json = serde_json::to_string(&a).unwrap();
        prop_assert_eq!(serde_json::from_str::<Limits>(&json).unwrap(), a);
    }

    /// Whatever folder names a (possibly hostile) block carries, a scope
    /// that validates names plain segments: no separators, no `.`/`..`,
    /// and its path splits back into exactly those segments.
    #[test]
    fn a_validated_subdir_is_plain_segments(
        subdir in prop::collection::vec(
            prop_oneof![
                Just("..".to_owned()),
                Just(".".to_owned()),
                Just("../..".to_owned()),
                Just("/etc".to_owned()),
                Just("a".to_owned()),
                "[a-z./\\\\: ]{0,6}",
                any::<String>(),
            ],
            0..4,
        )
    ) {
        let mut l = base();
        l.workspace.as_mut().unwrap().subdir = subdir.clone();
        if l.validate().is_ok() {
            let ws = l.workspace.as_ref().unwrap();
            let path = ws.subdir_path();
            if !subdir.is_empty() {
                prop_assert_eq!(path.split('/').collect::<Vec<_>>(), subdir.iter().map(String::as_str).collect::<Vec<_>>());
            }
            for seg in &subdir {
                prop_assert!(seg != "." && seg != "..");
                prop_assert!(!seg.contains(['/', '\\', ':']));
            }
        }
    }

    /// meet(parent, child) is never wider than the parent on any fact,
    /// nor wider than the child on any fact but the owner (meet keeps the
    /// parent's owner).
    #[test]
    fn meet_is_never_wider_on_any_fact(p in arb_limits_wide(), c in arb_limits_wide()) {
        let m = p.meet(&c);
        prop_assert_eq!(wider_facts(&m, &p), Vec::<Fact>::new(), "meet wider than parent");
        let vs_child: Vec<Fact> = wider_facts(&m, &c).into_iter().filter(|f| *f != Fact::Owner).collect();
        prop_assert_eq!(vs_child, Vec::<Fact>::new(), "meet wider than child");
        prop_assert!(m.is_within(&p));
        prop_assert_eq!(&m.owner, &p.owner);
    }

    /// is_within is exactly the AND of the per-fact checks.
    #[test]
    fn is_within_is_the_per_fact_checks((p, c) in arb_pair()) {
        let wider = wider_facts(&c, &p);
        prop_assert_eq!(c.is_within(&p), wider.is_empty(), "wider facts: {:?}", wider);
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
    fn narrowed_facts_are_within(p in arb_limits_wide(), mask in any::<u16>(), r in any::<u64>()) {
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
}

const HANDLE: &str = "ws://you/laptop/h7";

fn base() -> Limits {
    Limits {
        owner: OWNER.to_owned(),
        tools: Tools::All,
        workspace: Some(WorkspaceScope::new(HANDLE, "", false).unwrap()),
        token_budget: Some(1000),
        wall_budget_ms: None,
        concurrency: Some(3),
        isolation: Level::I0,
        expires_at: 10_000,
    }
}

fn scope(handle: &str, subdir: &str, read_only: bool) -> Option<WorkspaceScope> {
    Some(WorkspaceScope::new(handle, subdir, read_only).unwrap())
}

const I64_MAX: u64 = i64::MAX.unsigned_abs();

// ---------------------------------------------------------------------
// Narrowing: is a child within its parent?
// ---------------------------------------------------------------------

fn check_narrowing(name: &str, p: &Limits, c: &Limits, within: bool) {
    assert_eq!(c.is_within(p), within, "{name}");
    assert_eq!(wider_facts(c, p).is_empty(), within, "{name}: reference");
    if c.owner == p.owner {
        assert_eq!(c.meet(p) == *c, within, "{name}: meet changes nothing");
    }
}

/// Each row changes the parent and child, both starting as `base()`.
#[test]
fn narrowing() {
    type Change = fn(&mut Limits, &mut Limits);
    #[rustfmt::skip]
    let rows: &[(&str, Change, bool)] = &[
        ("the same limits", |_, _| {}, true),
        ("another owner is not within", |_, c| c.owner = "mallory".into(), false),
        ("not within another owner's limits", |p, _| p.owner = "mallory".into(), false),
        ("every tool is wider than named tools", |p, _| p.tools = Tools::only(["Read", "Bash"]), false),
        ("named tools fit under every tool", |_, c| c.tools = Tools::only(["Read"]), true),
        ("a subset of tools is narrower", |p, c| { p.tools = Tools::only(["Read", "Bash"]); c.tools = Tools::only(["Read"]) }, true),
        ("an extra tool is wider", |p, c| { p.tools = Tools::only(["Read"]); c.tools = Tools::only(["Read", "Write"]) }, false),
        ("no workspace is the narrowest", |_, c| c.workspace = None, true),
        ("a workspace is wider than none", |p, _| p.workspace = None, false),
        ("another workspace is not within", |_, c| c.workspace = scope("ws://you/laptop/other", "", false), false),
        ("another node is not within", |_, c| c.workspace = scope("ws://you/desk/h7", "", false), false),
        ("another owner's workspace is not within", |_, c| c.workspace = scope("ws://mallory/laptop/h7", "", false), false),
        ("a pinned revision is narrower than live", |_, c| c.workspace = scope("ws://you/laptop/h7@3", "", false), true),
        ("live is wider than a pinned revision", |p, _| p.workspace = scope("ws://you/laptop/h7@3", "", false), false),
        ("another pin is not within a pin", |p, c| { p.workspace = scope("ws://you/laptop/h7@3", "", false); c.workspace = scope("ws://you/laptop/h7@4", "", false) }, false),
        ("a folder in a pin is narrower", |p, c| { p.workspace = scope("ws://you/laptop/h7@3", "", false); c.workspace = scope("ws://you/laptop/h7@3", "a", false) }, true),
        ("a read-only subfolder is narrower", |_, c| c.workspace = scope(HANDLE, "src", true), true),
        ("the parent folder is wider", |p, _| p.workspace = scope(HANDLE, "a", false), false),
        ("a sibling folder is not within", |p, c| { p.workspace = scope(HANDLE, "a", false); c.workspace = scope(HANDLE, "b", false) }, false),
        ("a deeper folder is narrower", |p, c| { p.workspace = scope(HANDLE, "a", false); c.workspace = scope(HANDLE, "a/b", false) }, true),
        ("a folder sharing a name prefix is not within", |p, c| { p.workspace = scope(HANDLE, "a/b", false); c.workspace = scope(HANDLE, "ab", false) }, false),
        ("writable is wider than read-only", |p, _| p.workspace = scope(HANDLE, "", true), false),
        ("read-only is narrower", |_, c| c.workspace = scope(HANDLE, "", true), true),
        ("fewer tokens are narrower", |_, c| c.token_budget = Some(999), true),
        ("unlimited tokens are wider", |_, c| c.token_budget = None, false),
        ("unlimited tokens are wider than 0", |p, c| { p.token_budget = Some(0); c.token_budget = None }, false),
        ("0 tokens fit under u64::MAX", |p, c| { p.token_budget = Some(u64::MAX); c.token_budget = Some(0) }, true),
        ("u64::MAX tokens are wider than 0", |p, c| { p.token_budget = Some(0); c.token_budget = Some(u64::MAX) }, false),
        ("any tokens fit under unlimited", |p, c| { p.token_budget = None; c.token_budget = Some(u64::MAX) }, true),
        ("a wall budget fits under unlimited", |_, c| c.wall_budget_ms = Some(7), true),
        ("an unlimited wall budget is wider", |p, _| p.wall_budget_ms = Some(7), false),
        ("a larger wall budget is wider", |p, c| { p.wall_budget_ms = Some(7); c.wall_budget_ms = Some(8) }, false),
        ("less concurrency is narrower", |_, c| c.concurrency = Some(0), true),
        ("unlimited concurrency is wider", |_, c| c.concurrency = None, false),
        ("any concurrency fits under unlimited", |p, c| { p.concurrency = None; c.concurrency = Some(u32::MAX) }, true),
        ("a later expiry is wider", |_, c| c.expires_at = 20_000, false),
        ("an earlier expiry is narrower", |_, c| c.expires_at = 5_000, true),
    ];
    for (name, change, within) in rows {
        let (mut p, mut c) = (base(), base());
        change(&mut p, &mut c);
        check_narrowing(name, &p, &c, *within);
    }
    // Every pair of levels: within means stricter or equal, by name.
    for pl in ALL_LEVELS {
        for cl in ALL_LEVELS {
            let (mut p, mut c) = (base(), base());
            p.isolation = pl;
            c.isolation = cl;
            let name = format!("child {cl:?} under parent {pl:?}");
            check_narrowing(&name, &p, &c, rank(cl) >= rank(pl));
        }
    }
}

// ---------------------------------------------------------------------
// Meet: the narrower of two
// ---------------------------------------------------------------------

fn check_meet(name: &str, a: &Limits, b: &Limits, want: &Limits) {
    let m = a.meet(b);
    assert_eq!(&m, want, "{name}");
    for tool in ["Read", "Write", "Bash", "Anything"] {
        assert_eq!(
            m.tools.allows(tool),
            a.tools.allows(tool) && b.tools.allows(tool),
            "{name}: the meet allows {tool} only if both do"
        );
    }
}

/// Each row changes `a`, `b` and the expected meet, all starting as
/// `base()`.
#[test]
fn meet_results() {
    type Change = fn(&mut Limits);
    #[rustfmt::skip]
    let rows: &[(&str, Change, Change, Change)] = &[
        ("the same limits", |_| {}, |_| {}, |_| {}),
        ("named tools meet to the shared ones", |a| a.tools = Tools::only(["Read", "Bash"]), |b| b.tools = Tools::only(["Read", "Write"]), |m| m.tools = Tools::only(["Read"])),
        ("every tool meets to the named ones", |_| {}, |b| b.tools = Tools::only(["Read", "Bash"]), |m| m.tools = Tools::only(["Read", "Bash"])),
        ("disjoint folders meet to no workspace", |a| a.workspace = scope(HANDLE, "a", false), |b| b.workspace = scope(HANDLE, "b", false), |m| m.workspace = None),
        ("a folder and a deeper one meet to the deeper", |a| a.workspace = scope(HANDLE, "a", false), |b| b.workspace = scope(HANDLE, "a/x", false), |m| m.workspace = scope(HANDLE, "a/x", false)),
        ("live and a pin meet to the pin", |_| {}, |b| b.workspace = scope("ws://you/laptop/h7@3", "", false), |m| m.workspace = scope("ws://you/laptop/h7@3", "", false)),
        ("two pins meet to no workspace", |a| a.workspace = scope("ws://you/laptop/h7@3", "", false), |b| b.workspace = scope("ws://you/laptop/h7@4", "", false), |m| m.workspace = None),
        ("read-only wins", |_| {}, |b| b.workspace = scope(HANDLE, "", true), |m| m.workspace = scope(HANDLE, "", true)),
        ("other workspaces meet to none", |_| {}, |b| b.workspace = scope("ws://you/laptop/other", "", false), |m| m.workspace = None),
        ("no workspace wins", |_| {}, |b| b.workspace = None, |m| m.workspace = None),
        ("unlimited tokens meet to the limit", |a| a.token_budget = None, |b| b.token_budget = Some(5), |m| m.token_budget = Some(5)),
        ("the smaller token budget wins", |a| a.token_budget = Some(0), |b| b.token_budget = Some(u64::MAX), |m| m.token_budget = Some(0)),
        ("an unlimited wall budget meets to the limit", |_| {}, |b| b.wall_budget_ms = Some(7), |m| m.wall_budget_ms = Some(7)),
        ("unlimited concurrency meets to the limit", |a| a.concurrency = None, |b| b.concurrency = Some(2), |m| m.concurrency = Some(2)),
        ("the earlier expiry wins", |_| {}, |b| b.expires_at = 5, |m| m.expires_at = 5),
        ("meet keeps the receiver's owner", |_| {}, |b| b.owner = "mallory".into(), |_| {}),
        ("meet keeps another receiver's owner", |a| a.owner = "mallory".into(), |_| {}, |m| m.owner = "mallory".into()),
    ];
    for (name, change_a, change_b, change_want) in rows {
        let (mut a, mut b, mut want) = (base(), base(), base());
        change_a(&mut a);
        change_b(&mut b);
        change_want(&mut want);
        check_meet(name, &a, &b, &want);
    }
    // Every pair of levels: the meet is the stricter, by name.
    for al in ALL_LEVELS {
        for bl in ALL_LEVELS {
            let (mut a, mut b) = (base(), base());
            a.isolation = al;
            b.isolation = bl;
            let mut want = base();
            want.isolation = if rank(al) >= rank(bl) { al } else { bl };
            check_meet(&format!("{al:?} meets {bl:?}"), &a, &b, &want);
        }
    }
}

/// Taking a tool held by name away, as threads lose the right to choose
/// accounts: the rest stays, and nothing is added.
#[test]
fn a_tool_is_taken_away() {
    let use_it = h7_identity::ACCOUNTS_USE;
    for (tools, left) in [
        (Tools::All, Tools::All),
        (Tools::from_list(["*", use_it]), Tools::All),
        (
            Tools::from_list(["*", use_it, "logs:read"]),
            Tools::from_list(["*", "logs:read"]),
        ),
        (Tools::only([use_it, "Read"]), Tools::only(["Read"])),
        (Tools::only(["Read"]), Tools::only(["Read"])),
        (Tools::only([use_it]), Tools::only::<_, &str>([])),
    ] {
        let got = tools.without(use_it);
        assert_eq!(got, left);
        assert!(!got.allows(use_it) && got.is_within(&tools));
    }
}

/// Which tool names a `Tools` value lets through.
#[test]
fn tools_allow() {
    let none: [&str; 0] = [];
    let rows: &[(&str, Tools, &str, bool)] = &[
        ("every tool allows any name", Tools::All, "Anything", true),
        (
            "every tool leaves out logs:read",
            Tools::All,
            "logs:read",
            false,
        ),
        (
            "every tool leaves out debug:tap",
            Tools::All,
            "debug:tap",
            false,
        ),
        (
            "every tool leaves out gateway:deliver",
            Tools::All,
            "gateway:deliver",
            false,
        ),
        (
            "every tool and logs:read still leaves out gateway:deliver",
            Tools::from_list(["*", "logs:read"]),
            "gateway:deliver",
            false,
        ),
        (
            "every tool leaves out catalog:follow",
            Tools::All,
            "catalog:follow",
            false,
        ),
        (
            "every tool leaves out plugins:hooks",
            Tools::All,
            "plugins:hooks",
            false,
        ),
        (
            "every tool leaves out plugins:dev",
            Tools::All,
            "plugins:dev",
            false,
        ),
        (
            "every tool and plugins:dev has plugins:dev",
            Tools::from_list(["*", "plugins:dev"]),
            "plugins:dev",
            true,
        ),
        (
            "every tool leaves out plugins:reports",
            Tools::All,
            "plugins:reports",
            false,
        ),
        (
            "every tool leaves out accounts:use",
            Tools::All,
            "accounts:use",
            false,
        ),
        (
            "every tool and server:stop still leaves out accounts:use",
            Tools::from_list(["*", "logs:read", "server:stop"]),
            "accounts:use",
            false,
        ),
        (
            "every tool and accounts:use allows it",
            Tools::from_list(["*", "accounts:use"]),
            "accounts:use",
            true,
        ),
        (
            "every tool and logs:read still leaves out debug:tap",
            Tools::from_list(["*", "logs:read"]),
            "debug:tap",
            false,
        ),
        (
            "a list that names debug:tap allows it",
            Tools::only(["gateway:attach", "debug:tap"]),
            "debug:tap",
            true,
        ),
        (
            "every tool leaves out server:stop",
            Tools::All,
            "server:stop",
            false,
        ),
        (
            "every tool and logs:read still leaves out server:stop",
            Tools::from_list(["*", "logs:read"]),
            "server:stop",
            false,
        ),
        (
            "every tool leaves out accounts:use",
            Tools::All,
            "accounts:use",
            false,
        ),
        (
            "every tool allows accounts:read",
            Tools::All,
            "accounts:read",
            true,
        ),
        (
            "logs:read beside every tool is not accounts:use",
            Tools::from_list(["*", "logs:read"]),
            "accounts:use",
            false,
        ),
        (
            "every tool and logs:read allows it",
            Tools::from_list(["*", "logs:read"]),
            "logs:read",
            true,
        ),
        (
            "every tool and logs:read allows the rest",
            Tools::from_list(["*", "logs:read"]),
            "Anything",
            true,
        ),
        (
            "a list that names logs:read allows it",
            Tools::only(["logs:read"]),
            "logs:read",
            true,
        ),
        (
            "a named tool is allowed",
            Tools::only(["Read", "Bash"]),
            "Bash",
            true,
        ),
        (
            "an unnamed tool is refused",
            Tools::only(["Read", "Bash"]),
            "Write",
            false,
        ),
        ("names match exactly", Tools::only(["Read"]), "read", false),
        ("no names allow nothing", Tools::only(none), "Read", false),
    ];
    for (name, tools, tool, want) in rows {
        assert_eq!(tools.allows(tool), *want, "{name}");
    }
}

/// Which hosts a `net:*.<domain>` tool covers: names strictly under the
/// domain, never the domain itself, a lookalike or an IP literal.
#[test]
fn a_net_wildcard_covers_only_names_under_its_domain() {
    let tools = Tools::only(["net:request", "net:*.example.com", "net:api.other.org"]);
    let rows: &[(&str, bool)] = &[
        ("api.example.com", true),
        ("a.b.example.com", true),
        ("example.com", false),
        ("evilexample.com", false),
        ("example.com.evil.net", false),
        ("api.example.co", false),
        (".example.com", false),
        ("api.other.org", false),
        ("x.api.other.org", false),
        ("1.2.example.com", true),
        ("10.0.0.1", false),
        ("[::1]", false),
    ];
    for (host, want) in rows {
        assert_eq!(tools.net_wildcard_covers(host), *want, "{host}");
    }
    // Every tool allows hosts by name; it holds no wildcard of its own.
    assert!(!Tools::All.net_wildcard_covers("api.example.com"));
    assert!(!Tools::only(["net:*.com"]).net_wildcard_covers("example.com"));
    // The wildcard tool is a name like any other: it does not allow a host.
    assert!(!tools.allows("net:api.example.com"));
}

/// The folder string the grant and the jail use: segments joined by
/// `/`, empty for the workspace root.
#[test]
fn subdir_path_joins_segments_with_slashes() {
    for (subdir, want) in [
        ("", ""),
        ("a", "a"),
        ("a/x", "a/x"),
        ("src/deep/er", "src/deep/er"),
    ] {
        let ws = WorkspaceScope::new(HANDLE, subdir, false).unwrap();
        assert_eq!(ws.subdir_path(), want, "{subdir:?}");
    }
}

// ---------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------

/// The `LimitsError` variant, without its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum V {
    BadHandle,
    BadSubdir,
    BadTool,
    NoOwner,
    BadOwner,
    OwnerMismatch,
    TooLarge,
}

fn variant(e: &LimitsError) -> V {
    match e {
        LimitsError::BadHandle(_) => V::BadHandle,
        LimitsError::BadSubdir(_) => V::BadSubdir,
        LimitsError::BadTool(_) => V::BadTool,
        LimitsError::NoOwner => V::NoOwner,
        LimitsError::BadOwner(_) => V::BadOwner,
        LimitsError::OwnerMismatch(_) => V::OwnerMismatch,
        LimitsError::TooLarge(_) => V::TooLarge,
    }
}

type Mutate = fn(&mut Limits) -> Result<(), LimitsError>;

fn handle(l: &mut Limits, h: &str) -> Result<(), LimitsError> {
    l.workspace = Some(WorkspaceScope::new(h, "", false)?);
    Ok(())
}

fn subdir(l: &mut Limits, s: &str) -> Result<(), LimitsError> {
    l.workspace = Some(WorkspaceScope::new(HANDLE, s, false)?);
    Ok(())
}

/// Sets a segment directly, skipping `WorkspaceScope::new`'s split on
/// `/`, as a deserialized block can.
fn segment(l: &mut Limits, seg: &str) -> Result<(), LimitsError> {
    let mut ws = WorkspaceScope::new(HANDLE, "src", false)?;
    ws.subdir.push(seg.to_owned());
    l.workspace = Some(ws);
    Ok(())
}

fn owner(l: &mut Limits, o: &str) -> Result<(), LimitsError> {
    l.owner = o.to_owned();
    Ok(())
}

fn tool(l: &mut Limits, t: &str) -> Result<(), LimitsError> {
    l.tools = Tools::only(["Read", t]);
    Ok(())
}

fn set(l: &mut Limits, f: impl FnOnce(&mut Limits)) -> Result<(), LimitsError> {
    f(l);
    Ok(())
}

/// Each row changes `base()` (through `WorkspaceScope::new` where it
/// builds a scope) and names the variant that `new` or `validate`
/// returns. A block that got built is refused the same after a JSON
/// round trip: serde skips `new`, so `validate` must catch it (review C1).
#[test]
fn validate_refuses() {
    #[rustfmt::skip]
    let rows: &[(&str, Mutate, V)] = &[
        ("no owner", |l| owner(l, ""), V::NoOwner),
        ("owner with a space", |l| owner(l, "a b"), V::BadOwner),
        ("owner .", |l| owner(l, "."), V::BadOwner),
        ("owner ..", |l| owner(l, ".."), V::BadOwner),
        ("owner with a slash", |l| owner(l, "a/b"), V::BadOwner),
        ("owner over 128 bytes", |l| owner(l, &"o".repeat(129)), V::BadOwner),
        ("owner not the workspace's", |l| owner(l, "mallory"), V::OwnerMismatch),
        ("empty handle", |l| handle(l, ""), V::BadHandle),
        ("handle without a name", |l| handle(l, "ws://you/laptop"), V::BadHandle),
        ("handle with another scheme", |l| handle(l, "http://a/b/c"), V::BadHandle),
        ("handle with an empty node", |l| handle(l, "ws://you//h7"), V::BadHandle),
        ("handle with an empty revision", |l| handle(l, "ws://you/laptop/h7@"), V::BadHandle),
        ("handle with four parts", |l| handle(l, "ws://a/b/c/d"), V::BadHandle),
        ("handle with spaces", |l| handle(l, "ws://a b/c d/e"), V::BadHandle),
        ("subdir ..", |l| subdir(l, ".."), V::BadSubdir),
        ("subdir climbing in the middle", |l| subdir(l, "a/../b"), V::BadSubdir),
        ("absolute subdir", |l| subdir(l, "/abs"), V::BadSubdir),
        ("subdir with an empty segment", |l| subdir(l, "a//b"), V::BadSubdir),
        ("subdir with a backslash", |l| subdir(l, "a\\b"), V::BadSubdir),
        ("subdir naming a drive", |l| subdir(l, "C:"), V::BadSubdir),
        ("subdir starting with .", |l| subdir(l, "./a"), V::BadSubdir),
        ("subdir with a tab", |l| subdir(l, "a\tb"), V::BadSubdir),
        ("Windows alias: trailing dot", |l| subdir(l, "a."), V::BadSubdir),
        ("Windows alias: trailing space", |l| subdir(l, "a "), V::BadSubdir),
        ("Windows alias: leading space", |l| subdir(l, " a"), V::BadSubdir),
        ("Windows alias: nested trailing dot", |l| subdir(l, "src/b."), V::BadSubdir),
        ("Windows alias: nested trailing space", |l| subdir(l, "src/b "), V::BadSubdir),
        ("256-byte folder name", |l| subdir(l, &"a".repeat(256)), V::BadSubdir),
        ("nested 256-byte folder name", |l| subdir(l, &format!("src/{}", "a".repeat(256))), V::BadSubdir),
        ("smuggled ../.. segment", |l| segment(l, "../.."), V::BadSubdir),
        ("smuggled /etc segment", |l| segment(l, "/etc"), V::BadSubdir),
        ("smuggled a/b segment", |l| segment(l, "a/b"), V::BadSubdir),
        ("smuggled x/../../y segment", |l| segment(l, "x/../../y"), V::BadSubdir),
        ("smuggled a\\b segment", |l| segment(l, "a\\b"), V::BadSubdir),
        ("smuggled C: segment", |l| segment(l, "C:"), V::BadSubdir),
        ("smuggled .. segment", |l| segment(l, ".."), V::BadSubdir),
        ("smuggled . segment", |l| segment(l, "."), V::BadSubdir),
        ("smuggled empty segment", |l| segment(l, ""), V::BadSubdir),
        ("hostile JSON subdir", |l| {
            let mut v = serde_json::to_value(&*l).unwrap();
            v["workspace"]["subdir"] = serde_json::json!(["src", "../.."]);
            *l = serde_json::from_value(v).unwrap();
            Ok(())
        }, V::BadSubdir),
        ("the every-tool sign as a name", |l| tool(l, "*"), V::BadTool),
        ("empty tool", |l| tool(l, ""), V::BadTool),
        ("tool padded on the left", |l| tool(l, " Read"), V::BadTool),
        ("tool padded on the right", |l| tool(l, "Read "), V::BadTool),
        ("tool with a leading tab", |l| tool(l, "\tBash"), V::BadTool),
        ("tool with a control character", |l| tool(l, "Re\u{1b}ad"), V::BadTool),
        ("tool over 128 bytes", |l| tool(l, &"x".repeat(129)), V::BadTool),
        ("token budget u64::MAX", |l| set(l, |l| l.token_budget = Some(u64::MAX)), V::TooLarge),
        ("token budget over i64::MAX", |l| set(l, |l| l.token_budget = Some(I64_MAX + 1)), V::TooLarge),
        ("wall budget over i64::MAX", |l| set(l, |l| l.wall_budget_ms = Some(I64_MAX + 1)), V::TooLarge),
        ("expiry over i64::MAX", |l| set(l, |l| l.expires_at = I64_MAX + 1), V::TooLarge),
    ];
    for (name, mutate, want) in rows {
        let mut l = base();
        if let Err(e) = mutate(&mut l) {
            assert_eq!(variant(&e), *want, "{name}: {e}");
            continue;
        }
        let e = l.validate().expect_err(name);
        assert_eq!(variant(&e), *want, "{name}: {e}");
        let json = serde_json::to_string(&l).unwrap();
        let decoded: Limits = serde_json::from_str(&json).unwrap();
        let e = decoded.validate().expect_err(name);
        assert_eq!(variant(&e), *want, "{name} after JSON: {e}");
    }
}

/// The boundary rows `validate_refuses` sits next to.
#[test]
fn validate_accepts() {
    #[rustfmt::skip]
    let rows: &[(&str, Mutate)] = &[
        ("the base limits", |_| Ok(())),
        ("a 255-byte folder name", |l| subdir(l, &"a".repeat(255))),
        ("spaces and inner dots in folder names", |l| subdir(l, "my dir/.config/a.b")),
        ("a handle pinned to @abc123", |l| handle(l, "ws://you/laptop/h7@abc123")),
        ("a 128-byte tool and an MCP tool", |l| set(l, |l| l.tools = Tools::only(["mcp__server__tool".to_owned(), "x".repeat(128)]))),
        ("no tools", |l| set(l, |l| l.tools = Tools::only(Vec::<String>::new()))),
        ("a 128-byte owner", |l| set(l, |l| { l.owner = "o".repeat(128); l.workspace = None })),
        ("an owner with every allowed symbol", |l| set(l, |l| { l.owner = "A-z_0.9~".into(); l.workspace = None })),
        ("numbers at exactly i64::MAX", |l| set(l, |l| { l.token_budget = Some(I64_MAX); l.wall_budget_ms = Some(I64_MAX); l.expires_at = I64_MAX })),
        ("concurrency at u32::MAX", |l| set(l, |l| l.concurrency = Some(u32::MAX))),
    ];
    for (name, mutate) in rows {
        let mut l = base();
        mutate(&mut l).unwrap_or_else(|e| panic!("{name}: {e}"));
        l.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// Owner names follow the kernel's address segment rule exactly.
#[test]
fn owner_names_follow_address_segment_rules() {
    for name in ["", ".", "..", "a b", "a/b", "a@b", OWNER, "A-z_0.9~"] {
        let mut l = base();
        l.owner = name.to_owned();
        l.workspace = None;
        assert_eq!(
            l.validate().is_ok(),
            h7_kernel::Address::new(name, "laptop").is_ok(),
            "{name:?}"
        );
    }
}

// ---------------------------------------------------------------------
// Wire form
// ---------------------------------------------------------------------

#[test]
fn the_frozen_json_form_does_not_drift() {
    // Grant JSON is frozen wire form; the level strings come from h7-config.
    assert_eq!(serde_json::to_string(&Level::I2).unwrap(), "\"I2\"");
    assert_eq!(serde_json::to_string(&Tools::All).unwrap(), "\"all\"");
    assert_eq!(
        serde_json::to_string(&Tools::only(["Read"])).unwrap(),
        "{\"only\":[\"Read\"]}"
    );
    let ws = WorkspaceScope::new("ws://you/laptop/h7@3", "a/b", true).unwrap();
    assert_eq!(
        serde_json::to_string(&ws).unwrap(),
        "{\"handle\":\"ws://you/laptop/h7@3\",\"subdir\":[\"a\",\"b\"],\"read_only\":true}"
    );
}

#[test]
fn unknown_json_fields_are_refused() {
    let json = serde_json::to_string(&base()).unwrap();
    let extra = json.replacen('{', "{\"new_narrowing\":1,", 1);
    assert!(
        serde_json::from_str::<Limits>(&extra).is_err(),
        "fail closed on fields a later H7 adds"
    );
}

/// `*` covers every tool but the named-only ones: a grant gets one only by
/// naming it, and narrowing to `*` drops it.
#[test]
fn named_only_tools_meet_and_nest() {
    let all = Tools::All;
    let owner = Tools::from_list(["*", "logs:read"]);
    let named = Tools::only(["logs:read", "Read"]);
    // (name, a, b, a.meet(b), a within b)
    let rows: Vec<(&str, &Tools, &Tools, Tools, bool)> = vec![
        ("owner within itself", &owner, &owner, owner.clone(), true),
        ("star within the owner", &all, &owner, Tools::All, true),
        ("the owner not within star", &owner, &all, Tools::All, false),
        (
            "a list naming it within the owner",
            &named,
            &owner,
            named.clone(),
            true,
        ),
        (
            "a list naming it not within star",
            &named,
            &all,
            Tools::only(["Read"]),
            false,
        ),
    ];
    for (name, a, b, meet, within) in rows {
        assert_eq!(a.meet(b), meet, "{name}: meet");
        assert_eq!(b.meet(a), meet, "{name}: meet is commutative");
        assert_eq!(a.is_within(b), within, "{name}: within");
    }
    // `*` beside names that are not named-only is plain `*`.
    assert_eq!(Tools::from_list(["*", "Read"]), Tools::All);
    assert_eq!(
        serde_json::to_string(&owner).unwrap(),
        "{\"all_and\":[\"logs:read\"]}"
    );
}

#[test]
fn validate_refuses_an_all_and_that_is_not_named_only() {
    for (name, tools) in [
        ("empty", Tools::AllAnd(Default::default())),
        ("a plain tool", Tools::AllAnd(["Read".to_string()].into())),
    ] {
        let mut l = base();
        l.tools = tools;
        assert!(
            matches!(l.validate(), Err(LimitsError::BadTool(_))),
            "{name}"
        );
    }
    let mut l = base();
    l.tools = Tools::from_list(["*", "logs:read"]);
    assert_eq!(l.validate(), Ok(()));
}
