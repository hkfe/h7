//! The shared test kit: every backend's recorded fixtures and scripted
//! sessions must pass the `conform` checks. A new backend adds its fixtures
//! or scripts here.

use std::time::Duration;

use h7_protocol::event::AgentEvent;

use super::codex::CodexBackend;
use super::conform::Conform;
use super::fake::FakeBackend;
use super::{AgentCommand, Backend, BackendHandle, PluginTools, SessionConfig, testing};

/// Fails, naming the stream and the event, if `events` breaks an invariant.
fn assert_conforms(name: &str, events: &[AgentEvent]) {
    let mut conform = Conform::default();
    for (index, event) in events.iter().enumerate() {
        if let Err(violation) = conform.check(event) {
            panic!("{name}: event {index} ({event:?}) breaks the contract: {violation}");
        }
    }
}

const CLAUDE_FIXTURES: [(&str, &str); 5] = [
    (
        "claude text",
        include_str!("../../tests/fixtures/claude/text.jsonl"),
    ),
    (
        "claude tool",
        include_str!("../../tests/fixtures/claude/tool.jsonl"),
    ),
    (
        "claude approval_allow",
        include_str!("../../tests/fixtures/claude/approval_allow.jsonl"),
    ),
    (
        "claude approval_deny",
        include_str!("../../tests/fixtures/claude/approval_deny.jsonl"),
    ),
    (
        "claude approval_interrupt",
        include_str!("../../tests/fixtures/claude/approval_interrupt.jsonl"),
    ),
];

#[test]
fn every_claude_fixture_conforms() {
    for (name, fixture) in CLAUDE_FIXTURES {
        let codec = super::claude::ClaudeCodec::default();
        let events: Vec<AgentEvent> = fixture
            .lines()
            .flat_map(|line| codec.parse_line(line))
            .collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })),
            "{name}: no turn"
        );
        assert_conforms(name, &events);
    }
}

const CODEX_FIXTURES: [(&str, &str); 2] = [
    (
        "codex multi",
        include_str!("../../tests/fixtures/codex/multi.jsonl"),
    ),
    (
        "codex approval",
        include_str!("../../tests/fixtures/codex/approval.jsonl"),
    ),
];

const CODEX_TRANSCRIPTS: [(&str, &str, super::codex::Policy); 2] = [
    (
        "codex multi transcript",
        include_str!("../../tests/fixtures/codex/multi.transcript.jsonl"),
        super::codex::Policy {
            approval_policy: "never",
            sandbox: "read-only",
        },
    ),
    (
        "codex approval transcript",
        include_str!("../../tests/fixtures/codex/approval.transcript.jsonl"),
        super::codex::Policy {
            approval_policy: "untrusted",
            sandbox: "read-only",
        },
    ),
];

#[test]
fn every_codex_transcript_conforms() {
    for (name, transcript, policy) in CODEX_TRANSCRIPTS {
        let (events, _) = super::codex::replay(transcript, policy);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })),
            "{name}: no turn"
        );
        assert_conforms(name, &events);
    }
}

#[test]
fn every_codex_fixture_conforms() {
    for (name, fixture) in CODEX_FIXTURES {
        use super::codex::{CodexCodec, CodexOptions, Policy};
        use super::process::LineCodec;
        let mut codec = CodexCodec::new(CodexOptions {
            cwd: "REDACTED_PATH".into(),
            policy: Policy {
                approval_policy: "never",
                sandbox: "read-only",
            },
            program: "codex".into(),
            instructions: None,
            ephemeral: true,
            resume: None,
        });
        let events: Vec<AgentEvent> = fixture
            .lines()
            .flat_map(|line| codec.on_stdout(line).events)
            .collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. })),
            "{name}: no turn"
        );
        assert_conforms(name, &events);
    }
}

const WAIT: Duration = Duration::from_secs(5);

async fn next(handle: &mut BackendHandle) -> Option<AgentEvent> {
    tokio::time::timeout(WAIT, handle.events.recv())
        .await
        .expect("timed out waiting for a fake event")
}

/// Runs a fake session: each message is one turn, every approval request
/// is answered with `approved`, and the session is shut down at the end.
/// Returns every event, up to the closed stream.
async fn fake_session(
    tools: Option<PluginTools>,
    messages: &[&str],
    approved: bool,
) -> Vec<AgentEvent> {
    let config = SessionConfig {
        session_id: "test".into(),
        cwd: std::env::temp_dir(),
        permission_mode: None,
        model: None,
        tools,
        instructions: None,
    };
    let mut handle = FakeBackend.spawn(config).await.unwrap();
    let mut events = Vec::new();
    for message in messages {
        handle
            .commands
            .send(AgentCommand::UserMessage((*message).into()))
            .await
            .unwrap();
        loop {
            let event = next(&mut handle).await.expect("the fake ended mid-turn");
            if let AgentEvent::ApprovalRequested { id, .. } = &event {
                let answer = AgentCommand::Approval {
                    id: id.clone(),
                    approved,
                };
                handle.commands.send(answer).await.unwrap();
            }
            let ends = matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::SessionExited { .. }
            );
            events.push(event);
            if ends {
                break;
            }
        }
    }
    // After a crash the fake no longer takes commands.
    let _ = handle.commands.send(AgentCommand::Shutdown).await;
    while let Some(event) = next(&mut handle).await {
        events.push(event);
    }
    events
}

