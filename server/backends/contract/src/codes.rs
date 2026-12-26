//! Codes of the notices backends emit (spec 10.2). Plan 11's error
//! registry takes these names over unchanged.

/// A line that is not what the backend's format says (not JSON, too long).
pub const BAD_LINE: &str = "h7/backend_bad_line";
/// The backend reported that a turn failed.
pub const TURN_FAILED: &str = "h7/backend_turn_failed";
/// A turn stopped early without failing (refusal, max tokens).
pub const TURN_STOPPED: &str = "h7/backend_turn_stopped";
/// The backend refused a request H7 made.
pub const REFUSED: &str = "h7/backend_refused";
/// The backend asked for something H7 does not support.
pub const UNSUPPORTED: &str = "h7/backend_unsupported";
/// H7 declined a request of the backend on its own.
pub const DECLINED: &str = "h7/backend_declined";
/// The backend reported an error of its own.
pub const BACKEND_ERROR: &str = "h7/backend_error";
/// A `backend.toml` that does not load.
pub const MANIFEST: &str = "h7/backend_manifest";
/// A model or option the backend listed with no id; it was left out.
pub const CATALOG_EMPTY_ID: &str = "h7/backend_catalog_empty_id";
/// A model, or an option of one model, the backend listed twice; the
/// first one was kept.
pub const CATALOG_DUPLICATE: &str = "h7/backend_catalog_duplicate";
/// A choice option whose default is not among its choices; the default
/// was cleared.
pub const CATALOG_BAD_DEFAULT: &str = "h7/backend_catalog_bad_default";
/// More than one model marked as the default; only the first one stays.
pub const CATALOG_MANY_DEFAULTS: &str = "h7/backend_catalog_many_defaults";
/// A model the backend listed with no name; its id is shown instead.
pub const CATALOG_NO_LABEL: &str = "h7/backend_catalog_no_label";
