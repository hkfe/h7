#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::BackendManifest;
use h7_backend_services::{backend_info, catalog, claude_model_label, mark_models, plugin_info};
use h7_svc_backends::Catalog;

const MANIFEST: &str = r#"
[backend]
id = "claude"
name = "Claude Code"
kind = "cli"
protocol = "claude-stream-json"

[capabilities]
fork = true
resume = true
subagents = "mirrored"
images = true
steer = false

[[models]]
id = "opus"
name = "Opus"
context = 200000
max_output = 32000
default = true

[[modes]]
id = "plan"
name = "Plan"
"#;

#[test]
fn a_manifest_becomes_catalog_data() {
    let m = BackendManifest::parse(MANIFEST).unwrap();
    let info = backend_info(&m);
    assert_eq!(
        (
            info.id.as_str(),
            info.kind.as_str(),
            info.subagents.as_str()
        ),
        ("claude", "cli", "mirrored")
    );
    assert!(info.fork && info.resume && info.images && !info.steer);
    assert_eq!(
        (
            info.models[0].id.as_str(),
            info.models[0].context,
            info.models[0].default
        ),
        ("opus", 200_000, true)
    );
    assert_eq!(info.modes[0].id, "plan");
    assert_eq!(catalog(&[m]).backends().len(), 1);
}

const API: &str = r#"
[backend]
id = "api"
name = "Claude API"
kind = "api"
protocol = "anthropic-messages"

[[models]]
id = "claude-opus-5-6"
name = "Claude Opus 5.6"
description = "The big one"
context = 1000000
max_output = 128000
price_input_per_mtok = 5.0
price_output_per_mtok = 25.0
efforts = ["low", "high"]
default_effort = "high"
images = false
hidden = true

[[modes]]
id = "yolo"
name = "Bypass"
description = "Skips approvals"
bypass = true

[install]
program = "curl"
hint = "Set an API key in the vault"
"#;

#[test]
fn an_api_manifest_keeps_prices_modes_and_the_install_hint() {
    let m = BackendManifest::parse(API).unwrap();
    let info = backend_info(&m);
    assert_eq!(
        (info.kind.as_str(), info.name.as_str()),
        ("api", "Claude API")
    );
    // No [capabilities]: every capability is off, subagents none.
    assert_eq!(info.subagents, "none");
    assert!(!info.fork && !info.resume && !info.images && !info.steer);
    let model = &info.models[0];
    assert_eq!(model.name, "Claude Opus 5.6");
    assert_eq!(model.description, "The big one");
    assert_eq!((model.context, model.max_output), (1_000_000, 128_000));
    assert_eq!(model.price_input_per_mtok, Some(5.0));
    assert_eq!(model.price_output_per_mtok, Some(25.0));
    assert_eq!(model.efforts, ["low", "high"]);
    assert_eq!(model.default_effort.as_deref(), Some("high"));
    assert!(model.hidden && !model.default && !model.images);
    let mode = &info.modes[0];
    assert_eq!(
        (
            mode.id.as_str(),
            mode.name.as_str(),
            mode.description.as_str()
        ),
        ("yolo", "Bypass", "Skips approvals")
    );
    assert!(mode.bypass);
    assert_eq!(info.install_hint, "Set an API key in the vault");
}

#[test]
fn no_install_section_gives_an_empty_hint_and_no_prices() {
    let info = backend_info(&BackendManifest::parse(MANIFEST).unwrap());
    assert_eq!(info.install_hint, "");
    assert_eq!(info.models[0].price_input_per_mtok, None);
    assert_eq!(info.models[0].default_effort, None);
}

#[test]
fn a_row_says_where_its_backend_comes_from() {
    let m = BackendManifest::parse(MANIFEST).unwrap();
    assert_eq!(backend_info(&m).source.as_deref(), Some("builtin"));
    let preset = plugin_info(&m, "kiro");
    assert_eq!(preset.source.as_deref(), Some("plugin:kiro"));
    assert_eq!(preset.id, "claude", "the rest is the manifest's");
    assert_eq!(preset.models.len(), 1);
    // A preset's own models come from its plugin; a built-in's from the
    // build, unless a plugin's model list added them.
    assert_eq!(preset.models[0].source.as_deref(), Some("plugin:kiro"));
    let mut info = backend_info(&m);
    let id = info.models[0].id.clone();
    assert_eq!(info.models[0].source.as_deref(), Some("builtin"));
    mark_models(&mut info, "lists", &[id]);
    assert_eq!(info.models[0].source.as_deref(), Some("plugin:lists"));
}

#[test]
fn the_catalog_keeps_manifest_order() {
    let both = [
        BackendManifest::parse(API).unwrap(),
        BackendManifest::parse(MANIFEST).unwrap(),
    ];
    let ids: Vec<String> = catalog(&both)
        .backends()
        .into_iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(ids, ["api", "claude"]);
    assert!(catalog(&[]).backends().is_empty());
}

#[test]
fn claude_model_ids_get_short_labels() {
    for (id, label) in [
        ("claude-opus-5-5[1m]", "opus 5.5"),
        ("claude-3-5-haiku-20241022", "haiku 3.5"),
        ("claude-sonnet-4-20250514", "sonnet 4"),
        ("opus", "opus"),
        ("Opus[1m]", "opus"),
        ("claude-fancy", "fancy"),
        ("", ""),
    ] {
        assert_eq!(claude_model_label(id), label, "{id}");
    }
}

#[test]
fn the_catalog_labels_claude_models_only() {
    let both = [
        BackendManifest::parse(API).unwrap(),
        BackendManifest::parse(MANIFEST).unwrap(),
    ];
    let c = catalog(&both);
    assert_eq!(
        c.model_label("claude", "claude-opus-5-5[1m]").as_deref(),
        Some("opus 5.5")
    );
    // Other backends and blank models fall back to the service's rules.
    assert_eq!(c.model_label("api", "claude-opus-5-6"), None);
    assert_eq!(c.model_label("claude", "  "), None);
}

const EFFORTS: &str = r#"
[backend]
id = "claude"
name = "Claude Code"
kind = "cli"
protocol = "claude-stream-json"

[capabilities]
efforts = ["low", "high"]

[[models]]
id = "opus"
name = "Opus"
context = 200000
max_output = 32000
efforts = ["max", "high"]
default_effort = "max"

[[models]]
id = "haiku"
name = "Haiku"
context = 200000
max_output = 32000
default_effort = "low"
"#;

#[test]
fn models_take_the_backend_efforts_plus_their_own() {
    let info = backend_info(&BackendManifest::parse(EFFORTS).unwrap());
    // Backend efforts first, then the model's own, no duplicates.
    assert_eq!(info.models[0].efforts, ["low", "high", "max"]);
    assert_eq!(info.models[1].efforts, ["low", "high"]);
    assert_eq!(info.models[1].default_effort.as_deref(), Some("low"));
}

#[test]
fn a_model_that_is_all_suffix_keeps_its_name() {
    assert_eq!(claude_model_label("[x]"), "[x]");
}
