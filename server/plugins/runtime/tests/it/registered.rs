#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Every code the runtime throws has a row in `h7_errors::BUILTIN`. In its
//! own file so the `Fault` and error unit tests do not wait on the registry.

use h7_plugins_runtime::error::{
    BAD_ARGUMENT, CALL_FAILED, CANCELLED, DEP_MISSING, EXPORT_CYCLE, INTERNAL, LAZY_LASTING,
    NOT_ASYNC, PLUGIN_ERROR, PLUGIN_FLOOD, SERVICE_UNDECLARED, STREAM_OVERRUN, TASK_FAILED,
    TOO_MANY, UNAVAILABLE,
};

#[test]
fn every_runtime_code_is_registered() {
    let reg = h7_errors::Registry::builtin();
    for code in [
        BAD_ARGUMENT,
        CALL_FAILED,
        CANCELLED,
        DEP_MISSING,
        EXPORT_CYCLE,
        INTERNAL,
        LAZY_LASTING,
        NOT_ASYNC,
        PLUGIN_ERROR,
        PLUGIN_FLOOD,
        SERVICE_UNDECLARED,
        STREAM_OVERRUN,
        TASK_FAILED,
        TOO_MANY,
        UNAVAILABLE,
    ] {
        assert!(
            reg.get(code).is_some(),
            "{code} is not in h7_errors::BUILTIN"
        );
    }
}
