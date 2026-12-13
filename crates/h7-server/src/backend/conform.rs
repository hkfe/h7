//! The `conform` stage: what every backend's event stream must uphold,
//! checked by the session on each event before it reaches the bus (see
//! "Conformance" in [`crate::session`]).
//!
//! 1. A `ToolResult` names a `ToolCall` id already seen in the session. An
//!    `ApprovalRequested` may name a tool call or a fresh id, so it is not
//!    checked; it opens the request (again, if the id was used before).
//! 2. An `ApprovalResolved` names a request the backend opened and has not
//!    resolved since: it answers an open request, once.
//! 3. Nothing follows `SessionExited`.
//! 4. A live event (`ToolProgress`) names a tool call that is open: seen,
//!    and without a `ToolResult` since. One that does not is dropped
//!    silently ([`Conform::admits_live`]), never a `BackendError`: a chunk
//!    that arrives just after its result is noise, not a broken contract.
//!
//! Only the backend's own stream is seen: a request a client answered is
//! still open here. The tool call ids seen are kept for the whole session.

use std::collections::HashSet;

use h7_protocol::event::AgentEvent;

/// A broken invariant; the offending event is not recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error("tool result for unknown tool call {0}")]
    UnknownToolResult(String),
    #[error("approval {0} was resolved, but it is not an open request")]
    ResolvedNotOpen(String),
    #[error("event after the session exited")]
    AfterExit,
}

impl Violation {
    /// The `BackendError` recorded in place of the offending event.
    pub fn into_event(self) -> AgentEvent {
        AgentEvent::BackendError {
            message: format!("backend event dropped: {self}"),
        }
    }
}

/// The state of the checks for one session's stream.
#[derive(Debug, Default)]
pub struct Conform {
    /// Ids of every `ToolCall` seen.
    calls: HashSet<String>,
    /// Ids of the requests opened and not resolved since.
    open: HashSet<String>,
    /// Ids of the tool calls seen and without a result since.
    running: HashSet<String>,
    exited: bool,
}

impl Conform {
    /// Checks the next event of the stream. A violation leaves the state as
    /// it was, as if the event had not come.
    pub fn check(&mut self, event: &AgentEvent) -> Result<(), Violation> {
        if self.exited {
            return Err(Violation::AfterExit);
        }
        match event {
            AgentEvent::ToolCall { id, .. } => {
                self.calls.insert(id.clone());
                self.running.insert(id.clone());
            }
            AgentEvent::ToolResult { id, .. } if !self.calls.contains(id) => {
                return Err(Violation::UnknownToolResult(id.clone()));
            }
            AgentEvent::ToolResult { id, .. } => {
                self.running.remove(id);
            }
            AgentEvent::ApprovalRequested { id, .. } => {
                self.open.insert(id.clone());
            }
            // Closes the request as a side effect of the guard.
            AgentEvent::ApprovalResolved { id, .. } if !self.open.remove(id) => {
                return Err(Violation::ResolvedNotOpen(id.clone()));
            }
            AgentEvent::SessionExited { .. } => self.exited = true,
            _ => {}
        }
        Ok(())
    }

    /// Whether a live event may go out: not after the exit, and a
    /// `ToolProgress` only for an open tool call. Changes nothing.
    pub fn admits_live(&self, event: &AgentEvent) -> bool {
        if self.exited {
            return false;
        }
        match event {
            AgentEvent::ToolProgress { id, .. } => self.running.contains(id),
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use h7_protocol::event::{AgentEvent, ToolKind};
    use serde_json::json;

    use super::*;

    fn call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "Read".into(),
            kind: ToolKind::Read,
            input: json!({}),
        }
    }

