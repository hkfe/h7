//! The errors a service call throws: their text starts with the code,
//! `"h7/scope_denied: <message>"`, as h7-lua's thrown errors do.

use std::fmt::Display;

/// A wrong argument: a missing field, a word not in a union.
pub const BAD_ARGUMENT: &str = "h7/bad_argument";
/// Waiting outside a task: `Signal:Wait()` in plain code.
pub const NOT_ASYNC: &str = "h7/not_async";
/// The method needs a scope the manifest did not declare.
pub const SCOPE_DENIED: &str = "h7/scope_denied";
/// `GetService` names a service the manifest did not declare.
pub const SERVICE_UNDECLARED: &str = "h7/service_undeclared";
/// The declared range does not match the service's version.
pub const SERVICE_VERSION: &str = "h7/service_version";
/// The service exists but this build has no host for it.
pub const UNAVAILABLE: &str = "h7/unavailable";

/// A thrown error with its code.
pub fn thrown(code: &str, message: impl Display) -> mlua::Error {
    mlua::Error::runtime(format!("{code}: {message}"))
}

/// A thrown `h7/bad_argument`.
pub fn bad_argument(message: impl Display) -> mlua::Error {
    thrown(BAD_ARGUMENT, message)
}
