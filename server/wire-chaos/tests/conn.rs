#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{env, num, within_3_sigma};
use h7_kernel::MsgId;
use h7_wire::{Conn, WireError};
use h7_wire_chaos::{ChaosCtl, Dir, Fault, Faults, Rng, chaos_conn};

/// A chaos end `a` (faults on what it sends and receives) and a plain peer `b`.
fn pair(faults: Faults, seed: u64, ctl: &ChaosCtl) -> (Conn, Conn) {
    let (a, b) = Conn::pair(64);
    (chaos_conn(a, faults, Rng::new(seed), ctl), b)
}

fn only(f: impl FnOnce(&mut Faults)) -> Faults {
    let mut faults = Faults::none();
    faults.kill_after_violation = false;
    f(&mut faults);
    faults
}

/// Sends `n` envelopes a -> b on a task, and returns what b received
/// (stopping at the first error or end of stream) with how it ended.
async fn pump_a_to_b(mut a: Conn, mut b: Conn, n: u64) -> (Vec<u64>, Result<(), WireError>) {
    let sender = tokio::spawn(async move {
        for i in 0..n {
            if a.tx.send(env(i)).await.is_err() {
                break;
            }
        }
        let _ = a.tx.close().await;
        a
    });
    let mut got = Vec::new();
    let end = loop {
        match b.rx.recv().await {
            Ok(Some(e)) => got.push(num(&e)),
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    // Unblock a sender stuck on a full queue.
    drop(b);
    let _a = sender.await.unwrap();
    (got, end)
}

/// Sends `n` envelopes b -> a, reading at a until end of stream; errors
/// (truncations) are counted, not fatal.
async fn pump_b_to_a(mut a: Conn, mut b: Conn, n: u64) -> (Vec<u64>, u64) {
    let sender = tokio::spawn(async move {
        for i in 0..n {
            b.tx.send(env(i)).await.unwrap();
        }
        b.tx.close().await.unwrap();
        b
    });
    let mut got = Vec::new();
    let mut errors = 0;
    loop {
        match a.rx.recv().await {
            Ok(Some(e)) => got.push(num(&e)),
            Ok(None) => break,
            Err(e) => {
                assert_eq!(e.code(), "h7/wire_bad_frame");
                errors += 1;
            }
        }
    }
    let _b = sender.await.unwrap();
    (got, errors)
}

#[tokio::test]
#[ignore = "nightly"]
async fn no_faults_is_transparent_for_10k_envelopes_both_ways() {
    let ctl = ChaosCtl::new(1);
    let (a, b) = pair(Faults::none(), 1, &ctl);
    let (got, end) = pump_a_to_b(a, b, 10_000).await;
    end.unwrap();
    assert_eq!(got, (0..10_000).collect::<Vec<_>>());

    let (a, b) = pair(Faults::none(), 2, &ctl);
    let (got, errors) = pump_b_to_a(a, b, 10_000).await;
    assert_eq!(errors, 0);
    assert_eq!(got, (0..10_000).collect::<Vec<_>>());
    let stats = ctl.stats();
    assert_eq!(stats.envelopes, 20_000);
    assert_eq!(
        stats.drop + stats.dup + stats.reorder + stats.kill + stats.truncate,
        0
    );
}

#[tokio::test]
#[ignore = "nightly"]
async fn the_wrapper_keeps_the_conn_info() {
    let ctl = ChaosCtl::new(1);
    let (a, _b) = pair(Faults::none(), 1, &ctl);
    assert_eq!(a.info.transport, "mem");
    assert_eq!(a.info.remote, "pair:b");
}

/// The (dir, id, fault) sequence a run logs.
async fn trace(seed: u64) -> Vec<(Dir, MsgId, Option<Fault>)> {
    let ctl = ChaosCtl::new(seed);
    let (a, b) = pair(Faults::raw(), seed, &ctl);
    let _ = pump_a_to_b(a, b, 2000).await;
    ctl.events()
        .into_iter()
        .map(|e| (e.dir, e.id, e.fault))
        .collect()
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn the_same_seed_gives_the_same_fault_sequence() {
    let one = trace(4242).await;
    let two = trace(4242).await;
    assert!(
        one.iter().any(|(_, _, f)| f.is_some()),
        "raw faults never fired"
    );
    assert_eq!(one, two);
    assert_ne!(one, trace(4243).await);
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn the_same_seed_gives_the_same_delivery() {
    // The receiver-side view must replay too, not just the log.
    let run = |seed| async move {
        let ctl = ChaosCtl::new(seed);
        let (a, b) = pair(Faults::raw(), seed, &ctl);
        pump_a_to_b(a, b, 2000).await.0
    };
    assert_eq!(run(9).await, run(9).await);
}

#[tokio::test]
#[ignore = "nightly"]
async fn kill_fails_both_halves_and_the_peer_sees_end_of_stream() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(Faults::none(), 1, &ctl);
    a.tx.send(env(0)).await.unwrap();
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 0);
    ctl.kill_all();
    assert!(matches!(a.tx.send(env(1)).await, Err(WireError::Closed)));
    assert!(matches!(a.rx.recv().await, Err(WireError::Closed)));
    assert!(matches!(a.tx.close().await, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
    assert!(matches!(b.tx.send(env(2)).await, Err(WireError::Closed)));
    let kills: Vec<_> = ctl
        .events()
        .into_iter()
        .filter(|e| e.fault == Some(Fault::Kill))
        .collect();
    assert_eq!(kills.len(), 1);
    assert_eq!(kills[0].dir, Dir::Ctl);
    // A second kill_all is a no-op.
    ctl.kill_all();
    assert_eq!(ctl.stats().kill, 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn kill_wakes_a_receiver_parked_on_an_idle_conn() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(Faults::none(), 1, &ctl);
    let parked = tokio::spawn(async move { a.rx.recv().await.map(|o| o.is_some()) });
    tokio::task::yield_now().await;
    ctl.kill_all();
    let got = tokio::time::timeout(Duration::from_secs(5), parked)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(got, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn kill_wakes_a_sender_blocked_on_a_full_queue() {
    let ctl = ChaosCtl::new(1);
    let (a, b) = Conn::pair(1);
    let mut a = chaos_conn(a, Faults::none(), Rng::new(1), &ctl);
    a.tx.send(env(0)).await.unwrap();
    let blocked = tokio::spawn(async move { a.tx.send(env(1)).await });
    tokio::task::yield_now().await;
    ctl.kill_all();
    let got = tokio::time::timeout(Duration::from_secs(5), blocked)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(got, Err(WireError::Closed)));
    drop(b);
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_kill_fault_on_send_kills_the_conn() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.kill = 1.0), 1, &ctl);
    assert!(matches!(a.tx.send(env(0)).await, Err(WireError::Closed)));
    assert!(matches!(a.rx.recv().await, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
    assert!(matches!(b.tx.send(env(1)).await, Err(WireError::Closed)));
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_kill_fault_on_receive_kills_the_conn() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.kill = 1.0), 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    assert!(matches!(a.rx.recv().await, Err(WireError::Closed)));
    assert!(matches!(a.tx.send(env(1)).await, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_peer_close_still_ends_the_stream_cleanly() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(Faults::none(), 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    b.tx.close().await.unwrap();
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 0);
    assert!(a.rx.recv().await.unwrap().is_none());
    assert!(a.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn send_after_close_is_closed() {
    let ctl = ChaosCtl::new(1);
    let (mut a, _b) = pair(Faults::none(), 1, &ctl);
    a.tx.close().await.unwrap();
    assert!(matches!(a.tx.send(env(0)).await, Err(WireError::Closed)));
}

#[tokio::test]
#[ignore = "nightly"]
async fn drop_on_send_loses_the_envelope_silently_in_raw_mode() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.drop = 1.0), 1, &ctl);
    a.tx.send(env(0)).await.unwrap();
    ctl.set_faults(Faults::none());
    a.tx.send(env(1)).await.unwrap();
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn realistic_drop_on_send_kills_the_conn_after() {
    let ctl = ChaosCtl::new(1);
    let faults = Faults {
        drop: 1.0,
        ..Faults::none()
    };
    assert!(faults.kill_after_violation);
    let (mut a, mut b) = pair(faults, 1, &ctl);
    a.tx.send(env(0)).await.unwrap(); // lost in flight; the sender cannot tell
    assert!(b.rx.recv().await.unwrap().is_none());
    assert!(matches!(a.tx.send(env(1)).await, Err(WireError::Closed)));
}

#[tokio::test]
#[ignore = "nightly"]
async fn realistic_drop_on_receive_kills_the_conn() {
    let ctl = ChaosCtl::new(1);
    let faults = Faults {
        drop: 1.0,
        ..Faults::none()
    };
    let (mut a, mut b) = pair(faults, 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    assert!(matches!(a.rx.recv().await, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn truncate_on_receive_is_a_bad_frame() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.truncate = 1.0), 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    let err = a.rx.recv().await.unwrap_err();
    assert_eq!(err.code(), "h7/wire_bad_frame");
    // Raw: the conn stays up.
    ctl.set_faults(Faults::none());
    b.tx.send(env(1)).await.unwrap();
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn realistic_truncate_on_receive_is_a_bad_frame_then_closed() {
    let ctl = ChaosCtl::new(1);
    let faults = Faults {
        truncate: 1.0,
        ..Faults::none()
    };
    let (mut a, mut b) = pair(faults, 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    assert_eq!(a.rx.recv().await.unwrap_err().code(), "h7/wire_bad_frame");
    assert!(matches!(a.rx.recv().await, Err(WireError::Closed)));
    assert!(b.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn truncate_on_send_ends_the_peers_stream() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.truncate = 1.0), 1, &ctl);
    a.tx.send(env(0)).await.unwrap();
    assert!(b.rx.recv().await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn dup_delivers_twice() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(only(|f| f.dup = 1.0), 1, &ctl);
    a.tx.send(env(0)).await.unwrap();
    b.tx.send(env(1)).await.unwrap();
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 0);
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 0);
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 1);
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 1);
}

/// Checks `got` is a permutation of `0..n` where nothing moved later than
/// `depth` places (bounded reorder).
fn assert_bounded_reorder(got: &[u64], n: u64, depth: usize) {
    let mut sorted = got.to_vec();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..n).collect::<Vec<_>>(), "lost or duplicated");
    for (pos, v) in got.iter().enumerate() {
        let late = pos.saturating_sub(*v as usize);
        assert!(late <= depth, "{v} arrived {late} places late");
    }
}

#[tokio::test]
#[ignore = "nightly"]
async fn reorder_on_send_is_bounded_and_loses_nothing() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.reorder = 0.3;
        f.reorder_depth = 3;
    });
    let (a, b) = pair(faults, 6, &ctl);
    let (got, end) = pump_a_to_b(a, b, 2000).await;
    end.unwrap();
    assert_ne!(got, (0..2000).collect::<Vec<_>>(), "never reordered");
    // A held envelope waits behind at most `depth` envelopes, but those
    // can themselves be released held ones, so allow depth per hold in a row.
    assert_bounded_reorder(&got, 2000, 64);
}

#[tokio::test]
#[ignore = "nightly"]
async fn reorder_on_receive_is_bounded_and_loses_nothing() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.reorder = 0.3;
        f.reorder_depth = 3;
    });
    let (a, b) = pair(faults, 6, &ctl);
    let (got, errors) = pump_b_to_a(a, b, 2000).await;
    assert_eq!(errors, 0);
    assert_ne!(got, (0..2000).collect::<Vec<_>>(), "never reordered");
    assert_bounded_reorder(&got, 2000, 64);
}

