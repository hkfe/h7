#![allow(clippy::unwrap_used)]

use std::path::Path;

use h7_backend::fake::FakeBackend;
use h7_backend::{Caps as RawCaps, Catalog, ModeInfo, ModelInfo};
use serde_json::json;

use super::*;
use crate::services::SCOPE_DENIED;

fn mode(h7: H7Mode, name: &str) -> ModeInfo {
    ModeInfo {
        id: h7.id().into(),
        name: name.into(),
        description: format!("{name} mode"),
        h7: Some(h7),
        bypass: h7 == H7Mode::BypassPermissions,
    }
}

fn model(id: &str, name: &str, efforts: &[&str], hidden: bool) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: name.into(),
        description: format!("about {id}"),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        hidden,
        ..ModelInfo::default()
    }
}

fn listed(id: &str, enabled: bool) -> h7_core::backends::BackendInfo {
    h7_core::backends::BackendInfo {
        id: id.into(),
        name: format!("{id} CLI"),
        enabled,
        experimental: !enabled,
        why: (!enabled).then(|| "set enabled = true".to_string()),
    }
}

/// A Claude-like backend and a bare one that is not enabled.
fn host() -> BackendsHost {
    let rich = FakeBackend::new("rich")
        .with_caps(RawCaps {
            fork: true,
            resume: true,
            effort: Effort::AtLaunch,
            subagents: Subagents::Nested,
            mcp: true,
            usage_limits: true,
            ..RawCaps::default()
        })
        .with_catalog(Catalog {
            models: vec![
                model("big", "Big", &["low", "high"], false),
                model("small", "", &["high", "max"], false),
                model("secret", "Secret", &[], true),
            ],
            modes: vec![mode(H7Mode::Default, "Ask"), mode(H7Mode::Plan, "Plan")],
            default_model: None,
            efforts: Vec::new(),
        });
    let bare = FakeBackend::new("bare");
    BackendsHost::new(vec![
        entry(&listed("rich", true), Arc::new(rich)),
        entry(&listed("bare", false), Arc::new(bare)),
    ])
}

#[test]
fn caps_and_choices_come_from_the_driver_not_from_names() {
    let host = host();
    let rich = host.get("rich").unwrap();
    assert_eq!(
        rich.caps,
        Caps {
            steer: false,
            fork: true,
            resume: true,
            effort: true,
            plan: true,
            mcp: true,
            subagents: true,
            usage_limits: true,
        }
    );
    let ids = |c: &[Choice]| c.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&rich.modes), ["default", "plan"]);
    assert_eq!(rich.modes[1].label, "Plan");
    // Hidden models are left out; an empty name falls back to the id.
    assert_eq!(ids(&rich.models), ["big", "small"]);
    assert_eq!(rich.models[1].label, "small");
    assert_eq!(rich.models[0].description, "about big");
    assert_eq!(ids(&rich.efforts), ["low", "high", "max"]);

    let bare = host.get("bare").unwrap();
    assert_eq!(
        bare.caps,
        Caps {
            resume: true,
            ..Caps::default()
        }
    );
    assert!(bare.modes.is_empty() && bare.models.is_empty() && bare.efforts.is_empty());
    assert!(!bare.enabled && bare.experimental);
    assert_eq!(bare.why.as_deref(), Some("set enabled = true"));
    assert!(host.get("nope").is_none());
}

#[test]
fn all_lists_every_backend_and_follows_changes() {
    let host = host();
    let mut all = host.all();
    let ids: Vec<String> = all.borrow().iter().map(|b| b.id.clone()).collect();
    assert_eq!(ids, ["rich", "bare"]);
    all.mark_unchanged();
    // The same list again changes nothing.
    let same = host.lock().entries.clone();
    host.set(same);
    assert!(!all.has_changed().unwrap());
    host.set(vec![entry(
        &listed("bare", true),
        Arc::new(FakeBackend::new("bare")),
    )]);
    assert!(all.has_changed().unwrap());
    assert_eq!(all.borrow_and_update().len(), 1);
    assert!(host.get("rich").is_none());
    assert!(host.get("bare").unwrap().enabled);
}

