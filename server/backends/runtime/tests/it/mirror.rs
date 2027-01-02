#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_backend_contract::{
    AgentId, BackendEvent, EventBody, SubagentKind, SubagentStatus, SubagentSupport, TurnStatus,
    Usage,
};
use h7_backend_runtime::mirror::{
    Mirror, MirrorState, Record, RecordBody, Routed, agent_segment, kinds,
};
use h7_backend_runtime::{Address, NoTaint, TaintPolicy, taint};
use serde_json::json;

fn root() -> Address {
    "h7://you/laptop/thread/42".parse().unwrap()
}

fn child(path: &str) -> Address {
    format!("h7://you/laptop/thread/42/{path}").parse().unwrap()
}

fn id(s: &str) -> AgentId {
    AgentId::new(s)
}

fn mirror() -> Mirror {
    Mirror::new(root(), Arc::new(NoTaint))
}

fn spawn(name: &str, kind: SubagentKind, background: bool) -> EventBody {
    EventBody::SubagentSpawned {
        id: id(name),
        kind,
        description: format!("do {name}"),
        subagent_type: None,
        background,
        implicit: false,
    }
}

fn logs(routed: &[Routed]) -> Vec<(String, &'static str, u32)> {
    routed
        .iter()
        .filter_map(|r| match r {
            Routed::Log(Record {
                thread,
                kind,
                taint,
                ..
            }) => Some((thread.to_string(), *kind, *taint)),
            Routed::Live { .. } => None,
        })
        .collect()
}

fn text(s: &str) -> EventBody {
    EventBody::Text { text: s.into() }
}

fn turn_ended(status: TurnStatus) -> EventBody {
    EventBody::TurnEnded {
        status,
        usage: Usage::default(),
        context_tokens: 0,
        context_window: 0,
        cost_usd: None,
        duration_ms: 0,
    }
}

#[test]
fn main_events_go_to_the_root_and_deltas_are_live() {
    let mut m = mirror();
    let out = m.route(BackendEvent::main(text("hi")));
    assert_eq!(
        logs(&out),
        [(root().to_string(), kinds::TEXT, taint::CLEAN)]
    );
    let out = m.route(BackendEvent::main(EventBody::TextDelta {
        text: "h".into(),
    }));
    assert_eq!(
        out,
        [Routed::Live {
            thread: root(),
            body: EventBody::TextDelta { text: "h".into() }
        }]
    );
}

#[test]
fn a_task_agent_is_a_child_thread_with_start_and_end_mirrored_in_the_parent() {
    let mut m = mirror();
    let started = m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    let c1 = child("agent/toolu_1");
    assert_eq!(
        logs(&started),
        [
            (root().to_string(), kinds::AGENT_STARTED, taint::CLEAN),
            (c1.to_string(), kinds::AGENT_STARTED, taint::CLEAN),
        ]
    );
    match &started[0] {
        Routed::Log(Record {
            body:
                RecordBody::AgentStarted {
                    child,
                    parent,
                    opaque,
                    kind,
                    ..
                },
            ..
        }) => {
            assert_eq!(
                (child, parent, *opaque, *kind),
                (&c1, &root(), false, SubagentKind::Task)
            );
        }
        other => panic!("{other:?}"),
    }
    let inner = m.route(BackendEvent::sub(id("toolu_1"), text("working")));
    assert_eq!(
        logs(&inner),
        [(c1.to_string(), kinds::TEXT, taint::OTHER_AGENT)]
    );
    let ended = m.route(BackendEvent::main(EventBody::SubagentFinished {
        id: id("toolu_1"),
        status: SubagentStatus::Completed,
        result: "done".into(),
    }));
    assert_eq!(
        logs(&ended),
        [
            (c1.to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
            (root().to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
        ]
    );
    assert!(m.open_children().is_empty());
    // A second end changes nothing.
    assert!(
        m.route(BackendEvent::main(EventBody::SubagentFinished {
            id: id("toolu_1"),
            status: SubagentStatus::Completed,
            result: String::new(),
        }))
        .is_empty()
    );
}

#[test]
fn nested_agents_nest_their_threads() {
    let mut m = mirror();
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    let out = m.route(BackendEvent::sub(
        id("toolu_1"),
        spawn("toolu_2", SubagentKind::Task, false),
    ));
    let c1 = child("agent/toolu_1");
    let c2 = child("agent/toolu_1/agent/toolu_2");
    assert_eq!(
        logs(&out),
        [
            (c1.to_string(), kinds::AGENT_STARTED, taint::OTHER_AGENT),
            (c2.to_string(), kinds::AGENT_STARTED, taint::OTHER_AGENT),
        ]
    );
    assert_eq!(m.address_of(&id("toolu_2")), Some(&c2));
    let usage = m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::SubagentUsage {
            id: id("toolu_2"),
            total_tokens: 5,
            duration_ms: 9,
        },
    ));
    assert_eq!(
        logs(&usage),
        [(c2.to_string(), kinds::AGENT_USAGE, taint::OTHER_AGENT)]
    );
    let progress = m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::SubagentProgress {
            id: id("toolu_2"),
            summary: "half".into(),
        },
    ));
    assert_eq!(
        logs(&progress),
        [(c2.to_string(), kinds::AGENT_PROGRESS, taint::OTHER_AGENT)]
    );
}

