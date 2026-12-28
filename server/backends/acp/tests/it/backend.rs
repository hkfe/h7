#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_acp::{AcpBackend, MANIFEST};
use h7_backend_contract::*;
use serde_json::json;

const TURN: &[u8] = include_bytes!("../fixtures/acp-v1/turn.jsonl");

#[test]
fn the_manifest_loads_and_needs_a_command() {
    let backend = AcpBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(backend.id(), "acp");
    assert_eq!(m.backend.protocol, "acp");
    assert!(
        !m.capabilities.resume,
        "until session/load is proven per agent"
    );
    assert_eq!(m.capabilities.subagents, SubagentSupport::None);
    assert!(m.install.is_none() && m.models.is_empty());
    assert!(m.settings["command"].required);
    assert_eq!(m.settings_schema()["required"], json!(["command"]));
}

#[test]
fn the_catalog_comes_from_the_agent_not_the_manifest() {
    // Client parity: models, modes and efforts come from the agent's own
    // session answer, so the manifest lists none of them.
    let backend = AcpBackend::new().unwrap();
    let m = backend.manifest();
    assert!(m.models.is_empty() && m.modes.is_empty());
    assert!(m.capabilities.efforts.is_empty());
    assert!(!m.settings.contains_key("effort"));
}

#[test]
fn its_parser_reads_a_turn_without_being_told_the_prompt_id() {
    let backend = AcpBackend::new().unwrap();
    let mut parser = backend.parser(&ParserOptions::default()).unwrap();
    let events = bodies(replay(parser.as_mut(), TURN, 64));
    assert!(matches!(
        events.last().unwrap(),
        EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        }
    ));
    assert!(
        events.contains(&EventBody::ThinkingDelta {
            text: "Look.".into()
        }),
        "{events:?}"
    );
    assert!(
        events.contains(&EventBody::TextDelta {
            text: "Done.".into()
        }),
        "{events:?}"
    );
}

#[test]
fn the_embedded_manifest_is_the_file_on_disk() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("backend.toml");
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert_eq!(MANIFEST, on_disk);
    let loaded = BackendManifest::load(&path).unwrap();
    assert_eq!(loaded.backend.id, AcpBackend::new().unwrap().id());
}

#[test]
fn args_default_to_an_empty_string_list() {
    let schema = AcpBackend::new().unwrap().manifest().settings_schema();
    let args = &schema["properties"]["args"];
    assert_eq!(args["default"], json!([]));
    assert_eq!(args["items"]["type"], "string");
}

#[test]
fn a_resumed_session_id_reaches_the_parser() {
    let backend = AcpBackend::new().unwrap();
    let options = ParserOptions {
        session_id: Some("other".into()),
        ..ParserOptions::default()
    };
    let mut parser = backend.parser(&options).unwrap();
    let events = bodies(replay(parser.as_mut(), TURN, 64));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            EventBody::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("not ours"), "{events:?}");
    assert!(!text.contains("Done."), "{events:?}");
}