#[tokio::test]
#[ignore = "nightly"]
async fn one_reorder_swaps_with_exactly_its_depth() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.reorder = 1.0;
        f.reorder_depth = 1;
    });
    let (mut a, mut b) = pair(faults, 1, &ctl);
    a.tx.send(env(0)).await.unwrap(); // held behind 1
    ctl.set_faults(Faults {
        kill_after_violation: false,
        ..Faults::none()
    });
    a.tx.send(env(1)).await.unwrap(); // goes, then releases 0
    a.tx.send(env(2)).await.unwrap();
    let got: Vec<u64> = [
        b.rx.recv().await.unwrap().unwrap(),
        b.rx.recv().await.unwrap().unwrap(),
        b.rx.recv().await.unwrap().unwrap(),
    ]
    .iter()
    .map(num)
    .collect();
    assert_eq!(got, vec![1, 0, 2]);
}

#[tokio::test]
#[ignore = "nightly"]
async fn realistic_reorder_kills_the_conn_once_released() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(
        Faults {
            reorder: 1.0,
            reorder_depth: 1,
            ..Faults::none()
        },
        1,
        &ctl,
    );
    a.tx.send(env(0)).await.unwrap();
    ctl.set_faults(Faults::none());
    a.tx.send(env(1)).await.unwrap();
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 1);
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 0);
    assert!(b.rx.recv().await.unwrap().is_none());
    assert!(matches!(a.tx.send(env(2)).await, Err(WireError::Closed)));
}

