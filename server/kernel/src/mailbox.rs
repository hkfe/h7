//! Bounded mailboxes (spec 5: "Mailboxes are always bounded").
//!
//! ractor's mailbox is unbounded, so the bound is an admission counter per
//! address (spike report 3, 6.3 items 8 and 9): it counts letters accepted
//! and not yet finished, including the one being handled. It belongs to the
//! address, not to one incarnation: a parked incarnation that still drains
//! hands it to the next one, so the bound holds across park and wake. A
//! full counter answers busy and never grows.
//!
//! Every accepted letter holds a `Ticket`. A ticket dropped before its
//! letter was handled (the actor stopped with it queued) counts one lost
//! letter on its `Incarnation`; when the incarnation's last holder drops,
//! one `h7/actor_undelivered` notice gives the total.
#![cfg_attr(not(test), allow(dead_code))] // crate-private; some accessors only the unit tests use

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use h7_errors::codes;
use tokio::time::Instant;

use crate::Address;
use crate::notice::{Notice, NoticeSink};

/// The shortest `retry_after` a busy answer carries.
pub const MIN_RETRY: Duration = Duration::from_millis(1);
/// The longest `retry_after` a busy answer carries.
pub const MAX_RETRY: Duration = Duration::from_secs(5);

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// The admission counter of one address.
#[derive(Debug)]
pub(crate) struct Admission {
    cap: usize,
    depth: AtomicUsize,
    /// Mean handle time in nanoseconds (EWMA, weight 1/8); 0 = no sample.
    mean_ns: AtomicU64,
    epoch: Instant,
    /// When the running letter began: nanoseconds since `epoch`, plus one;
    /// 0 when no letter is running.
    running: AtomicU64,
}

impl Admission {
    pub(crate) fn new(cap: usize) -> Admission {
        Admission {
            cap: cap.max(1),
            depth: AtomicUsize::new(0),
            mean_ns: AtomicU64::new(0),
            epoch: Instant::now(),
            running: AtomicU64::new(0),
        }
    }

    pub(crate) fn cap(&self) -> usize {
        self.cap
    }

    pub(crate) fn depth(&self) -> usize {
        self.depth.load(Ordering::Acquire)
    }

    pub(crate) fn mean(&self) -> Duration {
        Duration::from_nanos(self.mean_ns.load(Ordering::Relaxed))
    }

    /// A ticket for one more letter, or `None` when the mailbox is full.
    /// A refusal never touches the depth: the count only moves from a
    /// value under the cap, so `depth` never reads over the cap because of
    /// refused senders, and a refusal never makes another sender busy.
    pub(crate) fn admit(self: &Arc<Self>, inc: &Arc<Incarnation>) -> Option<Ticket> {
        let mut depth = self.depth.load(Ordering::Acquire);
        loop {
            if depth >= self.cap {
                return None;
            }
            match self.depth.compare_exchange_weak(
                depth,
                depth + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(self.ticket(inc)),
                Err(now) => depth = now,
            }
        }
    }

    /// A ticket even when full: for a letter the gate already passed, which
    /// the router never hands back (Plan 1B decision 4). Nothing here bounds
    /// the overshoot: the router must use this only for checked letters.
    pub(crate) fn admit_over(self: &Arc<Self>, inc: &Arc<Incarnation>) -> Ticket {
        self.depth.fetch_add(1, Ordering::AcqRel);
        self.ticket(inc)
    }

    fn ticket(self: &Arc<Self>, inc: &Arc<Incarnation>) -> Ticket {
        Ticket {
            admission: Arc::clone(self),
            inc: Arc::clone(inc),
            state: State::Pending,
            began: AtomicU64::new(0),
        }
    }

    /// How long a refused sender should wait: the queue ahead of it times
    /// the mean handle time (report 6.3 item 9), but never less than the
    /// age of the letter running now (no history must not mean "retry in
    /// 1 ms" behind a long first letter), within `[MIN_RETRY, MAX_RETRY]`.
    pub(crate) fn retry_after(&self) -> Duration {
        let depth = u64::try_from(self.depth().max(1)).unwrap_or(u64::MAX);
        let queued =
            Duration::from_nanos(self.mean_ns.load(Ordering::Relaxed).saturating_mul(depth));
        queued.max(self.running_for()).clamp(MIN_RETRY, MAX_RETRY)
    }

