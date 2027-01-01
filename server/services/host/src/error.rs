//! The host's own codes, and refusals and store errors as service errors.

use h7_services_api::rt::ServiceError;
use h7_store::error::StoreError;
use h7_warden::Refusal;

/// Codes the host adds, as text (from `h7_errors::codes`).
pub mod codes {
    pub const CALL_FAILED: &str = h7_errors::codes::SVC_CALL_FAILED.as_str();
    pub const CALL_TIMEOUT: &str = h7_errors::codes::SVC_CALL_TIMEOUT.as_str();
    pub const LOG_TOO_LONG: &str = h7_errors::codes::SVC_LOG_TOO_LONG.as_str();
    pub const NO_OUTBOUND: &str = h7_errors::codes::SVC_NO_OUTBOUND.as_str();
    /// The backlog is full; `KernelOutbound` retries it until its deadline.
    pub const BUSY: &str = h7_errors::codes::SVC_BUSY.as_str();
    /// A subscription named an event the service does not declare.
    pub const UNKNOWN_EVENT: &str = h7_errors::codes::UNKNOWN_EVENT.as_str();
    pub const ALL: [&str; 6] = [
        CALL_FAILED,
        CALL_TIMEOUT,
        LOG_TOO_LONG,
        NO_OUTBOUND,
        BUSY,
        UNKNOWN_EVENT,
    ];
}

/// A Warden refusal, with the same code and next step as at the gate.
pub fn refused(r: &Refusal) -> ServiceError {
    ServiceError::new(r.code(), r.to_string(), r.next_step())
}

pub fn store_error(e: &StoreError) -> ServiceError {
    ServiceError::new(e.code().as_str(), e.to_string(), e.next_step())
}

pub fn denied(message: impl Into<String>) -> ServiceError {
    ServiceError::new(
        h7_errors::codes::DENIED.as_str(),
        message,
        "ask for a grant that allows it",
    )
}

pub fn bad_argument(message: impl Into<String>) -> ServiceError {
    ServiceError::new(
        h7_errors::codes::BAD_ARGUMENT.as_str(),
        message,
        "fix the argument and try again",
    )
}

pub fn internal(message: impl Into<String>) -> ServiceError {
    ServiceError::new(
        h7_errors::codes::INTERNAL.as_str(),
        message,
        "see /log; this is a bug in H7",
    )
}
