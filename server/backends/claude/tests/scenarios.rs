#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_claude::ClaudeBackend;
use h7_backend_contract::*;

#[test]
fn the_manifest_loads_and_says_what_claude_code_can_do() {
    let backend = ClaudeBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(backend.id(), "claude");
    assert_eq!(m.backend.protocol, "claude-stream-json");
    assert!(m.capabilities.fork && m.capabilities.resume && m.capabilities.cost);
    assert_eq!(m.capabilities.subagents, SubagentSupport::Mirrored);
    assert_eq!(m.default_model().unwrap().id, "opus");
    assert!(
        m.modes
            .iter()
            .any(|mode| mode.id == "bypassPermissions" && mode.bypass)
    );
    assert_eq!(
        m.check_version("2.1.356 (Claude Code)"),
        VersionCheck::Supported
    );
    assert!(matches!(
        m.check_version("2.1.400 (Claude Code)"),
        VersionCheck::Newer { .. }
    ));
}

/// Every devtools/fake-claude scenario, replayed through the backend's
/// parser in odd chunks: one session start, one main turn, no bad line.
#[test]
fn every_fake_claude_scenario_parses_cleanly() {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../devtools/fake-claude/scenarios");
    let backend = ClaudeBackend::new().unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(&root).unwrap() {
        let path = entry.unwrap().path().join("fake-claude.jsonl");
        if !path.is_file() {
            continue;
        }
        seen += 1;
        let bytes = std::fs::read(&path).unwrap();
        let mut parser = backend
            .parser(&ParserOptions {
                now_ms: Some(1_700_000_000_000),
                ..ParserOptions::default()
            })
            .unwrap();
        let events = replay(parser.as_mut(), &bytes, 97);
        let main: Vec<&EventBody> = events
            .iter()
            .filter(|e| e.agent.is_none())
            .map(|e| &e.body)
            .collect();
        assert!(
            matches!(main[0], EventBody::Started { .. }),
            "{}",
            path.display()
        );
        assert_eq!(
            main.iter()
                .filter(|b| matches!(b, EventBody::TurnStarted))
                .count(),
            1,
            "{}",
            path.display()
        );
        assert_eq!(
            main.iter()
                .filter(|b| matches!(b, EventBody::TurnEnded { .. }))
                .count(),
            1,
            "{}",
            path.display()
        );
        assert!(
            !main.iter().any(
                |b| matches!(b, EventBody::Notice { code: Some(c), .. } if c == codes::BAD_LINE)
            ),
            "{}",
            path.display()
        );
    }
    assert_eq!(seen, 4, "approval, long, subagents, tools");
}
