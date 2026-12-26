//! Subagents and todos, followed from a recorded-format fixture.

use h7_core::Event;
use h7_core::agents::{AgentState, Agents, Change};

const SUBAGENTS: &str = include_str!("../../h7-claude/tests/fixtures/subagents.jsonl");
const BACKGROUND: &str = include_str!("../../h7-claude/tests/fixtures/subagents_background.jsonl");
const FORKED_SKILL: &str =
    include_str!("../../h7-claude/tests/fixtures/subagents_forked_skill.jsonl");
const NESTED: &str = include_str!("../../h7-claude/tests/fixtures/subagents_nested.jsonl");

fn events() -> Vec<Event> {
    parse(SUBAGENTS)
}

fn parse(fixture: &str) -> Vec<Event> {
    let mut parser = h7_claude::Parser::new();
    fixture.lines().flat_map(|l| parser.line(l)).collect()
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
            assert_eq!(agent.action.as_deref(), Some("Run cargo test auth"));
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

// A forked skill's forwarded messages come after it finished, with no
// call to end it. They made an agent that ran until claude exited: the
// session never slept and deferred effort changes meanwhile.
#[test]
fn a_forked_skills_forwarded_text_leaves_no_agent_running() {
    let mut agents = Agents::default();
    for (i, event) in parse(FORKED_SKILL).iter().enumerate() {
        agents.fold(event, 1000 + i as u64);
        assert!(!agents.active(), "active after {event:?}");
    }
    let list = agents.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "forked-command-7f3a");
    assert_eq!(list[0].state, AgentState::Done);
    assert!(list[0].ended_at.is_some());
    let (_, own) = agents.get("forked-command-7f3a").unwrap();
    assert!(own.contains(&Event::Text {
        text: "Two issues: a missing test and a stale comment.".into()
    }));
}

