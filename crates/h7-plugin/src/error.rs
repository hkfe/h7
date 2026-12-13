//! The errors plugins see, and the errors the host sees from plugins.

/// The `code` of an error a host function raises in a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    PermissionDenied,
    InvalidArgument,
    NotFound,
    Exited,
    Timeout,
    Limit,
    Internal,
    Cancelled,
    Failed,
    /// AgentTunnel: the target refused the message (its policy, the hop limit, the user).
    Refused,
    /// AgentTunnel: the ask would close a cycle of sessions waiting on each other.
    Deadlock,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::PermissionDenied => "permission_denied",
            ErrorCode::InvalidArgument => "invalid_argument",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Exited => "exited",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Limit => "limit",
            ErrorCode::Internal => "internal",
            ErrorCode::Cancelled => "cancelled",
            ErrorCode::Failed => "failed",
            ErrorCode::Refused => "refused",
            ErrorCode::Deadlock => "deadlock",
        }
    }
}

/// What a host function fails with. A plugin sees it as the table
/// `{ code = "...", message = "..." }`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct HostError {
    pub code: ErrorCode,
    pub message: String,
}

impl HostError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        HostError {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }
}

/// How a call of a plugin function failed.
#[derive(Debug)]
pub enum HandlerError {
    /// The plugin raised (or failed to catch) an error. `code` is set when it raised a `{ code, message }` table.
    Raised {
        code: Option<String>,
        message: String,
        traceback: String,
    },
    /// The gate fired, or the deadline passed.
    Budget,
    Memory,
    /// A host function panicked on this state, in this call or an earlier
    /// one (whose `invoke` resumed the panic, or another call interleaved
    /// with it did). Poisoning is terminal: the state refuses every later
    /// call and must be dropped.
    Poisoned,
}