#[test]
fn background_agents_and_workflows_are_opaque() {
    let mut m = mirror();
    for (name, kind, background) in [
        ("bg", SubagentKind::Task, true),
        ("wf", SubagentKind::Workflow, true),
        ("wf2", SubagentKind::Workflow, false),
    ] {
        let out = m.route(BackendEvent::main(spawn(name, kind, background)));
        match &out[1] {
            Routed::Log(Record {
                body: RecordBody::AgentStarted { opaque, .. },
                ..
            }) => assert!(*opaque, "{name}"),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(m.open_children().len(), 3);
    assert_eq!(
        m.address_of(&id("wf")),
        Some(&child("workflow/wf")),
        "a workflow is a workflow thread"
    );
    assert_eq!(m.address_of(&id("wf2")), Some(&child("workflow/wf2")));
    assert_eq!(m.address_of(&id("bg")), Some(&child("agent/bg")));
}

#[test]
fn a_backend_without_subagents_folds_them_into_one_opaque_child() {
    let mut m = mirror().with_support(SubagentSupport::None);
    let opaque = child("agent/opaque");
    let out = m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    assert_eq!(
        logs(&out),
        [
            (root().to_string(), kinds::AGENT_STARTED, taint::CLEAN),
            (opaque.to_string(), kinds::AGENT_STARTED, taint::CLEAN),
            (
                opaque.to_string(),
                kinds::AGENT_PROGRESS,
                taint::OTHER_AGENT
            ),
        ]
    );
    match &out[1] {
        Routed::Log(Record {
            body: RecordBody::AgentStarted {
                opaque, implicit, ..
            },
            ..
        }) => assert!(*opaque && *implicit),
        other => panic!("{other:?}"),
    }
    assert_eq!(m.address_of(&id("toolu_1")), None, "no thread of its own");
    let inner = m.route(BackendEvent::sub(id("toolu_1"), text("x")));
    assert_eq!(
        logs(&inner),
        [(opaque.to_string(), kinds::TEXT, taint::OTHER_AGENT)]
    );
    let ended = m.route(BackendEvent::main(turn_ended(TurnStatus::Failed)));
    assert_eq!(
        logs(&ended),
        [
            (opaque.to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
            (root().to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
            (root().to_string(), kinds::TURN_ENDED, taint::CLEAN),
        ]
    );
    match &ended[0] {
        Routed::Log(Record {
            body: RecordBody::AgentEnded { status, .. },
            ..
        }) => assert_eq!(*status, SubagentStatus::Failed, "the parent's status"),
        other => panic!("{other:?}"),
    }
    assert!(m.open_children().is_empty());
}

#[test]
fn opaque_support_ends_open_children_with_the_parents_turn() {
    let mut m = mirror().with_support(SubagentSupport::Opaque);
    let out = m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    match &out[1] {
        Routed::Log(Record {
            body: RecordBody::AgentStarted { opaque, .. },
            ..
        }) => assert!(*opaque),
        other => panic!("{other:?}"),
    }
    let c1 = child("agent/toolu_1");
    let ended = m.route(BackendEvent::main(turn_ended(TurnStatus::Completed)));
    assert_eq!(
        logs(&ended),
        [
            (c1.to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
            (root().to_string(), kinds::AGENT_ENDED, taint::OTHER_AGENT),
            (root().to_string(), kinds::TURN_ENDED, taint::CLEAN),
        ]
    );
    // Mirrored children live past the turn: the backend ends them itself.
    let mut mirrored = mirror();
    mirrored.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        true,
    )));
    mirrored.route(BackendEvent::main(turn_ended(TurnStatus::Completed)));
    assert_eq!(mirrored.open_children(), [c1]);
}

#[test]
fn an_unknown_agent_starts_implicitly_under_the_root() {
    let mut m = mirror();
    let out = m.route(BackendEvent::sub(id("forked-command-7"), text("hi")));
    let c = child("agent/forked-command-7");
    assert_eq!(
        logs(&out),
        [
            (root().to_string(), kinds::AGENT_STARTED, taint::CLEAN),
            (c.to_string(), kinds::AGENT_STARTED, taint::CLEAN),
            (c.to_string(), kinds::TEXT, taint::OTHER_AGENT),
        ]
    );
    match &out[0] {
        Routed::Log(Record {
            body: RecordBody::AgentStarted { implicit, kind, .. },
            ..
        }) => {
            assert!(*implicit);
            assert_eq!(*kind, SubagentKind::Unknown);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_finished_agent_that_speaks_again_is_reopened() {
    let mut m = mirror();
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    m.route(BackendEvent::main(EventBody::SubagentFinished {
        id: id("toolu_1"),
        status: SubagentStatus::Completed,
        result: String::new(),
    }));
    let out = m.route(BackendEvent::sub(id("toolu_1"), text("again")));
    let c1 = child("agent/toolu_1");
    assert_eq!(
        logs(&out),
        [
            (root().to_string(), kinds::AGENT_REOPENED, taint::CLEAN),
            (c1.to_string(), kinds::AGENT_REOPENED, taint::CLEAN),
            (c1.to_string(), kinds::TEXT, taint::OTHER_AGENT),
        ]
    );
    // Spawning a known, finished id reopens it too.
    m.route(BackendEvent::main(EventBody::SubagentFinished {
        id: id("toolu_1"),
        status: SubagentStatus::Completed,
        result: String::new(),
    }));
    let again = m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    assert_eq!(logs(&again)[0].1, kinds::AGENT_REOPENED);
}

#[test]
fn reports_after_an_agent_ended_leave_it_ended() {
    let mut m = mirror();
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    m.route(BackendEvent::sub(
        id("toolu_1"),
        spawn("toolu_2", SubagentKind::Task, false),
    ));
    for name in ["toolu_2", "toolu_1"] {
        m.route(BackendEvent::main(EventBody::SubagentFinished {
            id: id(name),
            status: SubagentStatus::Completed,
            result: String::new(),
        }));
    }
    assert!(m.open_children().is_empty());
    let c1 = child("agent/toolu_1");
    let c2 = child("agent/toolu_1/agent/toolu_2");
    // Usage arrives after the end: recorded against the ended agent.
    let usage = m.route(BackendEvent::main(EventBody::SubagentUsage {
        id: id("toolu_1"),
        total_tokens: 7,
        duration_ms: 3,
    }));
    assert_eq!(
        logs(&usage),
        [(c1.to_string(), kinds::AGENT_USAGE, taint::OTHER_AGENT)]
    );
    // Reported by an ended parent agent, about an ended child.
    let nested = m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::SubagentUsage {
            id: id("toolu_2"),
            total_tokens: 5,
            duration_ms: 9,
        },
    ));
    assert_eq!(
        logs(&nested),
        [(c2.to_string(), kinds::AGENT_USAGE, taint::OTHER_AGENT)]
    );
    let progress = m.route(BackendEvent::main(EventBody::SubagentProgress {
        id: id("toolu_1"),
        summary: "late".into(),
    }));
    assert_eq!(
        logs(&progress),
        [(c1.to_string(), kinds::AGENT_PROGRESS, taint::OTHER_AGENT)]
    );
    let finished = m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::SubagentFinished {
            id: id("toolu_2"),
            status: SubagentStatus::Completed,
            result: String::new(),
        },
    ));
    assert!(logs(&finished).is_empty(), "{finished:?}");
    assert!(m.open_children().is_empty(), "nothing reopened");
}

#[test]
fn a_late_report_leaves_the_folded_child_ended() {
    let mut m = mirror().with_support(SubagentSupport::None);
    let opaque = child("agent/opaque");
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    m.route(BackendEvent::main(turn_ended(TurnStatus::Completed)));
    assert!(m.open_children().is_empty());
    let usage = m.route(BackendEvent::main(EventBody::SubagentUsage {
        id: id("toolu_1"),
        total_tokens: 7,
        duration_ms: 3,
    }));
    assert_eq!(
        logs(&usage),
        [(
            opaque.to_string(),
            kinds::AGENT_PROGRESS,
            taint::OTHER_AGENT
        )]
    );
    assert!(m.open_children().is_empty(), "nothing reopened");
}

struct Web;

impl TaintPolicy for Web {
    fn tool_result(&self, tool: &str) -> u32 {
        if tool == "fetch" {
            taint::WEB
        } else {
            taint::CLEAN
        }
    }
}

#[test]
fn tool_results_carry_the_backends_taint() {
    let mut m = Mirror::new(root(), Arc::new(Web));
    m.route(BackendEvent::main(EventBody::ToolCall {
        id: "c1".into(),
        name: "fetch".into(),
        input: json!({}),
    }));
    let out = m.route(BackendEvent::main(EventBody::ToolResult {
        id: "c1".into(),
        output: "<html>".into(),
        is_error: false,
    }));
    assert_eq!(
        logs(&out),
        [(root().to_string(), kinds::TOOL_RESULT, taint::WEB)]
    );
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        false,
    )));
    m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::ToolCall {
            id: "c2".into(),
            name: "fetch".into(),
            input: json!({}),
        },
    ));
    let out = m.route(BackendEvent::sub(
        id("toolu_1"),
        EventBody::ToolResult {
            id: "c2".into(),
            output: "x".into(),
            is_error: false,
        },
    ));
    assert_eq!(logs(&out)[0].2, taint::WEB | taint::OTHER_AGENT);
}