#[tokio::test]
#[ignore = "nightly"]
async fn held_envelopes_go_out_at_a_clean_close() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.reorder = 1.0;
        f.reorder_depth = 4;
    });
    let (mut a, mut b) = pair(faults, 1, &ctl);
    a.tx.send(env(0)).await.unwrap();
    a.tx.send(env(1)).await.unwrap();
    a.tx.close().await.unwrap();
    let mut got = vec![];
    while let Some(e) = b.rx.recv().await.unwrap() {
        got.push(num(&e));
    }
    got.sort_unstable();
    assert_eq!(got, vec![0, 1]);
}

#[tokio::test]
#[ignore = "nightly"]
async fn held_envelopes_come_out_at_end_of_stream() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.reorder = 1.0;
        f.reorder_depth = 4;
    });
    let (mut a, mut b) = pair(faults, 1, &ctl);
    b.tx.send(env(0)).await.unwrap();
    b.tx.send(env(1)).await.unwrap();
    b.tx.close().await.unwrap();
    let mut got = vec![];
    while let Some(e) = a.rx.recv().await.unwrap() {
        got.push(num(&e));
    }
    got.sort_unstable();
    assert_eq!(got, vec![0, 1]);
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn delay_keeps_order_and_takes_time() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.delay = 1.0;
        f.max_delay = Duration::from_millis(100);
    });
    let (a, b) = pair(faults, 3, &ctl);
    let start = tokio::time::Instant::now();
    let (got, end) = pump_a_to_b(a, b, 100).await;
    end.unwrap();
    assert_eq!(got, (0..100).collect::<Vec<_>>());
    let took = start.elapsed();
    // 100 uniform waits in 0..=100 ms: about 5 s, surely between 2 and 8.
    assert!(
        took > Duration::from_secs(2) && took < Duration::from_secs(8),
        "{took:?}"
    );
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn a_recv_cancelled_during_a_delay_loses_nothing() {
    let ctl = ChaosCtl::new(1);
    let faults = only(|f| {
        f.delay = 1.0;
        f.max_delay = Duration::from_secs(10);
    });
    let (mut a, mut b) = pair(faults, 1, &ctl);
    for i in 0..20 {
        b.tx.send(env(i)).await.unwrap();
    }
    b.tx.close().await.unwrap();
    let mut got = vec![];
    loop {
        // Cancel most receives part way through their delay.
        match tokio::time::timeout(Duration::from_millis(700), a.rx.recv()).await {
            Err(_) => continue,
            Ok(Ok(Some(e))) => got.push(num(&e)),
            Ok(Ok(None)) => break,
            Ok(Err(e)) => panic!("{e}"),
        }
    }
    assert_eq!(got, (0..20).collect::<Vec<_>>());
}

