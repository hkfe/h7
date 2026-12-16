//! Subagents and todos, followed from a recorded-format fixture.

use h7_core::Event;
use h7_core::agents::{AgentState, Agents, Change};

const SUBAGENTS: &str = include_str!("../../h7-claude/tests/fixtures/subagents.jsonl");

fn events() -> Vec<Event> {
    let mut parser = h7_claude::Parser::new();
    SUBAGENTS.lines().flat_map(|l| parser.line(l)).collect()
}

#[test]
fn a_task_becomes_an_agent_that_works_waits_and_finishes() {
    let mut agents = Agents::new(std::path::Path::new("REDACTED_PATH"));
    let mut changes = Vec::new();
    let mut waiting_seen = false;
    for (i, event) in events().iter().enumerate() {
        changes.extend(agents.fold(event, 1000 + i as u64));
        if let Event::ApprovalNeeded { request_id, .. } = event {
            assert_eq!(
                agents.for_request(request_id).as_deref(),
                Some("toolu_task1")
            );
            let agent = &agents.list()[0];
            assert_eq!(agent.state, AgentState::Waiting);
            assert_eq!(agent.action.as_deref(), Some("Bash cargo test auth"));
            waiting_seen = true;
            changes.extend(agents.answered(request_id));
            assert_eq!(agents.list()[0].state, AgentState::Running);
        }
    }
    assert!(waiting_seen);
    let list = agents.list();
    assert_eq!(list.len(), 1);
    let agent = &list[0];
    assert_eq!((agent.n, agent.name.as_str()), (1, "audit the auth module"));
    assert_eq!(agent.kind, "general-purpose");
    assert_eq!(agent.state, AgentState::Done);
    assert_eq!(
        agent.result.as_deref(),
        Some("The auth module is fine: 4 tests pass.")
    );
    assert_eq!(agent.tools, 2);
    assert_eq!(agent.tokens, 12 + 40 + 8);
    let statuses: Vec<&str> = agent.todos.iter().map(|t| t.status.as_str()).collect();
    assert_eq!(statuses, ["completed", "in_progress", "pending"]);
    // The main agent's todos are its own.
    let main: Vec<String> = agents.todos().into_iter().map(|t| t.content).collect();
    assert_eq!(main, ["audit the auth module", "write the release notes"]);
    // Its own events, numbered, never the main chat's.
    let (_, own) = agents.get("toolu_task1").unwrap();
    assert!(own.contains(&Event::Text {
        text: "The auth module is fine.".into()
    }));
    assert!(!own.contains(&Event::Text {
        text: "Done.".into()
    }));
    let indexes: Vec<u64> = changes
        .iter()
        .filter_map(|c| match c {
            Change::Event { index, .. } => Some(*index),
            _ => None,
        })
        .collect();
    assert_eq!(indexes, (0..own.len() as u64).collect::<Vec<_>>());
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, Change::Todos(t) if t.len() == 2))
    );
}

#[test]
fn agents_still_running_when_claude_stops_have_failed() {
    let mut agents = Agents::default();
    let events = events();
    for event in events.iter().take(5) {
        agents.fold(event, 0);
    }
    assert_eq!(agents.list()[0].state, AgentState::Running);
    agents.fold(
        &Event::Ended {
            reason: "exit".into(),
        },
        9,
    );
    let agent = &agents.list()[0];
    assert_eq!(agent.state, AgentState::Failed);
    assert_eq!(agent.ended_at, Some(9));
}
