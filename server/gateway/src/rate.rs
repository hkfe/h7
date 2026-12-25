//! Rate limits per session per remote (spec 9.3, `governor`, spec 13).
//!
//! A [`Rate`] is a burst of `count` calls within `per_secs` seconds,
//! refilled evenly (GCRA). A session keeps one [`Limiters`], which holds
//! one [`Limiter`] per remote, created on first use.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::Duration;

use governor::clock::Clock;
use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};

/// The shortest wait a refusal reports: `Err` means "busy, retry after",
/// so it never says zero (a client would spin).
const MIN_WAIT: Duration = Duration::from_millis(1);

/// A burst of `count` calls within `per_secs` seconds. Zero in either
/// field counts as one: a zero rate still allows one call per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    /// Calls allowed in one window (and the burst size).
    pub count: u32,
    /// The window length in seconds.
    pub per_secs: u32,
}

impl Rate {
    fn quota(self) -> Quota {
        let count = NonZeroU32::new(self.count).unwrap_or(NonZeroU32::MIN);
        let window_nanos = u128::from(self.per_secs.max(1)) * 1_000_000_000;
        let nanos = (window_nanos / u128::from(count.get())).max(1);
        let period = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        Quota::with_period(period)
            .unwrap_or_else(|| Quota::per_second(count))
            .allow_burst(count)
    }
}

/// One GCRA limiter for one remote.
pub struct Limiter {
    inner: DefaultDirectRateLimiter,
}

impl Limiter {
    /// A limiter with a full burst for `rate`.
    pub fn new(rate: Rate) -> Limiter {
        Limiter {
            inner: RateLimiter::direct(rate.quota()),
        }
    }

    /// `Ok` takes one call from the budget; `Err` says how long to wait
    /// before the next call can pass (at least one millisecond).
    pub fn check(&self) -> Result<(), Duration> {
        self.inner.check().map_err(|not_until| {
            not_until
                .wait_time_from(self.inner.clock().now())
                .max(MIN_WAIT)
        })
    }
}

/// One session's limiters, keyed by `(service, remote)`.
#[derive(Default)]
pub struct Limiters {
    map: HashMap<(&'static str, &'static str), (Rate, Limiter)>,
}

impl Limiters {
    /// An empty set; limiters are created on first use.
    pub fn new() -> Limiters {
        Limiters::default()
    }

    /// Checks the limiter for `service.remote`, creating it for `rate`
    /// on first use. If `rate` differs from the one the limiter was built
    /// for, the limiter is rebuilt with a full burst for the new rate.
    pub fn check(
        &mut self,
        service: &'static str,
        remote: &'static str,
        rate: Rate,
    ) -> Result<(), Duration> {
        let entry = self
            .map
            .entry((service, remote))
            .or_insert_with(|| (rate, Limiter::new(rate)));
        if entry.0 != rate {
            *entry = (rate, Limiter::new(rate));
        }
        entry.1.check()
    }
}
