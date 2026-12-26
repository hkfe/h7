#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use bytes::Bytes;
use h7_gateway::queue::{Flush, LinkError, SendQueue};
use h7_kernel::{Address, Envelope, Kind};

fn env(n: u8) -> Envelope {
    let gw: Address = "h7://you/laptop/gateway/main".parse().unwrap();
    let me: Address = "h7://you/laptop/client/tui-1".parse().unwrap();
    Envelope::new(Kind::Event, gw, me, Bytes::from(vec![n]))
}

#[test]
fn drains_in_order() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    for n in 0..3 {
        q.push(env(n));
    }
    let mut got = Vec::new();
    assert_eq!(
        q.flush(Instant::now(), &mut |e| {
            got.push(e.payload[0]);
            Ok(())
        }),
        Flush::Drained
    );
    assert_eq!(got, vec![0, 1, 2]);
    assert!(q.is_empty());
    assert_eq!(q.sent(), 3);
}

#[test]
fn busy_stalls_and_resumes_from_the_refused_envelope() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    for n in 0..3 {
        q.push(env(n));
    }
    let t0 = Instant::now();
    let mut got = Vec::new();
    let mut calls = 0;
    let r = q.flush(t0, &mut |e| {
        calls += 1;
        if calls == 2 {
            return Err(LinkError::Busy(Duration::from_millis(1)));
        }
        got.push(e.payload[0]);
        Ok(())
    });
    assert_eq!(
        r,
        Flush::Stalled(t0 + Duration::from_millis(5)),
        "never shorter than min_pause"
    );
    assert_eq!(
        q.flush(t0 + Duration::from_millis(1), &mut |_| panic!(
            "still stalled"
        )),
        Flush::Stalled(t0 + Duration::from_millis(5))
    );
    assert_eq!(
        q.flush(t0 + Duration::from_millis(5), &mut |e| {
            got.push(e.payload[0]);
            Ok(())
        }),
        Flush::Drained
    );
    assert_eq!(got, vec![0, 1, 2], "nothing lost, nothing twice");
    assert_eq!(q.stalled_until(), None);
    assert_eq!(q.sent(), 3);
}

#[test]
fn sent_counts_only_taken_envelopes_and_resend_keeps_the_msg_id() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    q.push(env(0));
    q.push(env(1));
    let t0 = Instant::now();
    let mut ids = Vec::new();
    let mut calls = 0;
    let r = q.flush(t0, &mut |e| {
        calls += 1;
        ids.push(e.id);
        if calls == 2 {
            return Err(LinkError::Busy(Duration::ZERO));
        }
        Ok(())
    });
    assert_eq!(r, Flush::Stalled(t0 + Duration::from_millis(5)));
    assert_eq!(q.sent(), 1);
    assert_eq!(q.len(), 1);
    let r = q.flush(t0 + Duration::from_millis(5), &mut |e| {
        ids.push(e.id);
        Ok(())
    });
    assert_eq!(r, Flush::Drained);
    assert_eq!(q.sent(), 2);
    assert_eq!(ids.len(), 3);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(ids[1], ids[2], "the refused envelope is resent as-is");
}

#[test]
fn a_longer_busy_than_min_pause_is_honoured() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    q.push(env(0));
    let t0 = Instant::now();
    assert_eq!(
        q.flush(t0, &mut |_| Err(LinkError::Busy(Duration::from_millis(20)))),
        Flush::Stalled(t0 + Duration::from_millis(20))
    );
    assert_eq!(q.stalled_until(), Some(t0 + Duration::from_millis(20)));
}

#[test]
fn zero_min_pause_is_floored_so_a_zero_busy_cannot_spin() {
    let mut q = SendQueue::new(4, Duration::ZERO);
    q.push(env(0));
    let t0 = Instant::now();
    assert_eq!(
        q.flush(t0, &mut |_| Err(LinkError::Busy(Duration::ZERO))),
        Flush::Stalled(t0 + Duration::from_millis(1))
    );
    assert_eq!(
        q.flush(t0, &mut |_| panic!("must not resend at the same instant")),
        Flush::Stalled(t0 + Duration::from_millis(1))
    );
}

#[test]
fn zero_cap_has_room_for_one() {
    let mut q = SendQueue::new(0, Duration::from_millis(5));
    assert!(q.has_room());
    q.push(env(0));
    assert!(!q.has_room());
}

#[test]
fn down_mid_drain_keeps_the_rest_and_resumes_from_the_front() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    for n in 0..3 {
        q.push(env(n));
    }
    let mut calls = 0;
    assert_eq!(
        q.flush(Instant::now(), &mut |_| {
            calls += 1;
            if calls == 2 {
                Err(LinkError::Down)
            } else {
                Ok(())
            }
        }),
        Flush::Down
    );
    assert_eq!(q.len(), 2);
    assert_eq!(q.sent(), 1);
    assert_eq!(q.stalled_until(), None);
    let mut got = Vec::new();
    assert_eq!(
        q.flush(Instant::now(), &mut |e| {
            got.push(e.payload[0]);
            Ok(())
        }),
        Flush::Drained
    );
    assert_eq!(got, vec![1, 2]);
    assert_eq!(q.sent(), 3);
}

#[test]
fn down_keeps_the_queue_and_room_is_bounded() {
    let mut q = SendQueue::new(2, Duration::from_millis(5));
    q.push(env(0));
    assert!(q.has_room());
    q.push(env(1));
    assert!(!q.has_room());
    assert_eq!(
        q.flush(Instant::now(), &mut |_| Err(LinkError::Down)),
        Flush::Down
    );
    assert_eq!(q.len(), 2);
}

#[test]
fn huge_busy_does_not_panic() {
    let mut q = SendQueue::new(4, Duration::from_millis(5));
    q.push(env(0));
    let t0 = Instant::now();
    assert_eq!(
        q.flush(t0, &mut |_| Err(LinkError::Busy(Duration::MAX))),
        Flush::Stalled(t0 + Duration::from_secs(60))
    );
    assert_eq!(q.len(), 1);
}
