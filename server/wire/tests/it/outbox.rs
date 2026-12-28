#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use bytes::Bytes;
use h7_kernel::{Address, Envelope, Kind, MsgId};
use h7_wire::WireConfig;
use h7_wire::outbox::Outbox;
use tokio::time::Instant;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn msg(from: &str, n: u8) -> Envelope {
    Envelope::new(
        Kind::Event,
        a(from),
        a("h7://o/b/thread/2"),
        Bytes::from(vec![n]),
    )
}

fn cfg(window: usize) -> WireConfig {
    WireConfig {
        lane_window: window,
        ..WireConfig::default()
    }
}

fn ids(v: &[Envelope]) -> Vec<MsgId> {
    v.iter().map(|e| e.id).collect()
}

#[test]
fn sends_up_to_the_window_then_waits_for_acks() {
    let mut o = Outbox::new(&cfg(2));
    let m: Vec<Envelope> = (0..4).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let now = Instant::now();
    assert_eq!(ids(&o.poll_send(now)), ids(&m[..2]));
    assert!(o.poll_send(now).is_empty(), "no credit left");
    o.on_ack(m[0].id);
    assert_eq!(ids(&o.poll_send(now)), ids(&m[2..3]));
    assert_eq!(o.pending(), 3);
}

#[test]
fn lanes_have_separate_credit() {
    let mut o = Outbox::new(&cfg(1));
    let x = msg("h7://o/a/thread/1", 1);
    let y = msg("h7://o/a/thread/9", 2);
    o.push(x.clone());
    o.push(y.clone());
    let mut sent = ids(&o.poll_send(Instant::now()));
    sent.sort();
    let mut want = vec![x.id, y.id];
    want.sort();
    assert_eq!(sent, want);
    assert_eq!(o.inflight(&x.from, &x.to), 1);
    assert_eq!(o.inflight(&y.from, &y.to), 1);
    o.push(msg("h7://o/a/thread/1", 3));
    assert!(
        o.poll_send(Instant::now()).is_empty(),
        "x's lane is out of credit"
    );
    assert_eq!(o.inflight(&x.from, &x.to), 1);
}

#[test]
fn no_timer_resends_only_a_reset_does() {
    let mut o = Outbox::new(&cfg(4));
    let e = msg("h7://o/a/thread/1", 1);
    o.push(e.clone());
    let t0 = Instant::now();
    assert_eq!(o.poll_send(t0).len(), 1);
    assert_eq!(
        o.next_deadline(),
        None,
        "ordered, reliable connections need no retransmit timer"
    );
    assert!(o.poll_send(t0 + Duration::from_secs(3600)).is_empty());
    assert_eq!(o.oldest_unacked(), Some(t0));
    o.reset();
    let t1 = t0 + Duration::from_secs(1);
    assert_eq!(ids(&o.poll_send(t1)), vec![e.id]);
    assert_eq!(o.oldest_unacked(), Some(t1));
    o.on_ack(e.id);
    assert_eq!(o.oldest_unacked(), None);
    assert_eq!(o.pending(), 0);
}

#[test]
fn lanes_are_dropped_once_empty() {
    let mut o = Outbox::new(&cfg(8));
    let e = msg("h7://o/a/thread/1", 1);
    o.push(e.clone());
    let t0 = Instant::now();
    o.poll_send(t0);
    o.on_busy(e.id, Duration::from_millis(10), t0);
    o.on_ack(e.id); // a late ack empties the lane while it is paused
    assert_eq!(o.lanes(), 1, "kept while paused");
    assert!(o.poll_send(t0 + Duration::from_millis(10)).is_empty());
    assert_eq!(
        o.lanes(),
        0,
        "an emptied lane is dropped once its pause ends"
    );
    assert_eq!(o.pending(), 0);
}

#[test]
fn busy_pauses_the_lane_and_resends_in_order() {
    let mut o = Outbox::new(&cfg(8));
    let m: Vec<Envelope> = (0..3).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    o.poll_send(t0);
    o.on_ack(m[0].id);
    o.on_busy(m[1].id, Duration::from_millis(300), t0);
    let later = msg("h7://o/a/thread/1", 9);
    o.push(later.clone());
    assert!(
        o.poll_send(t0 + Duration::from_millis(299)).is_empty(),
        "lane paused"
    );
    assert_eq!(o.next_deadline(), Some(t0 + Duration::from_millis(300)));
    let resent = o.poll_send(t0 + Duration::from_millis(300));
    assert_eq!(ids(&resent), vec![m[1].id, m[2].id, later.id]);
}

#[test]
fn busy_retry_after_is_clamped() {
    let c = WireConfig {
        max_retry_after: Duration::from_secs(1),
        ..cfg(8)
    };
    let mut o = Outbox::new(&c);
    let e = msg("h7://o/a/thread/1", 1);
    o.push(e.clone());
    let t0 = Instant::now();
    o.poll_send(t0);
    o.on_busy(e.id, Duration::from_secs(3600), t0);
    assert_eq!(o.next_deadline(), Some(t0 + Duration::from_secs(1)));
}

#[test]
fn reset_makes_every_unacked_envelope_due_in_order() {
    let mut o = Outbox::new(&cfg(8));
    let m: Vec<Envelope> = (0..3).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    o.poll_send(t0);
    o.on_ack(m[1].id);
    o.on_busy(m[2].id, Duration::from_secs(10), t0);
    o.reset();
    assert_eq!(ids(&o.poll_send(t0)), vec![m[0].id, m[2].id]);
}

