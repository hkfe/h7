//! The restart budget kept outside the actor: Plan 1B Task 4 fills this module.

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
        assert_eq!(RestartPolicy::default(), RestartPolicy::new(3, S(10), S(10)));
        let p = RestartPolicy::plugin();
        assert_eq!((p.limit, p.holds.clone(), p.then_revive), (0, vec![S(30), S(120), S(600)], true));
        assert_eq!((p.hold(0), p.hold(2), p.hold(3)), (Some(S(30)), Some(S(600)), None));
        assert_eq!(policy().hold(7), Some(S(5)), "without then_revive the last hold repeats");
    }

    #[test]
    fn restarts_within_the_limit_then_cold() {
        let b = Budgets::new();
        let t0 = Instant::now();
        for used in 1..=3 {
            assert_eq!(b.charge(&a(1), &policy(), t0), Charge::Restart { used });
        }
        assert_eq!(b.charge(&a(1), &policy(), t0), Charge::Cold { until: Some(t0 + S(5)) });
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
        assert_eq!(b.charge(&a(1), &policy(), t0 + S(2)), Charge::Cold { until: Some(t0 + S(5)) });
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
        assert_eq!(b.tracked(), 1, "the streak is remembered for a window after the hold");
        assert_eq!(b.charge(&a(1), &policy(), after), Charge::Restart { used: 1 }, "a fresh budget after the hold");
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
        assert_eq!(b.charge(&a(1), &policy(), t0 + S(10)), Charge::Restart { used: 1 });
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
            assert_eq!(b.charge(&a(1), &p, now), Charge::Cold { until: Some(now + hold) }, "no restart in place first");
            now += hold;
            assert_eq!(b.cold(&a(1), now), None, "the hold ended");
            now += S(1);
        }
        assert_eq!(b.charge(&a(1), &p, now), Charge::Cold { until: None });
        assert_eq!(b.cold(&a(1), now + S(86_400)), Some(Hold::UntilRevived));
        assert_eq!(Hold::UntilRevived.left(), None);
        assert_eq!(Hold::For(S(3)).left(), Some(S(3)));
        b.prune(&a(1), now + S(86_400));
        assert_eq!(b.tracked(), 1, "a revive-only hold is never pruned");
        assert!(b.revive(&a(1)));
        assert_eq!(b.cold(&a(1), now), None);
        assert_eq!(b.charge(&a(1), &p, now), Charge::Cold { until: Some(now + S(30)) }, "a revive starts over");
    }

    #[test]
    fn a_quiet_window_after_a_hold_ends_the_streak() {
        let b = Budgets::new();
        let p = RestartPolicy::plugin();
        let t0 = Instant::now();
        b.charge(&a(1), &p, t0);
        let quiet = t0 + S(30) + p.window;
        assert_eq!(b.charge(&a(1), &p, quiet), Charge::Cold { until: Some(quiet + S(30)) }, "back to the first hold");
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
        assert_eq!(b.cold(&a(2), t0 + S(1)), Some(Hold::For(S(4))), "a hold is never pruned early");
        b.charge(&a(3), &policy(), t0);
        assert_eq!(b.held(t0 + S(60)), 0);
        assert_eq!(b.tracked(), 0, "held() sweeps addresses that never park");
        assert!(!b.revive(&a(3)), "nothing to revive");
    }
}
