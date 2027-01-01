//! The catalog Option rules: what the server may publish, and how a
//! thread's option picks resolve against a model's options.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_services_api::catalog_rules::{
    OptionFault, Place, check_option, model_id, model_segment, partition_options, resolve_selection,
};
use h7_services_api::errors::CatalogError;
use h7_services_api::pb::catalog::{Choice, Option as CatalogOption, OptionKind};

fn choice(value: &str) -> Choice {
    Choice {
        value: value.into(),
        label: value.to_uppercase(),
        help: String::new(),
        risk: None,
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
fn a_malformed_option_is_refused_with_its_reason() {
    // (option, where it is published, the fault it is refused with)
    let mut cases: Vec<(CatalogOption, Place, OptionFault)> = vec![
        (
            option("", OptionKind::Text),
            Place::Settings,
            OptionFault::EmptyId {
                offered_by: "builtin".into(),
            },
        ),
        (
            CatalogOption {
                label: String::new(),
                ..note()
            },
            Place::Settings,
            OptionFault::EmptyLabel { id: "note".into() },
        ),
        (
            CatalogOption {
                choices: Vec::new(),
                default: None,
                ..effort()
            },
            Place::Settings,
            OptionFault::NoChoices {
                id: "effort".into(),
            },
        ),
        (
            CatalogOption {
                choices: vec![choice("low"), choice("high"), choice("low")],
                default: None,
                ..effort()
            },
            Place::Settings,
            OptionFault::DuplicateChoice {
                id: "effort".into(),
                value: "low".into(),
            },
        ),
        (
            CatalogOption {
                value: Some("high".into()),
                ..effort()
            },
            Place::Model,
            OptionFault::ValueOnModel {
                id: "effort".into(),
            },
        ),
    ];
    // The source is builtin, plugin:<name> or provider:<name>.
    for source in ["", "plugin:", "provider:", "skill:claude", "Builtin", "x"] {
        cases.push((
            CatalogOption {
                source: source.into(),
                ..note()
            },
            Place::Settings,
            OptionFault::BadSource {
                id: "note".into(),
                offered_by: source.into(),
            },
        ));
    }
    // A disabled option says why; an enabled one has no reason.
    for reason in [None, Some(String::new())] {
        cases.push((
            CatalogOption {
                enabled: false,
                reason,
                ..note()
            },
            Place::Settings,
            OptionFault::DisabledWithoutReason { id: "note".into() },
        ));
    }
    for reason in ["", "why"] {
        cases.push((
            CatalogOption {
                reason: Some(reason.into()),
                ..note()
            },
            Place::Settings,
            OptionFault::ReasonWhileEnabled { id: "note".into() },
        ));
    }
    for kind in [OptionKind::Unspecified as i32, 99] {
        cases.push((
            CatalogOption { kind, ..note() },
            Place::Settings,
            OptionFault::UnknownKind { id: "note".into() },
        ));
    }
    // Only a choice option lists choices.
    for base in [fast(), budget(), note()] {
        let id = base.id.clone();
        cases.push((
            CatalogOption {
                choices: vec![choice("a")],
                ..base
            },
            Place::Settings,
            OptionFault::ChoicesOnOtherKind { id },
        ));
    }
    // A value or default its kind does not allow.
    for (base, field, bad) in [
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
    ] {
        let mut o = base;
        match field {
            "value" => o.value = Some(bad.into()),
            _ => o.default = Some(bad.into()),
        }
        let id = o.id.clone();
        cases.push((
            o,
            Place::Settings,
            OptionFault::BadValue {
                id,
                field,
                value: bad.into(),
            },
        ));
    }
    for (o, place, fault) in cases {
        assert_eq!(check_option(&o, place), Err(fault.clone()), "{fault:?}");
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

/// A list of effort levels: one item per line.
fn levels() -> CatalogOption {
    CatalogOption {
        list: Some(true),
        ..effort()
    }
}

#[test]
fn a_list_takes_one_fitting_item_per_line() {
    let got = resolve_selection(
        &[levels()],
        &BTreeMap::new(),
        &map(&[("effort", "low\nhigh")]),
    )
    .unwrap();
    assert_eq!(got, map(&[("effort", "low\nhigh")]));
}

#[test]
fn a_list_with_one_item_its_kind_does_not_allow_is_refused() {
    let err = resolve_selection(
        &[levels()],
        &BTreeMap::new(),
        &map(&[("effort", "low\nmax")]),
    )
    .unwrap_err();
    assert_eq!(
        err,
        CatalogError::CatalogBadValue {
            id: "effort".into(),
            value: "low\nmax".into(),
        }
    );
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

#[test]
fn a_model_id_encodes_to_an_address_segment_and_back() {
    for (id, segment) in [
        ("opus", "opus"),
        ("gpt-5.1-codex_max", "gpt-5.1-codex_max"),
        ("opus[1m]", "opus~5B1m~5D"),
        ("claude-opus-5-5[1m]", "claude-opus-5-5~5B1m~5D"),
        ("a~b", "a~7Eb"),
        ("org/model:v2", "org~2Fmodel~3Av2"),
        ("é", "~C3~A9"),
        (".", "~2E"),
        ("..", "~2E~2E"),
        ("v1.", "v1."),
    ] {
        assert_eq!(model_segment(id), segment, "{id}");
        assert_eq!(model_id(segment).as_deref(), Some(id), "{segment}");
    }
}

#[test]
fn a_segment_the_encoding_cannot_make_has_no_model_id() {
    for segment in ["a~5b", "a~5", "a~ZZ", "a~61", "~FF", "a[b", "."] {
        assert_eq!(model_id(segment), None, "{segment}");
    }
}
