//! Typed gateway errors. Every refusal a client sees carries one of these
//! codes in a `Failure` (Task 16). Plan 11's registry imports `CODES`.

use std::time::Duration;

use h7_errors::codes;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayError {
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("no remote {0}")]
    UnknownRemote(String),
    #[error("remote {0} does not go that way")]
    WrongDirection(String),
    #[error("nothing on the server answers remote {0}")]
    NoHandler(String),
    #[error("the grant does not allow {0}")]
    NotGranted(String),
    #[error("busy, retry after {retry_after:?}")]
    Busy { retry_after: Duration },
    #[error("at most {0} subscriptions per connection")]
    TooManySubs(usize),
    #[error("this connection is already attached")]
    AlreadyAttached,
    #[error("attach first")]
    NotAttached,
    #[error("someone answered this prompt first")]
    PromptAnswered,
    #[error("this prompt timed out")]
    PromptExpired,
    #[error("no open prompt {0}")]
    PromptUnknown(String),
    #[error("client {0} is not connected")]
    ClientGone(String),
    #[error("cannot make a grant: {0}")]
    Grant(String),
    #[error("the warden refused it: {message}")]
    Refused { code: &'static str, message: String },
    #[error("a session failed: {0}")]
    SessionFailed(String),
    #[error("the window that ran this has closed: {0}")]
    CallerGone(String),
}

impl GatewayError {
    /// One code per variant, in declaration order. `Refused` normally
    /// forwards the Warden's own code; `h7/gateway_refused` (index 14) is
    /// the fallback when a refusal has no Warden code to forward.
    pub const CODES: [&'static str; 17] = [
        codes::GATEWAY_BAD_REQUEST.as_str(),
        codes::GATEWAY_UNKNOWN_REMOTE.as_str(),
        codes::GATEWAY_WRONG_DIRECTION.as_str(),
        codes::GATEWAY_NO_HANDLER.as_str(),
        codes::GATEWAY_NOT_GRANTED.as_str(),
        codes::BUSY.as_str(),
        codes::GATEWAY_TOO_MANY_SUBS.as_str(),
        codes::GATEWAY_ALREADY_ATTACHED.as_str(),
        codes::GATEWAY_NOT_ATTACHED.as_str(),
        codes::PROMPT_ANSWERED.as_str(),
        codes::PROMPT_EXPIRED.as_str(),
        codes::PROMPT_UNKNOWN.as_str(),
        codes::GATEWAY_CLIENT_GONE.as_str(),
        codes::GATEWAY_GRANT.as_str(),
        codes::GATEWAY_REFUSED.as_str(),
        codes::GATEWAY_SESSION_FAILED.as_str(),
        codes::INTENT_CALLER_GONE.as_str(),
    ];

    pub fn code(&self) -> &'static str {
        match self {
            GatewayError::BadRequest(_) => Self::CODES[0],
            GatewayError::UnknownRemote(_) => Self::CODES[1],
            GatewayError::WrongDirection(_) => Self::CODES[2],
            GatewayError::NoHandler(_) => Self::CODES[3],
            GatewayError::NotGranted(_) => Self::CODES[4],
            GatewayError::Busy { .. } => Self::CODES[5],
            GatewayError::TooManySubs(_) => Self::CODES[6],
            GatewayError::AlreadyAttached => Self::CODES[7],
            GatewayError::NotAttached => Self::CODES[8],
            GatewayError::PromptAnswered => Self::CODES[9],
            GatewayError::PromptExpired => Self::CODES[10],
            GatewayError::PromptUnknown(_) => Self::CODES[11],
            GatewayError::ClientGone(_) => Self::CODES[12],
            GatewayError::Grant(_) => Self::CODES[13],
            GatewayError::Refused { code, .. } => code,
            GatewayError::SessionFailed(_) => Self::CODES[15],
            GatewayError::CallerGone(_) => Self::CODES[16],
        }
    }

    pub fn next_step(&self) -> &'static str {
        match self {
            GatewayError::BadRequest(_) => {
                "update the client: it sent something this server does not understand"
            }
            // The same text as the schema's `next` for each code.
            GatewayError::UnknownRemote(_) => "check the remote's name in server/services/schema",
            GatewayError::WrongDirection(_) => {
                "check the remote's kind and direction in server/services/schema"
            }
            GatewayError::NoHandler(_) => {
                "the service that answers it is not running; check /plugin or server.log"
            }
            GatewayError::NotGranted(_) => "ask for a grant that names this tool",
            GatewayError::Grant(_) => {
                "the gateway could not mint the client grant; check server.log"
            }
            GatewayError::Busy { .. } => "it retries by itself after the wait it was given",
            GatewayError::TooManySubs(_) => "close subscriptions you no longer draw",
            GatewayError::AlreadyAttached => "attach once per connection",
            GatewayError::NotAttached => "open the attach stream before firing remote events",
            GatewayError::PromptAnswered
            | GatewayError::PromptExpired
            | GatewayError::PromptUnknown(_) => {
                "nothing to do: the prompt is closed for every client"
            }
            GatewayError::ClientGone(_) => {
                "nothing to do: the client resumes from its marks when it reconnects"
            }
            GatewayError::Refused { .. } => "see the warden's code for what the grant lacks",
            GatewayError::SessionFailed(_) => {
                "the client reconnects and resumes; send server.log if it repeats"
            }
            GatewayError::CallerGone(_) => "run it again from an open window",
        }
    }

    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            GatewayError::Busy { retry_after } => Some(*retry_after),
            _ => None,
        }
    }
}
