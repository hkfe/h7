//! Notice codes of the API backend (spec 10.2). Registered in
//! `h7_errors::BUILTIN` (Plan 11a Decision 8) until the Plan 5 generator
//! emits the schema's list. [`typed`] has them as `h7_errors::Code`s.

/// Declares each code as a constant, lists them all in [`ALL`] and repeats
/// them as `h7_errors::Code`s in [`typed`], so a new code cannot be left
/// out of either list. A copy of `h7_backend_contract`'s macro.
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
    /// An API request failed after its retries.
    API_HTTP = "h7/backend_api_http";
    /// A streamed API tool call's input did not match the tool's schema.
    API_TOOL_INPUT = "h7/backend_api_tool_input";
    /// H7 could not build an API request from a turn.
    API_REQUEST = "h7/backend_api_request";
}
