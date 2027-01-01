//! A provider's offer as the catalog service's `provider_set` report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::BackendManifest;
use h7_backend_contract::catalog::{
    CommandSource, ModelOption, OptionChoice, OptionKind, ProviderCommand, ProviderModel, Risk,
    effort_option,
};
use h7_backend_services::offers::{hook_coverage, plugin_tools, provider_down, provider_set};
use h7_services_api::pb::catalog as c;

#[test]
fn an_offer_keeps_every_model_option_and_command_the_provider_reported() {
    let effort = effort_option(
        vec![
            OptionChoice {
                value: "low".into(),
                label: "Low".into(),
                help: String::new(),
                risk: None,
            },
            OptionChoice {
                value: "high".into(),
                label: "High".into(),
                help: "Thinks longer".into(),
                risk: None,
            },
        ],
        Some("high".into()),
    )
    .unwrap();
    let opus = ProviderModel {
        id: "opus[1m]".into(),
        label: "Opus".into(),
        help: "The largest".into(),
        images: true,
        is_default: true,
        context_window: Some(1_000_000),
        options: vec![effort],
        ..Default::default()
    };
    let old = ProviderModel {
        id: "old".into(),
        label: "Old".into(),
        hidden: true,
        context_window: Some(u64::MAX),
        ..Default::default()
    };
    let review = ProviderCommand {
        name: "review".into(),
        description: "Review the diff".into(),
        args_hint: Some("[pr]".into()),
        source: CommandSource::Skill,
    };
    let p = provider_set("claude", "Claude", 1, vec![opus, old], vec![review]);
    assert_eq!((p.id.as_str(), p.label.as_str()), ("claude", "Claude"));
    assert!(p.enabled && p.reason.is_none());
    assert_eq!(p.order, 1);

    let m = &p.models[0];
    assert_eq!(m.id, "opus[1m]");
    assert!(m.default && !m.hidden);
    assert_eq!((m.images, m.context_window), (Some(true), Some(1_000_000)));
    let o = &m.options[0];
    assert_eq!(o.id, "effort");
    assert_eq!(o.kind, c::OptionKind::Choice as i32);
    assert_eq!(o.default.as_deref(), Some("high"));
    assert!(o.enabled && o.value.is_none());
    let values: Vec<&str> = o.choices.iter().map(|ch| ch.value.as_str()).collect();
    assert_eq!(values, ["low", "high"]);
    assert_eq!(o.choices[1].help, "Thinks longer");

    let hidden = &p.models[1];
    assert!(hidden.hidden && hidden.images.is_none());
    assert_eq!(
        hidden.context_window,
        Some(u32::MAX),
        "a huge window saturates"
    );

    assert_eq!(p.commands[0].name, "review");
    assert_eq!(p.commands[0].args_hint, "[pr]");
}

#[test]
fn a_provider_that_cannot_run_is_disabled_with_its_reason_and_no_lists() {
    let p = provider_down("acp", "ACP", 2, "no agent is set up".into());
    assert!(!p.enabled);
    assert_eq!(p.reason.as_deref(), Some("no agent is set up"));
    assert!(p.models.is_empty() && p.commands.is_empty());
    assert_eq!(p.order, 2);
}

#[test]
fn a_choices_risk_becomes_the_catalogs_risk() {
    let choice = |value: &str, risk: Option<Risk>| OptionChoice {
        value: value.into(),
        label: value.into(),
        help: String::new(),
        risk,
    };
    let mode = ModelOption {
        id: "mode".into(),
        label: "Mode".into(),
        help: String::new(),
        kind: OptionKind::Choice,
        choices: vec![
            choice("default", None),
            choice("acceptEdits", Some(Risk::Elevated)),
            choice("bypassPermissions", Some(Risk::Bypass)),
            choice("plain", Some(Risk::Normal)),
        ],
        default: None,
    };
    let m = ProviderModel {
        id: "m".into(),
        label: "M".into(),
        options: vec![mode],
        ..Default::default()
    };
    let p = provider_set("claude", "Claude", 0, vec![m], Vec::new());
    let risks: Vec<Option<i32>> = p.models[0].options[0]
        .choices
        .iter()
        .map(|ch| ch.risk)
        .collect();
    assert_eq!(
        risks,
        [
            None,
            Some(c::Risk::Elevated as i32),
            Some(c::Risk::Bypass as i32),
            Some(c::Risk::Normal as i32),
        ]
    );
    assert_eq!(
        (p.takes_over, p.default),
        (None, None),
        "the caller fills them"
    );
}