#[tokio::test]
#[ignore = "nightly"]
async fn partition_swallows_both_ways_and_heal_ends_it() {
    let ctl = ChaosCtl::new(1);
    let (mut a, mut b) = pair(Faults::none(), 1, &ctl);
    ctl.partition(true);
    a.tx.send(env(0)).await.unwrap();
    b.tx.send(env(1)).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), a.rx.recv())
            .await
            .is_err()
    );
    ctl.heal();
    assert!(!ctl.is_partitioned());
    a.tx.send(env(2)).await.unwrap();
    b.tx.send(env(3)).await.unwrap();
    assert_eq!(num(&b.rx.recv().await.unwrap().unwrap()), 2);
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 3);
    assert_eq!(ctl.stats().drop, 2);
}

#[tokio::test]
#[ignore = "nightly"]
async fn heal_stops_the_faults_of_live_conns() {
    let ctl = ChaosCtl::new(1);
    let (a, b) = pair(only(|f| f.drop = 1.0), 1, &ctl);
    ctl.heal();
    let (got, end) = pump_a_to_b(a, b, 100).await;
    end.unwrap();
    assert_eq!(got, (0..100).collect::<Vec<_>>());
    assert_eq!(ctl.faults(), Faults::none());
}

/// Rate of one fault kind through a real conn (receive side), 100k
/// envelopes, raw mode so the conn stays up.
async fn observed(faults: Faults, seed: u64) -> (h7_wire_chaos::Stats, Vec<u64>, u64) {
    let ctl = ChaosCtl::new(seed);
    let (a, b) = pair(faults, seed, &ctl);
    let (got, errors) = pump_b_to_a(a, b, 100_000).await;
    (ctl.stats(), got, errors)
}

