#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_wire_chaos::{ChaosCtl, ChaosIo, Fault, IoFaults, Rng};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

fn data(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

fn only(f: impl FnOnce(&mut IoFaults)) -> IoFaults {
    let mut faults = IoFaults::none();
    f(&mut faults);
    faults
}

#[tokio::test]
#[ignore = "nightly"]
async fn no_faults_is_transparent() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(4096);
    let mut a = ChaosIo::new(a, IoFaults::none(), Rng::new(1), &ctl);
    let sent = data(100_000);
    let want = sent.clone();
    let writer = tokio::spawn(async move {
        a.write_all(&sent).await.unwrap();
        a.shutdown().await.unwrap();
        a
    });
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, want);
    let _a = writer.await.unwrap();
    assert!(ctl.events().is_empty());
}

#[tokio::test]
#[ignore = "nightly"]
async fn split_writes_and_reads_still_move_every_byte_in_order() {
    let ctl = ChaosCtl::new(1);
    let (a, b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.split = 1.0), Rng::new(1), &ctl);
    let mut b = ChaosIo::new(b, only(|f| f.split = 0.5), Rng::new(2), &ctl);
    let sent = data(100_000);
    let want = sent.clone();
    let writer = tokio::spawn(async move {
        a.write_all(&sent).await.unwrap();
        a.shutdown().await.unwrap();
        a
    });
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, want);
    let _a = writer.await.unwrap();
    assert!(ctl.stats().split > 10);
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_split_write_is_short() {
    let ctl = ChaosCtl::new(1);
    let (a, _b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.split = 1.0), Rng::new(1), &ctl);
    for _ in 0..100 {
        let n = a.write(&[1u8; 64]).await.unwrap();
        assert!((1..64).contains(&n), "{n}");
    }
}

#[tokio::test]
#[ignore = "nightly"]
async fn truncate_cuts_a_write_then_the_peer_sees_end_of_stream() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.truncate = 1.0), Rng::new(1), &ctl);
    let frame = data(1000);
    let n = a.write(&frame).await.unwrap();
    assert!(n < frame.len());
    assert!(a.is_killed());
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, frame[..n]);
    assert_eq!(
        a.write(&frame).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionAborted
    );
    assert_eq!(ctl.stats().truncate, 1);
}

#[tokio::test]
#[ignore = "nightly"]
async fn write_all_over_a_truncating_stream_fails_instead_of_hanging() {
    let ctl = ChaosCtl::new(1);
    let (a, _b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.truncate = 1.0), Rng::new(1), &ctl);
    let err = a.write_all(&data(1000)).await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionAborted);
}

#[tokio::test]
#[ignore = "nightly"]
async fn kill_fails_both_directions_here_and_ends_the_peer() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(4096);
    let mut a = ChaosIo::new(a, IoFaults::none(), Rng::new(1), &ctl);
    a.write_all(b"hello").await.unwrap();
    ctl.kill_all();
    assert!(a.is_killed());
    let mut buf = [0u8; 8];
    assert_eq!(
        a.read(&mut buf).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionAborted
    );
    assert!(a.write(b"x").await.is_err());
    assert!(a.flush().await.is_err());
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"hello");
    assert!(b.write_all(b"late").await.is_err());
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn kill_wakes_a_parked_reader() {
    let ctl = ChaosCtl::new(1);
    let (a, _b) = duplex(4096);
    let mut a = ChaosIo::new(a, IoFaults::none(), Rng::new(1), &ctl);
    let reader = tokio::spawn(async move {
        let mut buf = [0u8; 8];
        a.read(&mut buf).await
    });
    tokio::task::yield_now().await;
    ctl.kill_all();
    // Paused clock: a missed wake fails at once, in no real time.
    let got = tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .unwrap()
        .unwrap();
    assert!(got.is_err());
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn kill_wakes_a_writer_blocked_on_a_full_pipe() {
    let ctl = ChaosCtl::new(1);
    let (a, _b) = duplex(16);
    let mut a = ChaosIo::new(a, IoFaults::none(), Rng::new(1), &ctl);
    let writer = tokio::spawn(async move { a.write_all(&data(1000)).await });
    tokio::task::yield_now().await;
    ctl.kill_all();
    // Paused clock: a missed wake fails at once, in no real time.
    let got = tokio::time::timeout(Duration::from_secs(5), writer)
        .await
        .unwrap()
        .unwrap();
    assert!(got.is_err());
}

#[tokio::test]
#[ignore = "nightly"]
async fn a_kill_fault_fails_the_op() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.kill = 1.0), Rng::new(1), &ctl);
    assert!(a.write(b"x").await.is_err());
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert!(got.is_empty());
    assert_eq!(ctl.events()[0].fault, Some(Fault::Kill));
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn stalls_take_virtual_time() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(1 << 20);
    let faults = only(|f| {
        f.stall = 1.0;
        f.max_stall = Duration::from_millis(100);
    });
    let mut a = ChaosIo::new(a, faults, Rng::new(1), &ctl);
    let start = tokio::time::Instant::now();
    for _ in 0..100 {
        a.write_all(b"0123456789").await.unwrap();
    }
    let took = start.elapsed();
    assert!(
        took > Duration::from_secs(2) && took < Duration::from_secs(8),
        "{took:?}"
    );
    let mut buf = vec![0u8; 1000];
    b.read_exact(&mut buf).await.unwrap();
}

#[tokio::test]
#[ignore = "nightly"]
async fn heal_stops_io_faults() {
    let ctl = ChaosCtl::new(1);
    let (a, mut b) = duplex(4096);
    let mut a = ChaosIo::new(a, only(|f| f.truncate = 1.0), Rng::new(1), &ctl);
    ctl.heal();
    a.write_all(&data(1000)).await.unwrap();
    a.shutdown().await.unwrap();
    let mut got = Vec::new();
    b.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, data(1000));
}

#[tokio::test(start_paused = true)]
#[ignore = "nightly"]
async fn the_same_seed_cuts_the_same_bytes() {
    let run = |seed| async move {
        let ctl = ChaosCtl::new(seed);
        let (a, mut b) = duplex(1 << 20);
        let mut a = ChaosIo::new(a, IoFaults::realistic(), Rng::new(seed), &ctl);
        let mut sizes = Vec::new();
        for _ in 0..2000 {
            match a.write(&[7u8; 300]).await {
                Ok(n) => sizes.push(n),
                Err(_) => break,
            }
        }
        drop(a);
        let mut got = Vec::new();
        b.read_to_end(&mut got).await.unwrap();
        (sizes, got.len())
    };
    let one = run(8).await;
    assert_eq!(one, run(8).await);
    assert_eq!(one.0.iter().sum::<usize>(), one.1);
}
