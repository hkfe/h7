use h7_backend_contract::catalog::{tidy, tidy_commands};
use h7_backend_contract::*;

fn model(id: &str, label: &str, is_default: bool, options: Vec<ModelOption>) -> ProviderModel {
    ProviderModel {
        id: id.into(),
        label: label.into(),
        is_default,
        options,
        ..ProviderModel::default()
    }
}

fn option(id: &str, kind: OptionKind, choices: &[&str], default: Option<&str>) -> ModelOption {
    ModelOption {
        id: id.into(),
        label: id.into(),
        help: String::new(),
        kind,
        choices: choices
            .iter()
            .map(|value| OptionChoice {
                value: (*value).into(),
                label: (*value).into(),
                help: String::new(),
                risk: None,
            })
            .collect(),
        default: default.map(str::to_owned),
    }
}

fn effort(default: Option<&str>) -> ModelOption {
    option("effort", OptionKind::Choice, &["low", "high"], default)
}

/// A kept model: id, label, is_default, then each option's id and default.
type Row<'a> = (&'a str, &'a str, bool, Vec<(&'a str, Option<&'a str>)>);
type Kept = Row<'static>;

/// Name, input, kept models, warning codes in order.
type Case = (
    &'static str,
    Vec<ProviderModel>,
    Vec<Kept>,
    Vec<&'static str>,
);

#[test]
fn tidy_keeps_one_clean_whole_list() {
    let cases: Vec<Case> = vec![
        (
            "a clean list is kept as is",
            vec![
                model("a", "A", true, vec![effort(Some("high"))]),
                model("b", "B", false, vec![]),
            ],
            vec![
                ("a", "A", true, vec![("effort", Some("high"))]),
                ("b", "B", false, vec![]),
            ],
            vec![],
        ),
        (
            "a model with no id is left out",
            vec![
                model("", "Nameless", false, vec![]),
                model("b", "B", false, vec![]),
            ],
            vec![("b", "B", false, vec![])],
            vec![codes::CATALOG_EMPTY_ID],
        ),
        (
            "a model with no label shows its id",
            vec![model("a", " ", false, vec![])],
            vec![("a", "a", false, vec![])],
            vec![codes::CATALOG_NO_LABEL],
        ),
        (
            "the first of two models with one id wins",
            vec![
                model("a", "first", false, vec![]),
                model("a", "second", true, vec![]),
            ],
            vec![("a", "first", false, vec![])],
            vec![codes::CATALOG_DUPLICATE],
        ),
        (
            "an option with no id is left out",
            vec![model(
                "a",
                "A",
                false,
                vec![option(" ", OptionKind::Toggle, &[], None), effort(None)],
            )],
            vec![("a", "A", false, vec![("effort", None)])],
            vec![codes::CATALOG_EMPTY_ID],
        ),
        (
            "the first of two options with one id in a model wins",
            vec![model(
                "a",
                "A",
                false,
                vec![effort(Some("low")), effort(Some("high"))],
            )],
            vec![("a", "A", false, vec![("effort", Some("low"))])],
            vec![codes::CATALOG_DUPLICATE],
        ),
        (
            "two models may each have an option with the same id",
            vec![
                model("a", "A", false, vec![effort(None)]),
                model("b", "B", false, vec![effort(None)]),
            ],
            vec![
                ("a", "A", false, vec![("effort", None)]),
                ("b", "B", false, vec![("effort", None)]),
            ],
            vec![],
        ),
        (
            "a choice default that is not a choice is cleared, other kinds keep theirs",
            vec![model(
                "a",
                "A",
                false,
                vec![
                    effort(Some("max")),
                    option("fast", OptionKind::Toggle, &[], Some("true")),
                    option("budget", OptionKind::Number, &[], Some("10")),
                ],
            )],
            vec![(
                "a",
                "A",
                false,
                vec![
                    ("effort", None),
                    ("fast", Some("true")),
                    ("budget", Some("10")),
                ],
            )],
            vec![codes::CATALOG_BAD_DEFAULT],
        ),
        (
            "only the first default model stays the default",
            vec![
                model("a", "A", false, vec![]),
                model("b", "B", true, vec![]),
                model("c", "C", true, vec![]),
            ],
            vec![
                ("a", "A", false, vec![]),
                ("b", "B", true, vec![]),
                ("c", "C", false, vec![]),
            ],
            vec![codes::CATALOG_MANY_DEFAULTS],
        ),
        (
            "a dropped duplicate does not count as a second default",
            vec![
                model("a", "A", true, vec![]),
                model("a", "A again", true, vec![]),
            ],
            vec![("a", "A", true, vec![])],
            vec![codes::CATALOG_DUPLICATE],
        ),
    ];
    for (name, input, want, want_codes) in cases {
        let (models, notices) = tidy(input);
        let codes = warning_codes(name, &notices);
        let got: Vec<Row<'_>> = models
            .iter()
            .map(|m| {
                let options = m
                    .options
                    .iter()
                    .map(|o| (o.id.as_str(), o.default.as_deref()))
                    .collect();
                (m.id.as_str(), m.label.as_str(), m.is_default, options)
            })
            .collect();
        assert_eq!(got, want, "{name}");
        assert_eq!(codes, want_codes, "{name}");
    }
}

