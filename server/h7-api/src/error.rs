//! The errors a service call throws: their text starts with the code,
//! `"h7/scope_denied: <message>"`, as h7-lua's thrown errors do.

use std::fmt::Display;

/// A wrong argument: a missing field, a word not in a union.
pub const BAD_ARGUMENT: &str = "h7/bad_argument";
/// A call to another plugin's export raised an error or ran too long.
pub const CALL_FAILED: &str = "h7/call_failed";
/// The plugin gave up on a Future (`Future:Cancel()`).
pub const CANCELLED: &str = "h7/cancelled";
/// A dependency is not loaded or exported nothing.
pub const DEP_MISSING: &str = "h7/dep_missing";
/// A dependency exports a version outside the range the manifest asks for.
pub const DEP_VERSION: &str = "h7/dep_version";
/// Calls between plugins nest too deep, which a cycle of awaits does.
pub const EXPORT_CYCLE: &str = "h7/export_cycle";
/// A lazy plugin made a lasting call as it loaded.
pub const LAZY_LASTING: &str = "h7/lazy_lasting";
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
