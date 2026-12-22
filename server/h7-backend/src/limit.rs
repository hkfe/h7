//! How much of an account's plan an agent CLI has left, as far as the CLI
//! says: the same few facts from every backend.

use serde::Serialize;
use serde_json::Value;

use crate::Event;

/// Whether the account can go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitState {
    /// Requests go through and no limit is near. Also what a CLI says once
    /// a limit has cleared.
    #[default]
    Ok,
    /// A limit is near. Also when the plan is used up but requests still go
    /// through because the user pays for more.
    Warning,
    /// The plan is used up: requests are refused until it resets.
    Reached,
}

/// Where an account stands against its plan's usage limits. A CLI may
/// leave out anything but the state.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct UsageLimit {
    pub state: LimitState,
    /// How much of `window` is used, from 0 to 100, or a little more.
    pub used_percent: Option<f64>,
    /// When `window` starts anew, in Unix seconds. A CLI may report the
    /// same reset a few seconds apart.
    pub resets_at: Option<u64>,
    /// The limit it is about: `five_hour`, `seven_day`, or another name
    /// from the CLI (`seven_day_opus`), or `<n>_minutes`.
    pub window: Option<String>,
}

impl UsageLimit {
    /// Only a state: the CLI said nothing more.
    pub fn new(state: LimitState) -> Self {
        Self {
            state,
            ..Self::default()
        }
    }
}

/// The answer to [`crate::Backend::check_usage`].
#[derive(Debug, Clone, PartialEq)]
pub enum UsageCheck {
    /// H7 cannot ask this backend.
    Unsupported,
    /// It gave no usable answer: signed out, too old, too slow, ... `why`
    /// is for logs.
    Unknown { why: String },
    Known {
        limit: UsageLimit,
        /// Whether the account may use its plan now, in the backend's own
        /// words. `None`: it did not say, so `limit` rests on percentages
        /// alone, and a limit seen reached must not be taken as cleared.
        allowed: Option<bool>,
    },
}

/// Decides which of a CLI's many usage reports are worth an event: the
/// first of its process, whatever it says, so that a limit reached in an
/// earlier process is seen to clear; then each change of state; and while
/// a limit is near or reached, each change of the details. While all is
/// well the percentage moves without an event.
#[derive(Debug, Default)]
pub struct LimitReports {
    last: Option<UsageLimit>,
}

impl LimitReports {
    /// The state last told.
    pub fn state(&self) -> Option<LimitState> {
        self.last.as_ref().map(|last| last.state)
    }

    /// The event for `limit`, if it is news.
    pub fn report(&mut self, limit: UsageLimit) -> Option<Event> {
        let known = self.last.as_ref().is_some_and(|last| {
            last.state == limit.state && (limit.state == LimitState::Ok || same(last, &limit))
        });
        if known {
            return None;
        }
        self.last = Some(limit.clone());
        Some(Event::UsageLimit(limit))
    }
}

/// The same details, but for a reset time that moved less than a minute.
fn same(a: &UsageLimit, b: &UsageLimit) -> bool {
    let resets = match (a.resets_at, b.resets_at) {
        (Some(a), Some(b)) => a.abs_diff(b) < 60,
        (a, b) => a == b,
    };
    resets && a.window == b.window && a.used_percent == b.used_percent
}

/// A time a CLI gives in Unix seconds, or in milliseconds (told apart by
/// size: seconds that large are thousands of years away). `None` for
/// anything else.
pub fn unix_seconds(value: &Value) -> Option<u64> {
    const MILLIS: f64 = 1e11;
    let time = value.as_f64().filter(|t| *t >= 1.0 && *t < 1e15)?;
    Some(if time >= MILLIS { time / 1000.0 } else { time } as u64)
}

/// `value` as a percentage with one decimal, `None` if it cannot be one.
/// `whole` is what the CLI calls all of it: 1 for fractions, 100 for
/// percentages.
pub fn percent(value: &Value, whole: f64) -> Option<f64> {
    let percent = value.as_f64()? / whole * 100.0;
    // Some go a little over; far over is another unit.
    (0.0..=200.0)
        .contains(&percent)
        .then(|| (percent * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn limit(state: LimitState, used: f64, resets_at: u64) -> UsageLimit {
        UsageLimit {
            state,
            used_percent: Some(used),
            resets_at: Some(resets_at),
            window: Some("five_hour".into()),
        }
    }

    #[test]
    fn times_are_seconds_whatever_the_unit() {
        assert_eq!(unix_seconds(&json!(1796593800)), Some(1796593800));
        assert_eq!(unix_seconds(&json!(1796593800.7)), Some(1796593800));
        assert_eq!(unix_seconds(&json!(1796593800123_u64)), Some(1796593800));
        for odd in [
            json!(null),
            json!("2026-12-06T21:49:37Z"),
            json!(0),
            json!(-5),
            json!(1e300),
            json!({}),
        ] {
            assert_eq!(unix_seconds(&odd), None, "{odd}");
        }
    }

    #[test]
    fn percentages_come_from_fractions_or_percentages() {
        assert_eq!(percent(&json!(0.25), 1.0), Some(25.0));
        assert_eq!(percent(&json!(0.29), 1.0), Some(29.0));
        assert_eq!(percent(&json!(1), 1.0), Some(100.0));
        assert_eq!(percent(&json!(1.02), 1.0), Some(102.0));
        assert_eq!(percent(&json!(25), 100.0), Some(25.0));
        assert_eq!(percent(&json!(1), 100.0), Some(1.0));
        // A percentage where a fraction belongs is not 2500 %.
        assert_eq!(percent(&json!(25), 1.0), None);
        for odd in [json!(null), json!("25"), json!(-0.1), json!([])] {
            assert_eq!(percent(&odd, 1.0), None, "{odd}");
        }
    }

    #[test]
    fn only_news_is_reported() {
        use LimitState::{Ok, Reached, Warning};
        let mut reports = LimitReports::default();
        let mut told = |limit: UsageLimit| {
            let event = reports.report(limit.clone());
            assert!(event.is_none() || event == Some(Event::UsageLimit(limit)));
            event.is_some()
        };
        assert!(told(limit(Ok, 10.0, 1000)));
        assert!(!told(limit(Ok, 50.0, 9000)));
        assert!(told(limit(Warning, 91.0, 1000)));
        assert!(!told(limit(Warning, 91.0, 1003)));
        assert!(told(limit(Warning, 92.0, 1000)));
        assert!(told(limit(Warning, 92.0, 9000)));
        assert!(told(limit(Reached, 100.0, 9000)));
        assert!(!told(limit(Reached, 100.0, 9000)));
        assert!(told(UsageLimit::new(Reached)));
        assert!(told(limit(Ok, 1.0, 20000)));
        assert!(!told(UsageLimit::new(Ok)));
    }

    #[test]
    fn a_limit_event_is_flat_json() {
        let event = Event::UsageLimit(limit(LimitState::Warning, 91.0, 1000));
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            json!({"type":"usage_limit", "state":"warning", "used_percent":91.0,
                "resets_at":1000, "window":"five_hour"})
        );
    }
}
