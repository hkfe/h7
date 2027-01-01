//! One audit entry per Warden check, admitted or refused. Entries carry
//! no payloads, paths or secrets.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use h7_identity::Effective;

use crate::{Action, Taint};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Admitted,
    Refused { code: &'static str },
}

/// How the envelope carried its grant. Never the token or reference
/// itself: a leaked audit log must not be replayable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantSeen {
    None,
    Token,
    Ref,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub time_ms: u64,
    pub msg_id: [u8; 16],
    /// The envelope kind (`call`, `reply`...).
    pub kind: &'static str,
    pub from: String,
    pub to: String,
    pub grant: GrantSeen,
    /// The grant issuer's fingerprint, when the grant verified.
    pub issuer: Option<String>,
    pub action: String,
    pub decision: Decision,
    pub taint: Taint,
    /// The isolation level the grant asked for and the one it ran at, for
    /// an admitted check (`None` for a refusal or a follow-up envelope).
    /// In 0.6.0 an I2 grant runs as I1, and this says so.
    pub isolation: Option<Effective>,
}

impl AuditEntry {
    /// The level the envelope ran at: `I1`, or `I2 as I1` when it fell
    /// back; empty when no level was checked.
    pub fn isolation_label(&self) -> String {
        match self.isolation {
            None => String::new(),
            Some(e) if e.fell_back() => format!("{} as {}", e.asked, e.runs_as),
            Some(e) => e.runs_as.to_string(),
        }
    }
}

/// Where audit entries go. `record` runs on the envelope path: it must
/// not block (queue and write elsewhere).
pub trait AuditSink: Send + Sync {
    fn record(&self, entry: AuditEntry);
}

/// Drops every entry.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullAudit;

impl AuditSink for NullAudit {
    fn record(&self, _entry: AuditEntry) {}
}

/// Keeps the newest `cap` entries in memory (at least one). For tests and
/// small dev rings: `record` takes a short uncontended lock and does no
/// I/O. Production sinks queue entries to a writer instead.
#[derive(Debug)]
pub struct MemoryAudit {
    cap: usize,
    entries: Mutex<VecDeque<AuditEntry>>,
}

impl MemoryAudit {
    pub fn new(cap: usize) -> MemoryAudit {
        MemoryAudit {
            cap: cap.max(1),
            entries: Mutex::new(VecDeque::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<AuditEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn entries(&self) -> Vec<AuditEntry> {
        self.lock().iter().cloned().collect()
    }

    pub fn last(&self) -> Option<AuditEntry> {
        self.lock().back().cloned()
    }
}

impl AuditSink for MemoryAudit {
    fn record(&self, entry: AuditEntry) {
        let mut entries = self.lock();
        entries.push_back(entry);
        while entries.len() > self.cap {
            entries.pop_front();
        }
    }
}

/// The most characters of a tool name an audit label keeps.
pub const TOOL_LABEL_MAX_CHARS: usize = 128;

/// A short label for an action: no paths, no arguments. Tool names are
/// peer-supplied, so they are cut to [`TOOL_LABEL_MAX_CHARS`] and escaped
/// (`escape_debug`): control characters and ANSI escapes never reach a log
/// raw, and one entry stays small. `from`, `to` and `issuer` are already
/// length-checked kernel addresses and fingerprints.
pub fn action_label(action: &Action) -> String {
    match action {
        Action::Call => "call".to_owned(),
        Action::Spawn => "spawn".to_owned(),
        Action::Tool { name, .. } => {
            let cut: String = name.chars().take(TOOL_LABEL_MAX_CHARS).collect();
            format!("tool:{}", cut.escape_debug())
        }
    }
}
