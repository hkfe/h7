#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_trace::LogRotation;
use h7_trace::setup::{LOG_THREAD, TraceSettings, build, install_panic_hook};

/// The hook is process-wide; the tests in this file share one.
fn hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(install_panic_hook);
}

#[test]
fn a_panic_lands_in_server_log() {
    let dir = tempfile::tempdir().unwrap();
    let settings = TraceSettings::new(dir.path().to_path_buf(), LogRotation::from_limits(1, 1));
    let (dispatch, guard) = build(&settings).unwrap();
    hook();
    tracing::dispatcher::with_default(&dispatch, || {
        // The hook runs on the panicking thread, where `dispatch` is the
        // default.
        assert!(std::panic::catch_unwind(|| panic!("boom in a test")).is_err());
    });
    drop(dispatch);
    drop(guard);
    let log = std::fs::read_to_string(dir.path().join("server.log")).unwrap();
    assert!(log.contains("panicked: boom in a test"), "{log}");
    assert!(log.contains("h7/internal"), "{log}");
    assert!(log.contains("panic.rs"), "the location: {log}");
}

#[test]
fn a_panic_on_the_log_thread_is_not_traced() {
    let dir = tempfile::tempdir().unwrap();
    let settings = TraceSettings::new(dir.path().to_path_buf(), LogRotation::from_limits(1, 1));
    let (dispatch, guard) = build(&settings).unwrap();
    hook();
    let d = dispatch.clone();
    let joined = std::thread::Builder::new()
        .name(LOG_THREAD.to_string())
        .spawn(move || {
            tracing::dispatcher::with_default(&d, || panic!("boom on the log thread"));
        })
        .unwrap()
        .join();
    assert!(joined.is_err());
    tracing::dispatcher::with_default(&dispatch, || tracing::info!("still logging"));
    drop(dispatch);
    drop(guard);
    let log = std::fs::read_to_string(dir.path().join("server.log")).unwrap();
    assert!(log.contains("still logging"), "{log}");
    assert!(!log.contains("boom on the log thread"), "{log}");
}
