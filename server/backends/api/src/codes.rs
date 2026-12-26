//! Notice codes of the API backend (spec 10.2). Registered in
//! `h7_errors::BUILTIN` (Plan 11a Decision 8) until the Plan 5 generator
//! emits the schema's list.

/// An API request failed after its retries.
pub const API_HTTP: &str = "h7/backend_api_http";
/// A streamed API tool call's input did not match the tool's schema.
pub const API_TOOL_INPUT: &str = "h7/backend_api_tool_input";
/// H7 could not build an API request from a turn.
pub const API_REQUEST: &str = "h7/backend_api_request";

/// Every code above, for the registration test.
pub const ALL: [&str; 3] = [API_HTTP, API_TOOL_INPUT, API_REQUEST];

/// The codes as `h7_errors::Code`s, checked when compiled.
pub mod typed {
    use h7_errors::Code;

    /// Same as the text constant of the same name.
    pub const API_HTTP: Code = Code::new(super::API_HTTP);
    /// Same as the text constant of the same name.
    pub const API_TOOL_INPUT: Code = Code::new(super::API_TOOL_INPUT);
    /// Same as the text constant of the same name.
    pub const API_REQUEST: Code = Code::new(super::API_REQUEST);

    /// Every code above, in the order of [`super::ALL`].
    pub const ALL: [Code; 3] = [API_HTTP, API_TOOL_INPUT, API_REQUEST];
}
