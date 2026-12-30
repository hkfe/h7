//! The thread system's error and notice codes (spec 10.2). Each is
//! registered with the same next step: in `h7_errors::BUILTIN`, except
//! `h7/thread_exists`, which the thread service schema already declares
//! (`thread.toml`, so `h7_services_api::error_specs::SPECS`); a registry
//! refuses a code declared twice.

pub const THREAD_NOT_CREATED: &str = "h7/thread_not_created";
pub const THREAD_EXISTS: &str = "h7/thread_exists";
pub const THREAD_BAD_MESSAGE: &str = "h7/thread_bad_message";
pub const THREAD_SESSION_FAILED: &str = "h7/thread_session_failed";
pub const THREAD_STATE: &str = "h7/thread_state";
pub const THREAD_COOL_FAILED: &str = "h7/thread_cool_failed";
/// Declared by the thread service schema (`thread.toml`).
pub const THREAD_CANNOT_SWAP: &str = "h7/thread_cannot_swap";
/// Declared by the thread service schema (`thread.toml`).
pub const ACCOUNT_NEEDS_OK: &str = "h7/account_needs_ok";
/// Declared by the thread service schema (`thread.toml`).
pub const ACCOUNT_SIGNED_OUT: &str = "h7/account_signed_out";
pub const THREAD_NOT_STOPPED: &str = "h7/thread_not_stopped";
pub const THREAD_GRANT_FAILED: &str = "h7/thread_grant_failed";
pub const APPROVAL_DENIED: &str = "h7/approval_denied";
pub const RULE_INVALID: &str = "h7/rule_invalid";
pub const RULE_SAVE_FAILED: &str = "h7/rule_save_failed";
pub const SPAWN_REFUSED: &str = "h7/spawn_refused";
pub const HELPER_TIMEOUT: &str = "h7/helper_timeout";
pub const HOT_OVER_BUDGET: &str = "h7/hot_over_budget";
pub const KEEPER_LAGGING: &str = "h7/keeper_lagging";
pub const KEEPER_RESTARTED: &str = "h7/keeper_restarted";
pub const STORE_TROUBLE: &str = "h7/store_trouble";
pub const THREAD_NO_REPLY: &str = "h7/thread_no_reply";
pub const GRANT_WIDER: &str = "h7/grant_wider";
pub const APPROVAL_TIMED_OUT: &str = "h7/approval_timed_out";
/// A thread asked for I2 and runs as I1 (`h7_config::isolation`, which
/// owns the code and its next step).
pub const ISOLATION_FELL_BACK: &str = h7_config::isolation::ISOLATION_FELL_BACK.as_str();

/// A tool call would read or change a login.
pub const LOGIN_PROTECTED: &str = "h7/login_protected";

pub const ALL: [&str; 22] = [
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
];

/// The `h7_errors::Code` of a code text. The kernel's seams (`Notice`,
/// `SendError::Refused`, `ActorFault::failed`) take `&'static str`, so the
/// texts above stay the inherent form and `Coded` (spec 10.2, Plan 11a)
/// gets its `Code` here. Every text the thread system uses is a valid code
/// (the codes test checks `ALL`); a foreign text that is not falls back to
/// `h7/thread_state` rather than panicking.
pub fn coded(text: &'static str) -> h7_errors::Code {
    const FALLBACK: h7_errors::Code = h7_errors::Code::new(THREAD_STATE);
    h7_errors::Code::parse(text).unwrap_or(FALLBACK)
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
        GRANT_WIDER => {
            "ask for limits within the sender's grant; a child can only narrow its parent's"
        }
        APPROVAL_TIMED_OUT => {
            "nobody answered in time, so the tool was denied; send again and answer the prompt"
        }
        // The error itself knows more (`ThreadError::next_step`).
        _ if is_account(code) => "/account shows what is wrong with it",
        ISOLATION_FELL_BACK => h7_config::isolation::FELL_BACK_NEXT,
        _ => "h7 log shows the cause",
    }
}

/// Whether `code` is one of `h7_accounts`.
fn is_account(code: &str) -> bool {
    code.strip_prefix("h7/")
        .is_some_and(|name| name.starts_with("account"))
}
