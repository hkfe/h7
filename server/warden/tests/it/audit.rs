#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_warden::{
    Action, AuditEntry, AuditSink, Decision, GrantSeen, MemoryAudit, NullAudit, PathAccess, Paths,
    TOOL_LABEL_MAX_CHARS, Taint, action_label,
};

fn entry(n: u8) -> AuditEntry {
    AuditEntry {
        time_ms: u64::from(n),
        msg_id: [n; 16],
        kind: "call",
        from: "h7://you/laptop/thread/1".into(),
        to: "h7://you/laptop/svc/files".into(),
        grant: GrantSeen::Token,
        issuer: Some("0123456789abcdef0123456789abcdef".into()),
        action: "call".into(),
        decision: Decision::Refused {
            code: "h7/grant_missing",
        },
        taint: Taint::NONE,
        isolation: None,
    }
}

#[test]
fn memory_audit_keeps_the_newest_entries() {
    let audit = MemoryAudit::new(2);
    for n in 1..=3 {
        audit.record(entry(n));
    }
    let kept: Vec<u64> = audit.entries().iter().map(|e| e.time_ms).collect();
    assert_eq!(kept, vec![2, 3]);
    assert_eq!(audit.last().unwrap().time_ms, 3);
}

#[test]
fn sinks_work_behind_a_shared_trait_object() {
    let memory = Arc::new(MemoryAudit::new(4));
    let sinks: Vec<Arc<dyn AuditSink>> = vec![Arc::new(NullAudit), memory.clone()];
    for sink in &sinks {
        sink.record(entry(1));
    }
    assert_eq!(memory.entries(), vec![entry(1)]);
}

#[test]
fn a_zero_cap_still_keeps_the_newest_entry() {
    let audit = MemoryAudit::new(0);
    audit.record(entry(1));
    audit.record(entry(2));
    assert_eq!(audit.entries(), vec![entry(2)]);
}

fn tool(name: &str) -> Action {
    Action::Tool {
        name: name.into(),
        paths: Paths::None,
        web: false,
    }
}

#[test]
fn tool_labels_escape_peer_supplied_names() {
    let label = action_label(&tool("x\nh7 admitted\r\u{1b}[2J"));
    assert!(!label.contains('\n'), "{label:?}");
    assert!(!label.contains('\r'), "{label:?}");
    assert!(!label.contains('\u{1b}'), "{label:?}");
    assert!(label.starts_with("tool:x\\n"), "{label:?}");
}

#[test]
fn tool_labels_are_bounded() {
    let label = action_label(&tool(&"a".repeat(10_000)));
    assert_eq!(label, format!("tool:{}", "a".repeat(TOOL_LABEL_MAX_CHARS)));
}

#[test]
fn labels_name_the_action_but_no_paths() {
    assert_eq!(action_label(&Action::Call), "call");
    assert_eq!(action_label(&Action::Spawn), "spawn");
    let tool = Action::Tool {
        name: "Write".into(),
        paths: Paths::Listed(vec![PathAccess::write("/home/me/private/notes.txt")]),
        web: false,
    };
    assert_eq!(action_label(&tool), "tool:Write");
}