    fn running_for(&self) -> Duration {
        let since = self.running.load(Ordering::Acquire);
        if since == 0 {
            return Duration::ZERO;
        }
        let now = nanos(self.epoch.elapsed()).saturating_add(1);
        Duration::from_nanos(now.saturating_sub(since))
    }

    /// Clears the running stamp, but only if it is still `stamp`: a parked
    /// incarnation finishing late must not clear the next one's letter.
    fn end_running(&self, stamp: u64) {
        if stamp != 0 {
            let _ = self
                .running
                .compare_exchange(stamp, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
    }

    fn record(&self, took: Duration) {
        // At least 1: 0 is the "no sample" sentinel.
        let sample = nanos(took).max(1);
        // A plain compare-exchange loop: `fetch_update` is deprecated on
        // current toolchains, and this builds the same on all of them.
        let mut old = self.mean_ns.load(Ordering::Relaxed);
        loop {
            let mean = if old == 0 {
                sample
            } else {
                old - old / 8 + sample / 8
            };
            match self.mean_ns.compare_exchange_weak(
                old,
                mean,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(now) => old = now,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Pending,
    Done,
    Released,
}

/// One accepted letter's place in its mailbox.
#[derive(Debug)]
pub(crate) struct Ticket {
    admission: Arc<Admission>,
    inc: Arc<Incarnation>,
    state: State,
    /// The running stamp this ticket's `begin` wrote; 0 before `begin`.
    began: AtomicU64,
}

impl Ticket {
    /// Its letter starts running now (the `retry_after` floor).
    pub(crate) fn begin(&self) {
        let now = nanos(self.admission.epoch.elapsed()).saturating_add(1);
        self.admission.running.store(now, Ordering::Release);
        self.began.store(now, Ordering::Relaxed);
    }

    /// The letter was handled (successfully or not) in `took`.
    pub(crate) fn done(mut self, took: Duration) {
        self.admission.record(took);
        self.state = State::Done;
    }

    /// The letter never reached the actor (the gate refused it, or it is
    /// being resent to a new incarnation): not a lost letter.
    pub(crate) fn release(mut self) {
        self.state = State::Released;
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        // Done, released or dropped mid-letter: its letter no longer runs.
        self.admission.end_running(*self.began.get_mut());
        self.admission.depth.fetch_sub(1, Ordering::AcqRel);
        if self.state == State::Pending {
            self.inc.lost.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// One incarnation of an actor, for dead-letter accounting.
pub(crate) struct Incarnation {
    addr: Address,
    lost: AtomicU64,
    notices: Arc<dyn NoticeSink>,
    /// The kernel-wide total of lost letters.
    undelivered: Arc<AtomicU64>,
}

impl Incarnation {
    pub(crate) fn new(
        addr: Address,
        notices: Arc<dyn NoticeSink>,
        undelivered: Arc<AtomicU64>,
    ) -> Incarnation {
        Incarnation {
            addr,
            lost: AtomicU64::new(0),
            notices,
            undelivered,
        }
    }

    pub(crate) fn addr(&self) -> &Address {
        &self.addr
    }

    pub(crate) fn lost(&self) -> u64 {
        self.lost.load(Ordering::Relaxed)
    }
}

impl fmt::Debug for Incarnation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Incarnation")
            .field("addr", &self.addr)
            .field("lost", &self.lost())
            .finish_non_exhaustive()
    }
}

impl Drop for Incarnation {
    fn drop(&mut self) {
        let n = *self.lost.get_mut();
        if n > 0 {
            self.undelivered.fetch_add(n, Ordering::Relaxed);
            self.notices.notice(Notice::kernel(
                codes::ACTOR_UNDELIVERED,
                self.addr.clone(),
                format!("{n} accepted message(s) were dropped when this actor stopped"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    use super::*;

    #[derive(Default)]
    struct Log(Mutex<Vec<Notice>>);

    impl NoticeSink for Log {
        fn notice(&self, n: Notice) {
            self.0.lock().unwrap().push(n);
        }
    }

    fn addr() -> Address {
        "h7://t/n/thread/1".parse().unwrap()
    }

    fn inc(log: &Arc<Log>, total: &Arc<AtomicU64>) -> Arc<Incarnation> {
        Arc::new(Incarnation::new(addr(), log.clone(), total.clone()))
    }

    #[test]
    fn admits_up_to_the_cap_then_refuses() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(2));
        let a = adm.admit(&i).unwrap();
        let b = adm.admit(&i).unwrap();
        assert!(adm.admit(&i).is_none(), "the third is refused");
        assert_eq!(adm.depth(), 2, "a refusal leaves no trace");
        a.done(Duration::from_millis(1));
        assert_eq!(adm.depth(), 1);
        assert!(adm.admit(&i).is_some());
        b.release();
    }

    #[test]
    fn zero_cap_is_raised_to_one() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let adm = Arc::new(Admission::new(0));
        assert_eq!(adm.cap(), 1);
        let _t = adm.admit(&inc(&log, &total)).unwrap();
    }

    #[test]
    fn done_and_release_are_not_lost() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(4));
        adm.admit(&i).unwrap().done(Duration::ZERO);
        adm.admit(&i).unwrap().release();
        assert_eq!(i.lost(), 0);
        drop(i);
        assert!(
            log.0.lock().unwrap().is_empty(),
            "no notice without lost letters"
        );
        assert_eq!(total.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn dropped_tickets_are_counted_and_announced_once() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(8));
        let tickets: Vec<_> = (0..3).map(|_| adm.admit(&i).unwrap()).collect();
        drop(tickets);
        assert_eq!(adm.depth(), 0, "dropped tickets free their slots");
        assert_eq!(i.lost(), 3);
        assert!(
            log.0.lock().unwrap().is_empty(),
            "the notice waits for the incarnation"
        );
        drop(i);
        let notices = log.0.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, codes::ACTOR_UNDELIVERED.as_str());
        assert!(notices[0].detail.starts_with("3 "), "{}", notices[0].detail);
        assert_eq!(total.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn the_last_holder_fires_the_notice() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(8));
        let t = adm.admit(&i).unwrap();
        assert_eq!(i.addr(), &addr());
        drop(i);
        assert!(
            log.0.lock().unwrap().is_empty(),
            "a queued ticket still holds the incarnation"
        );
        drop(t);
        let notices = log.0.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].addr, addr(), "the notice names the actor");
    }

    #[test]
    fn the_count_is_shared_across_incarnations() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let adm = Arc::new(Admission::new(2));
        let old = inc(&log, &total);
        let queued = adm.admit(&old).unwrap();
        let new = inc(&log, &total);
        let _one = adm.admit(&new).unwrap();
        assert!(
            adm.admit(&new).is_none(),
            "the parked incarnation's letter still counts"
        );
        queued.done(Duration::ZERO);
        assert!(adm.admit(&new).is_some());
    }

    #[test]
    fn retry_after_follows_depth_and_mean() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(64));
        assert_eq!(adm.retry_after(), MIN_RETRY, "no history: the floor");
        adm.admit(&i).unwrap().done(Duration::from_millis(4));
        assert_eq!(
            adm.mean(),
            Duration::from_millis(4),
            "the first sample sets the mean"
        );
        let held: Vec<_> = (0..10).map(|_| adm.admit(&i).unwrap()).collect();
        assert_eq!(adm.retry_after(), Duration::from_millis(40));
        drop(held);
        for _ in 0..200 {
            adm.admit(&i).unwrap().done(Duration::from_secs(60));
        }
        let _held: Vec<_> = (0..10).map(|_| adm.admit(&i).unwrap()).collect();
        assert_eq!(adm.retry_after(), MAX_RETRY, "clamped");
    }

