//! Notice codes of the backend runtime (spec 10.2). They are the `code` of
//! warnings and errors in [`h7_backend_contract::EventBody::Notice`]. Each is
//! registered in `h7_errors::BUILTIN` (Plan 11a Decision 8) by the task that
//! adds it; the API backend's codes live in `h7-backend-api`.

/// A backend process could not be started (program missing, secret missing).
pub const SPAWN_FAILED: &str = "h7/backend_spawn_failed";
/// A backend process ended without being asked to.
pub const EXITED: &str = "h7/backend_exited";
/// A backend answered one of H7's requests with an error, or never did.
pub const RPC_ERROR: &str = "h7/backend_rpc_error";
/// A backend has not answered a request for longer than the stall limit.
pub const STALLED: &str = "h7/backend_stalled";
/// H7 could not pass an input to the backend (unknown request, unsupported).
pub const INPUT_REFUSED: &str = "h7/backend_input_refused";
/// The session could not write its events to the thread log.
pub const RECORD_FAILED: &str = "h7/backend_record_failed";
/// A backend's CLI is older than the oldest version H7 supports, or printed
/// no version H7 can read.
pub const VERSION: &str = "h7/backend_version";
/// A helper call (a short one-off model call) ran but gave no answer.
pub const HELPER_FAILED: &str = "h7/backend_helper_failed";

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
