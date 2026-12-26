//! The catalog Option rules: what the server may publish, and how a
//! thread's option picks resolve against a model's options.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_services_api::catalog_rules::{
    OptionFault, Place, check_option, partition_options, resolve_selection,
};
use h7_services_api::errors::CatalogError;
use h7_services_api::pb::catalog::{Choice, Option as CatalogOption, OptionKind};

fn choice(value: &str) -> Choice {
    Choice {
        value: value.into(),
        label: value.to_uppercase(),
        help: String::new(),
    }
}

fn option(id: &str, kind: OptionKind) -> CatalogOption {
    CatalogOption {
        id: id.into(),
        label: format!("{id} label"),
        kind: kind.into(),
        enabled: true,
        source: "builtin".into(),
        ..Default::default()
    }
}

/// An effort option: low, medium, high; default medium.
fn effort() -> CatalogOption {
    CatalogOption {
        choices: vec![choice("low"), choice("medium"), choice("high")],
        default: Some("medium".into()),
        ..option("effort", OptionKind::Choice)
    }
}

fn fast() -> CatalogOption {
    CatalogOption {
        default: Some("false".into()),
        ..option("fast", OptionKind::Toggle)
    }
}

fn budget() -> CatalogOption {
    CatalogOption {
        default: Some("10".into()),
        ..option("budget", OptionKind::Number)
    }
}

fn note() -> CatalogOption {
    option("note", OptionKind::Text)
}

fn disabled(o: CatalogOption) -> CatalogOption {
    CatalogOption {
        enabled: false,
        reason: Some("this model has no effort levels".into()),
        ..o
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn a_well_formed_option_of_every_kind_is_accepted() {
    for source in ["builtin", "plugin:notes", "provider:codex"] {
        for o in [effort(), fast(), budget(), note(), disabled(effort())] {
            let o = CatalogOption {
                source: source.into(),
                ..o
            };
            assert_eq!(check_option(&o, Place::Model), Ok(()), "{} {source}", o.id);
        }
    }
}

#[test]
fn an_option_without_an_id_or_label_is_refused() {
    let cases = [
        (
            option("", OptionKind::Text),
            OptionFault::EmptyId {
                offered_by: "builtin".into(),
            },
        ),
        (
            CatalogOption {
                label: String::new(),
                ..note()
            },
            OptionFault::EmptyLabel { id: "note".into() },
        ),
    ];
    for (o, fault) in cases {
        assert_eq!(check_option(&o, Place::Settings), Err(fault));
    }
}

#[test]
fn an_option_whose_source_is_not_builtin_plugin_or_provider_is_refused() {
    for source in ["", "plugin:", "provider:", "skill:claude", "Builtin", "x"] {
        let o = CatalogOption {
            source: source.into(),
            ..note()
        };
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::BadSource {
                id: "note".into(),
                offered_by: source.into(),
            }),
            "{source:?}"
        );
    }
}

#[test]
fn a_disabled_option_without_a_reason_is_refused() {
    for reason in [None, Some(String::new())] {
        let o = CatalogOption {
            enabled: false,
            reason,
            ..note()
        };
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::DisabledWithoutReason { id: "note".into() })
        );
    }
}

#[test]
fn an_enabled_option_with_a_reason_is_refused() {
    for reason in ["", "why"] {
        let o = CatalogOption {
            reason: Some(reason.into()),
            ..note()
        };
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::ReasonWhileEnabled { id: "note".into() }),
            "{reason:?}"
        );
    }
}

#[test]
fn an_option_of_no_known_kind_is_refused() {
    for kind in [OptionKind::Unspecified as i32, 99] {
        let o = CatalogOption { kind, ..note() };
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::UnknownKind { id: "note".into() })
        );
    }
}

#[test]
fn a_choice_option_with_no_choices_is_refused() {
    let o = CatalogOption {
        choices: Vec::new(),
        default: None,
        ..effort()
    };
    assert_eq!(
        check_option(&o, Place::Settings),
        Err(OptionFault::NoChoices {
            id: "effort".into()
        })
    );
}

#[test]
fn an_option_that_is_not_a_choice_but_lists_choices_is_refused() {
    for base in [fast(), budget(), note()] {
        let o = CatalogOption {
            choices: vec![choice("a")],
            ..base
        };
        let id = o.id.clone();
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::ChoicesOnOtherKind { id })
        );
    }
}

#[test]
fn a_choice_option_offering_a_value_twice_is_refused() {
    let o = CatalogOption {
        choices: vec![choice("low"), choice("high"), choice("low")],
        default: None,
        ..effort()
    };
    assert_eq!(
        check_option(&o, Place::Settings),
        Err(OptionFault::DuplicateChoice {
            id: "effort".into(),
            value: "low".into(),
        })
    );
}

#[test]
fn a_value_or_default_its_kind_does_not_allow_is_refused() {
    // (option, which field holds the bad value, the bad value)
    let cases: Vec<(CatalogOption, &'static str, &str)> = vec![
        (effort(), "value", "max"),
        (effort(), "default", "max"),
        (fast(), "value", "yes"),
        (fast(), "default", "True"),
        (budget(), "value", "ten"),
        (budget(), "default", "1e3"),
        (budget(), "value", "+1"),
        (budget(), "value", ".5"),
        (budget(), "value", "1."),
        (budget(), "value", " 1"),
        (budget(), "value", "NaN"),
        (budget(), "value", ""),
    ];
    for (base, field, bad) in cases {
        let mut o = base;
        match field {
            "value" => o.value = Some(bad.into()),
            _ => o.default = Some(bad.into()),
        }
        let id = o.id.clone();
        assert_eq!(
            check_option(&o, Place::Settings),
            Err(OptionFault::BadValue {
                id,
                field,
                value: bad.into(),
            }),
            "{field} {bad:?}"
        );
    }
}

