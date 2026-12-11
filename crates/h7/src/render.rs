//! Plain-text rendering of agent events for the terminal commands.

use std::io::{self, Write};

use h7_protocol::event::AgentEvent;

/// Writes one event: normal output to `out`, errors to `err`. Events the
/// plain-text view does not show print nothing.
pub fn render(event: &AgentEvent, out: &mut impl Write, err: &mut impl Write) -> io::Result<()> {
    match event {
        AgentEvent::AssistantText {
            text,
            partial: false,
        } => writeln!(out, "{text}"),
        AgentEvent::UserMessage { text, .. } => writeln!(out, "> {text}"),
        AgentEvent::ToolCall { name, .. } => writeln!(out, "[tool] {name}"),
        AgentEvent::ToolResult { is_error: true, .. } => writeln!(out, "[tool error]"),
        AgentEvent::BackendError { message } => writeln!(err, "[error] {message}"),
        // The input as compact JSON, so a script can answer with `h7 approve`.
        AgentEvent::ApprovalRequested { id, tool, input } => {
            writeln!(out, "[approval {id}] {tool} {input}")
        }
        AgentEvent::ApprovalResolved { id, approved: true } => writeln!(out, "[approved {id}]"),
        AgentEvent::ApprovalResolved {
            id,
            approved: false,
        } => writeln!(out, "[denied {id}]"),
        // Why a turn failed, when the turn says: a message dropped before it
        // reached the backend, a session that exited mid-turn.
        AgentEvent::TurnCompleted {
            is_error: true,
            result: Some(result),
            ..
        } => writeln!(err, "[error] {result}"),
        AgentEvent::SessionExited { code: Some(code) } => writeln!(out, "[exited {code}]"),
        AgentEvent::SessionExited { code: None } => writeln!(out, "[exited]"),
        // Partial chunks are ignored in M1; the final text carries the whole message.
        AgentEvent::AssistantText { partial: true, .. }
        | AgentEvent::ToolResult {
            is_error: false, ..
        }
        | AgentEvent::SessionStarted { .. }
        | AgentEvent::Usage { .. }
        | AgentEvent::TurnCompleted { .. }
        | AgentEvent::Raw { .. }
        // An event type from a newer server.
        | AgentEvent::Unknown => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Renders one event and returns what went to (stdout, stderr).
    fn rendered(event: &AgentEvent) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        render(event, &mut out, &mut err).unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    #[test]
    fn final_assistant_text_prints_with_newline() {
        assert_eq!(
            rendered(&text("hi\nthere", false)),
            ("hi\nthere\n".into(), String::new())
        );
    }

    #[test]
    fn partial_assistant_text_is_ignored() {
        assert_eq!(rendered(&text("hi", true)), (String::new(), String::new()));
    }

    #[test]
    fn user_message_is_prefixed() {
        let event = AgentEvent::UserMessage {
            text: "ask".into(),
            turn: Some(1),
        };
        assert_eq!(rendered(&event), ("> ask\n".into(), String::new()));
    }

    #[test]
    fn tool_call_prints_its_name() {
        let event = AgentEvent::ToolCall {
            id: "1".into(),
            name: "Read".into(),
            input: json!({"path": "x"}),
        };
        assert_eq!(rendered(&event), ("[tool] Read\n".into(), String::new()));
    }

    #[test]
    fn tool_result_prints_only_errors() {
        let result = |is_error| AgentEvent::ToolResult {
            id: "1".into(),
            output: json!("out"),
            is_error,
        };
        assert_eq!(
            rendered(&result(true)),
            ("[tool error]\n".into(), String::new())
        );
        assert_eq!(rendered(&result(false)), (String::new(), String::new()));
    }

    #[test]
    fn backend_error_goes_to_stderr() {
        let event = AgentEvent::BackendError {
            message: "boom".into(),
        };
        assert_eq!(rendered(&event), (String::new(), "[error] boom\n".into()));
    }

    #[test]
    fn a_failed_turn_with_a_reason_prints_it_to_stderr() {
        let failed = AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("session exited".into()),
            turn: Some(2),
        };
        assert_eq!(
            rendered(&failed),
            (String::new(), "[error] session exited\n".into())
        );
        let interrupted = AgentEvent::TurnCompleted {
            is_error: true,
            result: None,
            turn: Some(2),
        };
        assert_eq!(rendered(&interrupted), (String::new(), String::new()));
    }

    #[test]
    fn session_exited_prints_the_code() {
        let exited = |code| AgentEvent::SessionExited { code };
        assert_eq!(
            rendered(&exited(Some(0))),
            ("[exited 0]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&exited(Some(3))),
            ("[exited 3]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&exited(None)),
            ("[exited]\n".into(), String::new())
        );
    }

    #[test]
    fn approvals_print_their_id_tool_input_and_answer() {
        let requested = AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "shell".into(),
            input: json!({"command": "echo hi"}),
        };
        assert_eq!(
            rendered(&requested),
            (
                "[approval a1] shell {\"command\":\"echo hi\"}\n".into(),
                String::new()
            )
        );
        let resolved = |approved| AgentEvent::ApprovalResolved {
            id: "a1".into(),
            approved,
        };
        assert_eq!(
            rendered(&resolved(true)),
            ("[approved a1]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&resolved(false)),
            ("[denied a1]\n".into(), String::new())
        );
    }

    #[test]
    fn everything_else_prints_nothing() {
        let silent = [
            AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: None,
                backend_session_id: None,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("the final text, already printed".into()),
                turn: Some(1),
            },
            AgentEvent::Raw {
                backend: "fake".into(),
                data: json!({}),
            },
            AgentEvent::Unknown,
        ];
        for event in &silent {
            assert_eq!(rendered(event), (String::new(), String::new()), "{event:?}");
        }
    }
}
