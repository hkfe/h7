#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::Parser;
use h7_backend_contract::*;

/// The subagent lifecycle events of a fixture, as (parent, event) text.
fn lifecycle(fixture: &str) -> Vec<String> {
    let mut parser = Parser::new();
    fixture
        .lines()
        .flat_map(|line| parser.line(line))
        .filter_map(|e| {
            let parent = e.agent.as_ref().map_or("main", AgentId::as_str).to_owned();
            match e.body {
                EventBody::SubagentSpawned { id, kind, description, background, implicit, .. } => Some(format!(
                    "{parent} spawned {} {kind:?} {description:?} bg={background} implicit={implicit}",
                    id.0
                )),
                EventBody::SubagentProgress { id, summary } => Some(format!("{parent} progress {} {summary:?}", id.0)),
                EventBody::SubagentFinished { id, status, result } => Some(format!("{parent} finished {} {status:?} {result:?}", id.0)),
                EventBody::TaskEnded { task_id, .. } => Some(format!("{parent} task ended {task_id}")),
                EventBody::TurnEnded { .. } => Some(format!("{parent} turn ended")),
                _ => None,
            }
        })
        .collect()
}

#[test]
fn a_foreground_task_spawns_and_ends_with_its_result() {
    assert_eq!(
        lifecycle(include_str!("fixtures/subagents.jsonl")),
        [
            "main spawned toolu_task1 Task \"audit the auth module\" bg=false implicit=false",
            "main finished toolu_task1 Completed \"The auth module is fine: 4 tests pass.\"",
            "main turn ended",
        ]
    );
}

#[test]
fn nested_tasks_and_a_forked_skill_mirror_their_parents() {
    assert_eq!(
        lifecycle(include_str!("fixtures/subagents_nested.jsonl")),
        [
            "main spawned toolu_outer Task \"survey the repo\" bg=false implicit=false",
            "toolu_outer spawned toolu_inner Task \"read the tests\" bg=false implicit=false",
            "toolu_outer finished toolu_inner Completed \"The tests cover the parser.\"",
            "main finished toolu_outer Completed \"The repo is small.\"",
            "main spawned forked-command-9c1d Skill \"\" bg=false implicit=true",
            "forked-command-9c1d spawned toolu_skilltask Task \"check the docs\" bg=false implicit=false",
            "forked-command-9c1d finished toolu_skilltask Completed \"The docs are current.\"",
            "main finished forked-command-9c1d Completed \"\"",
            "main turn ended",
        ]
    );
}

#[test]
fn a_background_task_outlives_its_turn_until_its_notification() {
    assert_eq!(
        lifecycle(include_str!("fixtures/subagents_background.jsonl")),
        [
            "main spawned toolu_bg1 Task \"audit the auth module\" bg=true implicit=false",
            "main turn ended",
            "main finished toolu_bg1 Completed \"Agent \\\"audit the auth module\\\" completed\"",
        ]
    );
}

#[test]
fn a_forked_skill_ends_with_the_turn() {
    assert_eq!(
        lifecycle(include_str!("fixtures/subagents_forked_skill.jsonl")),
        [
            "main spawned forked-command-7f3a Skill \"\" bg=false implicit=true",
            "main finished forked-command-7f3a Completed \"\"",
            "main turn ended",
        ]
    );
}

#[test]
fn progress_and_a_failed_notification_reach_the_agent_and_a_shell_stays_a_task() {
    assert_eq!(
        lifecycle(include_str!("fixtures/subagents_progress.jsonl")),
        [
            "main spawned toolu_bg9 Task \"survey the docs\" bg=true implicit=false",
            "main turn ended",
            "main progress toolu_bg9 \"Read 12 of 40 pages\"",
            "main finished toolu_bg9 Failed \"Agent \\\"survey the docs\\\" failed\"",
            "main task ended shell7",
        ]
    );
}

#[test]
fn a_workflow_is_one_opaque_background_child() {
    assert_eq!(
        lifecycle(include_str!("fixtures/workflow.jsonl")),
        [
            "main spawned toolu_wf1 Workflow \"draft the release notes\" bg=true implicit=false",
            "main turn ended",
            "main progress toolu_wf1 \"phase 2 of 3: drafting\"",
            "main finished toolu_wf1 Completed \"Workflow release-notes completed\"",
        ]
    );
}

#[test]
fn a_subagents_own_lines_follow_its_spawn() {
    let mut parser = Parser::new();
    let events: Vec<BackendEvent> = include_str!("fixtures/subagents.jsonl")
        .lines()
        .flat_map(|l| parser.line(l))
        .collect();
    let spawn = events
        .iter()
        .position(|e| matches!(e.body, EventBody::SubagentSpawned { .. }))
        .unwrap();
    let first_own = events
        .iter()
        .position(|e| e.agent == Some(AgentId::new("toolu_task1")))
        .unwrap();
    assert!(spawn < first_own);
}