    #[test]
    fn a_checked_letter_is_admitted_over_the_cap() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(1));
        let _first = adm.admit(&i).unwrap();
        assert!(adm.admit(&i).is_none());
        let over = adm.admit_over(&i);
        assert_eq!(adm.depth(), 2, "over the cap, and counted");
        over.done(Duration::ZERO);
        assert_eq!(adm.depth(), 1);
        assert!(
            adm.admit(&i).is_none(),
            "admit_over never makes room for others"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_is_at_least_the_running_letters_age() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(4));
        let t = adm.admit(&i).unwrap();
        t.begin();
        tokio::time::advance(Duration::from_millis(20)).await;
        assert_eq!(
            adm.retry_after(),
            Duration::from_millis(20),
            "no samples yet, but a long first letter"
        );
        t.done(Duration::from_millis(20));
        assert_eq!(
            adm.retry_after(),
            Duration::from_millis(20),
            "idle again: depth x mean"
        );
    }

    #[test]
    fn the_mean_moves_by_an_eighth() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(4));
        adm.admit(&i).unwrap().done(Duration::from_nanos(8_000));
        adm.admit(&i).unwrap().done(Duration::from_nanos(16_000));
        assert_eq!(adm.mean(), Duration::from_nanos(9_000));
    }

    #[test]
    fn a_zero_first_sample_still_counts_as_history() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(4));
        adm.admit(&i).unwrap().done(Duration::ZERO);
        adm.admit(&i).unwrap().done(Duration::from_nanos(8_001));
        assert_eq!(
            adm.mean(),
            Duration::from_nanos(1_001),
            "weighted, not replaced"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_finish_keeps_the_next_letters_stamp() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let adm = Arc::new(Admission::new(4));
        let old = adm.admit(&inc(&log, &total)).unwrap();
        let new = adm.admit(&inc(&log, &total)).unwrap();
        old.begin();
        // The two stamps must differ, or the late finish would match both.
        tokio::time::advance(Duration::from_millis(2)).await;
        new.begin();
        let stamp = adm.running.load(Ordering::Acquire);
        old.done(Duration::from_millis(1));
        assert_eq!(
            adm.running.load(Ordering::Acquire),
            stamp,
            "the parked incarnation's finish leaves the new letter running"
        );
        new.done(Duration::from_millis(1));
        assert_eq!(adm.running.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_ticket_dropped_mid_letter_clears_the_stamp() {
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(4));
        let t = adm.admit(&i).unwrap();
        t.begin();
        assert_ne!(adm.running.load(Ordering::Acquire), 0);
        drop(t);
        assert_eq!(adm.running.load(Ordering::Acquire), 0, "not running");
        assert_eq!(adm.retry_after(), MIN_RETRY, "no stale floor");
        assert_eq!(i.lost(), 1, "begun but not done: lost");
        assert_eq!(adm.depth(), 0);
    }

    #[test]
    fn refusals_never_raise_the_depth() {
        const CAP: usize = 4;
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(CAP));
        let held: Vec<Ticket> = (0..CAP).map(|_| adm.admit(&i).unwrap()).collect();
        let stop = Arc::new(AtomicBool::new(false));
        // Small on purpose (layer 1): a few threads refused over and over.
        let refusers: Vec<_> = (0..4)
            .map(|_| {
                let (adm, i, stop) = (adm.clone(), i.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut refused = 0u64;
                    while !stop.load(Ordering::Acquire) {
                        assert!(adm.admit(&i).is_none(), "admitted over the cap");
                        refused += 1;
                    }
                    refused
                })
            })
            .collect();
        for _ in 0..20_000 {
            assert_eq!(adm.depth(), CAP, "a refusal moved the depth");
        }
        stop.store(true, Ordering::Release);
        for t in refusers {
            t.join().unwrap();
        }
        assert_eq!(adm.depth(), CAP);
        for t in held {
            t.release();
        }
        assert_eq!(adm.depth(), 0);
    }

    #[test]
    fn racing_admits_never_exceed_the_cap() {
        const CAP: usize = 4;
        let (log, total) = (Arc::new(Log::default()), Arc::new(AtomicU64::new(0)));
        let i = inc(&log, &total);
        let adm = Arc::new(Admission::new(CAP));
        let admitted = Arc::new(AtomicUsize::new(0));
        // Small on purpose (layer 1): twice as many threads as slots.
        let threads: Vec<_> = (0..2 * CAP)
            .map(|_| {
                let (adm, i, admitted) = (adm.clone(), i.clone(), admitted.clone());
                std::thread::spawn(move || {
                    for _ in 0..1_000 {
                        if let Some(t) = adm.admit(&i) {
                            let held = admitted.fetch_add(1, Ordering::AcqRel) + 1;
                            assert!(held <= CAP, "{held} tickets held, cap {CAP}");
                            admitted.fetch_sub(1, Ordering::AcqRel);
                            t.release();
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(adm.depth(), 0);
        assert_eq!(i.lost(), 0);
    }
}
