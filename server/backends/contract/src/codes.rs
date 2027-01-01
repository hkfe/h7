//! Codes of the notices backends emit (spec 10.2), as text. Each is a
//! constant of `h7_errors::codes`, generated from the schema. [`typed`] has
//! them as `h7_errors::Code`s.

/// Declares each code's text as a constant, lists them all in [`ALL`] and repeats
/// them as `h7_errors::Code`s in [`typed`], so a new code cannot be left
/// out of either list.
macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $code:ident;)*) => {
        $($(#[$doc])* pub const $name: &str = h7_errors::codes::$code.as_str();)*

        /// Every code above, in order.
        pub const ALL: &[&str] = &[$($name),*];

        /// The codes as `h7_errors::Code`s, checked when compiled.
        pub mod typed {
            use h7_errors::Code;

            $(
                /// Same as the text constant of the same name.
                pub const $name: Code = h7_errors::codes::$code;
            )*

            /// Every code above, in the order of [`super::ALL`].
            pub const ALL: &[Code] = &[$($name),*];
        }
    };
}

codes! {
    /// A line that is not what the backend's format says (not JSON, too long).
    BAD_LINE = BACKEND_BAD_LINE;
    /// The backend reported that a turn failed.
    TURN_FAILED = BACKEND_TURN_FAILED;
    /// A turn stopped early without failing (refusal, max tokens).
    TURN_STOPPED = BACKEND_TURN_STOPPED;
    /// The backend refused a request H7 made.
    REFUSED = BACKEND_REFUSED;
    /// The backend asked for something H7 does not support.
    UNSUPPORTED = BACKEND_UNSUPPORTED;
    /// H7 declined a request of the backend on its own.
    DECLINED = BACKEND_DECLINED;
    /// The backend reported an error of its own.
    BACKEND_ERROR = BACKEND_ERROR;
    /// The backend no longer has the chat it was asked to go on with. Only
    /// for that: a login or a folder that fails is another error.
    SESSION_NOT_FOUND = BACKEND_SESSION_NOT_FOUND;
    /// The provider refused the login the backend runs on: it was revoked, or
    /// it ended. Its program can still say that it is signed in.
    LOGIN_REFUSED = BACKEND_LOGIN_REFUSED;
    /// A `backend.toml` that does not load.
    MANIFEST = BACKEND_MANIFEST;
    /// A model or option the backend listed with no id; it was left out.
    CATALOG_EMPTY_ID = BACKEND_CATALOG_EMPTY_ID;
    /// A model, or an option of one model, the backend listed twice; the
    /// first one was kept.
    CATALOG_DUPLICATE = BACKEND_CATALOG_DUPLICATE;
    /// A choice option whose default is not among its choices; the default
    /// was cleared.
    CATALOG_BAD_DEFAULT = BACKEND_CATALOG_BAD_DEFAULT;
    /// More than one model marked as the default; only the first one stays.
    CATALOG_MANY_DEFAULTS = BACKEND_CATALOG_MANY_DEFAULTS;
    /// A model the backend listed with no name; its id is shown instead.
    CATALOG_NO_LABEL = BACKEND_CATALOG_NO_LABEL;
}
