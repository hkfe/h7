#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::registry::{self, NODES};
use h7_services_api::rt::{self, Isolation, Visibility, Workspace};

fn method(key: &str, name: &str) -> &'static rt::MethodInfo {
    registry::method(key, name).unwrap_or_else(|| panic!("{key}.{name} missing"))
}

/// Plan 6B's `mirror::kinds`, the thread actor's own entries (Plan 9
/// Task 3: titles, tiers, rules, children, images) and the limits entry.
const LOG_KINDS: &[&str] = &[
    "thread.session_started",
    "thread.turn_started",
    "thread.turn_ended",
    "thread.text",
    "thread.thinking",
    "thread.tool_call",
    "thread.tool_result",
    "thread.approval_needed",
    "thread.question",
    "thread.approval_cancelled",
    "thread.task_ended",
    "thread.agent_started",
    "thread.agent_progress",
    "thread.agent_ended",
    "thread.agent_usage",
    "thread.agent_reopened",
    "thread.usage",
    "thread.limits",
    "thread.compacted",
    "thread.model_changed",
    "thread.mode_changed",
    "thread.goal",
    "thread.hook",
    "thread.notice",
    "thread.user_message",
    "thread.approval",
    "thread.answer",
    "thread.file_diff",
    "thread.created",
    "thread.renamed",
    "thread.pinned",
    "thread.context_attached",
    "thread.context_removed",
    "thread.closed",
    "thread.titled",
    "thread.tier",
    "thread.rule_added",
    "thread.child_spawned",
    "thread.child_done",
    "thread.images",
    "limits.changed",
];

#[test]
fn every_thread_entry_kind_is_a_logged_event() {
    for kind in LOG_KINDS {
        let ev = registry::event_by_log_kind(kind).unwrap_or_else(|| panic!("{kind} missing"));
        let (service, _) = kind.split_once('.').unwrap();
        assert_eq!(ev.service, service, "{kind}");
        assert!(ev.log, "{kind}");
    }
}

#[test]
fn thread_events_have_their_visibility() {
    for (event, visibility) in [
        ("hook", Visibility::ServerOnly),
        ("turn_ended", Visibility::Replicated),
    ] {
        assert_eq!(
            registry::event("thread", event).unwrap().visibility,
            visibility,
            "thread.{event}"
        );
    }
}

#[test]
fn the_limits_node_lives_in_the_tree_and_holds_notices() {
    let limits = NODES
        .iter()
        .find(|n| n.node == "Limits")
        .expect("a Limits node");
    assert_eq!(limits.service, "tree");
    assert_eq!(limits.path, "limits/{id}");
    assert!(limits.children.contains(&"Notice"));
}

#[test]
fn thread_nodes_hold_their_children() {
    for (node, child) in [
        ("Thread", "Workflow"),
        ("Thread", "Agent"),
        ("Thread", "Prompt"),
        ("Agent", "Agent"),
        ("Agent", "Prompt"),
        ("Workflow", "Agent"),
        ("Workflow", "Prompt"),
    ] {
        let info = NODES
            .iter()
            .find(|n| n.node == node)
            .unwrap_or_else(|| panic!("a {node} node"));
        assert!(info.children.contains(&child), "{node} holds {child}");
    }
}

#[test]
fn thread_calls_need_their_tool_grant() {
    for (key, call, tool) in [
        ("thread", "init", "thread:init"),
        ("thread", "send", "thread:send"),
        ("thread", "spawn_agent", "thread:spawn"),
        ("thread", "interrupt", "thread:control"),
        ("thread", "rename", "thread:edit"),
        ("thread", "approve", "thread:approve"),
        ("thread", "answer_question", "thread:approve"),
        ("thread", "fork", "thread:fork"),
        ("thread", "close", "thread:close"),
        ("threads", "create", "threads:create"),
        ("threads", "transcript", "threads:read"),
    ] {
        assert_eq!(method(key, call).requires.tool, tool, "{key}.{call}");
    }
}

#[test]
fn thread_init_is_for_trusted_callers_only() {
    assert_eq!(method("thread", "init").requires.isolation, Isolation::I0);
}

#[test]
fn thread_calls_that_run_the_model_charge_their_budgets() {
    // (call, charges tokens, starts child threads)
    for (call, tokens, spawns) in [("send", true, false), ("spawn_agent", true, true)] {
        let r = method("thread", call).requires;
        assert_eq!(r.tokens, tokens, "thread.{call} tokens");
        assert_eq!(r.spawns, spawns, "thread.{call} spawns");
    }
}

/// A client has no workspace: the service holds each caller to its own
/// folder rule, which the gate could only refuse.
#[test]
fn threads_create_leaves_the_folder_to_the_service() {
    assert_eq!(
        method("threads", "create").requires.workspace,
        Workspace::None
    );
}

#[test]
fn the_transcript_is_a_stream() {
    assert!(method("threads", "transcript").stream);
}

#[test]
fn threads_calls_declare_their_errors() {
    for (call, code) in [
        ("transcript", "h7/threads_not_found"),
        ("transcript", "h7/threads_bad_position"),
        ("create", "h7/threads_bad_cwd"),
    ] {
        assert!(
            method("threads", call).errors.contains(&code),
            "threads.{call} declares {code}"
        );
    }
}

#[test]
fn declared_errors_are_registered() {
    for code in [
        "h7/threads_not_found",
        "h7/threads_bad_cwd",
        "h7/threads_bad_position",
        "h7/thread_closed",
        "h7/thread_exists",
        "h7/thread_no_request",
    ] {
        assert!(registry::error(code).is_some(), "{code}");
    }
}