#[test]
fn a_context_fetch_result_carries_the_plugin_taint() {
    let mut m = mirror();
    for (n, name) in [
        "mcp__h7__h7_context_fetch",
        "h7.context_fetch",
        "mcp__h7__notes_search",
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("c{n}");
        m.route(BackendEvent::main(EventBody::ToolCall {
            id: id.clone(),
            name: name.into(),
            input: json!({}),
        }));
        let out = m.route(BackendEvent::main(EventBody::ToolResult {
            id,
            output: "+fn pulled() {}".into(),
            is_error: false,
        }));
        let want = if name.ends_with("notes_search") {
            taint::CLEAN
        } else {
            taint::PLUGIN
        };
        assert_eq!(logs(&out)[0].2, want, "{name}");
    }
}

#[test]
fn ids_that_are_not_address_segments_are_hashed() {
    assert_eq!(agent_segment(&id("toolu_01AbC-x.y~z")), "toolu_01AbC-x.y~z");
    let odd = agent_segment(&id("a/b c"));
    assert!(odd.starts_with("h-") && odd.len() == 34, "{odd}");
    assert_eq!(odd, agent_segment(&id("a/b c")), "stable");
    assert!(agent_segment(&id(&"x".repeat(200))).starts_with("h-"));
    let mut m = mirror();
    m.route(BackendEvent::main(spawn(
        "a/b c",
        SubagentKind::Task,
        false,
    )));
    assert_eq!(
        m.address_of(&id("a/b c")),
        Some(&child(&format!("agent/{odd}")))
    );
}

