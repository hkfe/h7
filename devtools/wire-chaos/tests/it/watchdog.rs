#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::time::Duration;

use common::env;
use h7_wire::Conn;
use h7_wire_chaos::{ChaosCtl, Faults, REPORT_EVENTS, Rng, chaos_conn, watchdog};

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn watchdog_passes_the_result_through() {
    let ctl = ChaosCtl::new(1);
    let got = watchdog(Duration::from_secs(1), &ctl, async { 41 + 1 }).await;
    assert_eq!(got, 42);
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
#[should_panic(expected = "h7-chaos seed=4242")]
async fn watchdog_panics_with_the_seed() {
    let ctl = ChaosCtl::new(4242);
    watchdog(Duration::from_secs(30), &ctl, std::future::pending::<()>()).await;
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn the_watchdog_report_has_the_replay_line_and_the_last_events() {
    let ctl = ChaosCtl::new(777);
    let (a, mut b) = Conn::pair(1024);
    let mut a = chaos_conn(a, Faults::none(), Rng::new(1), &ctl);
    for i in 0..500 {
        a.tx.send(env(i)).await.unwrap();
        b.rx.recv().await.unwrap().unwrap();
    }
    let ctl2 = ctl.clone();
    let hung = tokio::spawn(async move {
        watchdog(Duration::from_secs(5), &ctl2, std::future::pending::<()>()).await;
    });
    let panic = hung.await.unwrap_err().into_panic();
    let msg = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(msg.contains("no result within 5s"), "{msg}");
    assert!(msg.contains("h7-chaos seed=777"), "{msg}");
    assert!(msg.contains("H7_CHAOS_SEED=777"), "{msg}");
    assert!(
        msg.contains(&format!("last {REPORT_EVENTS} of 500")),
        "{msg}"
    );
    // The newest event (envelope 499, id 500) is in, the oldest is not.
    let last_id = h7_kernel::MsgId::from_u128(500).to_string();
    let first_id = h7_kernel::MsgId::from_u128(1).to_string();
    assert!(msg.contains(&last_id), "{msg}");
    assert!(!msg.contains(&first_id), "{msg}");
    assert_eq!(
        msg.lines().filter(|l| l.starts_with("  conn ")).count(),
        REPORT_EVENTS
    );
}

#[test]
#[ignore = "nightly"]
fn the_event_log_keeps_only_its_cap() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let ctl = ChaosCtl::with_log_cap(1, 10);
        let (a, mut b) = Conn::pair(64);
        let mut a = chaos_conn(a, Faults::none(), Rng::new(1), &ctl);
        for i in 0..50 {
            a.tx.send(env(i)).await.unwrap();
            b.rx.recv().await.unwrap().unwrap();
        }
        let events = ctl.events();
        assert_eq!(events.len(), 10);
        assert_eq!(events[0].id, h7_kernel::MsgId::from_u128(41));
        assert_eq!(ctl.stats().envelopes, 50);
    });
}

#[test]
#[ignore = "nightly"]
fn dump_on_panic_is_quiet_without_a_panic() {
    let ctl = ChaosCtl::new(3);
    let dump = ctl.dump_on_panic();
    drop(dump);
}

#[test]
#[ignore = "nightly"]
#[should_panic(expected = "boom")]
fn dump_on_panic_lets_the_panic_through() {
    let ctl = ChaosCtl::new(3);
    let _dump = ctl.dump_on_panic();
    panic!("boom");
}
