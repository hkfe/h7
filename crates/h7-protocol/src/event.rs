//! Events emitted by agent backends and the session state machine.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionStarted {
        backend: String,
        model: Option<String>,
        backend_session_id: Option<String>,
    },
    UserMessage {
        text: String,
        /// The turn this message starts; absent from servers without turns.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    AssistantText {
        text: String,
        partial: bool,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        output: Value,
        is_error: bool,
    },
    ApprovalRequested {
        id: String,
        tool: String,
        input: Value,
    },
    ApprovalResolved {
        id: String,
        approved: bool,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: Option<f64>,
    },
    TurnCompleted {
        is_error: bool,
        result: Option<String>,
        /// The turn this ends; absent for a turn the server did not start
        /// (and from servers without turns).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    BackendError {
        message: String,
    },
    SessionExited {
        code: Option<i32>,
    },
    Raw {
        backend: String,
        data: Value,
    },
    /// What a client reads for an event type it does not know, sent by a
    /// newer server; its fields are dropped. Clients show nothing for it and
    /// keep going. Only ever produced by deserialisation: a server must never
    /// emit it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Running,
    Idle,
    Exited,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_variant_round_trips() {
        let events = vec![
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("m".into()),
                backend_session_id: None,
            },
            AgentEvent::UserMessage {
                text: "q".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "a".into(),
                partial: true,
            },
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Bash".into(),
                input: json!({"c": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "1".into(),
                output: json!("out"),
                is_error: false,
            },
            AgentEvent::ApprovalRequested {
                id: "2".into(),
                tool: "Bash".into(),
                input: json!({}),
            },
            AgentEvent::ApprovalResolved {
                id: "2".into(),
                approved: true,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: Some(0.5),
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("done".into()),
                turn: Some(2),
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::SessionExited { code: Some(0) },
            AgentEvent::Raw {
                backend: "claude".into(),
                data: json!({"x": [1]}),
            },
        ];
        for event in events {
            let text = serde_json::to_string(&event).unwrap();
            let back: AgentEvent = serde_json::from_str(&text).unwrap();
            assert_eq!(back, event);
        }
    }

    #[test]
    fn an_unknown_event_type_is_read_as_unknown() {
        let newer = json!({"type": "plan_updated", "steps": ["a", "b"], "n": 2});
        let event: AgentEvent = serde_json::from_value(newer).unwrap();
        assert_eq!(event, AgentEvent::Unknown);
        let bare: AgentEvent = serde_json::from_str(r#"{"type":"thinking"}"#).unwrap();
        assert_eq!(bare, AgentEvent::Unknown);
    }

    /// The fallback changes nothing for the known types: their wire shape is
    /// pinned here, field for field.
    #[test]
    fn known_variants_keep_their_wire_shape() {
        let cases = [
            (
                AgentEvent::SessionStarted {
                    backend: "claude".into(),
                    model: None,
                    backend_session_id: Some("b".into()),
                },
                json!({"type": "session_started", "backend": "claude", "model": null, "backend_session_id": "b"}),
            ),
            (
                AgentEvent::UserMessage {
                    text: "q".into(),
                    turn: None,
                },
                json!({"type": "user_message", "text": "q"}),
            ),
            (
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: None,
                    turn: None,
                },
                json!({"type": "turn_completed", "is_error": false, "result": null}),
            ),
            (
                AgentEvent::SessionExited { code: Some(0) },
                json!({"type": "session_exited", "code": 0}),
            ),
            (
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: json!({"x": 1}),
                },
                json!({"type": "raw", "backend": "claude", "data": {"x": 1}}),
            ),
        ];
        for (event, wire) in cases {
            assert_eq!(serde_json::to_value(&event).unwrap(), wire);
            assert_eq!(serde_json::from_value::<AgentEvent>(wire).unwrap(), event);
        }
        // A known type with a malformed body is still an error, not `Unknown`.
        assert!(serde_json::from_value::<AgentEvent>(json!({"type": "user_message"})).is_err());
    }

    /// Without a turn, the two events are byte-for-byte what Milestone 1 sent.
    #[test]
    fn turnless_events_keep_their_milestone_1_bytes() {
        let user = AgentEvent::UserMessage {
            text: "q".into(),
            turn: None,
        };
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            r#"{"type":"user_message","text":"q"}"#
        );
        let done = AgentEvent::TurnCompleted {
            is_error: false,
            result: Some("r".into()),
            turn: None,
        };
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"type":"turn_completed","is_error":false,"result":"r"}"#
        );
    }

    #[test]
    fn events_with_a_turn_carry_it() {
        let user = AgentEvent::UserMessage {
            text: "q".into(),
            turn: Some(3),
        };
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            r#"{"type":"user_message","text":"q","turn":3}"#
        );
        let done = AgentEvent::TurnCompleted {
            is_error: true,
            result: None,
            turn: Some(3),
        };
        assert_eq!(
            serde_json::to_string(&done).unwrap(),
            r#"{"type":"turn_completed","is_error":true,"result":null,"turn":3}"#
        );
        for event in [user, done] {
            let text = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<AgentEvent>(&text).unwrap(), event);
        }
    }

    #[test]
    fn milestone_1_events_without_a_turn_still_parse() {
        let user: AgentEvent =
            serde_json::from_str(r#"{"type":"user_message","text":"q"}"#).unwrap();
        assert_eq!(
            user,
            AgentEvent::UserMessage {
                text: "q".into(),
                turn: None
            }
        );
        let done: AgentEvent =
            serde_json::from_str(r#"{"type":"turn_completed","is_error":false,"result":null}"#)
                .unwrap();
        assert_eq!(
            done,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None
            }
        );
    }

    #[test]
    fn assistant_text_exact_json() {
        let event = AgentEvent::AssistantText {
            text: "hi".into(),
            partial: false,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"assistant_text","text":"hi","partial":false}"#
        );
    }

    #[test]
    fn session_state_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&SessionState::Idle).unwrap(),
            r#""idle""#
        );
    }
}
