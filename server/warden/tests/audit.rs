#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_warden::{
    Action, AuditEntry, AuditSink, Decision, GrantSeen, MemoryAudit, NullAudit, PathAccess, Paths,
    Taint, action_label,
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
    let sinks: Vec<Arc<dyn AuditSink>> = vec![Arc::new(NullAudit), Arc::new(MemoryAudit::new(4))];
    for sink in &sinks {
        sink.record(entry(1));
    }
    let memory = MemoryAudit::new(4);
    memory.record(entry(1));
    assert_eq!(memory.entries(), vec![entry(1)]);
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
