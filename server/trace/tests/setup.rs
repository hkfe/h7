#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use h7_trace::LogRotation;
use h7_trace::setup::{Exporter, TraceError, TraceSettings, build};

fn settings(dir: &std::path::Path) -> TraceSettings {
    TraceSettings::new(dir.to_path_buf(), LogRotation::from_limits(1, 2))
}

#[test]
fn exporter_lists_parse() {
    assert!(Exporter::parse_list("").unwrap().is_empty());
    assert!(Exporter::parse_list(" , ").unwrap().is_empty());
    assert_eq!(
        Exporter::parse_list("otlp").unwrap(),
        [Exporter::Otlp { endpoint: None }]
    );
    assert_eq!(
        Exporter::parse_list("jaeger, perfetto=/tmp/h7.json").unwrap(),
        [
            Exporter::Otlp { endpoint: None },
            Exporter::Perfetto {
                path: PathBuf::from("/tmp/h7.json")
            }
        ]
    );
    assert_eq!(
        Exporter::parse_list("otlp=http://box:4318/v1/traces").unwrap(),
        [Exporter::Otlp {
            endpoint: Some("http://box:4318/v1/traces".into())
        }]
    );
}

#[test]
fn bad_exporter_lists_are_refused() {
    assert!(matches!(
        Exporter::parse_list("perfetto"),
        Err(TraceError::PerfettoPath)
    ));
    assert!(matches!(
        Exporter::parse_list("perfetto="),
        Err(TraceError::PerfettoPath)
    ));
    assert!(
        matches!(Exporter::parse_list("zipkin"), Err(TraceError::UnknownExporter(name)) if name == "zipkin")
    );
    assert_eq!(TraceError::PerfettoPath.code(), "h7/trace_setup");
}

#[test]
fn env_values_fill_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings(dir.path())
        .with_env_values(Some("otlp"), Some("debug"))
        .unwrap();
    assert_eq!(s.filter, "debug");
    assert_eq!(s.exporters, [Exporter::Otlp { endpoint: None }]);
    let s = settings(dir.path())
        .with_env_values(None, Some(""))
        .unwrap();
    assert_eq!(s.filter, "info");
    assert!(s.exporters.is_empty());
}

#[test]
fn events_land_in_server_log() {
    let dir = tempfile::tempdir().unwrap();
    let (dispatch, guard) = build(&settings(dir.path())).unwrap();
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info!(thread = 42, "turn started");
        tracing::debug!("not at info");
    });
    drop(dispatch);
    drop(guard);
    let log = std::fs::read_to_string(dir.path().join("server.log")).unwrap();
    assert!(log.contains("turn started"), "{log}");
    assert!(log.contains("thread=42"), "{log}");
    assert!(!log.contains("not at info"), "{log}");
    assert!(!log.contains('\u{1b}'), "no colour codes in the file");
}

#[test]
fn a_perfetto_file_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.json");
    let mut s = settings(dir.path());
    s.exporters = vec![Exporter::Perfetto { path: path.clone() }];
    let (dispatch, guard) = build(&s).unwrap();
    tracing::dispatcher::with_default(&dispatch, || {
        let span = tracing::info_span!("wake_thread");
        let _in = span.enter();
        tracing::info!("woke");
    });
    drop(dispatch);
    drop(guard);
    let json = std::fs::read_to_string(&path).unwrap();
    assert!(json.trim_start().starts_with('['), "{json}");
    assert!(json.contains("wake_thread"), "{json}");
}

#[test]
fn an_unwritable_perfetto_file_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    // `blocker` is a file, so no folder can be made under it.
    std::fs::write(dir.path().join("blocker"), b"").unwrap();
    let path = dir.path().join("blocker").join("sub").join("trace.json");
    let mut s = settings(dir.path());
    s.exporters = vec![Exporter::Perfetto { path: path.clone() }];
    match build(&s) {
        Err(TraceError::PerfettoFile { path: p, .. }) => assert_eq!(p, path),
        Err(other) => panic!("wrong error: {other:?}"),
        Ok(_) => panic!("a Perfetto file under a plain file must be refused"),
    }
}

#[test]
fn an_otlp_exporter_builds_without_a_collector() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = settings(dir.path());
    s.exporters = vec![Exporter::Otlp {
        endpoint: Some("http://127.0.0.1:9/v1/traces".into()),
    }];
    let (dispatch, guard) = build(&s).unwrap();
    drop(dispatch);
    drop(guard);
}

#[test]
fn a_bad_filter_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = settings(dir.path());
    s.filter = "h7=loud".to_string();
    assert!(matches!(build(&s), Err(TraceError::Filter { .. })));
}

#[test]
fn an_unwritable_log_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("server.log")).unwrap();
    assert!(matches!(
        build(&settings(dir.path())),
        Err(TraceError::Log(_))
    ));
}
