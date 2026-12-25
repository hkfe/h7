//! The errors a service call throws: their text starts with the code,
//! `"h7/scope_denied: <message>"`, as h7-lua's thrown errors do.

use std::fmt::Display;

use h7_errors::Code;

/// A wrong argument: a missing field, a word not in a union.
pub const BAD_ARGUMENT: Code = Code::new("h7/bad_argument");
/// The plugin has more requests waiting than any real load makes; it is asking in a loop.
pub const BUSY: Code = Code::new("h7/busy");
/// A call to another plugin's export raised an error or ran too long.
pub const CALL_FAILED: Code = Code::new("h7/call_failed");
/// The plugin gave up on a Future (`Future:Cancel()`).
pub const CANCELLED: Code = Code::new("h7/cancelled");
/// A dependency is not loaded or exported nothing.
pub const DEP_MISSING: Code = Code::new("h7/dep_missing");
/// Calls between plugins nest too deep, which a cycle of awaits does.
pub const EXPORT_CYCLE: Code = Code::new("h7/export_cycle");
/// H7 failed, not the plugin.
pub const INTERNAL: Code = Code::new("h7/internal");
/// A lazy plugin made a lasting call as it loaded.
pub const LAZY_LASTING: Code = Code::new("h7/lazy_lasting");
/// Waiting outside a task: `Signal:Wait()` in plain code.
pub const NOT_ASYNC: Code = Code::new("h7/not_async");
/// A plugin stopped.
pub const PLUGIN_ERROR: Code = Code::new("h7/plugin_error");
/// `GetService` names a service the manifest did not declare.
pub const SERVICE_UNDECLARED: Code = Code::new("h7/service_undeclared");
/// The service exists but this build has no host for it.
pub const UNAVAILABLE: Code = Code::new("h7/unavailable");

/// A thrown error with its code.
pub fn thrown(code: Code, message: impl Display) -> mlua::Error {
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
            thrown(BUSY, "the outbox is full").to_string(),
            "runtime error: h7/busy: the outbox is full"
        );
        assert!(bad_argument("x").to_string().contains("h7/bad_argument: x"));
    }

    #[test]
    fn every_runtime_code_is_registered() {
        let reg = h7_errors::Registry::builtin();
        for code in [
            BAD_ARGUMENT,
            BUSY,
            CALL_FAILED,
            CANCELLED,
            DEP_MISSING,
            EXPORT_CYCLE,
            INTERNAL,
            LAZY_LASTING,
            NOT_ASYNC,
            SERVICE_UNDECLARED,
            UNAVAILABLE,
            PLUGIN_ERROR,
        ] {
            assert!(
                reg.get(code).is_some(),
                "{code} is not in h7_errors::BUILTIN"
            );
        }
    }
}
