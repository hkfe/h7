//! Claude Code's plan usage limits (`rate_limit_event`) as H7 [`Limits`].
//! Ported unchanged in behaviour from the 0.5 parser
//! (0.5's `h7-claude` parser); the time is passed in.

use std::collections::HashMap;

use h7_backend_contract::Limits;
use serde_json::Value;

/// Follows one session's limits across `rate_limit_event`s.
#[derive(Debug, Default)]
pub struct RateLimits {
    /// The limits as last reported.
    limits: Option<Limits>,
    /// Each window's last known reset (Unix ms), whether or not it was
    /// limiting then: a later rejection that names no reset uses its own
    /// window's, while it is still ahead. `overage` is extra usage's.
    resets: HashMap<String, u64>,
    /// The reset each window's last known use belongs to; `None` while no
    /// reset ahead of that use is known.
    use_resets: HashMap<String, Option<u64>>,
}

impl RateLimits {
    /// No limits reported yet and no resets known.
    pub fn new() -> RateLimits {
        RateLimits::default()
    }

    /// The limits as last reported, if any.
    pub fn current(&self) -> Option<&Limits> {
        self.limits.as_ref()
    }

    /// A `rate_limit_event`'s `rate_limit_info` at time `now` (Unix ms),
    /// merged into the limits known so far: a window it leaves out keeps
    /// its last value. Reported only when it changes them.
    ///
    /// Use: a window's use is `unifiedWindows.<window>.utilization`, or
    /// the top-level `utilization` when `rateLimitType` names that window.
    /// A use is cleared when the reset it belongs to has passed and a new
    /// one is known, but the info names no use.
    ///
    /// Status: `status` is `allowed`, `allowed_warning` or `rejected`
    /// (refused until a reset); only `allowed` has been recorded so far.
    /// Only info with one of these changes `limited` and `resets_at_ms`:
    /// any other info updates only the use and the resets kept per window.
    /// A rejection does not limit while extra usage (overage) is in use or
    /// allowed: `paid_extra` says that turns go on with it. The limiting windows are the one `rateLimitType` names plus
    /// every window shown rejected by its own status (see
    /// `shown_rejected`); with no `rateLimitType` and one window shown
    /// rejected, that window counts as named.
    ///
    /// Reset: for the named window, the first still ahead of the top-level
    /// `resetsAt`, its own (`overageResetsAt` for `overage`) and the last
    /// one known for it; else a passed one the info names. For each other
    /// limiting window, the last one known if still ahead. The rejection
    /// lasts until all have reset, so the reset is the latest of them, and
    /// unknown if one is. The top-level `resetsAt` and `utilization` belong
    /// to `rateLimitType`, so an inferred window uses neither. Every reset
    /// named is kept, whatever the status, but a passed one never replaces
    /// one still ahead.
    pub fn update(&mut self, info: &Value, now: u64) -> Option<Limits> {
        if !info.is_object() {
            return None;
        }
        let mut limits = self.limits.clone().unwrap_or_default();
        let fraction = |value: &Value| {
            (value.as_f64())
                .filter(|u| u.is_finite())
                .map(|u| u.clamp(0.0, 1.0))
        };
        let windows = &info["unifiedWindows"];
        let rejected = shown_rejected(info);
        // `inferred`: the window comes from its own `rejected` status.
        let (window, inferred) = match info["rateLimitType"].as_str() {
            Some(window) => (window, false),
            None => match rejected[..] {
                [window] => (window, true),
                _ => ("", false),
            },
        };
        // The top-level use and reset belong to `rateLimitType`: an
        // inferred window has only its own.
        let top = |field: &str| (!inferred).then_some(&info[field]);
        let used = |name: &str| {
            fraction(&windows[name]["utilization"]).or_else(|| {
                (window == name)
                    .then(|| top("utilization").and_then(fraction))
                    .flatten()
            })
        };
        let (session, weekly) = (used("five_hour"), used("seven_day"));
        let status = info["status"].as_str();
        let known = matches!(status, Some("allowed" | "allowed_warning" | "rejected"));
        let reset = first_ahead(
            [
                top("resetsAt").and_then(Value::as_u64),
                windows[window]["resetsAt"].as_u64(),
                (window == "overage")
                    .then(|| info["overageResetsAt"].as_u64())
                    .flatten(),
            ],
            now,
        );
        // Kept whatever the status, so a later rejection that names no
        // reset can still use it.
        self.remember_resets(info, window, reset, now);
        // A use with no reset ahead of it known belongs to the first one
        // learned after it.
        for (name, period) in &mut self.use_resets {
            if period.is_none() {
                *period = (self.resets.get(name).copied()).filter(|&ms| ms > now);
            }
        }
        // The period each use reported here belongs to.
        for (name, used) in [("five_hour", session), ("seven_day", weekly)] {
            if used.is_some() {
                let named = window_reset(info, name, now).is_some()
                    || (window == name && top("resetsAt").is_some_and(Value::is_u64));
                let kept = self.resets.get(name).copied();
                let period = kept.filter(|&ms| ms > now || named);
                self.use_resets.insert(name.to_string(), period);
            }
        }
        // The window rolled over since its use was reported: the use is
        // stale.
        let stale = |name: &str| {
            (self.use_resets.get(name).copied().flatten()).is_some_and(|ms| ms <= now)
                && self.reset_ahead(name, now).is_some()
        };
        let stale_session = session.is_none() && stale("five_hour");
        let stale_weekly = weekly.is_none() && stale("seven_day");
        if !known && session.is_none() && weekly.is_none() && !stale_session && !stale_weekly {
            return None;
        }
        limits.session = session.or(limits.session.filter(|_| !stale_session));
        limits.weekly = weekly.or(limits.weekly.filter(|_| !stale_weekly));
        if known {
            let mut limited_by: Vec<&str> =
                (!window.is_empty()).then_some(window).into_iter().collect();
            for name in rejected {
                if !limited_by.contains(&name) {
                    limited_by.push(name);
                }
            }
            let overage = info["isUsingOverage"] == true || shown_allowed(info, "overage");
            let refused = status == Some("rejected");
            limits.limited = refused && !overage;
            limits.paid_extra = info["isUsingOverage"] == true || (refused && overage);
            let reset = if limited_by.is_empty() {
                reset
            } else {
                (limited_by.iter())
                    .map(|&name| {
                        let kept = self.reset_ahead(name, now);
                        if name == window { kept.or(reset) } else { kept }
                    })
                    .collect::<Option<Vec<_>>>()
                    .and_then(|resets| resets.into_iter().max())
            };
            limits.resets_at_ms = reset.filter(|_| limits.limited);
        }
        if self.limits.as_ref() == Some(&limits) {
            return None;
        }
        self.limits = Some(limits.clone());
        Some(limits)
    }

