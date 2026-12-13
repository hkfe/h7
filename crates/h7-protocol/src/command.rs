//! Commands to an agent: what a session asks of the agent it runs. Named
//! here, beside the events, so that every part of H7 (the server's backends,
//! later the plugin host) uses one type. Not sent over the wire: clients ask
//! with methods (`session.send`, `session.interrupt`, `session.approve`,
//! `session.answer`, `session.close`) and the server turns those into commands.

use std::collections::BTreeMap;

/// One command to an agent backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentCommand {
    /// A user message: starts a turn.
    UserMessage(String),
    /// Interrupts the running turn.
    Interrupt,
    /// A client's answer to the backend's `ApprovalRequested { id, .. }`.
    Approval { id: String, approved: bool },
    /// Allows the backend's `ApprovalRequested { id, .. }` for a question
    /// tool (`AskUserQuestion`) with the user's answers, by question text.
    /// A backend without question tools takes it as an allow.
    Answer {
        id: String,
        answers: BTreeMap<String, String>,
    },
    /// Stops the agent; its event stream then ends with `SessionExited`.
    Shutdown,
    /// Switches the agent's model; the name is one of the backend's `BackendInfo::models`.
    SetModel(String),
    /// Switches the agent's mode; the name is one of the backend's `BackendInfo::modes`.
    SetMode(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_and_mode_commands_carry_their_name() {
        assert_ne!(
            AgentCommand::SetModel("a".into()),
            AgentCommand::SetMode("a".into())
        );
    }
}
