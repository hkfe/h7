//! The gate guarantee, checked over every combination of a bounded space:
//! up to two eligible rules in any scope, any offer, and up to two hooks
//! each answering pass, ask or deny with any offer choice, plus missing
//! and lost hooks and the deadline. `compose` allows only when a user rule
//! covers the request and every hook passed in time, and the offer it
//! keeps is always within core's.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_core::Rule;
use h7_core::gate::{Eligible, Final, Narrow, Offer, OfferChoice, RuleScope, Verdicts, compose};

const SCOPES: [RuleScope; 4] = [
    RuleScope::Session,
    RuleScope::Folder,
    RuleScope::Global,
    RuleScope::Config,
];

fn rule() -> Rule {
    Rule::Command {
        tool: "Bash".into(),
        words: vec!["cargo".into(), "test".into()],
    }
}

/// Every subset of `items`.
fn subsets<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    (0..1u32 << items.len())
        .map(|mask| {
            (items.iter().enumerate())
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, t)| t.clone())
                .collect()
        })
        .collect()
}

fn eligible_sets() -> Vec<Vec<Eligible>> {
    let one = |scope| Eligible {
        rule: rule(),
        scope,
        label: "cargo test".into(),
    };
    let mut sets = vec![Vec::new()];
    for a in SCOPES {
        sets.push(vec![one(a)]);
        for b in SCOPES {
            sets.push(vec![one(a), one(b)]);
        }
    }
    sets
}

fn offers() -> Vec<Option<Offer>> {
    let mut all = vec![None];
    // Core may name any scopes, Config included: compose must still never
    // offer Config.
    for scopes in subsets(&SCOPES) {
        all.push(Some(Offer {
            rule: rule(),
            label: "cargo test".into(),
            scopes,
        }));
    }
    all
}

fn choices() -> Vec<OfferChoice> {
    let mut all = vec![
        OfferChoice::default(),
        OfferChoice {
            suppress: true,
            scopes: None,
        },
    ];
    for scopes in subsets(&SCOPES) {
        all.push(OfferChoice {
            suppress: false,
            scopes: Some(scopes),
        });
    }
    all
}

fn hook_answers() -> Vec<Vec<(String, Narrow, OfferChoice)>> {
    let narrows = [
        Narrow::Pass,
        Narrow::Ask,
        Narrow::Deny {
            reason: "no".into(),
        },
    ];
    let mut one = Vec::new();
    for n in &narrows {
        for c in choices() {
            one.push((n.clone(), c));
        }
    }
    let mut all = vec![Vec::new()];
    for (n, c) in &one {
        all.push(vec![("a".to_string(), n.clone(), c.clone())]);
    }
    // Two hooks: pair every answer with a smaller sample of the second, so
    // the space stays a few hundred thousand cases.
    for (n, c) in &one {
        for (m, d) in one.iter().step_by(5) {
            all.push(vec![
                ("a".to_string(), n.clone(), c.clone()),
                ("b".to_string(), m.clone(), d.clone()),
            ]);
        }
    }
    all
}

fn verdicts() -> Vec<Option<Verdicts>> {
    let mut all = vec![None];
    for answers in hook_answers() {
        for missing in [false, true] {
            for lost in [false, true] {
                all.push(Some(Verdicts {
                    answers: answers.clone(),
                    missing: if missing { vec!["m".into()] } else { vec![] },
                    lost: if lost { vec!["l".into()] } else { vec![] },
                }));
            }
        }
    }
    all
}

#[test]
fn the_gate_never_allows_what_core_and_every_hook_did_not() {
    let (eligible, offers, verdicts) = (eligible_sets(), offers(), verdicts());
    let mut cases = 0u64;
    let mut allowed = 0u64;
    for e in &eligible {
        for o in &offers {
            for v in &verdicts {
                cases += 1;
                let got = compose(e, o.clone(), v.as_ref());
                let all_pass = v.as_ref().is_some_and(|v| {
                    v.missing.is_empty()
                        && v.lost.is_empty()
                        && v.answers.iter().all(|(_, n, _)| *n == Narrow::Pass)
                });
                match &got {
                    Final::Allow { scope, .. } => {
                        allowed += 1;
                        assert!(!e.is_empty(), "allowed with no user rule: {v:?}");
                        assert!(all_pass, "allowed though a hook did not pass: {v:?}");
                        // It is the narrowest covering rule.
                        let narrowest = SCOPES.iter().find(|s| e.iter().any(|x| x.scope == **s));
                        assert_eq!(Some(scope), narrowest);
                    }
                    Final::Ask { offer } => {
                        if let Some(kept) = offer {
                            let core = o.as_ref().expect("an offer core never made");
                            assert!(!kept.scopes.is_empty());
                            assert!(!kept.scopes.contains(&RuleScope::Config));
                            for s in &kept.scopes {
                                assert!(core.scopes.contains(s), "scope {s:?} not core's");
                                let hooks = v.as_ref().map(|v| v.answers.as_slice());
                                for (_, _, choice) in hooks.unwrap_or_default() {
                                    assert!(!choice.suppress, "a suppressed offer was kept");
                                    if let Some(only) = &choice.scopes {
                                        assert!(only.contains(s), "scope {s:?} a hook removed");
                                    }
                                }
                            }
                        }
                        // Everything passed in time and a rule covers it:
                        // that must allow, not ask.
                        assert!(!all_pass || e.is_empty(), "asked though allowed: {v:?}");
                    }
                    Final::Deny { by, .. } => {
                        let v = v.as_ref().expect("a deny with no answers");
                        let first = v
                            .answers
                            .iter()
                            .find(|(_, n, _)| matches!(n, Narrow::Deny { .. }))
                            .expect("a deny no hook gave");
                        assert_eq!(by, &first.0);
                    }
                }
                // Any hook's deny always denies.
                if let Some(v) = v
                    && v.answers
                        .iter()
                        .any(|(_, n, _)| matches!(n, Narrow::Deny { .. }))
                {
                    assert!(matches!(got, Final::Deny { .. }));
                }
            }
        }
    }
    assert!(cases > 100_000, "only {cases} cases");
    assert!(allowed > 0);
}
