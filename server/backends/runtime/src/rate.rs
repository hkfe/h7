//! Rate limits: one `governor` bucket per account and model, shared by every
//! agent that uses them (spec 10.1). Waiting replaces refusing: `acquire`
//! never fails, it waits until the bucket lets one request through.
//!
//! Plan 9's limits keeper builds one [`RateGate`] from `[limits.rate]`, shares
//! it (`Arc<RateGate>`) with every API engine and publishes
//! [`RateGate::waiting_all`] into the state tree so clients can show
//! "3 waiting". The count promises no order: `governor` wakes waiters as cells
//! free up, not strictly in arrival order.
//!
//! Waits run on `governor`'s own timer (real time), so `tokio::time::pause`
//! does not advance them; tests that pause time should use unlimited keys.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};

/// One bucket's key: an account and a model on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RateKey {
    /// The account name, as configured.
    pub account: String,
    /// The model id on that account.
    pub model: String,
}

impl RateKey {
    /// A key for `account` and `model`.
    pub fn new(account: impl Into<String>, model: impl Into<String>) -> RateKey {
        RateKey {
            account: account.into(),
            model: model.into(),
        }
    }

    /// Parses `"<account>/<model>"`, as `[limits.rate]` keys are written.
    /// Splits at the first `/`; both sides must be non-empty.
    pub fn parse(key: &str) -> Option<RateKey> {
        let (account, model) = key.split_once('/')?;
        (!account.is_empty() && !model.is_empty()).then(|| RateKey::new(account, model))
    }
}

impl fmt::Display for RateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.account, self.model)
    }
}

/// A bucket's size: requests a minute, and how many may pass at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bucket {
    /// Requests replenished per minute (at least 1).
    pub per_minute: u32,
    /// Requests that may pass at once from a full bucket (at least 1).
    pub burst: u32,
}

/// Why a [`RateGate`] could not be built.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RateError {
    /// A bucket with `per_minute` or `burst` of zero.
    #[error("rate limit {key}: per_minute and burst must be at least 1")]
    Zero {
        /// The bucket's key, `"<account>/<model>"`.
        key: String,
    },
}

impl RateError {
    /// The error's code: Plan 11a's code for a config value H7 cannot use
    /// (a malformed `[limits.rate]` entry among them). h7-config defines
    /// it; this crate uses its text.
    pub fn code(&self) -> &'static str {
        h7_errors::codes::CONFIG_INVALID.as_str()
    }
}

struct Limiter {
    limiter: DefaultDirectRateLimiter,
    waiting: AtomicUsize,
}

/// Counts one waiter while it lives, so a dropped (cancelled) wait stops
/// counting at once.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn enter(count: &'a AtomicUsize) -> Waiting<'a> {
        count.fetch_add(1, Ordering::SeqCst);
        Waiting(count)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The rate gate: one bucket per limited account and model. Keys without a
/// bucket are unlimited.
pub struct RateGate {
    limiters: BTreeMap<RateKey, Limiter>,
}

impl RateGate {
    /// Builds a gate with one bucket per entry. A bucket with a zero
    /// `per_minute` or `burst` is refused.
    /// A later entry for the same key replaces an earlier one.
    pub fn new(
        entries: impl IntoIterator<Item = (RateKey, Bucket)>,
    ) -> Result<RateGate, RateError> {
        let mut limiters = BTreeMap::new();
        for (key, bucket) in entries {
            let (Some(per_minute), Some(burst)) = (
                NonZeroU32::new(bucket.per_minute),
                NonZeroU32::new(bucket.burst),
            ) else {
                return Err(RateError::Zero {
                    key: key.to_string(),
                });
            };
            let quota = Quota::per_minute(per_minute).allow_burst(burst);
            let limiter = Limiter {
                limiter: RateLimiter::direct(quota),
                waiting: AtomicUsize::new(0),
            };
            limiters.insert(key, limiter);
        }
        Ok(RateGate { limiters })
    }

    /// A gate with no buckets: nothing ever waits.
    pub fn unlimited() -> RateGate {
        RateGate {
            limiters: BTreeMap::new(),
        }
    }

    /// Whether `key` has a bucket.
    pub fn is_limited(&self, key: &RateKey) -> bool {
        self.limiters.contains_key(key)
    }

    /// Waits until `key`'s bucket lets one request through and returns how
    /// long it waited (zero for an unlimited key or a free cell). Never fails.
    /// Cancel-safe: dropping the future stops it counting as waiting.
    pub async fn acquire(&self, key: &RateKey) -> Duration {
        let Some(limiter) = self.limiters.get(key) else {
            return Duration::ZERO;
        };
        if limiter.limiter.check().is_ok() {
            return Duration::ZERO;
        }
        let _counted = Waiting::enter(&limiter.waiting);
        let start = Instant::now();
        limiter.limiter.until_ready().await;
        start.elapsed()
    }

    /// How many requests are waiting on `key`'s bucket (zero if unlimited).
    pub fn waiting(&self, key: &RateKey) -> usize {
        self.limiters
            .get(key)
            .map_or(0, |l| l.waiting.load(Ordering::SeqCst))
    }

    /// The waiting count of every limited key, sorted by key.
    pub fn waiting_all(&self) -> Vec<(RateKey, usize)> {
        self.limiters
            .iter()
            .map(|(key, l)| (key.clone(), l.waiting.load(Ordering::SeqCst)))
            .collect()
    }
}
