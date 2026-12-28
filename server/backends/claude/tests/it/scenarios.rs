#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_claude::ClaudeBackend;
use h7_backend_contract::*;

/// The manifest loads, and `check_version` calls the checked CLI version
/// supported and a later one newer. Its values are config (backend.toml):
/// the contract crate's manifest tests cover how they parse.
#[test]
fn the_manifest_loads_and_checks_the_cli_version() {
    let backend = ClaudeBackend::new().unwrap();
    let m = backend.manifest();
    assert_eq!(
        m.check_version("2.1.356 (Claude Code)"),
        VersionCheck::Supported
    );
    assert!(matches!(
        m.check_version("2.1.400 (Claude Code)"),
        VersionCheck::Newer { .. }
    ));
}

/// The four devtools/fake-claude scenarios are there, and each one, read
/// whole by the backend's parser, is clean: the main stream starts with
/// `Started`, has one turn start and one turn end, and no line is a bad
/// line. The subagents scenario gives agent-scoped events (backend.toml
/// says subagents are mirrored). Chunking is the contract suite's
/// (tests/contract.rs).
#[test]
fn every_fake_claude_scenario_parses_cleanly() {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../devtools/fake-claude/scenarios");
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|dir| dir.join("fake-claude.jsonl").is_file())
        .map(|dir| dir.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["approval", "long", "subagents", "tools"]);

    let backend = ClaudeBackend::new().unwrap();
    assert_eq!(
        backend.manifest().capabilities.subagents,
        SubagentSupport::Mirrored
    );
    for name in &names {
        let bytes = std::fs::read(root.join(name).join("fake-claude.jsonl")).unwrap();
        let mut parser = backend
            .parser(&ParserOptions {
                now_ms: Some(1_700_000_000_000),
                ..ParserOptions::default()
            })
            .unwrap();
        let mut events = parser.feed(&bytes);
        events.extend(parser.finish());
        assert!(
            !events.iter().any(
                |e| matches!(&e.body, EventBody::Notice { code: Some(c), .. } if c == codes::BAD_LINE)
            ),
            "{name}: a bad line"
        );
        let main: Vec<&EventBody> = events
            .iter()
            .filter(|e| e.agent.is_none())
            .map(|e| &e.body)
            .collect();
        assert!(
            matches!(main.first(), Some(EventBody::Started { .. })),
            "{name}: the main stream does not start with Started"
        );
        let count = |f: fn(&EventBody) -> bool| main.iter().filter(|b| f(b)).count();
        assert_eq!(
            count(|b| matches!(b, EventBody::TurnStarted)),
            1,
            "{name}: main turn starts"
        );
        assert_eq!(
            count(|b| matches!(b, EventBody::TurnEnded { .. })),
            1,
            "{name}: main turn ends"
        );
        if name == "subagents" {
            assert!(
                events.iter().any(|e| e.agent.is_some()),
                "{name}: no agent-scoped event"
            );
        }
    }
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
