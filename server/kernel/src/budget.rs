//! The restart budget (spec 7.4, spike report 3 and 7 #8).
//!
//! A failing actor restarts in place, up to `limit` times within `window`;
//! past that its address is held (sends answer busy with the time left):
//! for `holds[0]` the first time, `holds[1]` the next time in a row, and so
//! on. Past the last hold it is held until `Kernel::revive` when
//! `then_revive` is set (spec 7.4 plugins: "then park"), else the last hold
//! repeats. A streak ends after `window` with no failure, counted from the
//! end of the last hold. The history lives here, keyed by address, not in
//! the actor: an incarnation woken after a park or a failure inherits it,
//! so a poison actor cannot reset its budget by dying (the kameo fix,
//! review item I2). Functions take `now` so tests control time; `now` is
//! tokio's clock, so a paused test clock drives windows and holds.
#![cfg_attr(not(test), allow(dead_code))] // crate-private; some accessors only the unit tests use

use std::collections::VecDeque;
use std::time::Duration;

use dashmap::DashMap;
use tokio::time::Instant;

use crate::Address;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartPolicy {
    /// Restarts in place allowed inside `window` (0: every failure holds).
    pub limit: usize,
    /// How long a failure counts; also the quiet time that ends a streak.
    pub window: Duration,
    /// The hold for the first, second, ... time in a row past the budget.
    pub holds: Vec<Duration>,
    /// Past the last hold: held until `Kernel::revive` (true), or the last
    /// hold repeats (false). An empty `holds` with `false` holds for
    /// `MIN_HOLD`.
    pub then_revive: bool,
}

/// The shortest hold: a zero (or missing) hold would leave the address
/// "cold" with nothing to wait out, so the budget would never throttle.
pub const MIN_HOLD: Duration = Duration::from_secs(1);

impl RestartPolicy {
    /// `limit` restarts in place within `window`, then held `hold` each time.
    pub fn new(limit: usize, window: Duration, hold: Duration) -> RestartPolicy {
        RestartPolicy {
            limit,
            window,
            holds: vec![hold],
            then_revive: false,
        }
    }

    /// Spec 7.4: "back off 30 s, 2 min, 10 min, then park"; `/plugin reload`
    /// and `/plugin log` revive it (`Kernel::revive`).
    pub fn plugin() -> RestartPolicy {
        RestartPolicy {
            limit: 0,
            window: Duration::from_secs(600),
            holds: vec![
                Duration::from_secs(30),
                Duration::from_secs(120),
                Duration::from_secs(600),
            ],
            then_revive: true,
        }
    }

    /// The hold for the `streak`-th time in a row (from 0); `None` = until
    /// revived. Never shorter than `MIN_HOLD`.
    pub fn hold(&self, streak: usize) -> Option<Duration> {
        let hold = match self.holds.get(streak) {
            Some(hold) => *hold,
            None if self.then_revive => return None,
            None => self.holds.last().copied().unwrap_or(MIN_HOLD),
        };
        Some(hold.max(MIN_HOLD))
    }
}

impl Default for RestartPolicy {
    fn default() -> Self {
        RestartPolicy::new(3, Duration::from_secs(10), Duration::from_secs(10))
    }
}

/// What is left of a hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    For(Duration),
    UntilRevived,
}

impl Hold {
    /// The time left; `None` when held until `Kernel::revive`.
    pub fn left(self) -> Option<Duration> {
        match self {
            Hold::For(left) => Some(left),
            Hold::UntilRevived => None,
        }
    }
}