#[test]
fn of_follows_the_thread_and_refuses_one_it_does_not_know() {
    let host = host();
    assert!(host.of("t1").is_err());
    host.bound("t1", "rich");
    assert_eq!(host.of("t1").unwrap().id, "rich");
    host.bound("t1", "bare");
    assert_eq!(host.of("t1").unwrap().id, "bare");
    host.closed("t1");
    let err = host.of("t1").unwrap_err();
    assert_eq!(err.code, crate::services::BAD_ARGUMENT);
}

#[test]
fn model_labels_come_from_the_backend() {
    let host = host();
    assert_eq!(host.model_label("rich", "big"), "Big");
    assert_eq!(host.model_label("rich", "other[1m]"), "other");
    assert_eq!(host.model_label("nope", "x[1m]"), "x[1m]");
    // Claude Code's driver shortens its ids.
    let claude = h7_claude::ClaudeBackend::new("claude");
    let host = BackendsHost::new(vec![entry(&listed("claude", true), Arc::new(claude))]);
    assert_eq!(
        host.model_label("claude", "claude-opus-5-5[1m]"),
        "opus 5.5"
    );
    assert!(host.get("claude").unwrap().caps.mcp);
}

#[test]
fn hook_needs_scope_hooks_and_only_observes() {
    let host = host();
    let plain = Caller::new("plain");
    let err = host.listen(&plain, &[]).unwrap_err();
    assert_eq!(err.code, SCOPE_DENIED);
    assert!(
        err.message.contains("add hooks to [services] backends"),
        "{}",
        err.message
    );

    let spy = Caller::new("spy");
    host.listen(&spy, &["hooks"]).unwrap();
    host.hooked("t1", "PreToolUse", &json!({"tool_name": "Bash"}));
    assert!(host.take(&plain).is_empty());
    let fired = host.take(&spy);
    assert_eq!(
        fired,
        [Fired(
            "t1".into(),
            RawHook {
                name: "PreToolUse".into(),
                payload: json!({"tool_name": "Bash"}),
            }
        )]
    );
    assert!(host.take(&spy).is_empty());
    host.unload(&spy);
    host.hooked("t1", "Stop", &json!({}));
    assert!(host.take(&spy).is_empty());
}

#[test]
fn a_slow_listener_keeps_only_the_newest_hooks() {
    let host = host();
    let spy = Caller::new("spy");
    host.listen(&spy, &["hooks"]).unwrap();
    for n in 0..QUEUE_CAP + 5 {
        host.hooked("t1", &format!("E{n}"), &json!(null));
    }
    let fired = host.take(&spy);
    assert_eq!(fired.len(), QUEUE_CAP);
    assert_eq!(fired[0].1.name, "E5");
}

#[test]
fn the_real_registry_lists_disabled_backends_with_their_caps() {
    let (registry, errors) = h7_core::backends::Backends::from_table(
        &crate::backends::Drivers,
        Path::new("claude"),
        None,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let entries = entries(&registry);
    let ids: Vec<&str> = entries.iter().map(|e| e.info.id.as_str()).collect();
    assert_eq!(ids, ["claude", "codex", "gemini", "opencode"]);
    let claude = &entries[0].info;
    assert!(claude.enabled && claude.caps.plan && claude.caps.usage_limits);
    assert!(claude.models.iter().any(|m| m.id == "haiku"));
    let codex = &entries[1].info;
    assert!(!codex.enabled && codex.why.is_some());
    assert!(codex.caps.plan && !codex.caps.mcp);
}

// Codex tells its models only once a chat has started: Get and All show
// them from then on, not the empty list read at startup.
#[test]
fn get_shows_the_models_a_cli_told_after_startup() {
    let program = Path::new("codex-that-told-backends-get");
    let codex = h7_codex::CodexBackend::new(program);
    let host = BackendsHost::new(vec![entry(&listed("codex", true), Arc::new(codex))]);
    let all = host.all();
    assert!(host.get("codex").unwrap().models.is_empty());

    let told = vec![model("gpt-a", "GPT A", &["low", "ultra"], false)];
    h7_backend::live::learn("codex", program, told, None);
    let codex = host.get("codex").unwrap();
    let ids: Vec<&str> = codex.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-a"]);
    let efforts: Vec<&str> = codex.efforts.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(efforts, ["low", "ultra"]);
    assert!(all.has_changed().unwrap());
    assert_eq!(all.borrow()[0], codex);
}
