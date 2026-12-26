use h7_backend_contract::catalog::tidy;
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
            })
            .collect(),
        default: default.map(str::to_owned),
    }
}

fn effort(default: Option<&str>) -> ModelOption {
    option("effort", OptionKind::Choice, &["low", "high"], default)
}

/// A kept model: id, label, is_default, then each option's id and default.
type Kept = (&'static str, &'static str, bool, Vec<Opt>);
type Opt = (&'static str, Option<&'static str>);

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
        let got: Vec<(&str, &str, bool, Vec<(&str, Option<&str>)>)> = models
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
        let codes: Vec<&str> = notices
            .iter()
            .map(|notice| match notice {
                EventBody::Notice {
                    level: Level::Warn,
                    code: Some(code),
                    ..
                } => code.as_str(),
                other => panic!("{name}: not a coded warning: {other:?}"),
            })
            .collect();
        assert_eq!(codes, want_codes, "{name}");
    }
}
