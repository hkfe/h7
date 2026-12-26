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
        /// The longest wait the first refusal may report; `None` when the
        /// burst is too big to exhaust in a test.
        max_wait: Option<Duration>,
    }
    let rows = [
        Row {
            name: "3 per second",
            rate: Rate {
                count: 3,
                per_secs: 1,
            },
            burst: 3,
            max_wait: Some(Duration::from_millis(334)),
        },
        Row {
            name: "2 per minute",
            rate: Rate {
                count: 2,
                per_secs: 60,
            },
            burst: 2,
            max_wait: Some(Duration::from_secs(30)),
        },
        Row {
            name: "zero rate allows one per second",
            rate: Rate {
                count: 0,
                per_secs: 0,
            },
            burst: 1,
            max_wait: Some(Duration::from_secs(1)),
        },
        Row {
            name: "huge count keeps its burst",
            rate: Rate {
                count: u32::MAX,
                per_secs: 60,
            },
            burst: 1000,
            max_wait: None,
        },
    ];
    for row in rows {
        let clock = FakeRelativeClock::default();
        let l = Limiter::with_clock(row.rate, clock.clone());
        for i in 0..row.burst {
            assert!(l.check().is_ok(), "{}: call {i} of the burst", row.name);
        }
        let Some(max_wait) = row.max_wait else {
            continue;
        };
        let wait = l.check().unwrap_err();
        assert!(
            wait > Duration::ZERO && wait <= max_wait,
            "{}: wait {wait:?}",
            row.name
        );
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
fn the_first_refusal_waits_one_period() {
    let rows = [
        (
            Rate {
                count: 3,
                per_secs: 1,
            },
            Duration::from_nanos(333_333_333),
        ),
        (
            Rate {
                count: 2,
                per_secs: 60,
            },
            Duration::from_secs(30),
        ),
        (
            Rate {
                count: 0,
                per_secs: 0,
            },
            Duration::from_secs(1),
        ),
    ];
    for (rate, period) in rows {
        let l = Limiter::with_clock(rate, FakeRelativeClock::default());
        while l.check().is_ok() {}
        assert_eq!(l.check().unwrap_err(), period, "{rate:?}");
    }
}

#[test]
fn extreme_rates_build_and_check_without_panicking() {
    let rates = [
        (u32::MAX, 60),
        (u32::MAX, u32::MAX),
        (1, u32::MAX),
        (u32::MAX, 1),
        (3_000_000_000, 2),
    ];
    for (count, per_secs) in rates {
        let rate = Rate { count, per_secs };
        let l = Limiter::with_clock(rate, FakeRelativeClock::default());
        assert!(l.check().is_ok(), "{rate:?}");
        let _ = l.check();
    }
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

#[test]
fn limiters_have_a_debug_form_that_names_the_rate() {
    let rate = Rate {
        count: 3,
        per_secs: 1,
    };
    let l = Limiter::new(rate);
    assert_eq!(l.rate(), rate);
    assert!(format!("{l:?}").contains("count: 3"), "{l:?}");
    let mut ls = Limiters::new();
    ls.check("gateway", "presence", rate).unwrap();
    let shown = format!("{ls:?}");
    assert!(
        shown.contains("presence") && shown.contains("per_secs: 1"),
        "{shown}"
    );
}
