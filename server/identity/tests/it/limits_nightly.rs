//! Heavy attenuation properties: long meet chains and correlated pairs.
//! Nightly only (`cargo test -- --ignored`, `PROPTEST_CASES` set high);
//! the per-fact properties in `limits.rs` guard the same rule on every PR.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use proptest::prelude::*;
use support::{Fact, arb_limits_wide, arb_pair, cases, wider_facts};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    /// A chain of meets only ever narrows, at every step and against the
    /// root, on every fact.
    #[test]
    #[ignore = "nightly"]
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

    /// The meet of a parent and a child built from it is never wider
    /// than the parent, and is within the child when they share an owner.
    #[test]
    #[ignore = "nightly"]
    fn meet_of_related_pairs_is_never_wider((p, c) in arb_pair()) {
        let m = p.meet(&c);
        prop_assert_eq!(wider_facts(&m, &p), Vec::<Fact>::new());
        prop_assert!(m.is_within(&p));
        if c.owner == p.owner {
            prop_assert!(m.is_within(&c));
        }
    }
}
