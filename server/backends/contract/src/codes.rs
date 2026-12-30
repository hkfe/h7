//! Codes of the notices backends emit (spec 10.2). Each is registered in
//! `h7_errors::BUILTIN` (Plan 11a Decision 8) until the Plan 5 generator
//! emits the schema's list. Do not add a second registry part with them:
//! `Registry::from_parts` refuses duplicates. [`typed`] has them as
//! `h7_errors::Code`s.

/// Declares each code as a constant, lists them all in [`ALL`] and repeats
/// them as `h7_errors::Code`s in [`typed`], so a new code cannot be left
/// out of either list.
macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $code:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $code;)*

        /// Every code above, in order.
        pub const ALL: &[&str] = &[$($name),*];

        /// The codes as `h7_errors::Code`s, checked when compiled.
        pub mod typed {
            use h7_errors::Code;

            $(
                /// Same as the text constant of the same name.
                pub const $name: Code = Code::new(super::$name);
            )*

            /// Every code above, in the order of [`super::ALL`].
            pub const ALL: &[Code] = &[$($name),*];
        }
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
    /// The backend no longer has the chat it was asked to go on with. Only
    /// for that: a login or a folder that fails is another error.
    SESSION_NOT_FOUND = "h7/backend_session_not_found";
    /// The provider refused the login the backend runs on: it was revoked, or
    /// it ended. Its program can still say that it is signed in.
    LOGIN_REFUSED = "h7/backend_login_refused";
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
