#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_codex::{CodexBackend, MANIFEST};
use h7_backend_contract::*;

#[test]
fn the_manifest_loads_and_says_what_codex_can_do() {
    let backend = CodexBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(backend.id(), "codex");
    assert_eq!(m.backend.protocol, "codex-app-server");
    assert_eq!(m.backend.kind, BackendKind::Cli);
    assert!(m.capabilities.resume && !m.capabilities.fork && !m.capabilities.cost);
    assert_eq!(m.capabilities.effort, EffortWhen::PerTurn);
    assert_eq!(m.capabilities.subagents, SubagentSupport::Mirrored);
    assert!(m.models.is_empty(), "codex lists its models live");
    assert!(m.modes.iter().any(|mode| mode.bypass));
    assert_eq!(
        m.check_version("codex-cli 0.178.0"),
        VersionCheck::Supported
    );
}

#[test]
fn its_parser_reads_a_recorded_turn() {
    let backend = CodexBackend::new().unwrap();
    let mut parser = backend
        .parser(&ParserOptions {
            session_id: Some("t".into()),
            ..ParserOptions::default()
        })
        .unwrap();
    let events = bodies(replay(
        parser.as_mut(),
        include_bytes!("fixtures/codex-0.178.0/turn.jsonl"),
        512,
    ));
    assert!(matches!(
        events.last().unwrap(),
        EventBody::TurnEnded {
            duration_ms: 900,
            ..
        }
    ));
}

#[test]
fn the_manifest_constant_is_what_the_backend_holds() {
    let backend = CodexBackend::new().unwrap();
    assert_eq!(
        &BackendManifest::parse(MANIFEST).unwrap(),
        backend.manifest()
    );
}

#[test]
fn only_bypass_permissions_runs_without_asking() {
    let backend = CodexBackend::new().unwrap();
    let modes = &backend.manifest().modes;
    let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["default", "acceptEdits", "plan", "bypassPermissions"]);
    let bypass: Vec<&str> = modes
        .iter()
        .filter(|m| m.bypass)
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(bypass, ["bypassPermissions"]);
    assert!(modes.iter().all(|m| m.h7.as_deref() == Some(m.id.as_str())));
}

#[test]
fn it_declares_the_sandboxes_and_efforts_codex_takes() {
    let backend = CodexBackend::new().unwrap();
    let caps = &backend.manifest().capabilities;
    assert_eq!(
        caps.sandbox_modes,
        ["read-only", "workspace-write", "danger-full-access"]
    );
    assert_eq!(
        caps.efforts,
        ["none", "minimal", "low", "medium", "high", "xhigh"]
    );
}

#[test]
fn its_effort_setting_defaults_to_medium() {
    let backend = CodexBackend::new().unwrap();
    let schema = backend.manifest().settings_schema();
    let effort = &schema["properties"]["effort"];
    assert_eq!(effort["type"], "string");
    assert_eq!(effort["default"], "medium");
    assert_eq!(
        effort["enum"],
        serde_json::json!(["none", "minimal", "low", "medium", "high", "xhigh"])
    );
    assert!(schema.get("required").is_none());
}

#[test]
fn versions_around_the_checked_one_are_flagged() {
    let backend = CodexBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(
        m.check_version("codex-cli 0.177.0"),
        VersionCheck::TooOld {
            min: "0.178.0".into()
        }
    );
    assert_eq!(
        m.check_version("codex-cli 0.179.0"),
        VersionCheck::Newer {
            checked: "0.178.0".into()
        }
    );
    assert_eq!(m.check_version("codex"), VersionCheck::Unknown);
    let install = m.install.as_ref().unwrap();
    assert_eq!(install.program, "codex");
    assert_eq!(install.version_args, ["--version"]);
}
