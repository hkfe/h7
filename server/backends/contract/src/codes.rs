//! Codes of the notices backends emit (spec 10.2). Plan 11's error
//! registry takes these names over unchanged.

/// Declares each code as a constant and lists them all in [`ALL`], so a
/// new code cannot be left out of the list.
macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $code:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $code;)*

        /// Every code above, in order.
        pub const ALL: &[&str] = &[$($name),*];
    };
}

codes! {
    /// A line that is not what the backend's format says (not JSON, too long).
    BAD_LINE = "h7/backend_bad_line";
    /// The backend reported that a turn failed.
    TURN_FAILED = "h7/backend_turn_failed";
    /// A turn stopped early without failing (refusal, max tokens).
    TURN_STOPPED = "h7/backend_turn_stopped";
    /// The backend refused a request H7 made.
    REFUSED = "h7/backend_refused";
    /// The backend asked for something H7 does not support.
    UNSUPPORTED = "h7/backend_unsupported";
    /// H7 declined a request of the backend on its own.
    DECLINED = "h7/backend_declined";
    /// The backend reported an error of its own.
    BACKEND_ERROR = "h7/backend_error";
    /// A `backend.toml` that does not load.
    MANIFEST = "h7/backend_manifest";
    /// A model or option the backend listed with no id; it was left out.
    CATALOG_EMPTY_ID = "h7/backend_catalog_empty_id";
    /// A model, or an option of one model, the backend listed twice; the
    /// first one was kept.
    CATALOG_DUPLICATE = "h7/backend_catalog_duplicate";
    /// A choice option whose default is not among its choices; the default
    /// was cleared.
    CATALOG_BAD_DEFAULT = "h7/backend_catalog_bad_default";
    /// More than one model marked as the default; only the first one stays.
    CATALOG_MANY_DEFAULTS = "h7/backend_catalog_many_defaults";
    /// A model the backend listed with no name; its id is shown instead.
    CATALOG_NO_LABEL = "h7/backend_catalog_no_label";
}
