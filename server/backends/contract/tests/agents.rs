#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::*;

fn id(s: &str) -> AgentId {
    AgentId::new(s)
}

fn task(name: &str, parent: Option<&str>, background: bool) -> SpawnRequest {
    SpawnRequest {
        id: id(name),
        parent: parent.map(id),
        kind: SubagentKind::Task,
        description: format!("do {name}"),
        subagent_type: Some("general-purpose".into()),
        background,
        ends_with_turn: false,
    }
}

fn finished(events: &[BackendEvent]) -> Vec<(Option<String>, String, SubagentStatus, String)> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::SubagentFinished { id, status, result } => Some((
                e.agent.as_ref().map(|a| a.0.clone()),
                id.0.clone(),
                *status,
                result.clone(),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn a_foreground_task_spawns_under_its_parent_and_ends_with_its_result() {
    let mut tree = AgentTree::new();
    let spawned = tree.spawn(task("outer", None, false));
    assert_eq!(
        spawned,
        [BackendEvent::main(EventBody::SubagentSpawned {
            id: id("outer"),
            kind: SubagentKind::Task,
            description: "do outer".into(),
            subagent_type: Some("general-purpose".into()),
            background: false,
            implicit: false,
        })]
    );
    let inner = tree.spawn(task("inner", Some("outer"), false));
    assert_eq!(inner[0].agent, Some(id("outer")));
    let ended = tree.call_result(&id("inner"), "\n  The tests cover the parser.\nmore", false);
    assert_eq!(
        finished(&ended),
        [(
            Some("outer".into()),
            "inner".into(),
            SubagentStatus::Completed,
            "The tests cover the parser.".into()
        )]
    );
    let failed = tree.call_result(&id("outer"), "boom", true);
    assert_eq!(finished(&failed)[0].2, SubagentStatus::Failed);
    assert_eq!(tree.open_count(), 0);
    // A result for a call that is no subagent says nothing.
    assert!(tree.call_result(&id("toolu_bash"), "ok", false).is_empty());
}

#[test]
fn a_background_task_outlives_its_turn_and_ends_with_its_task() {
    let mut tree = AgentTree::new();
    tree.spawn(task("bg", None, true));
    assert!(
        tree.call_result(&id("bg"), "Async agent launched successfully.", false)
            .is_empty()
    );
    // Its own foreground child survives the turn too.
    tree.spawn(task("child", Some("bg"), false));
    assert!(tree.turn_ended(false).is_empty());
    tree.alias("a1b2c3d4", &id("bg"));
    assert_eq!(tree.resolve("a1b2c3d4"), Some(id("bg")));
    assert_eq!(tree.resolve("bg"), Some(id("bg")));
    assert_eq!(tree.resolve("never"), None);
    let progress = tree.progress(&id("bg"), "read 3 files");
    assert_eq!(
        progress,
        [BackendEvent::main(EventBody::SubagentProgress {
            id: id("bg"),
            summary: "read 3 files".into()
        })]
    );
    // Its child, still open, ends first: nothing outlives its parent.
    let ended = tree.task_ended(
        &id("bg"),
        SubagentStatus::Completed,
        "Agent \"audit\" completed",
    );
    assert_eq!(
        finished(&ended),
        [
            (
                Some("bg".into()),
                "child".into(),
                SubagentStatus::Interrupted,
                String::new()
            ),
            (
                None,
                "bg".into(),
                SubagentStatus::Completed,
                "Agent \"audit\" completed".into()
            ),
        ]
    );
    assert_eq!(tree.open_count(), 0);
    assert!(tree.progress(&id("bg"), "late").is_empty());
}

#[test]
fn an_agent_seen_only_through_its_lines_is_spawned_implicitly() {
    let mut tree = AgentTree::new();
    let skill = tree.touch(&id("forked-command-7f3a"), true);
    assert_eq!(
        skill,
        [BackendEvent::main(EventBody::SubagentSpawned {
            id: id("forked-command-7f3a"),
            kind: SubagentKind::Skill,
            description: String::new(),
            subagent_type: None,
            background: false,
            implicit: true,
        })]
    );
    assert!(tree.touch(&id("forked-command-7f3a"), true).is_empty());
    let between = tree.touch(&id("stray"), false);
    assert!(matches!(
        &between[0].body,
        EventBody::SubagentSpawned {
            kind: SubagentKind::Unknown,
            background: true,
            ..
        }
    ));
    // The forked skill ends with the turn; the stray one runs on.
    assert_eq!(
        finished(&tree.turn_ended(false)),
        [(
            None,
            "forked-command-7f3a".into(),
            SubagentStatus::Completed,
            String::new()
        )]
    );
    assert!(tree.is_open(&id("stray")));
}

#[test]
fn a_lost_turn_interrupts_or_fails_open_foreground_tasks_in_id_order() {
    let mut tree = AgentTree::new();
    tree.spawn(task("b", None, false));
    tree.spawn(task("a", None, false));
    let ended = finished(&tree.turn_ended(false));
    assert_eq!(
        ended
            .iter()
            .map(|e| (e.1.as_str(), e.2))
            .collect::<Vec<_>>(),
        [
            ("a", SubagentStatus::Interrupted),
            ("b", SubagentStatus::Interrupted)
        ]
    );
    tree.spawn(task("c", None, false));
    assert_eq!(
        finished(&tree.turn_ended(true))[0].2,
        SubagentStatus::Failed
    );
}

#[test]
fn a_turn_end_ends_children_before_their_parents() {
    // Found by contract_props: in plain id order "a" ended before its
    // child "b", whose end then named a finished parent.
    let mut tree = AgentTree::new();
    tree.spawn(task("a", None, false));
    tree.spawn(task("b", Some("a"), false));
    tree.spawn(task("c", Some("b"), false));
    tree.spawn(task("d", None, false));
    let ended = finished(&tree.turn_ended(false));
    assert_eq!(
        ended
            .iter()
            .map(|e| (e.0.as_deref(), e.1.as_str()))
            .collect::<Vec<_>>(),
        [(Some("b"), "c"), (Some("a"), "b"), (None, "a"), (None, "d")]
    );
}

#[test]
fn a_second_start_of_a_known_agent_only_corrects_it() {
    let mut tree = AgentTree::new();
    tree.touch(&id("toolu_x"), true);
    assert!(tree.spawn(task("toolu_x", None, true)).is_empty());
    // Now a background task: the turn's end leaves it.
    assert!(tree.turn_ended(false).is_empty());
    assert!(tree.is_open(&id("toolu_x")));
}

#[test]
fn long_results_and_summaries_are_cut_on_a_char_boundary() {
    // Byte 200 falls inside an `é`, so the cut backs off to byte 199.
    let accented = format!("a{}", "é".repeat(150));
    let plain = "x".repeat(500);
    let max = agents::MAX_RESULT;
    // (via, runs in the background, text, expected length). A foreground
    // agent ends with its call result; progress and task ends come from
    // background agents.
    let cases = [
        ("result", false, &accented, 199),
        ("result", false, &plain, max),
        ("progress", true, &accented, 199),
        ("progress", true, &plain, max),
        ("task end", true, &accented, 199),
        ("task end", true, &plain, max),
    ];
    for (via, background, long, len) in cases {
        let mut tree = AgentTree::new();
        tree.spawn(task("t", None, background));
        let events = match via {
            "result" => tree.call_result(&id("t"), long, false),
            "progress" => tree.progress(&id("t"), long),
            _ => tree.task_ended(&id("t"), SubagentStatus::Completed, long),
        };
        let cut = match (via, &events.last().unwrap().body) {
            ("progress", EventBody::SubagentProgress { summary, .. }) => summary.clone(),
            ("result" | "task end", EventBody::SubagentFinished { result, .. }) => result.clone(),
            (_, other) => panic!("{via}: {other:?}"),
        };
        assert_eq!(cut.len(), len, "{via}");
        assert!(long.starts_with(&cut), "{via}");
    }
}

#[test]
fn a_foreground_result_ends_the_agents_under_it_first() {
    let mut tree = AgentTree::new();
    tree.spawn(task("bg", None, true));
    tree.spawn(task("outer", Some("bg"), false));
    tree.spawn(task("inner", Some("outer"), false));
    tree.spawn(task("deepest", Some("inner"), false));
    let ended = tree.call_result(&id("outer"), "boom", true);
    assert_eq!(
        finished(&ended),
        [
            (
                Some("inner".into()),
                "deepest".into(),
                SubagentStatus::Interrupted,
                String::new()
            ),
            (
                Some("outer".into()),
                "inner".into(),
                SubagentStatus::Interrupted,
                String::new()
            ),
            (
                Some("bg".into()),
                "outer".into(),
                SubagentStatus::Failed,
                "boom".into()
            ),
        ]
    );
    // Nothing is left for an unrelated main turn's end to sweep up.
    assert!(tree.turn_ended(true).is_empty());
    assert!(tree.is_open(&id("bg")));
    assert_eq!(tree.open_count(), 1);
}

#[test]
fn a_task_end_interrupts_its_whole_branch_deepest_first() {
    let mut tree = AgentTree::new();
    tree.spawn(task("bg", None, true));
    tree.spawn(task("child", Some("bg"), false));
    tree.spawn(task("grandchild", Some("child"), false));
    let ended = tree.task_ended(&id("bg"), SubagentStatus::Completed, "done");
    assert_eq!(
        finished(&ended)
            .iter()
            .map(|e| (e.1.as_str(), e.2))
            .collect::<Vec<_>>(),
        [
            ("grandchild", SubagentStatus::Interrupted),
            ("child", SubagentStatus::Interrupted),
            ("bg", SubagentStatus::Completed),
        ]
    );
}

#[test]
fn a_first_start_never_puts_an_agent_under_itself() {
    // Found by contract_props: the agent was its own parent.
    let mut tree = AgentTree::new();
    let spawned = tree.spawn(task("a", Some("a"), false));
    assert_eq!(spawned[0].agent, None);
    let ended = tree.call_result(&id("a"), "done", false);
    assert_eq!(
        finished(&ended),
        [(None, "a".into(), SubagentStatus::Completed, "done".into())]
    );

    // child names parent before parent starts; parent's start names
    // child as its parent: parent goes under the main agent instead of
    // making a loop, and child ends before it.
    let mut tree = AgentTree::new();
    tree.spawn(task("child", Some("parent"), false));
    let spawned = tree.spawn(task("parent", Some("child"), false));
    assert_eq!(spawned[0].agent, None);
    let ended = tree.call_result(&id("parent"), "done", false);
    assert_eq!(
        finished(&ended),
        [
            (
                Some("parent".into()),
                "child".into(),
                SubagentStatus::Interrupted,
                String::new()
            ),
            (
                None,
                "parent".into(),
                SubagentStatus::Completed,
                "done".into()
            ),
        ]
    );
}

#[test]
fn a_correction_never_puts_an_agent_under_itself() {
    let mut tree = AgentTree::new();
    tree.spawn(task("bg", None, true));
    tree.spawn(task("child", Some("bg"), false));
    // A repeated start that names bg's own child, or bg itself, as its
    // parent keeps the old parent.
    assert!(tree.spawn(task("bg", Some("child"), true)).is_empty());
    assert!(tree.spawn(task("bg", Some("bg"), true)).is_empty());
    let ended = tree.task_ended(&id("bg"), SubagentStatus::Completed, "done");
    assert_eq!(
        finished(&ended),
        [
            (
                Some("bg".into()),
                "child".into(),
                SubagentStatus::Interrupted,
                String::new()
            ),
            (None, "bg".into(), SubagentStatus::Completed, "done".into()),
        ]
    );
}

#[test]
fn is_open_tracks_an_agent_from_start_to_end() {
    let mut tree = AgentTree::new();
    let a = id("a");
    assert!(!tree.is_open(&a));
    tree.spawn(task("a", None, false));
    assert!(tree.is_open(&a));
    assert!(!tree.is_open(&id("b")));
    tree.call_result(&a, "done", false);
    assert!(!tree.is_open(&a));
    assert_eq!(tree.open_count(), 0);
}
