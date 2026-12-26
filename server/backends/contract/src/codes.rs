//! Codes of the notices backends emit (spec 10.2). Each is registered in
//! `h7_errors::BUILTIN` (Plan 11a Decision 8) until the Plan 5 generator
//! emits the schema's list. Do not add a second registry part with them:
//! `Registry::from_parts` refuses duplicates. [`typed`] has them as
//! `h7_errors::Code`s.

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

/// Every code above, for the registration test.
pub const ALL: [&str; 13] = [
    BAD_LINE,
    TURN_FAILED,
    TURN_STOPPED,
    REFUSED,
    UNSUPPORTED,
    DECLINED,
    BACKEND_ERROR,
    MANIFEST,
    CATALOG_EMPTY_ID,
    CATALOG_DUPLICATE,
    CATALOG_BAD_DEFAULT,
    CATALOG_MANY_DEFAULTS,
    CATALOG_NO_LABEL,
];

/// The codes as `h7_errors::Code`s, checked when compiled.
pub mod typed {
    use h7_errors::Code;

    /// Same as the text constant of the same name.
    pub const BAD_LINE: Code = Code::new(super::BAD_LINE);
    /// Same as the text constant of the same name.
    pub const TURN_FAILED: Code = Code::new(super::TURN_FAILED);
    /// Same as the text constant of the same name.
    pub const TURN_STOPPED: Code = Code::new(super::TURN_STOPPED);
    /// Same as the text constant of the same name.
    pub const REFUSED: Code = Code::new(super::REFUSED);
    /// Same as the text constant of the same name.
    pub const UNSUPPORTED: Code = Code::new(super::UNSUPPORTED);
    /// Same as the text constant of the same name.
    pub const DECLINED: Code = Code::new(super::DECLINED);
    /// Same as the text constant of the same name.
    pub const BACKEND_ERROR: Code = Code::new(super::BACKEND_ERROR);
    /// Same as the text constant of the same name.
    pub const MANIFEST: Code = Code::new(super::MANIFEST);
    /// Same as the text constant of the same name.
    pub const CATALOG_EMPTY_ID: Code = Code::new(super::CATALOG_EMPTY_ID);
    /// Same as the text constant of the same name.
    pub const CATALOG_DUPLICATE: Code = Code::new(super::CATALOG_DUPLICATE);
    /// Same as the text constant of the same name.
    pub const CATALOG_BAD_DEFAULT: Code = Code::new(super::CATALOG_BAD_DEFAULT);
    /// Same as the text constant of the same name.
    pub const CATALOG_MANY_DEFAULTS: Code = Code::new(super::CATALOG_MANY_DEFAULTS);
    /// Same as the text constant of the same name.
    pub const CATALOG_NO_LABEL: Code = Code::new(super::CATALOG_NO_LABEL);

    /// Every code above, in the order of [`super::ALL`].
    pub const ALL: [Code; 13] = [
        BAD_LINE,
        TURN_FAILED,
        TURN_STOPPED,
        REFUSED,
        UNSUPPORTED,
        DECLINED,
        BACKEND_ERROR,
        MANIFEST,
        CATALOG_EMPTY_ID,
        CATALOG_DUPLICATE,
        CATALOG_BAD_DEFAULT,
        CATALOG_MANY_DEFAULTS,
        CATALOG_NO_LABEL,
    ];
}