fn warning_codes<'a>(name: &str, notices: &'a [EventBody]) -> Vec<&'a str> {
    notices
        .iter()
        .map(|notice| match notice {
            EventBody::Notice {
                level: Level::Warn,
                code: Some(code),
                ..
            } => code.as_str(),
            other => panic!("{name}: not a coded warning: {other:?}"),
        })
        .collect()
}

fn command(name: &str, description: &str) -> ProviderCommand {
    ProviderCommand {
        name: name.into(),
        description: description.into(),
        args_hint: None,
        source: CommandSource::Provider,
    }
}

#[test]
fn tidy_commands_keeps_one_clean_whole_list() {
    // Name, input, kept (name, description), warning codes in order.
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, Vec<ProviderCommand>, Vec<(&str, &str)>, Vec<&str>)> = vec![
        (
            "a clean list is kept as is",
            vec![command("review", "R"), command("clear", "C")],
            vec![("review", "R"), ("clear", "C")],
            vec![],
        ),
        (
            "a leading slash is stripped",
            vec![command("/review", "R")],
            vec![("review", "R")],
            vec![],
        ),
        (
            "a command with no name is left out",
            vec![command("", "x"), command("/", "y"), command("ok", "z")],
            vec![("ok", "z")],
            vec![codes::CATALOG_EMPTY_ID, codes::CATALOG_EMPTY_ID],
        ),
        (
            "the first of two commands with one name wins",
            vec![command("review", "first"), command("/review", "second")],
            vec![("review", "first")],
            vec![codes::CATALOG_DUPLICATE],
        ),
    ];
    for (name, input, want, want_codes) in cases {
        let (commands, notices) = tidy_commands(input);
        let got: Vec<(&str, &str)> = commands
            .iter()
            .map(|c| (c.name.as_str(), c.description.as_str()))
            .collect();
        assert_eq!(got, want, "{name}");
        assert_eq!(warning_codes(name, &notices), want_codes, "{name}");
    }
}

fn mode(id: &str, bypass: bool) -> ModeSpec {
    ModeSpec {
        id: id.into(),
        name: id.to_uppercase(),
        description: String::new(),
        h7: None,
        bypass,
    }
}

#[test]
fn the_manifest_modes_but_bypass_ones_are_the_mode_option() {
    let o = mode_option(&[
        mode("plan", false),
        mode("default", false),
        mode("yolo", true),
    ])
    .unwrap();
    let values: Vec<&str> = o.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!((o.id.as_str(), values), ("mode", vec!["plan", "default"]));
    assert_eq!(o.default.as_deref(), Some("default"));
    assert_eq!(mode_option(&[mode("yolo", true)]), None);
    assert_eq!(mode_option(&[]), None);
}

#[test]
fn an_added_option_never_replaces_the_providers_own() {
    let own = option("mode", OptionKind::Choice, &["code"], None);
    let models = vec![
        model("a", "A", true, vec![own.clone()]),
        model("b", "B", false, Vec::new()),
    ];
    let added = mode_option(&[mode("default", false)]);
    let out = with_option(models.clone(), added.clone());
    assert_eq!(out[0].options, vec![own]);
    assert_eq!(out[1].options, vec![added.unwrap()]);
    assert_eq!(with_option(models.clone(), None), models);
}

#[test]
fn a_mode_takes_its_risk_from_the_h7_mode_it_is() {
    let as_h7 = |id: &str, h7: &str| ModeSpec {
        h7: Some(h7.into()),
        ..mode(id, false)
    };
    let o = mode_option(&[
        as_h7("default", "default"),
        as_h7("acceptEdits", "acceptEdits"),
        as_h7("plan", "plan"),
        as_h7("auto", "auto"),
        mode("own", false),
    ])
    .unwrap();
    let risks: Vec<(&str, Option<Risk>)> = o
        .choices
        .iter()
        .map(|c| (c.value.as_str(), c.risk))
        .collect();
    assert_eq!(
        risks,
        [
            ("default", None),
            ("acceptEdits", Some(Risk::Elevated)),
            ("plan", None),
            ("auto", Some(Risk::Elevated)),
            ("own", None),
        ]
    );
    assert_eq!(
        mode_risk(Some("bypassPermissions"), false),
        Some(Risk::Bypass)
    );
    assert_eq!(mode_risk(Some("default"), true), Some(Risk::Bypass));
    assert_eq!(mode_risk(None, true), Some(Risk::Bypass));
    assert_eq!(mode_risk(None, false), None);
}

#[test]
fn a_choice_with_no_risk_reads_and_writes_as_before() {
    let old: OptionChoice = serde_json::from_str(r#"{"value":"a","label":"A"}"#).unwrap();
    assert_eq!(old.risk, None);
    assert!(!serde_json::to_string(&old).unwrap().contains("risk"));
    let bypass = OptionChoice {
        risk: Some(Risk::Bypass),
        ..old
    };
    assert!(
        serde_json::to_string(&bypass)
            .unwrap()
            .contains(r#""risk":"bypass""#)
    );
}
