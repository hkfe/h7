//! What a hook may and may not do to an event.

use h7_protocol::event::AgentEvent;

/// Why a hook's change is refused, if it is: `type`, `id` or `kind` differ
/// (compared as JSON), or an `approval_resolved` that denies would allow.
/// A hook may turn an allow into a deny, never a deny into an allow.
pub(crate) fn refuse_change(original: &AgentEvent, proposed: &AgentEvent) -> Option<String> {
    if let (
        AgentEvent::ApprovalResolved {
            approved: false, ..
        },
        AgentEvent::ApprovalResolved { approved: true, .. },
    ) = (original, proposed)
    {
        return Some("a hook may not turn a deny into an allow".into());
    }
    let (before, after) = (
        serde_json::to_value(original).ok()?,
        serde_json::to_value(proposed).ok()?,
    );
    ["type", "id", "kind"]
        .into_iter()
        .find(|member| before.get(member) != after.get(member))
        .map(|member| format!("a hook may not change an event's {member}"))
}

/// Whether a hook may drop this event: not `approval_requested` or `approval_resolved`.
pub(crate) fn may_drop(event: &AgentEvent) -> bool {
    !matches!(
        event,
        AgentEvent::ApprovalRequested { .. } | AgentEvent::ApprovalResolved { .. }
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use h7_protocol::event::ToolKind;
    use serde_json::json;

    #[test]
    fn type_id_and_kind_are_fixed() {
        let call = |id: &str, kind| AgentEvent::ToolCall {
            id: id.into(),
            name: "Read".into(),
            kind,
            input: json!({}),
        };
        assert_eq!(
            refuse_change(&call("1", ToolKind::Read), &call("1", ToolKind::Read)),
            None
        );
        assert!(
            refuse_change(&call("1", ToolKind::Read), &call("2", ToolKind::Read))
                .unwrap()
                .contains("id")
        );
        assert!(
            refuse_change(&call("1", ToolKind::Read), &call("1", ToolKind::Shell))
                .unwrap()
                .contains("kind")
        );
        let text = AgentEvent::AssistantText {
            text: "a".into(),
            partial: false,
        };
        assert!(
            refuse_change(
                &text,
                &AgentEvent::BackendError {
                    message: "a".into()
                }
            )
            .unwrap()
            .contains("type")
        );
        let changed = AgentEvent::AssistantText {
            text: "b".into(),
            partial: true,
        };
        assert_eq!(refuse_change(&text, &changed), None);
    }

    #[test]
    fn a_verdict_can_be_tightened_but_never_loosened() {
        let resolved = |approved| AgentEvent::ApprovalResolved {
            id: "a".into(),
            approved,
        };
        assert_eq!(refuse_change(&resolved(true), &resolved(false)), None);
        assert_eq!(refuse_change(&resolved(false), &resolved(false)), None);
        assert!(
            refuse_change(&resolved(false), &resolved(true))
                .unwrap()
                .contains("deny")
        );
    }

    #[test]
    fn approvals_cannot_be_dropped() {
        assert!(!may_drop(&AgentEvent::ApprovalRequested {
            id: "a".into(),
            tool: "t".into(),
            kind: ToolKind::Other,
            input: json!({}),
        }));
        assert!(!may_drop(&AgentEvent::ApprovalResolved {
            id: "a".into(),
            approved: true
        }));
        assert!(may_drop(&AgentEvent::AssistantText {
            text: "a".into(),
            partial: false
        }));
    }
}
