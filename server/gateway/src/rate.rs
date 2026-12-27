//! Rate limits per session per remote (spec 9.3, `governor`, spec 13).
//!
//! A [`Rate`] is a burst of `count` calls within `per_secs` seconds,
//! refilled evenly (GCRA). A session keeps one [`Limiters`], which holds
//! one [`Limiter`] per remote, created on first use.
//!
//! Both read time from a `governor` [`Clock`]: the real one by default,
//! any other (a fake one in tests) through `with_clock`.

use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

use governor::clock::{Clock, DefaultClock};
use governor::middleware::NoOpMiddleware;
use governor::state::{InMemoryState, NotKeyed};
use governor::{Quota, RateLimiter};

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

/// A `governor` clock on tokio's time: real monotonic time in the server,
/// the paused clock in tests, so a session's limits and its timers agree.
#[derive(Clone, Copy, Debug)]
pub struct TokioClock {
    start: tokio::time::Instant,
}

impl TokioClock {
    /// A clock that counts from now.
    pub fn new() -> TokioClock {
        TokioClock {
            start: tokio::time::Instant::now(),
        }
    }
}

impl Default for TokioClock {
    fn default() -> TokioClock {
        TokioClock::new()
    }
}

impl Clock for TokioClock {
    type Instant = Duration;

    fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

/// One GCRA limiter for one remote, reading time from `C`.
pub struct Limiter<C: Clock = DefaultClock> {
    rate: Rate,
    inner: RateLimiter<NotKeyed, InMemoryState, C, NoOpMiddleware<C::Instant>>,
}

impl<C: Clock> fmt::Debug for Limiter<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Limiter").field("rate", &self.rate).finish()
    }
}

impl Limiter {
    /// A limiter with a full burst for `rate`, on the real clock.
    pub fn new(rate: Rate) -> Limiter {
        Limiter::with_clock(rate, DefaultClock::default())
    }
}

impl<C: Clock> Limiter<C> {
    /// A limiter with a full burst for `rate`, reading time from `clock`.
    pub fn with_clock(rate: Rate, clock: C) -> Limiter<C> {
        Limiter {
            rate,
            inner: RateLimiter::direct_with_clock(rate.quota(), clock),
        }
    }

    /// The rate this limiter was built for.
    pub fn rate(&self) -> Rate {
        self.rate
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

/// One session's limiters, keyed by `(service, remote)`, all reading
/// time from one clock.
pub struct Limiters<C: Clock = DefaultClock> {
    clock: C,
    map: HashMap<(&'static str, &'static str), Limiter<C>>,
}

impl<C: Clock> fmt::Debug for Limiters<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.map.iter()).finish()
    }
}

impl Limiters {
    /// An empty set on the real clock; limiters are created on first use.
    pub fn new() -> Limiters {
        Limiters::with_clock(DefaultClock::default())
    }
}

impl Default for Limiters {
    fn default() -> Limiters {
        Limiters::new()
    }
}

impl<C: Clock + Clone> Limiters<C> {
    /// An empty set whose limiters read time from `clock`.
    pub fn with_clock(clock: C) -> Limiters<C> {
        Limiters {
            clock,
            map: HashMap::new(),
        }
    }

    /// Checks the limiter for `service.remote`, creating it for `rate`
    /// on first use. The first rate sticks: callers pass a constant rate
    /// per remote (it comes from the static generated registry), and a
    /// later, different `rate` is ignored. Rebuilding on a changed rate
    /// would hand out a fresh burst each time, so alternating two rates
    /// would bypass the limit.
    pub fn check(
        &mut self,
        service: &'static str,
        remote: &'static str,
        rate: Rate,
    ) -> Result<(), Duration> {
        let clock = &self.clock;
        self.map
            .entry((service, remote))
            .or_insert_with(|| Limiter::with_clock(rate, clock.clone()))
            .check()
    }
}
