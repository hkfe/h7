#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_commands::About;
use h7_commands::service::{Commands, Stopper};
use h7_services_api::pb::commands::StopRequest;

/// A server with `busy` threads that records whether it was asked to stop.
struct FakeStopper {
    busy: Vec<String>,
    stopped: AtomicBool,
}

impl Stopper for FakeStopper {
    fn busy(&self) -> Vec<String> {
        self.busy.clone()
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

fn fake_stopper(busy: &[&str]) -> Arc<FakeStopper> {
    Arc::new(FakeStopper {
        busy: busy.iter().map(|s| s.to_string()).collect(),
        stopped: AtomicBool::new(false),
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