/// Each backend's `hook_coverage`, by point, as `(point, reach)`.
fn coverage_of(toml: &str) -> Vec<(String, c::HookReach)> {
    let manifest = BackendManifest::parse(toml).unwrap();
    hook_coverage(&manifest)
        .into_iter()
        .map(|h| (h.point, c::HookReach::try_from(h.reach).unwrap()))
        .collect()
}

fn reach(coverage: &[(String, c::HookReach)], point: &str) -> c::HookReach {
    coverage
        .iter()
        .find(|(p, _)| p == point)
        .map(|(_, r)| *r)
        .unwrap_or_else(|| panic!("no {point} in {coverage:?}"))
}

#[test]
fn each_backend_says_how_much_tool_check_sees() {
    let backends = [
        (
            "claude",
            include_str!("../../../claude/backend.toml"),
            c::HookReach::All,
        ),
        (
            "api",
            include_str!("../../../api/backend.toml"),
            c::HookReach::All,
        ),
        (
            "codex",
            include_str!("../../../codex/backend.toml"),
            c::HookReach::Asked,
        ),
        (
            "acp",
            include_str!("../../../acp/backend.toml"),
            c::HookReach::Asked,
        ),
    ];
    for (id, toml, tool_check) in backends {
        let coverage = coverage_of(toml);
        assert_eq!(reach(&coverage, "tool.check"), tool_check, "{id}");
        // H7 runs these itself, whatever the backend.
        assert_eq!(
            reach(&coverage, "prompt.before_send"),
            c::HookReach::All,
            "{id}"
        );
        assert_eq!(reach(&coverage, "turn.on_stop"), c::HookReach::All, "{id}");
        let points = h7_services_api::registry::HOOKS.len();
        assert_eq!(coverage.len(), points, "{id}: one entry per point");
    }
}

#[test]
fn a_backend_without_hooks_claims_only_what_it_asks_about() {
    let coverage = coverage_of(
        "[backend]\nid = \"other\"\nname = \"Other\"\nkind = \"cli\"\nprotocol = \"other-json\"\n",
    );
    assert_eq!(reach(&coverage, "tool.check"), c::HookReach::Asked);
}

#[test]
fn an_unknown_hooks_key_is_refused() {
    let toml = "[backend]\nid = \"other\"\nname = \"Other\"\nkind = \"cli\"\nprotocol = \"other-json\"\n\n[hooks]\ntool_check = \"some\"\n";
    assert!(BackendManifest::parse(toml).is_err());
    let toml = "[backend]\nid = \"other\"\nname = \"Other\"\nkind = \"cli\"\nprotocol = \"other-json\"\n\n[hooks]\non_stop = \"all\"\n";
    assert!(BackendManifest::parse(toml).is_err());
}

/// Each backend says how its agent gets plugin tools (plugin API v3
/// 14.1): the `api` backend runs them itself, and the CLIs get none until
/// their MCP adapter hands them the endpoint.
#[test]
fn each_backend_says_how_its_agent_gets_plugin_tools() {
    let backends = [
        (
            "api",
            include_str!("../../../api/backend.toml"),
            c::PluginTools::Native,
        ),
        (
            "claude",
            include_str!("../../../claude/backend.toml"),
            c::PluginTools::None,
        ),
        (
            "codex",
            include_str!("../../../codex/backend.toml"),
            c::PluginTools::None,
        ),
        (
            "acp",
            include_str!("../../../acp/backend.toml"),
            c::PluginTools::None,
        ),
    ];
    for (id, toml, want) in backends {
        let manifest = BackendManifest::parse(toml).unwrap();
        assert_eq!(plugin_tools(&manifest), want, "{id}");
    }
    let bare =
        "[backend]\nid = \"other\"\nname = \"Other\"\nkind = \"cli\"\nprotocol = \"other-json\"\n";
    let manifest = BackendManifest::parse(bare).unwrap();
    assert_eq!(plugin_tools(&manifest), c::PluginTools::None);
}