    /// Keeps every reset `info` names, each under its own window: the
    /// limiting window's `reset`, each `unifiedWindows` entry's and extra
    /// usage's `overageResetsAt`. A reset that has passed never replaces
    /// one still ahead.
    fn remember_resets(&mut self, info: &Value, window: &str, reset: Option<u64>, now: u64) {
        let mut named: Vec<(&str, u64)> = (info["unifiedWindows"].as_object())
            .into_iter()
            .flat_map(|w| w.keys())
            .filter_map(|name| Some((name.as_str(), window_reset(info, name, now)?)))
            .collect();
        named.extend(window_reset(info, "overage", now).map(|ms| ("overage", ms)));
        named.extend(reset.filter(|_| !window.is_empty()).map(|ms| (window, ms)));
        for (name, ms) in named {
            if ms > now || self.resets.get(name).is_none_or(|&kept| kept <= now) {
                self.resets.insert(name.to_string(), ms);
            }
        }
    }

    /// The last reset known for `window`, if it is still ahead of `now`.
    fn reset_ahead(&self, window: &str, now: u64) -> Option<u64> {
        (self.resets.get(window).copied()).filter(|&ms| ms > now)
    }
}

/// The windows `info` shows rejected by their own `status`. Extra
/// usage's own status is `overageStatus`, counted when `rateLimitType`
/// names the `overage` window: on a plan window's rejection it only says
/// extra usage is not available.
fn shown_rejected(info: &Value) -> Vec<&str> {
    let mut rejected: Vec<&str> = (info["unifiedWindows"].as_object().into_iter())
        .flatten()
        .filter(|(_, w)| w["status"] == "rejected")
        .map(|(name, _)| name.as_str())
        .collect();
    if info["rateLimitType"] == "overage"
        && info["overageStatus"] == "rejected"
        && !rejected.contains(&"overage")
    {
        rejected.push("overage");
    }
    rejected
}

