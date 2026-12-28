//! Property tests: address round trip and pattern matching.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::{AddrPattern, Address, PatternError, WorkspaceRef};
use proptest::prelude::*;

/// Layer-1 case count: `PROPTEST_CASES` when set (nightly), else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(n)
}

/// A valid segment: the first byte is not `.`, so never `.` or `..`.
const SEG: &str = "[A-Za-z0-9_~-][A-Za-z0-9._~-]{0,11}";

/// A path kind: any segment except the reserved `node`.
fn kind() -> impl Strategy<Value = String> {
    SEG.prop_filter("node is reserved", |k| k != "node")
}

fn pairs(max: usize) -> impl Strategy<Value = Vec<(String, String)>> {
    prop::collection::vec((kind(), SEG.prop_map(|s| s)), 0..max)
}

fn address() -> impl Strategy<Value = Address> {
    (SEG, SEG, pairs(5)).prop_map(|(owner, node, path)| {
        path.iter()
            .fold(Address::new(&owner, &node).unwrap(), |a, (k, i)| {
                a.child(k, i).unwrap()
            })
    })
}

fn flat(a: &Address) -> Vec<String> {
    a.segments().map(str::to_owned).collect()
}

fn pattern_segment() -> impl Strategy<Value = String> {
    prop_oneof![
        SEG.prop_map(|s| s),
        Just("*".to_owned()),
        Just("**".to_owned())
    ]
}

proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(cases(32)))]

    #[test]
    fn address_round_trips(a in address()) {
        prop_assert_eq!(a.to_string().parse::<Address>().unwrap(), a);
    }

    #[test]
    fn child_then_parent(a in address(), k in kind(), i in SEG) {
        let c = a.child(&k, &i).unwrap();
        prop_assert_eq!(c.parent(), Some(a.clone()));
        prop_assert_eq!(c.depth(), a.depth() + 1);
        prop_assert!(c.is_within(&a));
        prop_assert!(!a.is_within(&c));
    }

    #[test]
    fn subtree_matches_every_descendant(a in address(), extra in pairs(4)) {
        let d = extra.iter().fold(a.clone(), |x, (k, i)| x.child(k, i).unwrap());
        prop_assert!(AddrPattern::subtree(&a).matches(&d));
        prop_assert!(d.is_within(&a));
    }

    #[test]
    fn subtree_skips_ancestors_and_siblings(a in address(), k in kind(), i in SEG, j in SEG) {
        prop_assume!(i != j);
        let child = a.child(&k, &i).unwrap();
        let sibling = a.child(&k, &j).unwrap();
        let sub = AddrPattern::subtree(&child);
        prop_assert!(!sub.matches(&a), "the parent is outside");
        prop_assert!(!sub.matches(&sibling));
        prop_assert!(!sub.matches(&sibling.child(&k, &i).unwrap()));
    }

    #[test]
    fn exact_matches_only_itself(a in address(), b in address()) {
        prop_assert_eq!(AddrPattern::exact(&a).matches(&b), a == b);
        prop_assert!(AddrPattern::exact(&a).matches(&a));
    }

    #[test]
    fn exact_skips_near_neighbours(a in address(), k in kind(), i in SEG, other in SEG) {
        let exact = AddrPattern::exact(&a);
        prop_assert!(!exact.matches(&a.child(&k, &i).unwrap()), "a child");
        if let Some(parent) = a.parent() {
            prop_assert!(!exact.matches(&parent), "the parent");
        }
        let mut path = a.pairs().map(|(k, i)| (k.to_owned(), i.to_owned())).collect::<Vec<_>>();
        if other != a.owner() {
            let moved = path.iter().fold(Address::new(&other, a.node()).unwrap(), |x, (k, i)| x.child(k, i).unwrap());
            prop_assert!(!exact.matches(&moved), "another owner");
        }
        if other != a.node() {
            let moved = path.iter().fold(Address::new(a.owner(), &other).unwrap(), |x, (k, i)| x.child(k, i).unwrap());
            prop_assert!(!exact.matches(&moved), "another node");
        }
        if let Some(last) = path.last_mut()
            && last.1 != other
        {
            last.1 = other.clone();
            let moved = path.iter().fold(a.node_address(), |x, (k, i)| x.child(k, i).unwrap());
            prop_assert!(!exact.matches(&moved), "another last id");
        }
    }

    #[test]
    fn dot_segments_never_parse(a in address(), dots in prop_oneof![Just("."), Just("..")]) {
        let s = format!("{a}/thread/{dots}");
        prop_assert!(s.parse::<Address>().is_err());
        let pattern = format!("{a}/{dots}/**");
        prop_assert!(AddrPattern::parse(&pattern, &a).is_err());
    }

    #[test]
    fn one_wildcard_still_matches(a in address(), pick in any::<prop::sample::Index>()) {
        let mut segs = flat(&a);
        if !segs.is_empty() {
            let j = pick.index(segs.len());
            segs[j] = "*".to_owned();
            let relative = segs.join("/");
            prop_assert!(AddrPattern::parse(&relative, &a.node_address()).unwrap().matches(&a));
        }
        let tail: String = segs.iter().map(|s| format!("/{s}")).collect();
        let absolute = format!("h7://*/{}{tail}", a.node());
        prop_assert!(absolute.parse::<AddrPattern>().unwrap().matches(&a));
    }

    #[test]
    fn star_star_matches_everything(a in address()) {
        prop_assert!("h7://*/*/**".parse::<AddrPattern>().unwrap().matches(&a));
        prop_assert!(AddrPattern::parse("**", &a).unwrap().matches(&a));
    }

    #[test]
    fn relative_is_sugar_for_absolute(base in address(), segs in prop::collection::vec(pattern_segment(), 1..6)) {
        prop_assume!(segs[0] != "node");
        let short = segs.join("/");
        let long = format!("h7://{}/{}/{short}", base.owner(), base.node());
        prop_assert_eq!(AddrPattern::parse(&short, &base), long.parse::<AddrPattern>());
    }

    #[test]
    fn pattern_display_round_trips(
        owner in prop_oneof![SEG.prop_map(|s| s), Just("*".to_owned())],
        node in prop_oneof![SEG.prop_map(|s| s), Just("*".to_owned())],
        segs in prop::collection::vec(pattern_segment(), 0..6),
    ) {
        let tail: String = segs.iter().map(|s| format!("/{s}")).collect();
        let s = format!("h7://{owner}/{node}{tail}");
        let has_many = segs.iter().any(|x| x == "**");
        let first = segs.iter().position(|x| x == "**").unwrap_or(segs.len());
        let last = segs.iter().rposition(|x| x == "**").map_or(segs.len(), |i| i + 1);
        let node_kind = segs[..first].iter().step_by(2).any(|x| x == "node")
            || segs[last..].iter().rev().skip(1).step_by(2).any(|x| x == "node");
        match s.parse::<AddrPattern>() {
            Ok(parsed) => prop_assert_eq!(parsed.to_string(), s),
            Err(PatternError::OddPath) => prop_assert!(!has_many && segs.len() % 2 == 1),
            Err(PatternError::NodeKind) => prop_assert!(node_kind),
            Err(e) => return Err(TestCaseError::fail(format!("unexpected {e:?}"))),
        }
    }

    #[test]
    fn workspace_round_trips(o in SEG, n in SEG, name in SEG, rev in prop::option::of(SEG)) {
        let w = WorkspaceRef::new(&o, &n, &name, rev.as_deref()).unwrap();
        prop_assert_eq!(w.to_string().parse::<WorkspaceRef>().unwrap(), w);
    }
}