#[test]
fn unknown_acks_and_busies_are_ignored() {
    let mut o = Outbox::new(&cfg(8));
    o.on_ack(MsgId::generate());
    o.on_busy(MsgId::generate(), Duration::from_secs(1), Instant::now());
    assert_eq!(o.pending(), 0);
    assert_eq!(o.next_deadline(), None);
}

#[test]
fn control_kinds_are_never_queued() {
    let mut o = Outbox::new(&cfg(8));
    for kind in [Kind::Ack, Kind::Busy] {
        o.push(Envelope::new(
            kind,
            a("h7://o/a/thread/1"),
            a("h7://o/b/thread/2"),
            Bytes::new(),
        ));
    }
    assert_eq!(o.pending(), 0);
    assert!(o.poll_send(Instant::now()).is_empty());
    assert_eq!(o.oldest_unacked(), None);
    assert_eq!(o.lanes(), 0);
}

#[test]
fn a_duplicate_id_on_another_lane_is_dropped() {
    let mut o = Outbox::new(&cfg(8));
    let x = msg("h7://o/a/thread/1", 1);
    let mut y = msg("h7://o/a/thread/9", 2);
    y.id = x.id;
    o.push(x.clone());
    o.push(y);
    assert_eq!(o.pending(), 1);
    let t0 = Instant::now();
    assert_eq!(ids(&o.poll_send(t0)), vec![x.id]);
    o.on_ack(x.id);
    assert_eq!(o.pending(), 0);
    assert_eq!(o.oldest_unacked(), None, "no orphan left in flight");
    assert_eq!(o.lanes(), 0);
}

#[test]
fn an_ack_for_an_unsent_envelope_is_ignored() {
    let mut o = Outbox::new(&cfg(1));
    let m: Vec<Envelope> = (0..2).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    assert_eq!(ids(&o.poll_send(t0)), ids(&m[..1]));
    o.on_ack(m[1].id); // still waiting, never sent
    assert_eq!(o.pending(), 2);
    o.on_ack(m[0].id);
    assert_eq!(ids(&o.poll_send(t0)), ids(&m[1..]));
    o.on_ack(m[1].id);
    assert_eq!(o.pending(), 0);
    assert_eq!(o.lanes(), 0);
}

#[test]
fn busy_behind_an_unacked_envelope_resends_only_from_the_refused_one() {
    let mut o = Outbox::new(&cfg(8));
    let m: Vec<Envelope> = (0..3).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    assert_eq!(o.poll_send(t0).len(), 3);
    o.on_busy(m[1].id, Duration::from_millis(100), t0);
    assert_eq!(o.oldest_unacked(), Some(t0), "m0 stays stamped");
    let resent = o.poll_send(t0 + Duration::from_millis(100));
    assert_eq!(ids(&resent), ids(&m[1..]));
    assert_eq!(o.oldest_unacked(), Some(t0));
    assert_eq!(o.pending(), 3);
}

/// A busy for a copy that was resent since is stale: the newer copy's
/// answer is still to come on the ordered connection, so the lane is not
/// paused and nothing is written again. Each extra copy would be one more
/// refusal against the peer's busy budget.
#[test]
fn a_busy_for_a_resent_copy_is_ignored() {
    let mut o = Outbox::new(&cfg(8));
    let m: Vec<Envelope> = (0..3).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    assert_eq!(o.poll_send(t0).len(), 3);
    // The head's busy comes first and every copy is written again.
    o.on_busy(m[0].id, Duration::from_millis(1), t0);
    let t1 = t0 + Duration::from_millis(1);
    assert_eq!(ids(&o.poll_send(t1)), ids(&m));
    // The first copies' busies for the followers arrive after the resend.
    o.on_busy(m[1].id, Duration::from_millis(1), t1);
    o.on_busy(m[2].id, Duration::from_millis(1), t1);
    assert_eq!(o.next_deadline(), None, "no pause");
    assert!(o.poll_send(t1 + Duration::from_millis(5)).is_empty());
    // The second copy's busy is current again.
    o.on_busy(m[1].id, Duration::from_millis(1), t1);
    assert_eq!(
        ids(&o.poll_send(t1 + Duration::from_millis(1))),
        ids(&m[1..])
    );
}

/// A sender starts a new envelope only while it stays less than half the
/// dedupe window (rounded up) past its oldest unacked one, across all its
/// lanes; other senders are not held back (hkfe/h7#1252).
#[test]
fn a_sender_stays_within_half_the_dedupe_window_of_its_oldest_unacked() {
    let c = WireConfig {
        dedupe_window: 4,
        ..cfg(8)
    };
    let mut o = Outbox::new(&c);
    let m: Vec<Envelope> = (0..4).map(|n| msg("h7://o/a/thread/1", n)).collect();
    for e in &m {
        o.push(e.clone());
    }
    let t0 = Instant::now();
    assert_eq!(ids(&o.poll_send(t0)), ids(&m[..2]));
    o.on_ack(m[1].id);
    assert!(o.poll_send(t0).is_empty(), "m0 is still unacked");
    let other = msg("h7://o/c/thread/1", 9);
    o.push(other.clone());
    assert_eq!(ids(&o.poll_send(t0)), vec![other.id]);
    o.on_ack(m[0].id);
    assert_eq!(ids(&o.poll_send(t0)), ids(&m[2..]));
}
