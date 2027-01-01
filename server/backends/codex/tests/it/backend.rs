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
    // A moved thread's seed leaves Codex its reserve; it takes threads over.
    assert_eq!(m.seed.as_ref().unwrap().reserve_tokens, 16_000);
    assert!(m.takes_over());
    assert_eq!(m.window("gpt-5-codex"), Some(272_000));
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
        include_bytes!("../fixtures/codex-0.178.0/turn.jsonl"),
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
fn it_declares_the_sandboxes_codex_takes() {
    let backend = CodexBackend::new().unwrap();
    let caps = &backend.manifest().capabilities;
    assert_eq!(
        caps.sandbox_modes,
        ["read-only", "workspace-write", "danger-full-access"]
    );
}

#[test]
fn its_efforts_come_from_the_live_models_not_the_manifest() {
    // Client parity: each model in the live catalog carries its own effort
    // option, so the manifest keeps no second, possibly wrong, list.
    let backend = CodexBackend::new().unwrap();
    let m = backend.manifest();
    assert!(m.capabilities.efforts.is_empty());
    let effort = &m.settings["effort"];
    assert_eq!(effort.kind, SettingKind::String);
    assert!(effort.choices.is_empty() && effort.default.is_none());
    let schema = m.settings_schema();
    assert_eq!(schema["properties"]["effort"]["type"], "string");
    assert!(schema["properties"]["effort"].get("enum").is_none());
    assert!(schema.get("required").is_none());
}

#[test]
fn its_parser_keeps_the_resumed_context_until_codex_reports_usage() {
    let backend = CodexBackend::new().unwrap();
    let mut parser = backend
        .parser(&ParserOptions {
            session_id: Some("t".into()),
            context_tokens: 12345,
            ..ParserOptions::default()
        })
        .unwrap();
    let turn = concat!(
        r#"{"method":"turn/started","params":{"threadId":"t","turn":{"id":"a","items":[],"status":"inProgress"}}}"#,
        "\n",
        r#"{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"a","items":[],"status":"completed","durationMs":5}}}"#,
        "\n",
    );
    let events = bodies(replay(parser.as_mut(), turn.as_bytes(), 512));
    assert!(
        matches!(
            events.last().unwrap(),
            EventBody::TurnEnded {
                context_tokens: 12345,
                duration_ms: 5,
                ..
            }
        ),
        "{events:?}"
    );
}

#[test]
fn chunk_size_does_not_change_the_parsed_turn() {
    let backend = CodexBackend::new().unwrap();
    let bytes = include_bytes!("../fixtures/codex-0.178.0/turn.jsonl");
    let options = ParserOptions {
        session_id: Some("t".into()),
        ..ParserOptions::default()
    };
    let mut small = backend.parser(&options).unwrap();
    let mut large = backend.parser(&options).unwrap();
    let a = bodies(replay(small.as_mut(), bytes, 1));
    let b = bodies(replay(large.as_mut(), bytes, 4096));
    assert!(a.len() > 3);
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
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

#[test]
fn an_added_account_takes_no_key_provider_or_state_from_the_server() {
    let backend = CodexBackend::new().unwrap();
    let gone = [
        "CODEX_ACCESS_TOKEN",
        "CODEX_API_KEY",
        "CODEX_NEW_THING",
        "CODEX_SQLITE_HOME",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENAI_ORGANIZATION",
    ];
    let kept = ["CODEX_CA_CERTIFICATE", "SSL_CERT_FILE", "RUST_LOG", "PATH"];
    let folder = std::env::temp_dir().join("codex.k7fm2q9x");
    let made = backend
        .manifest()
        .account_env(&folder, gone.iter().chain(&kept), &EnvChanges::new())
        .unwrap();
    assert_eq!(made.left_out, gone);
    for name in kept {
        assert!(!made.env.contains_key(name), "{name}");
    }
    assert_eq!(
        made.env["CODEX_HOME"].as_deref(),
        Some(folder.to_str().unwrap())
    );
    // The main login's environment is the server's own.
    let own = EnvChanges::new();
    assert_eq!(backend.manifest().without_nested(&own), own);
}
