#![allow(clippy::expect_used, clippy::unwrap_used)]

//! End to end (plan 11a Task 10): config sets the log rotation, a config
//! error is reported, and server.log holds it in the one rendered form.

use std::ffi::OsString;

use h7_config::{Config, Host};
use h7_errors::{Coded, H7Error, Registry};
use h7_trace::LogRotation;
use h7_trace::setup::{TRACE_SETUP, TraceError, TraceSettings, build};

const HOST: Host = Host { total_ram_mb: 8192 };

#[test]
fn the_trace_code_is_registered() {
    assert!(Registry::builtin().get(TRACE_SETUP).is_some());
    assert_eq!(Coded::code(&TraceError::PerfettoPath), TRACE_SETUP);
    assert_eq!(
        Coded::next_step(&TraceError::PerfettoPath),
        Some(TraceError::PerfettoPath.next_step())
    );
}

#[test]
fn a_trace_error_converts_in_the_h7_form() {
    let h7: H7Error = TraceError::PerfettoPath.into();
    assert_eq!(
        h7.render(),
        "H7_TRACE: perfetto needs a file (perfetto=<path>): h7/trace_setup\n  next:   set H7_TRACE to a comma list of otlp, otlp=<url>, jaeger, perfetto=<path>"
    );
}

#[test]
fn a_config_error_lands_in_server_log_in_the_h7_form() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[limits]\nlog_size_mb = 1\nlog_files = 2\n",
    )
    .unwrap();
    let config = Config::load_with(home.path(), Vec::<(OsString, OsString)>::new(), HOST).unwrap();
    let limits = config.limits();
    let settings = TraceSettings::new(
        home.path().to_path_buf(),
        LogRotation::from_limits(limits.log_size_mb, limits.log_files),
    );
    assert_eq!(
        settings.rotation,
        LogRotation {
            max_bytes: 1024 * 1024,
            files: 2
        }
    );
    let (dispatch, guard) = build(&settings).unwrap();

    let bad = Config::load_with(
        home.path(),
        vec![(OsString::from("H7_LIMITS_MAILBOX"), OsString::from("0"))],
        HOST,
    )
    .unwrap_err();
    let error: H7Error = bad.into();
    tracing::dispatcher::with_default(&dispatch, || h7_trace::report(&error));
    drop(dispatch);
    drop(guard);

    let log = std::fs::read_to_string(home.path().join("server.log")).unwrap();
    assert!(
        log.contains(
            "environment variable H7_LIMITS_MAILBOX: limits.mailbox = 0 must be between 1 and 1048576: h7/config_invalid"
        ),
        "{log}"
    );
    assert!(log.contains("  next:   set limits.mailbox"), "{log}");
    assert!(log.contains("code=h7/config_invalid"), "{log}");
    assert!(log.contains("ERROR"), "{log}");
}
