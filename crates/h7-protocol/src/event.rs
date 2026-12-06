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
            AgentEvent::UserMessage { text: "q".into() },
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
