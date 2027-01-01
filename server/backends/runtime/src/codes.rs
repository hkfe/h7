//! Notice codes of the backend runtime (spec 10.2), as text. They are the
//! `code` of warnings and errors in
//! [`h7_backend_contract::EventBody::Notice`]. Each is a constant of
//! `h7_errors::codes`, generated from the schema; the API backend's codes
//! live in `h7-backend-api`.

use h7_errors::codes as c;

/// A backend process could not be started (program missing, secret missing).
pub const SPAWN_FAILED: &str = c::BACKEND_SPAWN_FAILED.as_str();
/// A backend process ended without being asked to.
pub const EXITED: &str = c::BACKEND_EXITED.as_str();
/// A backend answered one of H7's requests with an error, or never did.
pub const RPC_ERROR: &str = c::BACKEND_RPC_ERROR.as_str();
/// A backend has not answered a request for longer than the stall limit.
pub const STALLED: &str = c::BACKEND_STALLED.as_str();
/// H7 could not pass an input to the backend (unknown request, unsupported).
pub const INPUT_REFUSED: &str = c::BACKEND_INPUT_REFUSED.as_str();
/// The session could not write its events to the thread log.
pub const RECORD_FAILED: &str = c::BACKEND_RECORD_FAILED.as_str();
/// A backend's CLI is older than the oldest version H7 supports, or printed
/// no version H7 can read.
pub const VERSION: &str = c::BACKEND_VERSION.as_str();
/// A helper call (a short one-off model call) ran but gave no answer.
pub const HELPER_FAILED: &str = c::BACKEND_HELPER_FAILED.as_str();

/// Every code above.
pub const ALL: [&str; 8] = [
    SPAWN_FAILED,
    EXITED,
    RPC_ERROR,
    STALLED,
    INPUT_REFUSED,
    RECORD_FAILED,
    VERSION,
    HELPER_FAILED,
];
