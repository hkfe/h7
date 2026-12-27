//! Coded refusals. Messages carry no code; `code()` does. Task 13 joins
//! them to `h7_errors::Coded`, Plan 11 registers the codes.

/// Why the Warden refused an envelope. Peer-supplied text (node, owner,
/// level, workspace, path, tool) renders with `{:?}` so control characters
/// and ANSI escapes reach logs and the TUI escaped, never raw.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("no grant on this envelope")]
    GrantMissing,
    /// Carries only the verifier's error kind: never token bytes or block
    /// contents, since refusals reach logs and peers. The kind can still
    /// quote a hostile block, so it is escaped like peer text, but left
    /// unquoted so a plain reason reads as plain text.
    #[error("the grant is not valid: {}", .0.escape_debug())]
    GrantInvalid(String),
    #[error("the grant was issued by a key this node does not trust")]
    GrantUntrusted,
    #[error("the grant has expired")]
    GrantExpired,
    #[error("the grant reference was never presented by this sender on this link")]
    GrantUnknownRef,
    #[error("the sender's node {0:?} is not the node this link authenticated")]
    GrantSenderMismatch(String),
    #[error("the grant belongs to owner {0:?}, not to the receiver's owner")]
    GrantOwnerMismatch(String),
    #[error("isolation level {0:?} cannot be enforced on this node")]
    IsolationUnavailable(String),
    #[error("tool {0:?} is not in the grant")]
    ToolNotGranted(String),
    #[error("tool {0:?} touches files it cannot list, which this isolation level refuses")]
    ToolPathsUnknown(String),
    #[error("the grant gives no workspace")]
    NoWorkspace,
    #[error("workspace {0:?} is not on this node")]
    WorkspaceUnknown(String),
    #[error("{0:?} is outside the workspace")]
    PathOutsideWorkspace(String),
    #[error("{0:?} is read-only under this grant")]
    ReadOnly(String),
    #[error("the token budget is used up")]
    TokenBudget,
    #[error("the wall-clock budget is used up")]
    WallBudget,
    #[error("too many children at once (limit {0})")]
    Concurrency(u32),
    #[error("the cause names no call or stream this Warden admitted between these actors")]
    UnknownCause,
    #[error("ack and busy are link control and never reach the Warden")]
    LinkControl,
}

impl Refusal {
    pub const CODES: [&'static str; 19] = [
        "h7/grant_missing",
        "h7/grant_invalid",
        "h7/grant_untrusted",
        "h7/grant_expired",
        "h7/grant_unknown_ref",
        "h7/grant_sender_mismatch",
        "h7/grant_owner_mismatch",
        "h7/isolation_unavailable",
        "h7/tool_not_granted",
        "h7/tool_paths_unknown",
        "h7/no_workspace",
        "h7/workspace_unknown",
        "h7/path_outside_workspace",
        "h7/read_only",
        "h7/budget_tokens",
        "h7/budget_wall",
        "h7/budget_concurrency",
        "h7/unknown_cause",
        "h7/link_control",
    ];

    pub fn code(&self) -> &'static str {
        match self {
            Refusal::GrantMissing => "h7/grant_missing",
            Refusal::GrantInvalid(_) => "h7/grant_invalid",
            Refusal::GrantUntrusted => "h7/grant_untrusted",
            Refusal::GrantExpired => "h7/grant_expired",
            Refusal::GrantUnknownRef => "h7/grant_unknown_ref",
            Refusal::GrantSenderMismatch(_) => "h7/grant_sender_mismatch",
            Refusal::GrantOwnerMismatch(_) => "h7/grant_owner_mismatch",
            Refusal::IsolationUnavailable(_) => "h7/isolation_unavailable",
            Refusal::ToolNotGranted(_) => "h7/tool_not_granted",
            Refusal::ToolPathsUnknown(_) => "h7/tool_paths_unknown",
            Refusal::NoWorkspace => "h7/no_workspace",
            Refusal::WorkspaceUnknown(_) => "h7/workspace_unknown",
            Refusal::PathOutsideWorkspace(_) => "h7/path_outside_workspace",
            Refusal::ReadOnly(_) => "h7/read_only",
            Refusal::TokenBudget => "h7/budget_tokens",
            Refusal::WallBudget => "h7/budget_wall",
            Refusal::Concurrency(_) => "h7/budget_concurrency",
            Refusal::UnknownCause => "h7/unknown_cause",
            Refusal::LinkControl => "h7/link_control",
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            Refusal::GrantMissing | Refusal::GrantUnknownRef => {
                "send the full grant token on this link first"
            }
            Refusal::GrantInvalid(_) => "ask the owner for a new grant",
            Refusal::GrantUntrusted => "trust the issuing node's key, or ask this node for a grant",
            Refusal::GrantExpired => "ask the parent thread or the owner for a fresh grant",
            Refusal::GrantSenderMismatch(_) => {
                "send from the node this link belongs to; relaying is not supported in 0.6.0"
            }
            Refusal::GrantOwnerMismatch(_) => "use a grant from the receiver's owner",
            Refusal::IsolationUnavailable(_) => {
                "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)"
            }
            Refusal::ToolNotGranted(_) => "ask for a grant that lists this tool",
            Refusal::ToolPathsUnknown(_) => {
                "run this tool at I0, or use a tool whose paths the approval hook can list"
            }
            Refusal::NoWorkspace | Refusal::WorkspaceUnknown(_) => {
                "open the thread in a workspace on this node"
            }
            Refusal::PathOutsideWorkspace(_) => "use a path inside the workspace",
            Refusal::ReadOnly(_) => "ask for a grant without read-only",
            Refusal::TokenBudget | Refusal::WallBudget => "raise the budget or start a new thread",
            Refusal::Concurrency(_) => {
                "the thread queues children over the limit; seeing this is a bug in the caller, run /log"
            }
            Refusal::UnknownCause | Refusal::LinkControl => {
                "fix the sender: this is a bug, run /log for details"
            }
        }
    }
}