#[test]
fn values_each_kind_allows_are_accepted() {
    let cases: Vec<(CatalogOption, &str)> = vec![
        (effort(), "high"),
        (fast(), "true"),
        (fast(), "false"),
        (budget(), "0"),
        (budget(), "-3"),
        (budget(), "2.50"),
        (note(), ""),
        (note(), "anything at all"),
    ];
    for (base, good) in cases {
        let o = CatalogOption {
            value: Some(good.into()),
            ..base
        };
        assert_eq!(
            check_option(&o, Place::Settings),
            Ok(()),
            "{} {good:?}",
            o.id
        );
    }
}

#[test]
fn a_model_option_with_a_value_is_refused() {
    let o = CatalogOption {
        value: Some("high".into()),
        ..effort()
    };
    assert_eq!(
        check_option(&o, Place::Model),
        Err(OptionFault::ValueOnModel {
            id: "effort".into()
        })
    );
}

#[test]
fn a_list_keeps_its_good_options_and_reports_each_one_left_out() {
    let bad = CatalogOption {
        source: "plugin:broken".into(),
        ..option("", OptionKind::Text)
    };
    let second_effort = CatalogOption {
        label: "another effort".into(),
        ..effort()
    };
    let (kept, faults) = partition_options(
        vec![effort(), bad, fast(), second_effort, budget()],
        Place::Settings,
    );
    let ids: Vec<&str> = kept.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, ["effort", "fast", "budget"]);
    assert_eq!(
        kept[0].label, "effort label",
        "the first of two ids is kept"
    );
    assert_eq!(
        faults,
        [
            OptionFault::EmptyId {
                offered_by: "plugin:broken".into()
            },
            OptionFault::DuplicateId {
                id: "effort".into()
            },
        ]
    );
}

#[test]
fn a_malformed_option_does_not_take_its_id_from_a_later_good_one() {
    let bad = CatalogOption {
        default: Some("max".into()),
        ..effort()
    };
    let (kept, faults) = partition_options(vec![bad, effort()], Place::Settings);
    assert_eq!(kept, [effort()]);
    assert_eq!(faults.len(), 1);
}

#[test]
fn a_selection_keeps_the_current_picks_it_does_not_change() {
    let options = [effort(), fast(), budget()];
    let current = map(&[("effort", "low"), ("fast", "true")]);
    let got = resolve_selection(&options, &current, &map(&[("budget", "3")])).unwrap();
    assert_eq!(
        got,
        map(&[("effort", "low"), ("fast", "true"), ("budget", "3")])
    );
}

#[test]
fn a_requested_value_replaces_the_current_pick() {
    let got = resolve_selection(
        &[effort()],
        &map(&[("effort", "low")]),
        &map(&[("effort", "high")]),
    )
    .unwrap();
    assert_eq!(got, map(&[("effort", "high")]));
}

#[test]
fn an_empty_requested_value_clears_the_pick_for_every_kind() {
    let options = [effort(), fast(), budget(), note()];
    let current = map(&[
        ("effort", "low"),
        ("fast", "true"),
        ("budget", "3"),
        ("note", "draft"),
    ]);
    for id in ["effort", "fast", "budget", "note"] {
        let got = resolve_selection(&options, &current, &map(&[(id, "")])).unwrap();
        assert!(!got.contains_key(id), "{id} is cleared: {got:?}");
        assert_eq!(got.len(), 3, "{id}: the other picks stay");
    }
}

#[test]
fn a_selection_never_writes_defaults() {
    let options = [effort(), fast(), budget(), note()];
    let got = resolve_selection(&options, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    assert_eq!(got, BTreeMap::new());
}

#[test]
fn a_current_pick_the_model_no_longer_takes_is_dropped() {
    let options = [effort(), fast()];
    let current = map(&[("effort", "max"), ("fast", "true"), ("mode", "plan")]);
    let got = resolve_selection(&options, &current, &BTreeMap::new()).unwrap();
    assert_eq!(got, map(&[("fast", "true")]));
}

#[test]
fn a_selection_refuses_an_unknown_option() {
    for value in ["plan", ""] {
        let err =
            resolve_selection(&[effort()], &BTreeMap::new(), &map(&[("mode", value)])).unwrap_err();
        assert_eq!(
            err,
            CatalogError::CatalogUnknownOption { id: "mode".into() }
        );
    }
}

#[test]
fn a_selection_refuses_a_value_the_option_does_not_allow() {
    let options = [effort(), fast(), budget()];
    for (id, bad) in [("effort", "max"), ("fast", "1"), ("budget", "lots")] {
        let err = resolve_selection(&options, &BTreeMap::new(), &map(&[(id, bad)])).unwrap_err();
        assert_eq!(
            err,
            CatalogError::CatalogBadValue {
                id: id.into(),
                value: bad.into(),
            }
        );
    }
}

#[test]
fn a_selection_refuses_a_disabled_option_with_its_reason() {
    let options = [disabled(effort())];
    for value in ["low", ""] {
        let err =
            resolve_selection(&options, &BTreeMap::new(), &map(&[("effort", value)])).unwrap_err();
        assert_eq!(
            err,
            CatalogError::CatalogDisabled {
                id: "effort".into(),
                reason: "this model has no effort levels".into(),
            }
        );
    }
}
