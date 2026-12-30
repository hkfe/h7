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
    // A span runs the export path; with no collector the export fails on
    // shutdown, which must not panic or hang.
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info_span!("exported").in_scope(|| tracing::info!("inside"));
    });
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

#[test]
fn an_https_otlp_endpoint_is_refused() {
    for list in [
        "otlp=https://collector:4318/v1/traces",
        "jaeger=HTTPS://box/v1",
    ] {
        match Exporter::parse_list(list) {
            Err(e @ TraceError::OtlpHttps(_)) => {
                assert!(e.next_step().contains("collector"), "{}", e.next_step())
            }
            other => panic!("{list}: {other:?}"),
        }
    }
}

#[test]
fn the_last_perfetto_entry_wins() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.json");
    let second = dir.path().join("second.json");
    let mut s = settings(dir.path());
    s.exporters = vec![
        Exporter::Perfetto {
            path: first.clone(),
        },
        Exporter::Perfetto {
            path: second.clone(),
        },
    ];
    let (dispatch, guard) = build(&s).unwrap();
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info_span!("only_once").in_scope(|| tracing::info!("woke"));
    });
    drop(dispatch);
    drop(guard);
    assert!(!first.exists(), "only one Chrome layer is built");
    let json = std::fs::read_to_string(&second).unwrap();
    assert!(json.contains("only_once"), "{json}");
}

#[cfg(unix)]
#[test]
fn the_perfetto_file_is_the_owners_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("new").join("trace.json");
    let old = dir.path().join("old.json");
    std::fs::write(&old, b"stale").unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
    for path in [&fresh, &old] {
        let mut s = settings(dir.path());
        s.exporters = vec![Exporter::Perfetto { path: path.clone() }];
        let (dispatch, guard) = build(&s).unwrap();
        drop(dispatch);
        drop(guard);
        let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{path:?}");
    }
    let folder = std::fs::metadata(dir.path().join("new")).unwrap();
    assert_eq!(
        folder.permissions().mode() & 0o077,
        0,
        "a new folder is the owner's"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_perfetto_path_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("bashrc");
    std::fs::write(&target, b"keep me").unwrap();
    let link = dir.path().join("h7.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let mut s = settings(dir.path());
    s.exporters = vec![Exporter::Perfetto { path: link.clone() }];
    match build(&s) {
        Err(TraceError::PerfettoFile { path, .. }) => assert_eq!(path, link),
        Err(other) => panic!("wrong error: {other:?}"),
        Ok(_) => panic!("a symlink must not be followed"),
    }
    assert_eq!(std::fs::read(&target).unwrap(), b"keep me", "not truncated");
}

#[test]
fn every_record_of_server_log_is_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path()).with_cleaner(h7_trace::setup::Cleaner::new(|text| {
        text.replace("secret", "<gone>")
    }));
    let (dispatch, guard) = build(&settings).unwrap();
    tracing::dispatcher::with_default(&dispatch, || {
        tracing::info!(path = "/x/secret/y", "a secret");
        tracing::info_span!("work", of = "secret").in_scope(|| tracing::warn!("in a span\nsecret"));
    });
    drop(dispatch);
    drop(guard);
    let log = std::fs::read_to_string(dir.path().join("server.log")).unwrap();
    assert!(!log.contains("secret"), "{log}");
    assert_eq!(log.matches("<gone>").count(), 4, "{log}");
    assert!(log.contains("/x/<gone>/y"), "{log}");
}