    fn result(id: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            output: json!("ok"),
            is_error: false,
        }
    }

    fn requested(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "Write".into(),
            kind: ToolKind::Edit,
            input: json!({}),
        }
    }

    fn resolved(id: &str) -> AgentEvent {
        AgentEvent::ApprovalResolved {
            id: id.into(),
            approved: false,
        }
    }

    fn checked(events: &[AgentEvent]) -> Vec<Result<(), Violation>> {
        let mut conform = Conform::default();
        events.iter().map(|e| conform.check(e)).collect()
    }

    #[test]
    fn a_well_formed_stream_passes() {
        let events = [
            AgentEvent::SessionStarted {
                backend: "test".into(),
                model: None,
                backend_session_id: None,
            },
            call("t1"),
            requested("p1"),
            resolved("p1"),
            result("t1"),
            // A result may come turns after its call.
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            },
            result("t1"),
            AgentEvent::SessionExited { code: Some(0) },
        ];
        assert!(checked(&events).iter().all(Result::is_ok));
    }

    #[test]
    fn a_tool_result_needs_its_call() {
        assert_eq!(
            checked(&[call("t1"), result("t2"), result("t1")]),
            [
                Ok(()),
                Err(Violation::UnknownToolResult("t2".into())),
                Ok(()),
            ]
        );
    }

    /// Approvals may name their tool call or a fresh id: not checked.
    #[test]
    fn an_approval_may_name_its_tool_call_or_a_fresh_id() {
        assert!(
            checked(&[call("t1"), requested("t1"), requested("fresh")])
                .iter()
                .all(Result::is_ok)
        );
    }

    #[test]
    fn a_resolution_needs_an_open_request_and_comes_once() {
        assert_eq!(
            checked(&[resolved("x"), requested("x"), resolved("x"), resolved("x")]),
            [
                Err(Violation::ResolvedNotOpen("x".into())),
                Ok(()),
                Ok(()),
                Err(Violation::ResolvedNotOpen("x".into())),
            ]
        );
    }

    /// The fake asks for `a1` on every `approve`: asked again, it is open again.
    #[test]
    fn a_request_asked_again_is_open_again() {
        let events = [
            requested("a1"),
            resolved("a1"),
            requested("a1"),
            resolved("a1"),
        ];
        assert!(checked(&events).iter().all(Result::is_ok));
    }

    #[test]
    fn nothing_follows_session_exited() {
        let exited = AgentEvent::SessionExited { code: None };
        let text = AgentEvent::AssistantText {
            text: "late".into(),
            partial: false,
        };
        assert_eq!(
            checked(&[exited.clone(), text, exited]),
            [Ok(()), Err(Violation::AfterExit), Err(Violation::AfterExit)]
        );
    }

    fn progress(id: &str) -> AgentEvent {
        AgentEvent::ToolProgress {
            id: id.into(),
            chunk: "out".into(),
            stream: h7_protocol::event::OutputStream::Stdout,
            elapsed_ms: None,
        }
    }

    #[test]
    fn live_output_needs_an_open_tool_call() {
        let mut conform = Conform::default();
        assert!(!conform.admits_live(&progress("t1")), "never called");
        conform.check(&call("t1")).unwrap();
        assert!(conform.admits_live(&progress("t1")));
        assert!(!conform.admits_live(&progress("t2")));
        conform.check(&result("t1")).unwrap();
        assert!(!conform.admits_live(&progress("t1")), "already finished");
        // Other live events need no call.
        let reasoning = AgentEvent::Reasoning {
            id: "m:0".into(),
            text: "x".into(),
            partial: true,
            summary: false,
        };
        assert!(conform.admits_live(&reasoning));
        conform
            .check(&AgentEvent::SessionExited { code: None })
            .unwrap();
        assert!(!conform.admits_live(&reasoning), "nothing after the exit");
    }

    #[test]
    fn a_violation_becomes_a_backend_error_naming_it() {
        assert_eq!(
            Violation::UnknownToolResult("t9".into()).into_event(),
            AgentEvent::BackendError {
                message: "backend event dropped: tool result for unknown tool call t9".into(),
            }
        );
        assert_eq!(
            Violation::ResolvedNotOpen("p1".into()).into_event(),
            AgentEvent::BackendError {
                message:
                    "backend event dropped: approval p1 was resolved, but it is not an open request"
                        .into(),
            }
        );
    }
}