#[test]
fn an_approval_for_a_subagents_call_is_that_subagents() {
    let mut parser = Parser::new();
    let events: Vec<BackendEvent> = include_str!("fixtures/subagents.jsonl")
        .lines()
        .flat_map(|l| parser.line(l))
        .collect();
    // `toolu_n2` is a call the task made: its approval waits in the task's child.
    let approval = events
        .iter()
        .find(|e| matches!(e.body, EventBody::ApprovalNeeded { .. }))
        .unwrap();
    assert_eq!(approval.agent, Some(AgentId::new("toolu_task1")));
}

const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"REDACTED_PATH","session_id":"s","tools":["Bash","Task","Skill"],"mcp_servers":[],"model":"claude-haiku-5-5","permissionMode":"default","slash_commands":["review"]}"#;
const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":300,"session_id":"s","total_cost_usd":0.001,"usage":{"input_tokens":1,"output_tokens":1}}"#;

#[test]
fn a_forked_skill_whose_lines_open_the_turn_still_ends_with_it() {
    let lines = [
        INIT,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_s1","type":"message","role":"assistant","content":[{"type":"text","text":"Reviewing."}],"usage":{"input_tokens":3,"output_tokens":2}},"parent_tool_use_id":"forked-command-x","session_id":"s"}"#,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_m1","type":"message","role":"assistant","content":[{"type":"text","text":"Done."}],"usage":{"input_tokens":3,"output_tokens":2}},"parent_tool_use_id":null,"session_id":"s"}"#,
        RESULT,
    ];
    assert_eq!(
        lifecycle(&lines.join("\n")),
        [
            "main spawned forked-command-x Skill \"\" bg=false implicit=true",
            "main finished forked-command-x Completed \"\"",
            "main turn ended",
        ]
    );
}

#[test]
fn a_late_notice_for_an_agent_that_already_ended_says_nothing() {
    let fixture = include_str!("fixtures/subagents.jsonl");
    let late = [
        // By its call id, then by a task id that `task_started` tied to it.
        r#"{"type":"system","subtype":"task_notification","task_id":"t1","tool_use_id":"toolu_task1","status":"completed","output_file":"REDACTED_PATH","summary":"done","session_id":"s"}"#,
        r#"{"type":"system","subtype":"task_started","task_id":"t2","tool_use_id":"toolu_task1","description":"audit","session_id":"s"}"#,
        r#"{"type":"system","subtype":"task_notification","task_id":"t2","status":"stopped","output_file":"REDACTED_PATH","summary":"stopped","session_id":"s"}"#,
    ];
    assert_eq!(
        lifecycle(&format!("{fixture}\n{}", late.join("\n"))),
        [
            "main spawned toolu_task1 Task \"audit the auth module\" bg=false implicit=false",
            "main finished toolu_task1 Completed \"The auth module is fine: 4 tests pass.\"",
            "main turn ended",
        ]
    );
}

#[test]
fn a_question_about_a_subagents_call_is_that_subagents() {
    let lines = [
        INIT,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_m1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_t","name":"Task","input":{"description":"pick a stack","prompt":"Ask which stack."}}],"usage":{"input_tokens":3,"output_tokens":2}},"parent_tool_use_id":null,"session_id":"s"}"#,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_n1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_ask","name":"AskUserQuestion","input":{"questions":[{"question":"Which stack?","header":"Stack","multiSelect":false,"options":[{"label":"Rust","description":"Fast"},{"label":"Go","description":"Simple"}]}]}}],"usage":{"input_tokens":3,"output_tokens":2}},"parent_tool_use_id":"toolu_t","session_id":"s"}"#,
        r#"{"type":"control_request","request_id":"req-ask","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","display_name":"AskUserQuestion","input":{"questions":[{"question":"Which stack?","header":"Stack","multiSelect":false,"options":[{"label":"Rust","description":"Fast"},{"label":"Go","description":"Simple"}]}]},"tool_use_id":"toolu_ask"}}"#,
    ];
    let mut parser = Parser::new();
    let events: Vec<BackendEvent> = lines.iter().flat_map(|l| parser.line(l)).collect();
    let question = events
        .iter()
        .find(|e| matches!(e.body, EventBody::Question { .. }))
        .unwrap();
    assert_eq!(question.agent, Some(AgentId::new("toolu_t")));
}

#[test]
fn an_approval_for_a_main_agent_call_stays_the_main_agents() {
    let lines = [
        INIT,
        r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","id":"msg_m1","type":"message","role":"assistant","content":[{"type":"tool_use","id":"toolu_b","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":3,"output_tokens":2}},"parent_tool_use_id":null,"session_id":"s"}"#,
        r#"{"type":"control_request","request_id":"req-b","request":{"subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_b"}}"#,
    ];
    let mut parser = Parser::new();
    let events: Vec<BackendEvent> = lines.iter().flat_map(|l| parser.line(l)).collect();
    let approval = events
        .iter()
        .find(|e| matches!(e.body, EventBody::ApprovalNeeded { .. }))
        .unwrap();
    assert_eq!(approval.agent, None);
}
