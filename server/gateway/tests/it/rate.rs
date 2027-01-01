#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Rate limits on a fake clock: time moves only when a test advances it.

use std::time::Duration;

use governor::clock::FakeRelativeClock;
use h7_gateway::rate::{Limiter, Limiters, Rate};

#[test]
fn a_rate_allows_its_burst_then_refills() {
    struct Row {
        name: &'static str,
        rate: Rate,
        /// Calls that pass back to back from a full limiter.
        burst: u32,
        /// The exact wait the first refusal reports (one refill period);
        /// `None` when the burst is too big to exhaust in a test, so the
        /// row only checks that the next call does not panic.
        wait: Option<Duration>,
    }
    let rate = |count, per_secs| Rate { count, per_secs };
    let rows = [
        Row {
            name: "3 per second",
            rate: rate(3, 1),
            burst: 3,
            wait: Some(Duration::from_nanos(333_333_333)),
        },
        Row {
            name: "2 per minute",
            rate: rate(2, 60),
            burst: 2,
            wait: Some(Duration::from_secs(30)),
        },
        Row {
            name: "zero rate allows one per second",
            rate: rate(0, 0),
            burst: 1,
            wait: Some(Duration::from_secs(1)),
        },
        Row {
            name: "huge count keeps its burst",
            rate: rate(u32::MAX, 60),
            burst: 1000,
            wait: None,
        },
        Row {
            name: "huge count over a huge window",
            rate: rate(u32::MAX, u32::MAX),
            burst: 1,
            wait: None,
        },
        Row {
            name: "one call over a huge window",
            rate: rate(1, u32::MAX),
            burst: 1,
            wait: None,
        },
        Row {
            name: "huge count per second",
            rate: rate(u32::MAX, 1),
            burst: 1,
            wait: None,
        },
        Row {
            name: "count above i32::MAX",
            rate: rate(3_000_000_000, 2),
            burst: 1,
            wait: None,
        },
    ];
    for row in rows {
        let clock = FakeRelativeClock::default();
        let l = Limiter::with_clock(row.rate, clock.clone());
        for i in 0..row.burst {
            assert!(l.check().is_ok(), "{}: call {i} of the burst", row.name);
        }
        let Some(wait) = row.wait else {
            let _ = l.check();
            continue;
        };
        assert_eq!(l.check(), Err(wait), "{}: first refusal", row.name);
        assert!(l.check().is_err(), "{}: no refill without time", row.name);
        clock.advance(wait);
        assert!(l.check().is_ok(), "{}: refilled after the wait", row.name);
        assert!(l.check().is_err(), "{}: one call refilled", row.name);
    }
}

#[test]
fn limiters_are_per_remote() {
    let mut ls = Limiters::with_clock(FakeRelativeClock::default());
    let presence = Rate {
        count: 3,
        per_secs: 1,
    };
    let answer = Rate {
        count: 20,
        per_secs: 1,
    };
    for _ in 0..3 {
        ls.check("gateway", "presence", presence).unwrap();
    }
    assert!(ls.check("gateway", "presence", presence).is_err());
    ls.check("gateway", "answer_prompt", answer).unwrap();
}

#[test]
fn the_first_rate_for_a_remote_sticks() {
    let mut ls = Limiters::with_clock(FakeRelativeClock::default());
    let one = Rate {
        count: 1,
        per_secs: 60,
    };
    let many = Rate {
        count: 50,
        per_secs: 1,
    };
    ls.check("gateway", "presence", one).unwrap();
    assert!(ls.check("gateway", "presence", one).is_err());
    assert!(ls.check("gateway", "presence", many).is_err());
}

#[test]
fn alternating_rates_cannot_bypass_the_limit() {
    let mut ls = Limiters::with_clock(FakeRelativeClock::default());
    let a = Rate {
        count: 1,
        per_secs: 60,
    };
    let b = Rate {
        count: 1,
        per_secs: 61,
    };
    let passed = (0..10)
        .filter(|i| {
            let rate = if i % 2 == 0 { a } else { b };
            ls.check("gateway", "presence", rate).is_ok()
        })
        .count();
    assert_eq!(passed, 1);
}