#[test]
fn state_restores_the_agent_map_and_what_works_again_reopens() {
    let mut m = mirror();
    m.route(BackendEvent::main(spawn(
        "toolu_1",
        SubagentKind::Task,
        true,
    )));
    m.route(BackendEvent::main(spawn(
        "toolu_2",
        SubagentKind::Task,
        false,
    )));
    m.route(BackendEvent::main(EventBody::SubagentFinished {
        id: id("toolu_2"),
        status: SubagentStatus::Completed,
        result: String::new(),
    }));
    let state = m.state();
    let text_form = serde_json::to_string(&state).unwrap();
    let back: MirrorState = serde_json::from_str(&text_form).unwrap();
    assert_eq!(back, state);
    let mut restored = Mirror::restore(root(), Arc::new(NoTaint), back);
    // The process they ran in is gone, so neither runs.
    assert!(restored.open_children().is_empty());
    for agent in ["toolu_1", "toolu_2"] {
        let out = restored.route(BackendEvent::sub(id(agent), text("back")));
        assert_eq!(logs(&out)[0].1, kinds::AGENT_REOPENED, "{agent}");
    }
    assert_eq!(restored.open_children().len(), 2);
}

#[test]
fn every_logged_kind_is_named() {
    let mut m = mirror();
    let out = m.route(BackendEvent::main(EventBody::warn(
        "h7/backend_bad_line",
        "x".into(),
    )));
    assert_eq!(
        logs(&out),
        [(root().to_string(), kinds::NOTICE, taint::CLEAN)]
    );
    let out = m.route(BackendEvent::main(EventBody::ModelsOffered {
        models: vec![],
    }));
    assert!(matches!(out[0], Routed::Live { .. }));
    let out = m.route(BackendEvent::main(EventBody::CommandsOffered {
        commands: vec![],
    }));
    assert!(matches!(out[0], Routed::Live { .. }));
    let out = m.route(BackendEvent::main(EventBody::SelectionReported {
        model: Some("m".into()),
        options: Default::default(),
    }));
    assert!(matches!(out[0], Routed::Live { .. }));
}
