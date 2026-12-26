#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::{AgentKeys, Parser};
use h7_backend_contract::{AgentId, BackendEvent, EventBody, Lines, replay};

fn run(fixture: &str) -> (Vec<BackendEvent>, Lines<AgentKeys<Parser>>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    let bytes = std::fs::read(path).unwrap();
    let mut lines = Lines::new(AgentKeys::new(Parser::new()));
    let events = replay(&mut lines, &bytes, 61);
    (events, lines)
}

fn id(s: &str) -> AgentId {
    AgentId::new(s)
}

#[test]
fn agent_ids_resolve_to_the_start_calls_id() {
    let (_, lines) = run("subagents_keyed.jsonl");
    let keys = lines.handler();
    assert_eq!(keys.resolve("agent-a1"), Some(&id("toolu_k1")));
    assert_eq!(keys.resolve("agent-b2"), Some(&id("toolu_x9")));
    assert_eq!(
        keys.resolve("toolu_k1"),
        None,
        "a canonical id is not an alias"
    );
}

#[test]
fn an_implicit_agent_nests_under_its_parent_agent() {
    let (events, _) = run("subagents_keyed.jsonl");
    let spawned = events
        .iter()
        .find(|e| matches!(&e.body, EventBody::SubagentSpawned { id, .. } if id.as_str() == "toolu_x9"))
        .expect("the implicit agent spawns");
    assert_eq!(
        spawned.agent,
        Some(id("toolu_k1")),
        "parent_agent_id names agent-a1, which is toolu_k1"
    );
    let nested = events
        .iter()
        .find(|e| matches!(&e.body, EventBody::Text { text } if text == "Nested."))
        .unwrap();
    assert_eq!(nested.agent, Some(id("toolu_x9")));
}

#[test]
fn a_finished_foreground_agent_reports_its_totals() {
    let (events, _) = run("subagents_keyed.jsonl");
    let at = events
        .iter()
        .position(|e| matches!(&e.body, EventBody::SubagentFinished { id, .. } if id.as_str() == "toolu_k1"))
        .expect("toolu_k1 finishes on its result");
    assert_eq!(
        events[at + 1].body,
        EventBody::SubagentUsage {
            id: id("toolu_k1"),
            total_tokens: 1234,
            duration_ms: 5600
        }
    );
    assert_eq!(events[at + 1].agent, events[at].agent);
}

#[test]
fn a_line_with_only_an_agent_id_belongs_to_that_agent() {
    let (events, _) = run("subagents_keyed.jsonl");
    let back = events
        .iter()
        .find(|e| matches!(&e.body, EventBody::Text { text } if text == "Back again."))
        .unwrap();
    assert_eq!(
        back.agent,
        Some(id("toolu_k1")),
        "agent_id agent-a1 with no parent_tool_use_id"
    );
    // It never opened a main-agent turn of its own before the result line.
    let texts_in_main: Vec<_> = events
        .iter()
        .filter(|e| e.agent.is_none() && matches!(e.body, EventBody::Text { .. }))
        .collect();
    assert!(texts_in_main.is_empty(), "{texts_in_main:?}");
}

#[test]
fn a_resumed_agent_under_a_new_call_keeps_its_first_id() {
    let mut lines = Lines::new(AgentKeys::new(Parser::new()));
    let script = [
        r#"{"type":"system","subtype":"init","cwd":"/w","session_id":"s","tools":["Task"],"mcp_servers":[],"model":"m","permissionMode":"default","slash_commands":[]}"#,
        r#"{"type":"assistant","message":{"model":"m","id":"a1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_k1","name":"Task","input":{"description":"d","prompt":"p"}}],"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":null,"session_id":"s"}"#,
        r#"{"type":"assistant","message":{"model":"m","id":"a2","type":"message","role":"assistant","content":[{"type":"text","text":"one"}],"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":"toolu_k1","agent_id":"agent-a1","session_id":"s"}"#,
        r#"{"type":"assistant","message":{"model":"m","id":"a3","type":"message","role":"assistant","content":[{"type":"text","text":"two"}],"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":"toolu_k7","agent_id":"agent-a1","session_id":"s"}"#,
    ];
    let mut events = Vec::new();
    for line in script {
        events.extend(replay(&mut lines, format!("{line}\n").as_bytes(), 4096));
    }
    assert!(
        !events.iter().any(|e| matches!(&e.body, EventBody::SubagentSpawned { id, .. } if id.as_str() == "toolu_k7")),
        "toolu_k7 is agent-a1 again, not a new agent: {events:?}"
    );
    let two = events
        .iter()
        .find(|e| matches!(&e.body, EventBody::Text { text } if text == "two"))
        .unwrap();
    assert_eq!(two.agent, Some(id("toolu_k1")));
    assert_eq!(lines.handler().resolve("toolu_k7"), Some(&id("toolu_k1")));
}
