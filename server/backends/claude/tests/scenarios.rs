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
        // backend.toml says subagents are mirrored: the scenario that
        // proves it must give agent-scoped events, not only main ones.
        if path.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("subagents")) {
            assert!(
                events.iter().any(|e| e.agent.is_some()),
                "{}: no agent-scoped event",
                path.display()
            );
        }
        let main: Vec<&EventBody> = events
            .iter()
            .filter(|e| e.agent.is_none())
            .map(|e| &e.body)
            .collect();
        assert!(
            matches!(main.first(), Some(EventBody::Started { .. })),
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

/// The drift watch reads only h7-claude's fixtures README; the manifest's
/// `checked_version` must name the same version, or `check_version` calls
/// an already checked CLI `Newer`.
#[test]
fn checked_version_matches_the_last_drift_check() {
    let readme = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../h7-claude/tests/fixtures/README.md"),
    )
    .unwrap();
    let line = readme
        .lines()
        .find_map(|l| l.strip_prefix("Last drift check: "))
        .expect("the README has a \"Last drift check\" line");
    let readme_version = line.split_whitespace().next().unwrap();
    let backend = ClaudeBackend::new().unwrap();
    let checked = backend
        .manifest()
        .install
        .as_ref()
        .and_then(|i| i.checked_version.as_deref());
    assert_eq!(checked, Some(readme_version));
}
