//! The thread system's error and notice codes (spec 10.2). Each is
//! registered with the same next step in `h7_errors::BUILTIN`, which the
//! generator writes from the schema (`h7/thread_exists` from the thread
//! service's `thread.toml`, the others from `errors/thread.toml`). Each text
//! is its `h7_errors::codes` constant's.

use h7_errors::codes as c;

pub const THREAD_NOT_CREATED: &str = c::THREAD_NOT_CREATED.as_str();
pub const THREAD_EXISTS: &str = c::THREAD_EXISTS.as_str();
pub const THREAD_BAD_MESSAGE: &str = c::THREAD_BAD_MESSAGE.as_str();
pub const THREAD_SESSION_FAILED: &str = c::THREAD_SESSION_FAILED.as_str();
pub const THREAD_STATE: &str = c::THREAD_STATE.as_str();
pub const THREAD_COOL_FAILED: &str = c::THREAD_COOL_FAILED.as_str();
/// Declared by the thread service schema (`thread.toml`).
pub const THREAD_CANNOT_SWAP: &str = c::THREAD_CANNOT_SWAP.as_str();
/// Declared by the thread service schema (`thread.toml`).
pub const ACCOUNT_NEEDS_OK: &str = c::THREAD_ACCOUNT_NEEDS_OK.as_str();
/// Declared by the thread service schema (`thread.toml`).
pub const ACCOUNT_SIGNED_OUT: &str = c::THREAD_ACCOUNT_SIGNED_OUT.as_str();
pub const THREAD_NOT_STOPPED: &str = c::THREAD_NOT_STOPPED.as_str();
pub const THREAD_GRANT_FAILED: &str = c::THREAD_GRANT_FAILED.as_str();
pub const APPROVAL_DENIED: &str = c::APPROVAL_DENIED.as_str();
pub const RULE_INVALID: &str = c::RULE_INVALID.as_str();
pub const THREAD_RULE_BACKEND_BOUND: &str = c::THREAD_RULE_BACKEND_BOUND.as_str();
pub const RULE_SAVE_FAILED: &str = c::RULE_SAVE_FAILED.as_str();
pub const SPAWN_REFUSED: &str = c::SPAWN_REFUSED.as_str();
pub const HELPER_TIMEOUT: &str = c::BACKEND_HELPER_TIMEOUT.as_str();
pub const HOT_OVER_BUDGET: &str = c::HOT_OVER_BUDGET.as_str();
pub const KEEPER_LAGGING: &str = c::KEEPER_LAGGING.as_str();
pub const KEEPER_RESTARTED: &str = c::KEEPER_RESTARTED.as_str();
pub const STORE_TROUBLE: &str = c::STORE_TROUBLE.as_str();
pub const THREAD_NO_REPLY: &str = c::THREAD_NO_REPLY.as_str();
pub const GRANT_WIDER: &str = c::GRANT_WIDER.as_str();
pub const APPROVAL_TIMED_OUT: &str = c::APPROVAL_TIMED_OUT.as_str();
/// A thread asked for I2 and runs as I1 (`h7_config::isolation` owns its
/// next step).
pub const ISOLATION_FELL_BACK: &str = c::ISOLATION_FELL_BACK.as_str();
/// A plugin holds `tool.check` and the thread's backend lets H7 see only
/// the tool calls it asks about (plugin API v3 8.6).
pub const THREAD_HOOK_COVERAGE: &str = c::THREAD_HOOK_COVERAGE.as_str();

/// A tool call would read or change a login.
pub const LOGIN_PROTECTED: &str = c::ACCOUNT_LOGIN_PROTECTED.as_str();

