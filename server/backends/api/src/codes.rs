//! Notice codes of the API backend (spec 10.2), as text. Each is a
//! constant of `h7_errors::codes`, generated from the schema. [`typed`] has
//! them as `h7_errors::Code`s.

/// Declares each code's text as a constant, lists them all in [`ALL`] and repeats
/// them as `h7_errors::Code`s in [`typed`], so a new code cannot be left
/// out of either list. A copy of `h7_backend_contract`'s macro.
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
    /// An API request failed after its retries.
    API_HTTP = BACKEND_API_HTTP;
    /// A streamed API tool call's input did not match the tool's schema.
    API_TOOL_INPUT = BACKEND_API_TOOL_INPUT;
    /// H7 could not build an API request from a turn.
    API_REQUEST = BACKEND_API_REQUEST;
}
