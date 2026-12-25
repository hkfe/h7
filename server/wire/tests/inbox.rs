#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;
use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind};
use h7_wire::WireConfig;
use h7_wire::codec::busy_retry_after;
use h7_wire::inbox::{Deliver, Inbox, InboxStats, Outcome, Refused};
use tokio::time::Instant;

const A1: &str = "h7://o/a/thread/1";
const B2: &str = "h7://o/b/thread/2";

/// A mailbox with room for `cap` envelopes.
struct Mailbox {
    cap: usize,
    got: Mutex<Vec<Envelope>>,
}

impl Mailbox {
    fn new(cap: usize) -> Self {
        Mailbox {
            cap,
            got: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<Envelope> {
        std::mem::take(&mut *self.got.lock().unwrap())
    }
}

impl Deliver for Mailbox {
    fn try_deliver(&self, env: Envelope) -> Result<(), Refused> {
        let mut got = self.got.lock().unwrap();
        if got.len() >= self.cap {
            return Err(Refused {
                env,
                retry_after: Duration::from_millis(50),
            });
        }
        got.push(env);
        Ok(())
    }
}

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn msg(from: &str, to: &str, n: u8) -> Envelope {
    Envelope::new(Kind::Event, a(from), a(to), Bytes::from(vec![n]))
}

#[test]
fn delivers_and_acks() {
    let mut inbox = Inbox::new(&WireConfig::default());
    let mb = Mailbox::new(8);
    let e = msg(A1, B2, 1);
    let (reply, out) = inbox.receive(e.clone(), &mb, Instant::now());
    assert_eq!(out, Outcome::Delivered);
    assert_eq!(reply.kind, Kind::Ack);
    assert_eq!(reply.cause, Some(e.id));
    assert_eq!(mb.take(), vec![e]);
}

#[test]
fn duplicate_is_acked_but_not_delivered() {
    let mut inbox = Inbox::new(&WireConfig::default());
    let mb = Mailbox::new(8);
    let e = msg(A1, B2, 1);
    inbox.receive(e.clone(), &mb, Instant::now());
    let (reply, out) = inbox.receive(e.clone(), &mb, Instant::now());
    assert_eq!(out, Outcome::Duplicate);
    assert_eq!(reply.kind, Kind::Ack);
    assert_eq!(reply.cause, Some(e.id));
    assert_eq!(mb.take().len(), 1);
    assert_eq!(inbox.stats().duplicates, 1);
}

#[test]
fn full_mailbox_answers_busy_and_blocks_only_that_lane() {
    let mut inbox = Inbox::new(&WireConfig::default());
    let mb = Mailbox::new(0);
    let now = Instant::now();
    let first = msg(A1, B2, 1);
    let (reply, out) = inbox.receive(first.clone(), &mb, now);
    assert_eq!(out, Outcome::Refused);
    assert_eq!(reply.kind, Kind::Busy);
    assert_eq!(reply.cause, Some(first.id));
    assert_eq!(busy_retry_after(&reply).unwrap(), Duration::from_millis(50));

    // Room frees up, but the lane is blocked on `first`: a later message must wait.
    let mb = Mailbox::new(8);
    let second = msg(A1, B2, 2);
    let (reply, out) = inbox.receive(second.clone(), &mb, now);
    assert_eq!((reply.kind, out), (Kind::Busy, Outcome::Refused));
    assert_eq!(busy_retry_after(&reply).unwrap(), Duration::from_millis(50));
    assert!(mb.take().is_empty());

    // Another lane is not blocked.
    let other = msg("h7://o/a/thread/9", B2, 3);
    assert_eq!(inbox.receive(other, &mb, now).1, Outcome::Delivered);
    mb.take();

    // The refused id comes back first and unblocks the lane, in order.
    assert_eq!(inbox.receive(first.clone(), &mb, now).1, Outcome::Delivered);
    assert_eq!(
        inbox.receive(second.clone(), &mb, now).1,
        Outcome::Delivered
    );
    assert_eq!(mb.take(), vec![first, second]);
    assert_eq!(
        inbox.stats(),
        InboxStats {
            delivered: 3,
            duplicates: 0,
            refused: 2,
        }
    );
}

#[test]
fn a_refused_id_is_not_remembered_as_seen() {
    let mut inbox = Inbox::new(&WireConfig::default());
    let e = msg(A1, B2, 1);
    inbox.receive(e.clone(), &Mailbox::new(0), Instant::now());
    let mb = Mailbox::new(1);
    assert_eq!(
        inbox.receive(e.clone(), &mb, Instant::now()).1,
        Outcome::Delivered
    );
    assert_eq!(mb.take(), vec![e]);
}

#[test]
fn a_block_expires_after_the_ttl() {
    let cfg = WireConfig {
        lane_block_ttl: Duration::from_secs(30),
        ..WireConfig::default()
    };
    let mut inbox = Inbox::new(&cfg);
    let t0 = Instant::now();
    let lost = msg(A1, B2, 1);
    inbox.receive(lost, &Mailbox::new(0), t0);
    let next = msg(A1, B2, 2);
    let mb = Mailbox::new(8);
    let early = t0 + Duration::from_secs(29);
    let late = t0 + Duration::from_secs(31);
    assert_eq!(inbox.receive(next.clone(), &mb, early).1, Outcome::Refused);
    assert_eq!(inbox.receive(next.clone(), &mb, late).1, Outcome::Delivered);
    assert_eq!(mb.take(), vec![next]);
}

#[test]
fn a_sender_that_ignores_busy_overruns() {
    let cfg = WireConfig {
        peer_window_limit: 3,
        ..WireConfig::default()
    };
    let mut inbox = Inbox::new(&cfg);
    let full = Mailbox::new(0);
    let now = Instant::now();
    let head = msg(A1, B2, 0);
    assert_eq!(inbox.receive(head.clone(), &full, now).1, Outcome::Refused);
    for n in 1..=3 {
        let out = inbox.receive(msg(A1, B2, n), &full, now).1;
        assert_eq!(out, Outcome::Refused);
    }
    // The refused head coming back resets the count, as an honest sender's resend does.
    assert_eq!(inbox.receive(head, &full, now).1, Outcome::Refused);
    for n in 4..=6 {
        let out = inbox.receive(msg(A1, B2, n), &full, now).1;
        assert_eq!(out, Outcome::Refused);
    }
    let over = msg(A1, B2, 7);
    assert_eq!(inbox.receive(over, &full, now).1, Outcome::Overrun);
}

#[test]
fn too_many_blocked_lanes_overrun() {
    let cfg = WireConfig {
        max_blocked_lanes: 2,
        ..WireConfig::default()
    };
    let mut inbox = Inbox::new(&cfg);
    let full = Mailbox::new(0);
    let now = Instant::now();
    let lane = |n: u8| msg(&format!("h7://o/a/thread/{n}"), B2, 0);
    assert_eq!(inbox.receive(lane(1), &full, now).1, Outcome::Refused);
    assert_eq!(inbox.receive(lane(2), &full, now).1, Outcome::Refused);
    assert_eq!(inbox.receive(lane(3), &full, now).1, Outcome::Overrun);
}
