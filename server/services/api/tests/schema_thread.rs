#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::{registry, rt};

/// Plan 6B's `mirror::kinds`, plus the thread actor's own entries.
const THREAD_LOG_KINDS: &[&str] = &[
    "session_started",
    "turn_started",
    "turn_ended",
    "text",
    "thinking",
    "tool_call",
    "tool_result",
    "approval_needed",
    "question",
    "approval_cancelled",
    "task_ended",
    "agent_started",
    "agent_progress",
    "agent_ended",
    "agent_usage",
    "agent_reopened",
    "usage",
    "limits",
    "compacted",
    "model_changed",
    "mode_changed",
    "goal",
    "hook",
    "notice",
    "user_message",
    "approval",
    "answer",
    "file_diff",
    "created",
    "renamed",
    "pinned",
    "context_attached",
    "context_removed",
    "closed",
];

#[test]
fn every_thread_entry_kind_is_a_logged_event() {
    for kind in THREAD_LOG_KINDS {
        let log_kind = format!("thread.{kind}");
        let ev =
            registry::event_by_log_kind(&log_kind).unwrap_or_else(|| panic!("{log_kind} missing"));
        assert_eq!(ev.service, "thread");
        assert!(ev.log);
    }
}

#[test]
fn hook_is_server_only_and_the_rest_replicate() {
    assert!(matches!(
        registry::event("thread", "hook").unwrap().visibility,
        rt::Visibility::ServerOnly
    ));
    assert!(matches!(
        registry::event("thread", "turn_ended").unwrap().visibility,
        rt::Visibility::Replicated
    ));
}

#[test]
fn thread_calls_carry_their_grant_facts() {
    let init = registry::method("thread", "init").unwrap();
    assert_eq!(init.requires.tool, "thread:init");
    assert!(matches!(init.requires.isolation, rt::Isolation::I0));
    let send = registry::method("thread", "send").unwrap();
    assert_eq!(send.requires.tool, "thread:send");
    assert!(send.requires.tokens);
    let spawn = registry::method("thread", "spawn_agent").unwrap();
    assert_eq!(spawn.requires.tool, "thread:spawn");
    assert!(spawn.requires.spawns && spawn.requires.tokens);
    for (call, tool) in [
        ("interrupt", "thread:control"),
        ("rename", "thread:edit"),
        ("approve", "thread:approve"),
        ("answer_question", "thread:approve"),
        ("fork", "thread:fork"),
        ("close", "thread:close"),
    ] {
        assert_eq!(
            registry::method("thread", call).unwrap().requires.tool,
            tool,
            "{call}"
        );
    }
}

#[test]
fn threads_directory_calls() {
    let create = registry::method("threads", "create").unwrap();
    assert_eq!(create.requires.tool, "threads:create");
    assert!(matches!(create.requires.workspace, rt::Workspace::Read));
    let transcript = registry::method("threads", "transcript").unwrap();
    assert!(transcript.stream);
    assert_eq!(transcript.requires.tool, "threads:read");
    for code in ["h7/threads_not_found", "h7/threads_bad_position"] {
        assert!(transcript.errors.iter().any(|e| e == &code), "{code}");
    }
    assert!(create.errors.iter().any(|e| e == &"h7/threads_bad_cwd"));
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

#[test]
fn payload_types_exist_with_their_fields() {
    let created = h7_services_api::pb::thread::CreatedEvent {
        title: Some("t".into()),
        backend: "claude".into(),
        model: None,
        cwd: "/w".into(),
        workspace: None,
        parent: None,
        forked_from: None,
        from_seq: None,
        ..Default::default()
    };
    assert_eq!(created.backend, "claude");
    let entry = h7_services_api::pb::threads::TranscriptEntry {
        seq: 1,
        hash: vec![0; 32],
        kind: "thread.text".into(),
        time_ms: 5,
        actor: "h7://you/laptop/thread/1".into(),
        payload: vec![],
        json: String::new(),
        cause: None,
        taint: 0,
    };
    assert_eq!(entry.seq, 1);
    let bad = h7_services_api::errors::ThreadsError::ThreadsBadPosition { seq: 0 };
    assert!(matches!(
        bad,
        h7_services_api::errors::ThreadsError::ThreadsBadPosition { seq: 0 }
    ));
}
