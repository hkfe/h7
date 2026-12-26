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
