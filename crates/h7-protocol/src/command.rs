//! Commands to an agent: what a session asks of the agent it runs. Named
//! here, beside the events, so that every part of H7 (the server's backends,
//! later the plugin host) uses one type. Not sent over the wire: clients ask
//! with methods (`session.send`, `session.interrupt`, `session.approve`,
//! `session.close`) and the server turns those into commands.

/// One command to an agent backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentCommand {
    /// A user message: starts a turn.
    UserMessage(String),
    /// Interrupts the running turn.
    Interrupt,
    /// A client's answer to the backend's `ApprovalRequested { id, .. }`.
    Approval { id: String, approved: bool },
    /// Stops the agent; its event stream then ends with `SessionExited`.
    Shutdown,
}
