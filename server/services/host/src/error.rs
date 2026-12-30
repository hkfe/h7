//! The host's own codes, and refusals and store errors as service errors.

use h7_services_api::rt::ServiceError;
use h7_store::error::StoreError;
use h7_warden::Refusal;

/// Codes the host adds (registered in `h7_errors::BUILTIN`).
pub mod codes {
    pub const CALL_FAILED: &str = "h7/svc_call_failed";
    pub const CALL_TIMEOUT: &str = "h7/svc_call_timeout";
    pub const LOG_TOO_LONG: &str = "h7/svc_log_too_long";
    pub const NO_OUTBOUND: &str = "h7/svc_no_outbound";
    /// The backlog is full; `KernelOutbound` retries it until its deadline.
    pub const BUSY: &str = "h7/svc_busy";
    /// A subscription named an event the service does not declare.
    pub const UNKNOWN_EVENT: &str = "h7/unknown_event";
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
    ServiceError::new("h7/denied", message, "ask for a grant that allows it")
}

pub fn bad_argument(message: impl Into<String>) -> ServiceError {
    ServiceError::new("h7/bad_argument", message, "fix the argument and try again")
}

pub fn internal(message: impl Into<String>) -> ServiceError {
    ServiceError::new("h7/internal", message, "see /log; this is a bug in H7")
}