pub const ALL: [&str; 24] = [
    THREAD_NOT_CREATED,
    THREAD_EXISTS,
    THREAD_BAD_MESSAGE,
    THREAD_SESSION_FAILED,
    THREAD_STATE,
    THREAD_COOL_FAILED,
    THREAD_NOT_STOPPED,
    THREAD_GRANT_FAILED,
    APPROVAL_DENIED,
    RULE_INVALID,
    THREAD_RULE_BACKEND_BOUND,
    RULE_SAVE_FAILED,
    SPAWN_REFUSED,
    HELPER_TIMEOUT,
    HOT_OVER_BUDGET,
    KEEPER_LAGGING,
    KEEPER_RESTARTED,
    STORE_TROUBLE,
    THREAD_NO_REPLY,
    GRANT_WIDER,
    APPROVAL_TIMED_OUT,
    LOGIN_PROTECTED,
    ISOLATION_FELL_BACK,
    THREAD_HOOK_COVERAGE,
];

/// The `h7_errors::Code` of a code text. The kernel's seams (`Notice`,
/// `SendError::Refused`, `ActorFault::failed`) take `&'static str`, so the
/// texts above stay the inherent form and `Coded` (spec 10.2, Plan 11a)
/// gets its `Code` here. Every text the thread system uses is a valid code
/// (the codes test checks `ALL`); a foreign text that is not falls back to
/// `h7/thread_state` rather than panicking.
pub fn coded(text: &'static str) -> h7_errors::Code {
    h7_errors::Code::parse(text).unwrap_or(c::THREAD_STATE)
}

/// The next step a person sees for `code` (the registry holds the same text).
pub fn next_step(code: &str) -> &'static str {
    match code {
        LOGIN_PROTECTED => "nothing to do: the login is only for the provider's own program",
        THREAD_NOT_CREATED => "create the thread first, then send to it",
        THREAD_EXISTS => "create the thread with a new address",
        THREAD_BAD_MESSAGE => {
            "the sender and this server disagree on the message; update the client"
        }
        THREAD_SESSION_FAILED => "check the backend is installed (h7 doctor), then send again",
        THREAD_STATE => {
            "the thread rebuilds from its log on the next message; h7 log shows the entry"
        }
        THREAD_COOL_FAILED => "the thread was stopped anyway; its next message resumes it",
        THREAD_NOT_STOPPED => "try again, or restart H7",
        THREAD_GRANT_FAILED => "restart the server; if it stays, h7 log shows why the grant failed",
        APPROVAL_DENIED => "change the plugin rule that denied it, or run the tool yourself",
        RULE_INVALID => "fix the rule in config.toml [approvals] allow; h7 log shows which",
        THREAD_RULE_BACKEND_BOUND => {
            "write the rule as a kind rule, such as run(git push*) or edit(**/.env)"
        }
        RULE_SAVE_FAILED => {
            "the approval still counts for this session; check the disk, then approve again"
        }
        SPAWN_REFUSED => "raise the parent's budget or concurrency, or wait for a child to finish",
        HELPER_TIMEOUT => "the helper call was dropped; it runs again on the next request",
        HOT_OVER_BUDGET => "stop a busy thread, or raise [limits] hot_memory_mb",
        KEEPER_LAGGING => "nothing to do: tier changes catch up on the next tick",
        KEEPER_RESTARTED => "nothing to do: the limits keeper restarted; h7 log shows the cause",
        STORE_TROUBLE => "check the disk under H7_HOME; h7 log shows the store error",
        THREAD_NO_REPLY => {
            "the thread may be busy or parked; send again, h7 log shows where the letter stopped"
        }
        GRANT_WIDER => "update the plugin or client that sent it, or tell its author",
        APPROVAL_TIMED_OUT => {
            "nobody answered in time, so the tool was denied; send again and answer the prompt"
        }
        // The error itself knows more (`ThreadError::next_step`).
        _ if is_account(code) => "/account shows what is wrong with it",
        ISOLATION_FELL_BACK => h7_config::isolation::FELL_BACK_NEXT,
        THREAD_HOOK_COVERAGE => {
            "pick a mode that asks before tools run, or a backend that lets H7 see every tool"
        }
        _ => "h7 log shows the cause",
    }
}

/// Whether `code` is one of `h7_accounts`.
fn is_account(code: &str) -> bool {
    code.strip_prefix("h7/")
        .is_some_and(|name| name.starts_with("account"))
}