#[tokio::test]
async fn every_fake_script_conforms() {
    let sessions = [
        (
            "fake allowed",
            fake_session(
                None,
                &["hi", "tool", "approve", "tool", "approve", "burst 3"],
                true,
            )
            .await,
        ),
        (
            "fake denied",
            fake_session(None, &["approve", "tool"], false).await,
        ),
        (
            "fake plugin tools allowed",
            fake_session(
                Some(PluginTools {
                    launch: None,
                    host: Some(super::stub_host()),
                    builtins: None,
                }),
                &[
                    r#"call echo {"text":"hi"}"#,
                    "call fail",
                    "ask read",
                    "tool",
                    "call echo",
                    "ask shell",
                ],
                true,
            )
            .await,
        ),
        (
            "fake plugin tools denied",
            fake_session(
                Some(PluginTools {
                    launch: None,
                    host: Some(super::stub_host()),
                    builtins: None,
                }),
                &["call echo", "ask edit", "approve"],
                false,
            )
            .await,
        ),
        (
            "fake crash",
            fake_session(None, &["tool", "crash"], true).await,
        ),
    ];
    for (name, events) in sessions {
        assert_conforms(name, &events);
        let exits = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SessionExited { .. }))
            .count();
        assert_eq!(exits, 1, "{name}: {events:#?}");
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionExited { .. })),
            "{name}: SessionExited is not last: {events:#?}"
        );
    }
}

/// Runs a Codex stand-in session: the twin of `fake_session`.
async fn codex_session(messages: &[&str], approved: bool) -> Vec<AgentEvent> {
    let config = SessionConfig {
        session_id: "test".into(),
        cwd: std::env::temp_dir(),
        permission_mode: None,
        model: None,
        tools: None,
        instructions: None,
    };
    let backend = CodexBackend::with_program(testing::example("fake_codex"), vec![]);
    let mut handle = backend.spawn(config).await.unwrap();
    let mut events = Vec::new();
    for message in messages {
        handle
            .commands
            .send(AgentCommand::UserMessage((*message).into()))
            .await
            .unwrap();
        events.extend(codex_turn(&mut handle, approved, None).await);
    }
    let _ = handle.commands.send(AgentCommand::Shutdown).await;
    while let Some(event) = next(&mut handle).await {
        events.push(event);
    }
    events
}

/// Reads one turn's events; answers every approval with `approved`; sends
/// `Interrupt` once `interrupt_at` has been seen.
async fn codex_turn(
    handle: &mut BackendHandle,
    approved: bool,
    interrupt_at: Option<&AgentEvent>,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    loop {
        let event = next(handle).await.expect("codex ended mid-turn");
        if let AgentEvent::ApprovalRequested { id, .. } = &event {
            let answer = AgentCommand::Approval {
                id: id.clone(),
                approved,
            };
            handle.commands.send(answer).await.unwrap();
        }
        if interrupt_at == Some(&event) {
            handle.commands.send(AgentCommand::Interrupt).await.unwrap();
        }
        let ends = matches!(
            event,
            AgentEvent::TurnCompleted { .. } | AgentEvent::SessionExited { .. }
        );
        events.push(event);
        if ends {
            return events;
        }
    }
}

#[tokio::test]
async fn every_codex_script_conforms() {
    let config = SessionConfig {
        session_id: "test".into(),
        cwd: std::env::temp_dir(),
        permission_mode: None,
        model: None,
        tools: None,
        instructions: None,
    };
    let backend = CodexBackend::with_program(testing::example("fake_codex"), vec![]);
    let mut handle = backend.spawn(config).await.unwrap();
    handle
        .commands
        .send(AgentCommand::UserMessage("slow".into()))
        .await
        .unwrap();
    let partial = AgentEvent::AssistantText {
        text: "working".into(),
        partial: true,
    };
    let mut interrupted = codex_turn(&mut handle, true, Some(&partial)).await;
    let _ = handle.commands.send(AgentCommand::Shutdown).await;
    while let Some(event) = next(&mut handle).await {
        interrupted.push(event);
    }

    let sessions = [
        (
            "codex allowed",
            codex_session(
                &[
                    "hello", "read", "plugin", "web", "late", "approve", "edit", "warn", "elicit",
                    "fail",
                ],
                true,
            )
            .await,
        ),
        (
            "codex denied",
            codex_session(&["approve", "edit", "read"], false).await,
        ),
        ("codex interrupted", interrupted),
    ];
    for (name, events) in sessions {
        assert_conforms(name, &events);
        let exits = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SessionExited { .. }))
            .count();
        assert_eq!(exits, 1, "{name}: {events:#?}");
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionExited { .. })),
            "{name}: SessionExited is not last: {events:#?}"
        );
    }
}
