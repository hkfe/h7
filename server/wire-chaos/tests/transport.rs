#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use common::{env, num};
use h7_wire::transport::mem::MemTransport;
use h7_wire::{Transport, WireError};
use h7_wire_chaos::{ChaosCtl, ChaosTransport, Fault, Faults, Rng};

fn chaos(ctl: &ChaosCtl, seed: u64) -> (MemTransport, ChaosTransport) {
    let mem = MemTransport::new(64);
    let t = ChaosTransport::new(Arc::new(mem.clone()), ctl, Rng::new(seed));
    (mem, t)
}

#[tokio::test]
#[ignore = "nightly"]
async fn it_keeps_the_inner_scheme_and_endpoints() {
    let ctl = ChaosCtl::new(1);
    let (_mem, t) = chaos(&ctl, 1);
    assert_eq!(t.scheme(), "mem");
    let l = t.listen("node-b").await.unwrap();
    assert_eq!(l.local_endpoint(), "mem:node-b");
    assert_eq!(
        t.dial("nobody").await.err().unwrap().code(),
        "h7/wire_no_route"
    );
}

#[tokio::test]
#[ignore = "nightly"]
async fn no_faults_is_transparent_both_ways_for_10k_envelopes() {
    let ctl = ChaosCtl::new(1);
    let (mem, t) = chaos(&ctl, 1);
    // Chaos on the dialing side, plain listener.
    let mut l = mem.listen("b").await.unwrap();
    let mut d = t.dial("b").await.unwrap();
    let mut acc = l.accept().await.unwrap();
    assert_eq!(d.info.transport, "mem");
    let sender = tokio::spawn(async move {
        for i in 0..10_000 {
            d.tx.send(env(i)).await.unwrap();
        }
        d
    });
    for i in 0..10_000 {
        assert_eq!(num(&acc.rx.recv().await.unwrap().unwrap()), i);
    }
    let mut d = sender.await.unwrap();
    // And back.
    let sender = tokio::spawn(async move {
        for i in 0..10_000 {
            acc.tx.send(env(i)).await.unwrap();
        }
        acc.tx.close().await.unwrap();
        acc
    });
    for i in 0..10_000 {
        assert_eq!(num(&d.rx.recv().await.unwrap().unwrap()), i);
    }
    assert!(d.rx.recv().await.unwrap().is_none());
    let _acc = sender.await.unwrap();
    assert_eq!(ctl.stats().envelopes, 20_000);
}

#[tokio::test]
#[ignore = "nightly"]
async fn accepted_conns_are_wrapped_too() {
    let ctl = ChaosCtl::new(1);
    ctl.set_faults(Faults {
        dup: 1.0,
        kill_after_violation: false,
        ..Faults::none()
    });
    let (mem, t) = chaos(&ctl, 1);
    let mut l = t.listen("b").await.unwrap();
    let mut d = mem.dial("b").await.unwrap();
    let mut acc = l.accept().await.unwrap();
    d.tx.send(env(0)).await.unwrap();
    assert_eq!(num(&acc.rx.recv().await.unwrap().unwrap()), 0);
    assert_eq!(num(&acc.rx.recv().await.unwrap().unwrap()), 0);
    assert_eq!(ctl.stats().dup, 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn new_conns_take_the_current_faults_and_heal_clears_them() {
    let ctl = ChaosCtl::new(1);
    let (_mem, t) = chaos(&ctl, 1);
    let mut l = t.listen("b").await.unwrap();
    ctl.set_faults(Faults::realistic());
    let _d = t.dial("b").await.unwrap();
    let _a = l.accept().await.unwrap();
    assert_eq!(ctl.faults(), Faults::realistic());
    ctl.heal();
    assert_eq!(ctl.faults(), Faults::none());
}

#[tokio::test]
#[ignore = "nightly"]
async fn kill_all_kills_every_conn_and_a_redial_works() {
    let ctl = ChaosCtl::new(1);
    let (_mem, t) = chaos(&ctl, 1);
    let mut l = t.listen("b").await.unwrap();
    let mut d1 = t.dial("b").await.unwrap();
    let mut a1 = l.accept().await.unwrap();
    let mut d2 = t.dial("b").await.unwrap();
    let mut a2 = l.accept().await.unwrap();
    ctl.kill_all();
    for c in [&mut d1, &mut a1, &mut d2, &mut a2] {
        assert!(matches!(c.tx.send(env(0)).await, Err(WireError::Closed)));
        assert!(matches!(c.rx.recv().await, Err(WireError::Closed)));
    }
    // dial-side and accept-side wrappers of each pair: 4 kills.
    let kills = ctl
        .events()
        .iter()
        .filter(|e| e.fault == Some(Fault::Kill))
        .count();
    assert_eq!(kills, 4);
    let mut d3 = t.dial("b").await.unwrap();
    let mut a3 = l.accept().await.unwrap();
    d3.tx.send(env(7)).await.unwrap();
    assert_eq!(num(&a3.rx.recv().await.unwrap().unwrap()), 7);
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_partition_fails_dials_until_healed() {
    let ctl = ChaosCtl::new(1);
    let (_mem, t) = chaos(&ctl, 1);
    let mut l = t.listen("b").await.unwrap();
    ctl.partition(true);
    let err = t.dial("b").await.err().unwrap();
    assert_eq!(err.code(), "h7/wire_io");
    ctl.partition(false);
    let mut d = t.dial("b").await.unwrap();
    let mut a = l.accept().await.unwrap();
    d.tx.send(env(1)).await.unwrap();
    assert_eq!(num(&a.rx.recv().await.unwrap().unwrap()), 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_partition_drops_inbound_conns_at_accept() {
    let ctl = ChaosCtl::new(1);
    let (mem, t) = chaos(&ctl, 1);
    let mut l = t.listen("b").await.unwrap();
    ctl.partition(true);
    let mut lost = mem.dial("b").await.unwrap();
    let accept = tokio::spawn(async move {
        let c = l.accept().await;
        (l, c.map(|c| c.info.remote))
    });
    // The accept drops the conn made during the partition.
    assert!(lost.rx.recv().await.unwrap().is_none());
    ctl.partition(false);
    let _ok = mem.dial("b").await.unwrap();
    let (_l, got) = accept.await.unwrap();
    assert!(got.unwrap().starts_with("mem:dialer-"));
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn the_same_seed_gives_each_conn_the_same_faults() {
    let run = |seed| async move {
        let ctl = ChaosCtl::new(seed);
        ctl.set_faults(Faults {
            kill_after_violation: false,
            ..Faults::raw()
        });
        let (mem, t) = chaos(&ctl, seed);
        let mut l = mem.listen("b").await.unwrap();
        for _ in 0..3 {
            let mut d = t.dial("b").await.unwrap();
            let mut a = l.accept().await.unwrap();
            for i in 0..200 {
                if d.tx.send(env(i)).await.is_err() {
                    break;
                }
                while let Ok(Ok(Some(_))) =
                    tokio::time::timeout(std::time::Duration::ZERO, a.rx.recv()).await
                {
                }
            }
        }
        ctl.events()
            .into_iter()
            .map(|e| (e.conn, e.dir, e.id, e.fault))
            .collect::<Vec<_>>()
    };
    let one = run(31).await;
    assert_eq!(one, run(31).await);
}
