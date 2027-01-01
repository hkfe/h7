//! The errors a service call throws: their text starts with the code,
//! `"h7/bad_argument: <message>"`, as the plugin API v2 error text does.
//! A renamed code shows its old name to plugins until its alias ends
//! (error codes spec 8.2), so a plugin that matches it keeps working.

use std::fmt::Display;

use h7_errors::{Code, codes};

/// A wrong argument: a missing field, a word not in a union.
pub const BAD_ARGUMENT: Code = codes::BAD_ARGUMENT;
/// A call to another plugin's export raised an error or ran too long.
pub const CALL_FAILED: Code = codes::PLUGIN_CALL_FAILED;
/// The plugin gave up on a Future (`Future:Cancel()`).
pub const CANCELLED: Code = codes::CANCELLED;
/// A dependency is not loaded or exported nothing.
pub const DEP_MISSING: Code = codes::PLUGIN_DEP_MISSING;
/// Calls between plugins nest too deep, which a cycle of awaits does.
pub const EXPORT_CYCLE: Code = codes::PLUGIN_EXPORT_CYCLE;
/// H7 failed, not the plugin.
pub const INTERNAL: Code = h7_errors::INTERNAL;
/// A lazy plugin made a lasting call as it loaded.
pub const LAZY_LASTING: Code = codes::PLUGIN_LAZY_LASTING;
/// Waiting outside a task: `Signal:Wait()` in plain code.
pub const NOT_ASYNC: Code = codes::PLUGIN_NOT_ASYNC;
/// A plugin stopped.
pub const PLUGIN_ERROR: Code = codes::PLUGIN_ERROR;
/// The plugin has more requests waiting than any real load makes; it is
/// asking in a loop. Not `h7/busy`, which means "wait and retry" elsewhere.
pub const PLUGIN_FLOOD: Code = codes::PLUGIN_FLOOD;
/// `GetService` names a service the manifest did not declare.
pub const SERVICE_UNDECLARED: Code = codes::PLUGIN_SERVICE_UNDECLARED;
/// A plugin did not read a stream fast enough; the stream is closed. Not
/// `h7/busy`, which means "wait and retry" elsewhere.
pub const STREAM_OVERRUN: Code = codes::PLUGIN_STREAM_OVERRUN;
/// A spawned task raised an error without a code.
pub const TASK_FAILED: Code = codes::PLUGIN_TASK_FAILED;
/// The plugin holds as many timers, sleeps or spawned tasks as it may.
pub const TOO_MANY: Code = codes::PLUGIN_TOO_MANY;
/// The service exists but this build has no host for it.
pub const UNAVAILABLE: Code = codes::UNAVAILABLE;

/// A thrown error with its code.
pub fn thrown(code: Code, message: impl Display) -> mlua::Error {
    let code = h7_errors::legacy_code(code.as_str());
    mlua::Error::runtime(format!("{code}: {message}"))
}

/// A thrown `h7/bad_argument`.
pub fn bad_argument(message: impl Display) -> mlua::Error {
    thrown(BAD_ARGUMENT, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thrown_error_starts_with_its_code() {
        assert_eq!(
            thrown(PLUGIN_FLOOD, "the backlog is full").to_string(),
            "runtime error: h7/plugin_flood: the backlog is full"
        );
        assert!(bad_argument("x").to_string().contains("h7/bad_argument: x"));
    }

    #[test]
    fn a_renamed_code_shows_its_old_name_to_plugins() {
        let text = thrown(LAZY_LASTING, "x").to_string();
        assert!(text.contains("h7/lazy_lasting: x"), "{text}");
        assert_eq!(LAZY_LASTING.as_str(), "h7/plugin_lazy_lasting");
    }
}