/// What one failure costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Charge {
    /// Restart; this is restart number `used` in the window.
    Restart { used: usize },
    /// Past the budget: held until `until` (`None`: until revived).
    Cold { until: Option<Instant> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Until {
    At(Instant),
    Revive,
}

#[derive(Debug)]
struct Health {
    restarts: VecDeque<Instant>,
    hold: Option<Until>,
    /// Holds in a row.
    streak: usize,
    /// The last failure or the end of the last hold, whichever is later.
    quiet_since: Instant,
    /// The policy's window when last charged (for pruning without a policy).
    window: Duration,
}

impl Health {
    fn stale(&self, now: Instant) -> bool {
        match self.hold {
            Some(Until::Revive) => false,
            Some(Until::At(until)) if until > now => false,
            Some(Until::At(until)) => {
                now.saturating_duration_since(self.quiet_since.max(until)) >= self.window
            }
            None => now.saturating_duration_since(self.quiet_since) >= self.window,
        }
    }
}

/// Restart history per address. Only addresses that failed have an entry.
#[derive(Debug, Default)]
pub(crate) struct Budgets {
    health: DashMap<Address, Health>,
}

impl Budgets {
    pub(crate) fn new() -> Budgets {
        Budgets::default()
    }

    /// Records one failure of `addr` at `now` under `policy`.
    pub(crate) fn charge(&self, addr: &Address, policy: &RestartPolicy, now: Instant) -> Charge {
        let mut h = self.health.entry(addr.clone()).or_insert_with(|| Health {
            restarts: VecDeque::new(),
            hold: None,
            streak: 0,
            quiet_since: now,
            window: policy.window,
        });
        h.window = policy.window;
        match h.hold {
            Some(Until::Revive) => return Charge::Cold { until: None },
            Some(Until::At(until)) if until > now => return Charge::Cold { until: Some(until) },
            Some(Until::At(until)) => {
                h.hold = None;
                h.quiet_since = h.quiet_since.max(until);
            }
            None => {}
        }
        if now.saturating_duration_since(h.quiet_since) >= policy.window {
            h.streak = 0;
        }
        h.quiet_since = now;
        h.restarts
            .retain(|at| now.saturating_duration_since(*at) < policy.window);
        h.restarts.push_back(now);
        if h.restarts.len() > policy.limit {
            h.restarts.clear();
            // A hold too long to represent fails closed: held until revived.
            let until = policy
                .hold(h.streak)
                .and_then(|d| now.checked_add(d))
                .map_or(Until::Revive, Until::At);
            h.streak = h.streak.saturating_add(1);
            h.hold = Some(until);
            return Charge::Cold {
                until: match until {
                    Until::At(at) => Some(at),
                    Until::Revive => None,
                },
            };
        }
        Charge::Restart {
            used: h.restarts.len(),
        }
    }

    /// The hold left on `addr`, if any. An expired hold is cleared (the
    /// streak is kept until a quiet window passes).
    pub(crate) fn cold(&self, addr: &Address, now: Instant) -> Option<Hold> {
        // The guard is a temporary: dropped before get_mut below. Between the
        // two, a charge may set a new hold; the recheck below keeps it.
        let hold = self.health.get(addr).and_then(|h| h.hold)?;
        match hold {
            Until::Revive => Some(Hold::UntilRevived),
            Until::At(until) if until > now => {
                Some(Hold::For(until.saturating_duration_since(now)))
            }
            Until::At(until) => {
                if let Some(mut h) = self.health.get_mut(addr)
                    && h.hold == Some(Until::At(until))
                {
                    h.hold = None;
                    h.quiet_since = h.quiet_since.max(until);
                }
                None
            }
        }
    }

    /// Forgets `addr` once nothing in its history counts any more.
    pub(crate) fn prune(&self, addr: &Address, now: Instant) {
        self.health.remove_if(addr, |_, h| h.stale(now));
    }

    /// Clears `addr`'s hold and history; true when it was held.
    pub(crate) fn revive(&self, addr: &Address) -> bool {
        self.revive_at(addr, Instant::now())
    }

    /// `revive` at `now`: a hold that already ended does not count as held.
    pub(crate) fn revive_at(&self, addr: &Address, now: Instant) -> bool {
        self.health.remove(addr).is_some_and(|(_, h)| match h.hold {
            Some(Until::Revive) => true,
            Some(Until::At(until)) => until > now,
            None => false,
        })
    }

    /// Addresses held at `now`. Sweeps stale entries first, so addresses
    /// that failed and never parked do not stay forever. This write-locks
    /// every shard: keep it off hot paths.
    pub(crate) fn held(&self, now: Instant) -> usize {
        self.health.retain(|_, h| !h.stale(now));
        self.health
            .iter()
            .filter(|h| match h.hold {
                Some(Until::Revive) => true,
                Some(Until::At(until)) => until > now,
                None => false,
            })
            .count()
    }

    /// Addresses with any history.
    pub(crate) fn tracked(&self) -> usize {
        self.health.len()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn a(i: u32) -> Address {
        format!("h7://t/n/thread/{i}").parse().unwrap()
    }

    const S: fn(u64) -> Duration = Duration::from_secs;

    fn policy() -> RestartPolicy {
        RestartPolicy::new(3, S(10), S(5))
    }

    #[test]
    fn the_default_is_the_spike_policy() {
        assert_eq!(
            RestartPolicy::default(),
            RestartPolicy::new(3, S(10), S(10))
        );
        let p = RestartPolicy::plugin();
        assert_eq!(
            (p.limit, p.holds.clone(), p.then_revive),
            (0, vec![S(30), S(120), S(600)], true)
        );
        assert_eq!(
            (p.hold(0), p.hold(2), p.hold(3)),
            (Some(S(30)), Some(S(600)), None)
        );
        assert_eq!(
            policy().hold(7),
            Some(S(5)),
            "without then_revive the last hold repeats"
        );
    }

    #[test]
    fn restarts_within_the_limit_then_cold() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for used in 1..=3 {
            assert_eq!(b.charge(&a(1), &policy(), t0), Charge::Restart { used });
        }
        assert_eq!(
            b.charge(&a(1), &policy(), t0),
            Charge::Cold {
                until: Some(t0 + S(5))
            }
        );
        assert_eq!(b.cold(&a(1), t0 + S(1)), Some(Hold::For(S(4))));
        assert_eq!(b.held(t0), 1);
    }

    #[test]
    fn charging_while_cold_keeps_the_same_hold() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for _ in 0..4 {
            b.charge(&a(1), &policy(), t0);
        }
        assert_eq!(
            b.charge(&a(1), &policy(), t0 + S(2)),
            Charge::Cold {
                until: Some(t0 + S(5))
            }
        );
    }

    #[test]
    fn the_hold_ends_and_a_quiet_window_forgets_it() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for _ in 0..4 {
            b.charge(&a(1), &policy(), t0);
        }
        let after = t0 + S(5);
        assert_eq!(b.cold(&a(1), after), None);
        assert_eq!(b.held(after), 0);
        assert_eq!(
            b.tracked(),
            1,
            "the streak is remembered for a window after the hold"
        );
        assert_eq!(
            b.charge(&a(1), &policy(), after),
            Charge::Restart { used: 1 },
            "a fresh budget after the hold"
        );
        b.prune(&a(1), after + S(10));
        assert_eq!(b.tracked(), 0, "a quiet window forgets everything");
    }

    #[test]
    fn old_restarts_leave_the_window() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for _ in 0..3 {
            b.charge(&a(1), &policy(), t0);
        }
        assert_eq!(
            b.charge(&a(1), &policy(), t0 + S(10)),
            Charge::Restart { used: 1 }
        );
    }

    #[test]
    fn addresses_are_independent() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for _ in 0..4 {
            b.charge(&a(1), &policy(), t0);
        }
        assert_eq!(b.charge(&a(2), &policy(), t0), Charge::Restart { used: 1 });
        assert_eq!(b.cold(&a(2), t0), None);
    }

    #[test]
    fn plugin_holds_escalate_then_wait_for_a_revive() {
        let b = Budgets::new();
        let p = RestartPolicy::plugin();
        let mut now = Instant::now();
        for hold in [S(30), S(120), S(600)] {
            assert_eq!(
                b.charge(&a(1), &p, now),
                Charge::Cold {
                    until: Some(now + hold)
                },
                "no restart in place first"
            );
            now += hold;
            assert_eq!(b.cold(&a(1), now), None, "the hold ended");
            now += S(1);
        }
        assert_eq!(b.charge(&a(1), &p, now), Charge::Cold { until: None });
        assert_eq!(b.cold(&a(1), now + S(86_400)), Some(Hold::UntilRevived));
        assert_eq!(b.held(now + S(86_400)), 1, "a revive-only hold counts");
        assert_eq!(Hold::UntilRevived.left(), None);
        assert_eq!(Hold::For(S(3)).left(), Some(S(3)));
        b.prune(&a(1), now + S(86_400));
        assert_eq!(b.tracked(), 1, "a revive-only hold is never pruned");
        assert!(b.revive(&a(1)));
        assert_eq!(b.cold(&a(1), now), None);
        assert_eq!(
            b.charge(&a(1), &p, now),
            Charge::Cold {
                until: Some(now + S(30))
            },
            "a revive starts over"
        );
    }

    #[test]
    fn a_quiet_window_after_a_hold_ends_the_streak() {
        let b = Budgets::new();
        let p = RestartPolicy::plugin();
        let t0 = Instant::now();
        b.charge(&a(1), &p, t0);
        let quiet = t0 + S(30) + p.window;
        assert_eq!(
            b.charge(&a(1), &p, quiet),
            Charge::Cold {
                until: Some(quiet + S(30))
            },
            "back to the first hold"
        );
    }

    #[test]
    fn prune_and_held_forget_only_stale_history() {
        let b = Budgets::new();
        let t0 = Instant::now();
        b.charge(&a(1), &policy(), t0);
        b.prune(&a(1), t0 + S(1));
        assert_eq!(b.tracked(), 1, "a restart inside the window still counts");
        b.prune(&a(1), t0 + S(10));
        assert_eq!(b.tracked(), 0);
        for _ in 0..4 {
            b.charge(&a(2), &policy(), t0);
        }
        b.prune(&a(2), t0 + S(1));
        assert_eq!(
            b.cold(&a(2), t0 + S(1)),
            Some(Hold::For(S(4))),
            "a hold is never pruned early"
        );
        b.charge(&a(3), &policy(), t0);
        assert_eq!(b.held(t0 + S(60)), 0);
        assert_eq!(b.tracked(), 0, "held() sweeps addresses that never park");
        assert!(!b.revive(&a(3)), "nothing to revive");
    }

    #[test]
    fn without_then_revive_the_last_hold_repeats_through_charge() {
        let b = Budgets::new();
        let mut now = Instant::now();
        for round in 0..3 {
            for used in 1..=3 {
                assert_eq!(b.charge(&a(1), &policy(), now), Charge::Restart { used });
            }
            assert_eq!(
                b.charge(&a(1), &policy(), now),
                Charge::Cold {
                    until: Some(now + S(5))
                },
                "round {round}"
            );
            now += S(5);
            assert_eq!(b.cold(&a(1), now), None);
        }
    }

    #[test]
    fn a_hold_too_long_to_represent_holds_until_revived() {
        let b = Budgets::new();
        let p = RestartPolicy::new(0, S(10), Duration::MAX);
        let t0 = Instant::now();
        assert_eq!(b.charge(&a(1), &p, t0), Charge::Cold { until: None });
        assert_eq!(b.cold(&a(1), t0 + S(86_400)), Some(Hold::UntilRevived));
        assert!(b.revive(&a(1)));
    }

    #[test]
    fn zero_or_missing_holds_are_raised_to_the_minimum() {
        let zero = RestartPolicy::new(0, S(10), Duration::ZERO);
        assert_eq!(zero.hold(0), Some(MIN_HOLD));
        let empty = RestartPolicy {
            holds: Vec::new(),
            ..zero.clone()
        };
        assert_eq!(empty.hold(0), Some(MIN_HOLD));
        let b = Budgets::new();
        let t0 = Instant::now();
        assert_eq!(
            b.charge(&a(1), &zero, t0),
            Charge::Cold {
                until: Some(t0 + MIN_HOLD)
            }
        );
        assert_eq!(
            b.charge(&a(1), &zero, t0),
            Charge::Cold {
                until: Some(t0 + MIN_HOLD)
            },
            "a second failure at once stays held"
        );
        assert_eq!(b.cold(&a(1), t0), Some(Hold::For(MIN_HOLD)));
    }

    #[test]
    fn reviving_after_the_hold_ended_reports_not_held() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for _ in 0..4 {
            b.charge(&a(1), &policy(), t0);
        }
        assert!(!b.revive_at(&a(1), t0 + S(5)), "the hold already ended");
        assert_eq!(b.tracked(), 0, "the history is still cleared");
        for _ in 0..4 {
            b.charge(&a(2), &policy(), t0);
        }
        assert!(b.revive_at(&a(2), t0 + S(4)));
    }
}