/// Whether `info` shows window `name` allowed by its own status (for
/// extra usage, also `overageStatus`), as [`shown_rejected`] reads it.
fn shown_allowed(info: &Value, name: &str) -> bool {
    let allowed = |status: &Value| matches!(status.as_str(), Some("allowed" | "allowed_warning"));
    allowed(&info["unifiedWindows"][name]["status"])
        || (name == "overage" && allowed(&info["overageStatus"]))
}

/// The reset `info` names for window `name` (Unix ms): its
/// `unifiedWindows` entry's `resetsAt`, or `overageResetsAt` for extra
/// usage, whichever is first still ahead of `now`.
fn window_reset(info: &Value, name: &str, now: u64) -> Option<u64> {
    first_ahead(
        [
            info["unifiedWindows"][name]["resetsAt"].as_u64(),
            (name == "overage")
                .then(|| info["overageResetsAt"].as_u64())
                .flatten(),
        ],
        now,
    )
}

/// Of resets named in Unix seconds, the first still ahead of `now`, else
/// the first named; in Unix ms.
fn first_ahead<const N: usize>(named: [Option<u64>; N], now: u64) -> Option<u64> {
    let mut named = named.into_iter().flatten().map(|s| s.saturating_mul(1000));
    let first = named.next()?;
    Some(if first > now {
        first
    } else {
        named.find(|&ms| ms > now).unwrap_or(first)
    })
}

/// The wall clock in Unix milliseconds.
#[allow(
    dead_code,
    reason = "the stream parser (Plan 6A Task 10) reads the wall clock through it"
)]
pub(crate) fn now_ms() -> u64 {
    (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests;

/// Randomized tests: any run of events, shaped like the CLI's or not,
/// keeps the limits sane.
#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::value;
    use proptest::prelude::*;
    use serde_json::json;

    fn window() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(json!("five_hour")),
            Just(json!("seven_day")),
            Just(json!("overage")),
            Just(json!("")),
            value(),
        ]
    }

    fn number() -> impl Strategy<Value = Value> {
        prop_oneof![
            (0u64..4000).prop_map(|n| json!(n)),
            any::<u64>().prop_map(|n| json!(n)),
            (-2.0f64..3.0).prop_map(|f| json!(f)),
            value(),
        ]
    }

    fn status() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(json!("allowed")),
            Just(json!("allowed_warning")),
            Just(json!("rejected")),
            value(),
        ]
    }

    /// A `rate_limit_event`'s info, its fields now and then wrong.
    fn event() -> impl Strategy<Value = Value> {
        let named = (status(), number(), number());
        prop_oneof![
            4 => (
                window(),
                status(),
                (number(), number(), number()),
                prop::collection::vec(
                    (prop::sample::select(vec!["five_hour", "seven_day", "overage", "x"]), named),
                    0..3,
                ),
                (status(), any::<bool>()),
            )
                .prop_map(|(kind, status, (used, at, over_at), windows, (over, using))| {
                    let windows: serde_json::Map<String, Value> = windows
                        .into_iter()
                        .map(|(name, (s, u, r))| {
                            (name.to_string(), json!({"status": s, "utilization": u, "resetsAt": r}))
                        })
                        .collect();
                    json!({"rateLimitType": kind, "status": status, "utilization": used,
                        "resetsAt": at, "overageResetsAt": over_at, "overageStatus": over,
                        "isUsingOverage": using, "unifiedWindows": windows})
                }),
            1 => value(),
        ]
    }

    proptest! {
        #![proptest_config(h7_test_support::prop::config(32))]

        #[test]
        fn any_events_keep_the_limits_sane(
            events in prop::collection::vec((event(), 0u64..4_000_000, any::<bool>()), 0..8),
        ) {
            let mut limits = RateLimits::new();
            let mut now = 0u64;
            for (info, step, huge) in &events {
                now = if *huge { u64::MAX - step } else { now.saturating_add(*step) };
                let changed = limits.update(info, now);
                if let Some(changed) = &changed {
                    prop_assert_eq!(Some(changed), limits.current());
                }
                if let Some(current) = limits.current() {
                    for used in [current.session, current.weekly].into_iter().flatten() {
                        prop_assert!((0.0..=1.0).contains(&used), "{}", used);
                    }
                    if current.resets_at_ms.is_some() {
                        prop_assert!(current.limited);
                    }
                    prop_assert!(!(current.limited && current.paid_extra));
                }
            }
        }
    }
}