// A Task inside a Task, or inside a forked skill, is answered within its
// parent's stream. Its agent stayed running until claude exited: the
// session never slept and deferred effort changes meanwhile.
#[test]
fn a_nested_agent_ends_with_its_result_in_its_parents_stream() {
    let mut agents = Agents::default();
    let mut inner_ran = false;
    for (i, event) in parse(NESTED).iter().enumerate() {
        agents.fold(event, 1000 + i as u64);
        inner_ran |=
            (agents.list().iter()).any(|a| a.id == "toolu_inner" && a.state == AgentState::Running);
    }
    assert!(inner_ran);
    assert!(!agents.active());
    let ended: Vec<(String, AgentState, Option<String>)> = (agents.list().into_iter())
        .map(|a| (a.id, a.state, a.result))
        .collect();
    let done = |id: &str, result: Option<&str>| {
        (id.to_string(), AgentState::Done, result.map(String::from))
    };
    assert_eq!(
        ended,
        [
            done("toolu_outer", Some("The repo is small.")),
            done("toolu_inner", Some("The tests cover the parser.")),
            done("forked-command-9c1d", None),
            done("toolu_skilltask", Some("The docs are current.")),
        ]
    );
    // The child's result is still one of its parent's events.
    let (_, outer) = agents.get("toolu_outer").unwrap();
    assert!(
        (outer.iter()).any(|e| matches!(e, Event::ToolResult { id, .. } if id == "toolu_inner"))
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

// A background agent's Task call is answered at once with a launch notice.
// It was taken for the agent's end: done in no time, with the notice as
// its result, and its later approvals could not make it wait.
#[test]
fn a_background_agent_works_on_after_its_launch_and_ends_with_its_notification() {
    let mut agents = Agents::new(std::path::Path::new("REDACTED_PATH"));
    let mut waiting_seen = false;
    let events = parse(BACKGROUND);
    // The task notification is the last event.
    let last = 1000 + events.len() as u64 - 1;
    for (i, event) in events.iter().enumerate() {
        agents.fold(event, 1000 + i as u64);
        match event {
            Event::ToolResult { id, .. } if id == "toolu_bg1" => {
                let agent = &agents.list()[0];
                assert_eq!(agent.state, AgentState::Running);
                assert_eq!((agent.ended_at, agent.result.as_deref()), (None, None));
            }
            Event::TurnEnded { .. } => assert!(agents.active()),
            Event::ApprovalNeeded { request_id, .. } => {
                assert_eq!(agents.for_request(request_id).as_deref(), Some("toolu_bg1"));
                assert_eq!(agents.list()[0].state, AgentState::Waiting);
                waiting_seen = true;
                agents.answered(request_id);
                assert_eq!(agents.list()[0].state, AgentState::Running);
            }
            _ => {}
        }
    }
    assert!(waiting_seen);
    let agent = &agents.list()[0];
    assert_eq!(agent.state, AgentState::Done);
    assert_eq!(agent.ended_at, Some(last));
    assert_eq!(
        agent.result.as_deref(),
        Some("Agent \"audit the auth module\" completed")
    );
    assert_eq!(agent.tools, 1);
    assert!(!agents.active());
}

// A notification without the call's id is matched by the launch notice's
// `agentId`; a failed or stopped task leaves the agent failed.
#[test]
fn a_background_agent_is_found_by_its_agent_id_and_can_fail() {
    let mut agents = Agents::default();
    for event in parse(BACKGROUND).iter().take(3) {
        agents.fold(event, 0);
    }
    assert_eq!(agents.list()[0].state, AgentState::Running);
    let other = Event::TaskEnded {
        task_id: "zzz".into(),
        tool_use_id: None,
        status: "completed".into(),
        summary: "another task".into(),
    };
    assert!(agents.fold(&other, 5).is_empty());
    agents.fold(
        &Event::TaskEnded {
            task_id: "a1b2c3d4".into(),
            tool_use_id: None,
            status: "stopped".into(),
            summary: String::new(),
        },
        7,
    );
    let agent = &agents.list()[0];
    assert_eq!(agent.state, AgentState::Failed);
    assert_eq!(
        (agent.ended_at, agent.result.as_deref()),
        (Some(7), Some("stopped"))
    );
}

fn call(id: &str, name: &str, input: serde_json::Value) -> Event {
    Event::ToolCall {
        id: id.into(),
        name: name.into(),
        input,
    }
}

fn plan(statuses: &[(&str, &str)]) -> Event {
    let todos: Vec<serde_json::Value> = (statuses.iter())
        .map(|(content, status)| serde_json::json!({"content": content, "status": status}))
        .collect();
    call("todo", "TodoWrite", serde_json::json!({ "todos": todos }))
}

#[test]
fn an_agent_records_the_todo_in_progress_when_it_starts() {
    let mut agents = Agents::new(std::path::Path::new("."));
    agents.fold(
        &plan(&[
            ("read the code", "completed"),
            ("fix the layout math", "in_progress"),
            ("add a test", "in_progress"),
        ]),
        1,
    );
    agents.fold(
        &call("t1", "Task", serde_json::json!({"description": "trace it"})),
        2,
    );
    // The todo moved on: the agent keeps the one it took.
    agents.fold(
        &plan(&[
            ("fix the layout math", "completed"),
            ("add a test", "in_progress"),
        ]),
        3,
    );
    agents.fold(
        &call("t2", "Task", serde_json::json!({"description": "test it"})),
        4,
    );
    let took: Vec<Option<String>> = agents.list().into_iter().map(|a| a.todo).collect();
    assert_eq!(
        took,
        [
            Some("fix the layout math".into()),
            Some("add a test".into())
        ]
    );
}

#[test]
fn an_agent_started_with_no_todo_in_progress_has_none() {
    let mut agents = Agents::new(std::path::Path::new("."));
    agents.fold(
        &call("t1", "Task", serde_json::json!({"description": "survey"})),
        1,
    );
    agents.fold(&plan(&[("read the code", "pending")]), 2);
    agents.fold(
        &call("t2", "Task", serde_json::json!({"description": "again"})),
        3,
    );
    assert!(agents.list().iter().all(|a| a.todo.is_none()));
}

fn nested(parent: &str, event: Event) -> Event {
    Event::Nested {
        parent: parent.into(),
        event: Box::new(event),
    }
}

fn result(id: &str, output: &str) -> Event {
    Event::ToolResult {
        id: id.into(),
        output: output.into(),
        is_error: false,
    }
}

// A Task inside a Task was only seen as its parent's tool call: the child
// first appeared with its own forwarded text, as a nameless "agent".
// Text forwarded after its result made a new agent that never ended.
#[test]
fn a_nested_agent_is_named_from_its_call_and_late_text_leaves_it_done() {
    let mut agents = Agents::default();
    let outer = serde_json::json!({"description": "survey", "subagent_type": "general-purpose"});
    let inner = serde_json::json!({"description": "read the tests", "subagent_type": "Explore"});
    agents.fold(&call("t1", "Task", outer), 1);
    agents.fold(&nested("t1", call("t2", "Task", inner)), 2);
    let child = &agents.list()[1];
    assert_eq!(
        (child.id.as_str(), child.name.as_str(), child.kind.as_str()),
        ("t2", "read the tests", "Explore")
    );
    assert_eq!((child.n, child.state), (2, AgentState::Running));
    assert_eq!(child.parent.as_deref(), Some("t1"));
    assert_eq!(agents.list()[0].parent, None);
    // An approval for the Task call itself holds up the parent.
    assert_eq!(agents.owner_of_call("t2").as_deref(), Some("t1"));
    agents.fold(
        &nested("t1", result("t2", "The tests cover the parser.")),
        3,
    );
    let late = Event::Text {
        text: "The tests cover the parser.".into(),
    };
    agents.fold(&nested("t2", late), 4);
    agents.fold(&result("t1", "The repo is small."), 5);
    assert_eq!(agents.list().len(), 2);
    assert!(!agents.active());
    let (child, events) = agents.get("t2").unwrap();
    assert_eq!(child.state, AgentState::Done);
    assert_eq!(events.len(), 1);
}

// A nested background Task's launch notice came before the child had any
// text: it was dropped, and the task notification (with only a task id)
// could not find the child, which ran on forever.
#[test]
fn a_nested_background_agent_ends_with_its_task_notification() {
    let mut agents = Agents::default();
    agents.fold(
        &call("t1", "Task", serde_json::json!({"description": "survey"})),
        1,
    );
    let inner = serde_json::json!({"description": "audit", "run_in_background": true});
    agents.fold(&nested("t1", call("t2", "Task", inner)), 2);
    let notice = "Async agent launched successfully.\nagentId: e5f6 (internal)";
    agents.fold(&nested("t1", result("t2", notice)), 3);
    agents.fold(&result("t1", "Started the audit."), 4);
    let child = &agents.list()[1];
    assert_eq!(
        (child.state, child.result.as_deref()),
        (AgentState::Running, None)
    );
    assert!(agents.active());
    agents.fold(
        &Event::TaskEnded {
            task_id: "e5f6".into(),
            tool_use_id: None,
            status: "completed".into(),
            summary: "Agent \"audit\" completed".into(),
        },
        5,
    );
    let child = &agents.list()[1];
    assert_eq!(
        (child.state, child.ended_at, child.result.as_deref()),
        (AgentState::Done, Some(5), Some("Agent \"audit\" completed"))
    );
    assert!(!agents.active());
}

// An interrupted parent's Task result is an error, and the Task it was
// waiting on never gets one: the child ran on until claude exited, so the
// session never slept and deferred effort changes meanwhile.
#[test]
fn a_failed_parent_fails_the_children_it_was_waiting_on() {
    let fixture: String = (NESTED.lines())
        .filter(|l| !l.contains(r#""tool_use_id":"toolu_inner""#))
        .map(|l| {
            if l.contains(r#""tool_use_id":"toolu_outer""#) {
                l.replace(r#""is_error":false"#, r#""is_error":true"#)
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut agents = Agents::default();
    for (i, event) in parse(&fixture).iter().enumerate() {
        agents.fold(event, 1000 + i as u64);
    }
    assert!(!agents.active());
    let states: Vec<(String, AgentState)> = (agents.list().into_iter())
        .take(2)
        .map(|a| (a.id, a.state))
        .collect();
    assert_eq!(
        states,
        [
            ("toolu_outer".to_string(), AgentState::Failed),
            ("toolu_inner".to_string(), AgentState::Failed),
        ]
    );
}

#[test]
fn a_failed_parent_leaves_its_launched_background_child_running() {
    let mut agents = Agents::default();
    agents.fold(
        &call("t1", "Task", serde_json::json!({"description": "survey"})),
        1,
    );
    let inner = serde_json::json!({"description": "audit", "run_in_background": true});
    agents.fold(&nested("t1", call("t2", "Task", inner)), 2);
    let notice = "Async agent launched successfully.\nagentId: e5f6 (internal)";
    agents.fold(&nested("t1", result("t2", notice)), 3);
    agents.fold(
        &Event::ToolResult {
            id: "t1".into(),
            output: "Interrupted.".into(),
            is_error: true,
        },
        4,
    );
    let states: Vec<AgentState> = agents.list().into_iter().map(|a| a.state).collect();
    assert_eq!(states, [AgentState::Failed, AgentState::Running]);
    assert!(agents.active());
}

// A child that fails with its parent can no longer answer what it asked.
#[test]
fn a_failed_child_withdraws_its_open_requests() {
    let mut agents = Agents::default();
    agents.fold(
        &call("t1", "Task", serde_json::json!({"description": "survey"})),
        1,
    );
    let inner = serde_json::json!({"description": "audit"});
    agents.fold(&nested("t1", call("t2", "Task", inner)), 2);
    let ls = serde_json::json!({"command": "ls"});
    agents.fold(&nested("t2", call("b1", "Bash", ls.clone())), 3);
    agents.fold(
        &Event::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: ls,
            tool_use_id: Some("b1".into()),
        },
        4,
    );
    assert_eq!(agents.for_request("r1").as_deref(), Some("t2"));
    let changes = agents.fold(
        &Event::ToolResult {
            id: "t1".into(),
            output: "Interrupted.".into(),
            is_error: true,
        },
        5,
    );
    assert!(
        (changes.iter()).any(|c| matches!(c, Change::Withdrawn(id) if id == "r1")),
        "the child's request is withdrawn"
    );
    assert_eq!(agents.for_request("r1"), None);
}

// What a workflow's agents do is read from their files, up to a second
// late: an approval may come before the call it is for.
#[test]
fn an_approval_that_comes_before_its_call_makes_the_agent_wait() {
    let ls = serde_json::json!({"command": "ls"});
    let asks = Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: ls.clone(),
        tool_use_id: Some("b1".into()),
    };
    for answered in [false, true] {
        let mut agents = Agents::default();
        let task = serde_json::json!({"description": "survey"});
        agents.fold(&call("t1", "Task", task), 1);
        agents.fold(&asks, 2);
        assert_eq!(agents.for_request("r1"), None);
        if answered {
            agents.answered("r1");
        }
        agents.fold(&nested("t1", call("b1", "Bash", ls.clone())), 3);
        let waits = (agents.for_request("r1"), agents.list()[0].state);
        if answered {
            assert_eq!(waits, (None, AgentState::Running));
        } else {
            assert_eq!(waits, (Some("t1".into()), AgentState::Waiting));
            agents.answered("r1");
            assert_eq!(agents.list()[0].state, AgentState::Running);
        }
    }
}

// Swarms in swarms: each says who started it from its first event on, and
// still does once the thread is read back from what H7 kept.
#[test]
fn every_agent_says_who_started_it_also_after_it_was_kept() {
    let mut agents = Agents::default();
    let task = |name: &str| serde_json::json!({"description": name});
    agents.fold(&call("a", "Task", task("lead")), 1);
    let said = agents.fold(&nested("a", call("b", "Agent", task("part"))), 2);
    let first = said.iter().find_map(|change| match change {
        Change::Agent(agent) if agent.id == "b" => Some(agent.parent.clone()),
        _ => None,
    });
    assert_eq!(first, Some(Some("a".into())));
    agents.fold(&nested("b", call("c", "Task", task("detail"))), 3);
    let parents = |agents: &Agents| -> Vec<Option<String>> {
        agents.list().into_iter().map(|a| a.parent).collect()
    };
    let whole = vec![None, Some("a".into()), Some("b".into())];
    assert_eq!(parents(&agents), whole);
    let kept = Agents::restored(std::path::Path::new(""), agents.list(), Vec::new(), 9);
    assert_eq!(parents(&kept), whole);
}

#[test]
fn a_workflow_is_one_agent_that_ends_with_its_notification() {
    let started = "Workflow launched in background. Task ID: w5mbz4vm6\nSummary: Review it";
    for (input, name) in [
        (
            serde_json::json!({"script": "export const meta = {\n  name: 'review-it',\n  phases: [] }"}),
            "review-it",
        ),
        (serde_json::json!({"name": "spec"}), "spec"),
        (
            serde_json::json!({"scriptPath": "/x/workflows/review-it-wf_1a2b.js"}),
            "review-it",
        ),
        (
            serde_json::json!({"script": "agent('name: x')"}),
            "workflow",
        ),
    ] {
        let mut agents = Agents::default();
        agents.fold(&call("w", "Workflow", input), 1);
        assert_eq!(agents.fold(&result("w", started), 2), Vec::new());
        let run = &agents.list()[0];
        assert_eq!((run.name.as_str(), run.kind.as_str()), (name, "workflow"));
        assert_eq!(run.state, AgentState::Running);
        let ended = Event::TaskEnded {
            task_id: "w5mbz4vm6".into(),
            tool_use_id: None,
            status: "completed".into(),
            summary: "3 findings".into(),
        };
        agents.fold(&ended, 3);
        let run = &agents.list()[0];
        assert_eq!(run.state, AgentState::Done);
        assert_eq!(run.result.as_deref(), Some("3 findings"));
    }
}
