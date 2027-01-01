#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `init` installs process-wide state (the `log` bridge, the global
//! subscriber, the panic hook), so it gets its own test binary and one test.

use h7_trace::LogRotation;
use h7_trace::setup::{Exporter, TraceError, TraceSettings, init};

#[test]
fn init_installs_the_log_bridge_and_surfaces_export_failures() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = TraceSettings::new(dir.path().to_path_buf(), LogRotation::from_limits(1, 2));
    // Nothing listens on the discard port: every export fails.
    settings.exporters = vec![Exporter::Otlp {
        endpoint: Some("http://127.0.0.1:9/v1/traces".into()),
    }];
    let guard = init(&settings).unwrap();

    tracing_log::log::info!("from the log crate");
    tracing_log::log::debug!("a log debug line under info");
    tracing::info_span!("exported_span").in_scope(|| tracing::info!("inside the span"));

    // A second init fails on the bridge and leaves the first subscriber in
    // place.
    let other = tempfile::tempdir().unwrap();
    let second = TraceSettings::new(other.path().to_path_buf(), LogRotation::from_limits(1, 2));
    match init(&second) {
        Err(e @ TraceError::LogBridge(_)) => assert_eq!(e.code(), "h7/trace_setup"),
        Err(other) => panic!("wrong error: {other:?}"),
        Ok(_) => panic!("a second init must fail"),
    }
    tracing::info!("after the second init");

    // Shutting the provider down exports the span, which fails; the SDK's
    // error must reach server.log (internal-logs), not vanish.
    drop(guard);
    let log = std::fs::read_to_string(dir.path().join("server.log")).unwrap();
    assert!(log.contains("from the log crate"), "{log}");
    assert!(!log.contains("a log debug line under info"), "{log}");
    assert!(log.contains("after the second init"), "{log}");
    assert!(
        log.contains("opentelemetry"),
        "the export failure is logged: {log}"
    );
    assert!(log.contains("ERROR"), "{log}");
    let other_log = std::fs::read_to_string(other.path().join("server.log")).unwrap_or_default();
    assert!(!other_log.contains("after the second init"), "{other_log}");
}
