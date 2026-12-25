#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_gateway::rate::{Limiter, Limiters, Rate};

#[test]
fn a_limiter_allows_a_burst_then_says_how_long_to_wait() {
    let l = Limiter::new(Rate {
        count: 3,
        per_secs: 1,
    });
    for _ in 0..3 {
        l.check().unwrap();
    }
    let wait = l.check().unwrap_err();
    assert!(
        wait > Duration::ZERO && wait <= Duration::from_secs(1),
        "{wait:?}"
    );
}

#[test]
fn a_zero_rate_still_allows_one() {
    let l = Limiter::new(Rate {
        count: 0,
        per_secs: 0,
    });
    l.check().unwrap();
    assert!(l.check().is_err());
}

#[test]
fn limiters_are_per_remote() {
    let mut ls = Limiters::new();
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
fn a_huge_count_over_a_long_period_keeps_its_burst() {
    let l = Limiter::new(Rate {
        count: u32::MAX,
        per_secs: 60,
    });
    for _ in 0..1000 {
        l.check().unwrap();
    }
}

#[test]
fn a_changed_rate_for_the_same_remote_takes_effect() {
    let mut ls = Limiters::new();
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
    ls.check("gateway", "presence", many).unwrap();
}
