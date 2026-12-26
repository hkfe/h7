//! Notice codes of the API backend (spec 10.2). Registered in
//! `h7_errors::BUILTIN` (Plan 11a Decision 8) until the Plan 5 generator
//! emits the schema's list.

/// An API request failed after its retries.
pub const API_HTTP: &str = "h7/backend_api_http";
/// A streamed API tool call's input did not match the tool's schema.
pub const API_TOOL_INPUT: &str = "h7/backend_api_tool_input";

/// Every code above, for the registration test.
pub const ALL: [&str; 2] = [API_HTTP, API_TOOL_INPUT];
