#![allow(clippy::expect_used, clippy::unwrap_used)]

//! End to end (plan 11a Task 10): config sets the log rotation, a config
//! error is reported, and server.log holds it in the one rendered form.

use std::ffi::OsString;

use h7_config::{Config, Host};
use h7_errors::codes::TRACE_SETUP;
use h7_errors::{Coded, H7Error, Registry};
use h7_trace::LogRotation;
use h7_trace::setup::{TraceError, TraceSettings, build};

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
    let (dispatch, guard) = build(&settings).unwrap();

    let bad = Config::load_with(
        home.path(),
        vec![(OsString::from("H7_LIMITS_MAILBOX"), OsString::from("0"))],
        HOST,
    )
    .unwrap_err();
    let error: H7Error = bad.into();
    // Over 3 MiB of lines first, so the 1 MiB / 2 files rotation from
    // config.toml shows on disk.
    let filler = "x".repeat(1000);
    tracing::dispatcher::with_default(&dispatch, || {
        for i in 0..3400 {
            tracing::error!(i, "{filler}");
        }
        h7_trace::report(&error);
    });
    drop(dispatch);
    drop(guard);

    let exists = |name: &str| home.path().join(name).exists();
    assert!(exists("server.log.1"), "the log never rotated");
    assert!(exists("server.log.2"), "log_files = 2 keeps two old logs");
    assert!(
        !exists("server.log.3"),
        "log_files = 2 keeps only two old logs"
    );
    for name in ["server.log", "server.log.1"] {
        let len = std::fs::metadata(home.path().join(name)).unwrap().len();
        assert!(len <= 1024 * 1024 + 4096, "{name} is {len} bytes");
    }

    // The report is the last line written: in server.log, or in
    // server.log.1 when that write was the one that rotated it.
    let read = |name: &str| std::fs::read_to_string(home.path().join(name)).unwrap();
    let log = read("server.log.1") + &read("server.log");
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

#[test]
fn a_peer_message_cannot_forge_a_server_log_line() {
    let home = tempfile::tempdir().unwrap();
    let settings = TraceSettings::new(home.path().to_path_buf(), LogRotation::from_limits(1, 2));
    let (dispatch, guard) = build(&settings).unwrap();
    let error = H7Error::new(
        h7_errors::Code::new("h7/wire_closed"),
        "peer said: bye\nFORGED ERROR h7/internal\r\nFORGED TOO",
    )
    .with_cause("remote\nFORGED CAUSE")
    .with_next("check the peer\nand its log");
    assert_eq!(
        h7_trace::rendered_for_log(&error),
        "peer said: bye\\nFORGED ERROR h7/internal\\r\\nFORGED TOO: h7/wire_closed\n  \
         cause:  remote\\nFORGED CAUSE\n  next:   check the peer\n          and its log"
    );
    tracing::dispatcher::with_default(&dispatch, || h7_trace::report(&error));
    drop(dispatch);
    drop(guard);

    let log = std::fs::read_to_string(home.path().join("server.log")).unwrap();
    assert!(log.contains("FORGED ERROR"), "{log}");
    for line in log.lines() {
        assert!(!line.starts_with("FORGED"), "{log}");
    }
}

#[test]
fn three_hundred_errors_are_one_full_line_and_a_summary_per_five_minutes() {
    use h7_errors::once::{H7_VERSION, OnceBook, OnceKey, SUMMARY_MS, Seen};
    let home = tempfile::tempdir().unwrap();
    let settings = TraceSettings::new(home.path().to_path_buf(), LogRotation::from_limits(1, 2));
    let (dispatch, guard) = build(&settings).unwrap();
    let error = H7Error::new(h7_errors::codes::INTERNAL, "the same failure");
    let key = OnceKey::of("h7/internal", |_| None, H7_VERSION);
    let book = std::sync::Mutex::new(OnceBook::new(16));
    let mut seen = Vec::new();
    tracing::dispatcher::with_default(&dispatch, || {
        // A test clock: 300 in the first 5 minutes, then one at 5 and
        // one at 10 minutes.
        for i in 0..300u64 {
            seen.push(h7_trace::report_once(&book, &error, &key, i * 1000));
        }
        seen.push(h7_trace::report_once(&book, &error, &key, SUMMARY_MS));
        seen.push(h7_trace::report_once(&book, &error, &key, 2 * SUMMARY_MS));
    });
    drop(dispatch);
    drop(guard);
    assert_eq!(seen[0], Seen::First);
    assert_eq!(&seen[300..], [Seen::Summary(301), Seen::Summary(302)]);
    let log = std::fs::read_to_string(home.path().join("server.log")).unwrap();
    assert_eq!(log.matches("the same failure").count(), 1, "{log}");
    assert_eq!(log.matches("again, ").count(), 2, "{log}");
    assert!(log.contains("h7/internal: again, 301 times"), "{log}");
}
