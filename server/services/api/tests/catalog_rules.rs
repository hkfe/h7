//! The catalog Option rules: what the server may publish, and how a
//! client's requested values resolve against the published options.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_services_api::catalog_rules::{OptionFault, check_option, check_options, resolve_selection};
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

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn a_well_formed_option_of_every_kind_is_accepted() {
    let disabled = CatalogOption {
        enabled: false,
        reason: Some("this model has no effort levels".into()),
        ..effort()
    };
    for o in [effort(), fast(), budget(), note(), disabled] {
        assert_eq!(check_option(&o), Ok(()), "{}", o.id);
    }
}

#[test]
fn an_option_without_an_id_or_label_is_refused() {
    let cases = [
        (option("", OptionKind::Text), OptionFault::EmptyId),
        (
            CatalogOption {
                label: String::new(),
                ..note()
            },
            OptionFault::EmptyLabel { id: "note".into() },
        ),
    ];
    for (o, fault) in cases {
        assert_eq!(check_option(&o), Err(fault));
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
            check_option(&o),
            Err(OptionFault::DisabledWithoutReason { id: "note".into() })
        );
    }
}

#[test]
fn an_option_of_no_known_kind_is_refused() {
    for kind in [OptionKind::Unspecified as i32, 99] {
        let o = CatalogOption { kind, ..note() };
        assert_eq!(
            check_option(&o),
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
        check_option(&o),
        Err(OptionFault::NoChoices {
            id: "effort".into()
        })
    );
}

#[test]
fn a_choice_option_offering_a_value_twice_is_refused() {
    let o = CatalogOption {
        choices: vec![choice("low"), choice("high"), choice("low")],
        default: None,
        ..effort()
    };
    assert_eq!(
        check_option(&o),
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
            check_option(&o),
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
        assert_eq!(check_option(&o), Ok(()), "{} {good:?}", o.id);
    }
}

#[test]
fn a_list_with_two_options_sharing_an_id_is_refused() {
    let list = [effort(), fast(), effort()];
    assert_eq!(
        check_options(&list),
        Err(OptionFault::DuplicateId {
            id: "effort".into()
        })
    );
}

#[test]
fn a_list_with_a_malformed_option_is_refused() {
    let list = [effort(), option("", OptionKind::Text)];
    assert_eq!(check_options(&list), Err(OptionFault::EmptyId));
}

#[test]
fn a_fault_maps_to_the_catalog_bad_value_error() {
    let fault = OptionFault::DisabledWithoutReason { id: "note".into() };
    let err = CatalogError::from(fault.clone());
    assert_eq!(err.code(), "h7/catalog_bad_value");
    assert!(
        err.to_string().contains(&fault.to_string()),
        "the fault's wording is the cause: {err}"
    );
}

#[test]
fn a_selection_fills_every_unrequested_option_with_its_default() {
    let options = [effort(), fast(), budget(), note()];
    let got = resolve_selection(&options, &map(&[("effort", "high")])).unwrap();
    assert_eq!(
        got,
        map(&[("effort", "high"), ("fast", "false"), ("budget", "10")])
    );
}

#[test]
fn a_selection_falls_back_to_the_current_value_when_there_is_no_default() {
    let options = [CatalogOption {
        value: Some("draft".into()),
        ..note()
    }];
    let got = resolve_selection(&options, &BTreeMap::new()).unwrap();
    assert_eq!(got, map(&[("note", "draft")]));
}

#[test]
fn a_selection_refuses_an_unknown_option() {
    let err = resolve_selection(&[effort()], &map(&[("mode", "plan")])).unwrap_err();
    assert_eq!(
        err,
        CatalogError::CatalogUnknownOption { id: "mode".into() }
    );
}

#[test]
fn a_selection_refuses_a_value_the_option_does_not_allow() {
    let options = [effort(), fast(), budget()];
    for (id, bad) in [("effort", "max"), ("fast", "1"), ("budget", "lots")] {
        let err = resolve_selection(&options, &map(&[(id, bad)])).unwrap_err();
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
    let options = [CatalogOption {
        enabled: false,
        reason: Some("this model has no effort levels".into()),
        ..effort()
    }];
    let err = resolve_selection(&options, &map(&[("effort", "low")])).unwrap_err();
    assert_eq!(
        err,
        CatalogError::CatalogDisabled {
            id: "effort".into(),
            reason: "this model has no effort levels".into(),
        }
    );
}