#[tokio::test]
#[ignore = "nightly"]
async fn faults_fire_at_their_rates_through_a_conn() {
    let n = 100_000;
    let p = 0.02;
    let (stats, got, _) = observed(only(|f| f.drop = p), 101).await;
    assert!(within_3_sigma(stats.drop, n, p), "drop {}", stats.drop);
    assert_eq!(got.len() as u64, n - stats.drop);

    let (stats, got, _) = observed(only(|f| f.dup = p), 102).await;
    assert!(within_3_sigma(stats.dup, n, p), "dup {}", stats.dup);
    assert_eq!(got.len() as u64, n + stats.dup);

    let (stats, got, errors) = observed(only(|f| f.truncate = p), 103).await;
    assert!(
        within_3_sigma(stats.truncate, n, p),
        "truncate {}",
        stats.truncate
    );
    assert_eq!(errors, stats.truncate);
    assert_eq!(got.len() as u64, n - errors);

    let (stats, got, _) = observed(
        only(|f| {
            f.reorder = p;
            f.reorder_depth = 4;
        }),
        104,
    )
    .await;
    assert!(
        within_3_sigma(stats.reorder, n, p),
        "reorder {}",
        stats.reorder
    );
    assert_eq!(got.len() as u64, n);
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn raw_faults_on_both_sides_never_panic_or_hang() {
    // Both ends wrapped, every fault on, a long run: whatever happens the
    // pumps end (killed or done).
    let ctl = ChaosCtl::new(5);
    let (a, b) = Conn::pair(8);
    let a = chaos_conn(a, Faults::raw(), Rng::new(5), &ctl);
    let b = chaos_conn(b, Faults::raw(), Rng::new(6), &ctl);
    let run = async {
        let _ = pump_a_to_b(a, b, 20_000).await;
    };
    h7_wire_chaos::watchdog(Duration::from_secs(3600), &ctl, run).await;
    assert!(ctl.stats().envelopes > 0);
}
