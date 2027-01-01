#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use h7_commands::About;
use h7_commands::service::{Commands, Stopper};
use h7_services_api::pb::commands::{StopRequest, UpdateReadyRequest};

/// A server with `busy` threads that records whether it was asked to stop.
struct FakeStopper {
    busy: Vec<String>,
    stopped: AtomicBool,
    ready: Mutex<Vec<String>>,
}

impl Stopper for FakeStopper {
    fn busy(&self) -> Vec<String> {
        self.busy.clone()
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn update_ready(&self, version: &str) {
        self.ready.lock().unwrap().push(version.to_string());
    }
}

fn fake_stopper(busy: &[&str]) -> Arc<FakeStopper> {
    Arc::new(FakeStopper {
        busy: busy.iter().map(|s| s.to_string()).collect(),
        stopped: AtomicBool::new(false),
        ready: Mutex::new(Vec::new()),
    })
}

fn commands() -> Commands {
    Commands::new(About::of_this_build("0.6.0"), PathBuf::from("logs"))
}

/// A row: what it shows, `if_idle`, the busy threads, and the outcome
/// (`Err` is the error code).
type Row<'a> = (&'a str, bool, &'a [&'a str], Result<(), &'a str>);

/// `stop` stops at once, or with `if_idle` only when no thread is busy;
/// a busy server keeps running and the error names its threads.
#[test]
fn stop_stops_unless_asked_to_wait_for_busy_threads() {
    let rows: &[Row] = &[
        ("an idle server stops", false, &[], Ok(())),
        (
            "a busy server stops without if_idle",
            false,
            &["a: a turn is running"],
            Ok(()),
        ),
        ("an idle server stops with if_idle", true, &[], Ok(())),
        (
            "a busy server keeps running with if_idle",
            true,
            &["a: a turn is running", "b: waits for an answer"],
            Err("h7/command_threads_busy"),
        ),
    ];
    for (why, if_idle, busy, want) in rows {
        let stopper = fake_stopper(busy);
        let svc = commands().with_stopper(stopper.clone());
        let got = svc.stop_server(&StopRequest { if_idle: *if_idle });
        let stopped = stopper.stopped.load(Ordering::SeqCst);
        match want {
            Ok(()) => {
                assert!(got.is_ok(), "{why}: {got:?}");
                assert!(stopped, "{why}: not stopped");
            }
            Err(code) => {
                let e = got.unwrap_err();
                assert_eq!(e.code(), *code, "{why}");
                for line in *busy {
                    assert!(e.to_string().contains(line), "{why}: {e}");
                }
                assert!(!stopped, "{why}: stopped");
            }
        }
    }
}

/// A commands service with no server behind it cannot stop anything.
#[test]
fn stop_without_a_server_fails_coded() {
    let e = commands()
        .stop_server(&StopRequest { if_idle: false })
        .unwrap_err();
    assert_eq!(e.code(), "h7/command_failed");
}

/// `update_ready` passes a trimmed version on, never stops the server,
/// and refuses an empty, long or control-character version as usage.
#[test]
fn update_ready_shows_a_valid_version_and_stops_nothing() {
    let long = "1".repeat(h7_commands::service::VERSION_MAX + 1);
    let rows: &[(&str, Result<&str, &str>)] = &[
        (" 0.6.1 ", Ok("0.6.1")),
        ("0.7.0-rc.1+pr1234", Ok("0.7.0-rc.1+pr1234")),
        ("", Err("h7/command_usage")),
        ("   ", Err("h7/command_usage")),
        ("0.6.1\u{1b}[2J", Err("h7/command_usage")),
        (&long, Err("h7/command_usage")),
    ];
    for (version, want) in rows {
        let stopper = fake_stopper(&[]);
        let svc = commands().with_stopper(stopper.clone());
        let got = svc.show_update_ready(&UpdateReadyRequest {
            version: version.to_string(),
        });
        let shown = stopper.ready.lock().unwrap().clone();
        match want {
            Ok(v) => {
                assert!(got.is_ok(), "{version:?}: {got:?}");
                assert_eq!(shown, vec![v.to_string()], "{version:?}");
            }
            Err(code) => {
                assert_eq!(got.unwrap_err().code(), *code, "{version:?}");
                assert!(shown.is_empty(), "{version:?}");
            }
        }
        assert!(!stopper.stopped.load(Ordering::SeqCst), "{version:?}");
    }
    let e = commands()
        .show_update_ready(&UpdateReadyRequest {
            version: "0.6.1".into(),
        })
        .unwrap_err();
    assert_eq!(e.code(), "h7/command_failed");
}
