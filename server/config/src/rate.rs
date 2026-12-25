//! `[limits.rate]` (spec 10.1): one rate limit per account and model.
//!
//! ```toml
//! [limits.rate]
//! "work/opus"   = 50                                # requests per minute; burst = 50
//! "home/sonnet" = { per_minute = 100, burst = 10 }
//! ```

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{ConfigError, Origins};

/// The bounds of `per_minute` and `burst`.
pub const MIN: i64 = 1;
pub const MAX: i64 = 1_000_000;

/// One account and model's limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RateLimit {
    pub per_minute: u32,
    /// Requests allowed at once before waiting starts.
    pub burst: u32,
}

/// Every configured limit, by `"<account>/<model>"`. An account and model
/// with no entry is not rate limited by H7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RateLimits(BTreeMap<String, RateLimit>);

/// The `Origins` key of one `[limits.rate]` entry. Merging writes it and
/// checking reads it, so both must use this.
pub(crate) fn origin_key(key: &str) -> String {
    format!("limits.rate.{key}")
}

const BAD_KEY: &str = "the key must be \"<account>/<model>\"";
const BAD_VALUE: &str = "want a number of requests per minute or { per_minute = N, burst = M }";
const BAD_RANGE: &str = "per_minute and burst must be between 1 and 1000000";

impl RateLimits {
    pub fn get(&self, account: &str, model: &str) -> Option<RateLimit> {
        self.0.get(&format!("{account}/{model}")).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, RateLimit)> + '_ {
        self.0.iter().map(|(key, limit)| (key.as_str(), *limit))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Checks the merged raw `[limits.rate]` table; errors name the layer
    /// that set the bad entry.
    pub(crate) fn parse(table: &toml::Table, origins: &Origins) -> Result<RateLimits, ConfigError> {
        let mut out = BTreeMap::new();
        for (key, value) in table {
            let fail = |problem: &'static str| ConfigError::Rate {
                at: origins.of(&origin_key(key)),
                key: key.clone(),
                problem,
            };
            match key.split_once('/') {
                Some((account, model)) if !account.is_empty() && !model.is_empty() => {}
                _ => return Err(fail(BAD_KEY)),
            }
            let (per_minute, burst) = match value {
                toml::Value::Integer(n) => (*n, *n),
                toml::Value::Table(t) => {
                    if t.keys().any(|k| k != "per_minute" && k != "burst") {
                        return Err(fail(BAD_VALUE));
                    }
                    let Some(per_minute) = t.get("per_minute").and_then(toml::Value::as_integer)
                    else {
                        return Err(fail(BAD_VALUE));
                    };
                    let burst = match t.get("burst") {
                        None => per_minute,
                        Some(b) => b.as_integer().ok_or_else(|| fail(BAD_VALUE))?,
                    };
                    (per_minute, burst)
                }
                _ => return Err(fail(BAD_VALUE)),
            };
            let in_range = |n: i64| (MIN..=MAX).contains(&n);
            let (Ok(per_minute), Ok(burst)) = (u32::try_from(per_minute), u32::try_from(burst))
            else {
                return Err(fail(BAD_RANGE));
            };
            if !in_range(i64::from(per_minute)) || !in_range(i64::from(burst)) {
                return Err(fail(BAD_RANGE));
            }
            out.insert(key.clone(), RateLimit { per_minute, burst });
        }
        Ok(RateLimits(out))
    }
}
