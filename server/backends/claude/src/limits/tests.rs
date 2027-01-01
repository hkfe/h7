//! [`RateLimits`], one table per rule. Each row is a run of
//! `rate_limit_info` values, each at a time, with what it should report or
//! leave. Every step also checks the rule that holds for all of them: a
//! report is the new `current()` and differs from the one before, and an
//! event that reports nothing changes nothing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};

use super::RateLimits;

const TEXT: &str = include_str!("../../tests/fixtures/text.jsonl");
const TOOL: &str = include_str!("../../tests/fixtures/tool.jsonl");

/// The clock, in Unix seconds, of rows that do not set one (2026-12-26):
/// the recorded resets below have passed and [`LATER`] has not.
const TODAY: u64 = 1_798_243_200;
/// The recorded five-hour reset, passed at [`TODAY`].
const PAST: u64 = 1_796_593_800;
/// A reset that has not passed (2100-01-01).
const LATER: u64 = 4_102_444_800;
/// The clock of rows that move it (2033).
const NOW: u64 = 2_000_000_000;

/// The `rate_limit_info` of each `rate_limit_event` in a recorded stream.
fn recorded(fixture: &str) -> Vec<Value> {
    (fixture.lines())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["type"] == "rate_limit_event")
        .map(|line| line["rate_limit_info"].clone())
        .collect()
}

/// A five-hour event in the recorded format: `status` is the top-level
/// status and the window's, `five_hour` the window's use.
fn rate_limit(status: &str, five_hour: Option<f64>) -> Value {
    let mut windows = json!({});
    if let Some(utilization) = five_hour {
        windows["five_hour"] =
            json!({"utilization": utilization, "resetsAt": PAST, "status": status});
    }
    json!({"status": status, "resetsAt": PAST, "rateLimitType": "five_hour",
        "isUsingOverage": false, "unifiedWindows": windows})
}

/// `rate_limit(status, Some(1.0))` with `fields` replaced.
fn rate_limit_with(status: &str, fields: Value) -> Value {
    let mut info = rate_limit(status, Some(1.0));
    for (key, value) in fields.as_object().unwrap() {
        info[key] = value.clone();
    }
    info
}

/// A five-hour rejection with no reset anywhere and no window use, then
/// `fields`.
fn bare(fields: Value) -> Value {
    let mut info = json!({"resetsAt": null, "unifiedWindows": null});
    for (key, value) in fields.as_object().unwrap() {
        info[key] = value.clone();
    }
    rate_limit_with("rejected", info)
}

/// A rejection that names no window, with both plan windows shown.
fn both_rejected(five_hour: Value, seven_day: Value) -> Value {
    bare(
        json!({"overageStatus": "rejected", "rateLimitType": null, "unifiedWindows": {
        "five_hour": five_hour, "seven_day": seven_day}}),
    )
}

/// What a step reports, and the limits it leaves; `None` is not checked.
#[derive(Clone, Copy, Default)]
struct Want {
    reported: Option<bool>,
    limited: Option<bool>,
    paid: Option<bool>,
    /// Unix seconds.
    until: Option<Option<u64>>,
    session: Option<Option<f64>>,
    weekly: Option<Option<f64>>,
}

/// The step reports new limits.
fn reported() -> Want {
    Want {
        reported: Some(true),
        ..Want::default()
    }
}

/// The step reports nothing.
fn silent() -> Want {
    Want {
        reported: Some(false),
        ..Want::default()
    }
}

/// Only the limits left are checked.
fn left() -> Want {
    Want::default()
}

impl Want {
    fn limited(self) -> Want {
        Want {
            limited: Some(true),
            ..self
        }
    }

    fn open(self) -> Want {
        Want {
            limited: Some(false),
            ..self
        }
    }

    /// Whether turns go on with paid extra usage.
    fn paid(self, paid: bool) -> Want {
        Want {
            paid: Some(paid),
            ..self
        }
    }

    fn until(self, reset: Option<u64>) -> Want {
        Want {
            until: Some(reset),
            ..self
        }
    }

    fn session(self, used: Option<f64>) -> Want {
        Want {
            session: Some(used),
            ..self
        }
    }

    fn weekly(self, used: Option<f64>) -> Want {
        Want {
            weekly: Some(used),
            ..self
        }
    }

    fn is(
        self,
        session: Option<f64>,
        weekly: Option<f64>,
        until: Option<u64>,
        limited: bool,
    ) -> Want {
        Want {
            limited: Some(limited),
            until: Some(until),
            session: Some(session),
            weekly: Some(weekly),
            ..self
        }
    }
}

struct Step {
    now_ms: u64,
    info: Value,
    want: Want,
}

/// A step at [`TODAY`].
fn ev(info: Value, want: Want) -> Step {
    at(TODAY, info, want)
}

/// A step at `secs`.
fn at(secs: u64, info: Value, want: Want) -> Step {
    at_ms(secs * 1000, info, want)
}

fn at_ms(now_ms: u64, info: Value, want: Want) -> Step {
    Step { now_ms, info, want }
}

/// Runs each row from no limits known.
fn check(rows: Vec<(&str, Vec<Step>)>) {
    for (case, steps) in rows {
        let mut limits = RateLimits::new();
        for (i, step) in steps.into_iter().enumerate() {
            let at = format!("{case}, step {}", i + 1);
            let before = limits.current().cloned();
            let got = limits.update(&step.info, step.now_ms);
            match &got {
                Some(new) => {
                    assert_eq!(limits.current(), Some(new), "{at}: a report is current");
                    assert_ne!(before.as_ref(), Some(new), "{at}: a report is a change");
                }
                None => assert_eq!(limits.current(), before.as_ref(), "{at}: changed silently"),
            }
            let want = step.want;
            if let Some(reported) = want.reported {
                assert_eq!(got.is_some(), reported, "{at}: reported");
            }
            let now = limits.current().cloned().unwrap_or_default();
            if let Some(limited) = want.limited {
                assert_eq!(now.limited, limited, "{at}: limited");
            }
            if let Some(paid) = want.paid {
                assert_eq!(now.paid_extra, paid, "{at}: paid extra usage");
            }
            if let Some(until) = want.until {
                assert_eq!(now.resets_at_ms, until.map(|s| s * 1000), "{at}: reset");
            }
            if let Some(session) = want.session {
                assert_eq!(now.session, session, "{at}: session");
            }
            if let Some(weekly) = want.weekly {
                assert_eq!(now.weekly, weekly, "{at}: weekly");
            }
        }
    }
}

// Limits are reported when an event changes them, and only then; the last
// report is `current()`, nothing before the first.
#[test]
fn limits_are_reported_only_when_they_change() {
    assert_eq!(RateLimits::new().current(), None);
    let text = recorded(TEXT);
    let tool = recorded(TOOL);
    check(vec![
        (
            "a recorded event",
            vec![ev(
                text[0].clone(),
                reported().is(Some(0.25), Some(0.21), None, false),
            )],
        ),
        (
            "two recorded events, 25% then 26%",
            vec![
                ev(tool[0].clone(), reported().session(Some(0.25))),
                ev(tool[1].clone(), reported().session(Some(0.26))),
            ],
        ),
        (
            "the same event again",
            vec![
                ev(text[0].clone(), reported()),
                ev(text[0].clone(), silent()),
            ],
        ),
    ]);
}

// A rejection limits until its reset. The named window's reset is the first
// still ahead of the top-level `resetsAt` and its own, else a passed one it
// names, else the last one known for that window while still ahead. A
// reset is kept whatever the status, only for its own window, and a passed
// one (a reset at this very millisecond has passed) never replaces one
// still ahead. Only an event with a status changes `limited`.
#[test]
fn a_rejection_limits_until_its_reset() {
    let text = recorded(TEXT);
    let learn = |secs: u64| json!({"unifiedWindows": {"five_hour": {"resetsAt": secs}}});
    let rejected = json!({"overageStatus": "rejected"});
    check(vec![
        (
            "rejected, then allowed; a window left out keeps its use",
            vec![
                ev(text[0].clone(), reported()),
                ev(
                    rate_limit("rejected", Some(1.0)),
                    reported().is(Some(1.0), Some(0.21), Some(PAST), true),
                ),
                ev(
                    rate_limit("allowed", Some(0.0)),
                    reported().is(Some(0.0), Some(0.21), None, false),
                ),
            ],
        ),
        (
            "a weekly rejection resets with the weekly window",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({
                        "rateLimitType": "seven_day", "resetsAt": 1797000000, "overageStatus": "rejected",
                        "unifiedWindows": {
                            "five_hour": {"utilization": 0.3, "resetsAt": PAST, "status": "allowed"},
                            "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
                        },
                    }),
                ),
                reported().is(Some(0.3), Some(1.0), Some(1_797_000_000), true),
            )],
        ),
        (
            "no top-level reset: the window's own, then the last known",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": {
                            "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}}),
                    ),
                    reported().limited().until(Some(LATER)),
                ),
                ev(
                    bare(json!({"overageStatus": "rejected", "utilization": 0.99})),
                    reported().limited().until(Some(LATER)).session(Some(0.99)),
                ),
            ],
        ),
        (
            "a reset seen on a warning is kept for the rejection",
            vec![
                ev(
                    rate_limit_with(
                        "allowed_warning",
                        json!({"status": "allowed_warning", "resetsAt": LATER, "utilization": 0.9}),
                    ),
                    reported().open().until(None),
                ),
                ev(
                    bare(rejected.clone()),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a passed reset is not kept",
            vec![
                ev(
                    rate_limit_with("allowed_warning", json!({"status": "allowed_warning"})),
                    reported(),
                ),
                ev(bare(rejected.clone()), reported().limited().until(None)),
            ],
        ),
        (
            "a reset in an event without a status is kept",
            vec![
                ev(
                    json!({"unifiedWindows": {"five_hour": {"utilization": 0.8, "resetsAt": LATER}}}),
                    reported().open().session(Some(0.8)),
                ),
                ev(
                    bare(rejected.clone()),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a reset-only event reports nothing but is kept",
            vec![
                ev(
                    json!({"rateLimitType": "five_hour", "resetsAt": LATER}),
                    silent(),
                ),
                ev(
                    bare(rejected.clone()),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a reset learned after the rejection waits for the next status",
            vec![
                ev(bare(rejected.clone()), reported().limited().until(None)),
                ev(
                    json!({"unifiedWindows": {"five_hour": {"utilization": 1.0, "resetsAt": LATER}}}),
                    reported().limited().until(None),
                ),
                ev(bare(rejected.clone()), reported().until(Some(LATER))),
            ],
        ),
        (
            "another window's reset does not count",
            vec![
                ev(bare(rejected.clone()), reported()),
                ev(
                    json!({"rateLimitType": "seven_day", "resetsAt": LATER}),
                    silent(),
                ),
                ev(bare(rejected.clone()), silent()),
            ],
        ),
        (
            "a weekly rejection does not take the five-hour reset",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": "rejected", "resetsAt": LATER, "unifiedWindows": {
                            "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}}),
                    ),
                    reported().until(Some(LATER)),
                ),
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": null,
                            "rateLimitType": "seven_day"}),
                    ),
                    reported().limited().until(None),
                ),
            ],
        ),
        (
            "a passed reset in a status-less event does not replace one ahead",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": "rejected", "resetsAt": LATER}),
                    ),
                    reported().until(Some(LATER)),
                ),
                ev(json!({"rateLimitType": "five_hour", "resetsAt": 1}), left()),
                ev(
                    bare(json!({"overageStatus": "rejected", "utilization": 0.99})),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a rejection naming only passed resets keeps the one ahead",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": "rejected", "resetsAt": LATER}),
                    ),
                    reported().until(Some(LATER)),
                ),
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
                            "five_hour": {"utilization": 0.99, "resetsAt": 1, "status": "rejected"}}}),
                    ),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a passed top-level reset does not hide the window's own",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
                        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}}),
                ),
                reported().until(Some(LATER)),
            )],
        ),
        (
            "of the resets named, the first ahead: the window's after a top-level one at now",
            vec![at(
                NOW,
                bare(
                    json!({"resetsAt": NOW, "unifiedWindows": {"five_hour": {"resetsAt": NOW + 4}}}),
                ),
                reported().limited().until(Some(NOW + 4)),
            )],
        ),
        (
            "of the resets named, the first ahead: the top-level one",
            vec![at(
                NOW,
                bare(
                    json!({"resetsAt": NOW + 9, "unifiedWindows": {"five_hour": {"resetsAt": NOW + 7}}}),
                ),
                reported().limited().until(Some(NOW + 9)),
            )],
        ),
        (
            "none of the resets named ahead: the first named",
            vec![at(
                NOW,
                bare(
                    json!({"resetsAt": NOW - 4, "unifiedWindows": {"five_hour": {"resetsAt": NOW}}}),
                ),
                reported().limited().until(Some(NOW - 4)),
            )],
        ),
        (
            "a known reset a millisecond ahead counts",
            vec![
                at(NOW, learn(NOW + 100), left()),
                at_ms(
                    (NOW + 100) * 1000 - 1,
                    bare(rejected.clone()),
                    reported().limited().until(Some(NOW + 100)),
                ),
            ],
        ),
        (
            "a known reset at this very millisecond has passed",
            vec![
                at(NOW, learn(NOW + 100), left()),
                at(
                    NOW + 100,
                    bare(rejected.clone()),
                    reported().limited().until(None),
                ),
            ],
        ),
        (
            "a reset at now does not replace one ahead",
            vec![
                at(NOW, learn(NOW + 100), left()),
                at(NOW, learn(NOW), left()),
                at(
                    NOW,
                    bare(rejected.clone()),
                    reported().limited().until(Some(NOW + 100)),
                ),
            ],
        ),
        (
            "a passed reset does not cancel a new rejection",
            vec![
                at(
                    NOW,
                    rate_limit_with(
                        "allowed_warning",
                        json!({"resetsAt": NOW + 100, "unifiedWindows": {
                            "five_hour": {"utilization": 0.9, "resetsAt": NOW + 100, "status": "allowed_warning"}}}),
                    ),
                    left(),
                ),
                at(
                    NOW + 200,
                    bare(rejected.clone()),
                    reported().limited().until(None),
                ),
                at(
                    NOW + 200,
                    json!({"unifiedWindows": {"five_hour": {"utilization": 1.0, "resetsAt": NOW + 18_000}}}),
                    reported().limited().until(None),
                ),
            ],
        ),
        (
            "only a status ends a rejection",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": "rejected", "resetsAt": LATER - 3600, "unifiedWindows": {
                            "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"}}}),
                    ),
                    reported().limited(),
                ),
                // No status: the window shown allowed in a new period,
                // extra usage in use or allowed, a new reset. Only the use
                // changes.
                ev(
                    json!({"unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.02,
                        "resetsAt": LATER}}}),
                    reported().limited().until(Some(LATER - 3600)),
                ),
                ev(
                    json!({"rateLimitType": "five_hour", "isUsingOverage": true, "utilization": 0.03}),
                    reported().limited().until(Some(LATER - 3600)),
                ),
                ev(
                    json!({"rateLimitType": "five_hour", "overageStatus": "allowed", "utilization": 0.04,
                        "unifiedWindows": {"overage": {"status": "allowed"}}}),
                    reported().limited().until(Some(LATER - 3600)),
                ),
                ev(
                    json!({"rateLimitType": "five_hour", "resetsAt": LATER, "utilization": 0.05}),
                    reported().limited().until(Some(LATER - 3600)),
                ),
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"unifiedWindows": {"five_hour": {"status": "allowed"}}}),
                    ),
                    reported().open().until(None),
                ),
            ],
        ),
    ]);
}

// The limiting windows are the one `rateLimitType` names plus each shown
// rejected by its own status; with no name and one shown rejected, that
// one is named. The rejection lasts until all of them reset: the latest
// reset, unknown while one of them is.
#[test]
fn a_rejection_lasts_until_every_limiting_window_resets() {
    let several = |named: Value| {
        vec![
            ev(
                bare(json!({"overageStatus": "rejected", "rateLimitType": named,
                    "unifiedWindows": {
                        "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
                        "seven_day": {"status": "rejected", "resetsAt": LATER}}})),
                reported().limited().until(Some(LATER)),
            ),
            // No status; only the five-hour window shown, still rejected.
            ev(
                json!({"unifiedWindows": {"five_hour": {"status": "rejected", "resetsAt": LATER - 3600}}}),
                silent(),
            ),
            // No status; the five-hour window allowed again: the weekly one
            // still limits.
            ev(
                json!({"unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.1}}}),
                reported().limited().until(Some(LATER)),
            ),
        ]
    };
    check(vec![
        (
            "no window named: the one shown rejected",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({"resetsAt": null, "rateLimitType": null, "overageStatus": "rejected",
                    "unifiedWindows": {
                        "five_hour": {"utilization": 0.3, "resetsAt": PAST, "status": "allowed"},
                        "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
                    }}),
                ),
                reported().limited().until(Some(1_797_000_000)),
            )],
        ),
        (
            "two shown rejected, none named: the later reset, not the top-level one",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({"resetsAt": LATER - 7200, "rateLimitType": null,
                    "overageStatus": "rejected", "unifiedWindows": {
                        "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"},
                        "seven_day": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"},
                    }}),
                ),
                reported().limited().until(Some(LATER)),
            )],
        ),
        (
            "a window shown rejected counts whatever window is named",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({"rateLimitType": "five_hour", "resetsAt": LATER - 3600,
                    "overageStatus": "rejected", "unifiedWindows": {
                        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
                        "seven_day": {"status": "rejected", "resetsAt": LATER}}}),
                ),
                reported().limited().until(Some(LATER)),
            )],
        ),
        (
            "one of several rejected windows, none named",
            several(json!(null)),
        ),
        (
            "one of several rejected windows, one named",
            several(json!("five_hour")),
        ),
        (
            "a reset learned late for one of several counts",
            vec![
                ev(
                    both_rejected(
                        json!({"status": "rejected", "resetsAt": LATER - 3600}),
                        json!({"status": "rejected"}),
                    ),
                    reported().limited().until(None),
                ),
                ev(
                    json!({"unifiedWindows": {"seven_day": {"resetsAt": LATER}}}),
                    silent(),
                ),
                ev(
                    both_rejected(json!({"status": "rejected"}), json!({"status": "rejected"})),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
        (
            "a passed window does not block the next deadline",
            vec![
                at(
                    NOW,
                    both_rejected(
                        json!({"status": "rejected", "resetsAt": NOW + 100}),
                        json!({"status": "rejected", "resetsAt": NOW + 200}),
                    ),
                    reported().until(Some(NOW + 200)),
                ),
                // The five-hour reset passes; the weekly one moves later.
                at(
                    NOW + 150,
                    json!({"unifiedWindows": {"seven_day": {"resetsAt": NOW + 300}}}),
                    silent(),
                ),
                at(
                    NOW + 150,
                    bare(json!({"overageStatus": "rejected", "rateLimitType": "seven_day"})),
                    reported().limited().until(Some(NOW + 300)),
                ),
                // Both shown rejected: the five-hour window's new reset is
                // unknown, so the deadline is too.
                at(
                    NOW + 150,
                    both_rejected(json!({"status": "rejected"}), json!({"status": "rejected"})),
                    reported().limited().until(None),
                ),
            ],
        ),
        (
            "an inferred window keeps its own reset",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"resetsAt": LATER - 3600, "rateLimitType": null, "unifiedWindows": {
                            "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
                            "seven_day_opus": {"status": "rejected", "resetsAt": LATER}}}),
                    ),
                    left(),
                ),
                ev(
                    bare(json!({"overageStatus": "rejected", "rateLimitType": "seven_day_opus"})),
                    reported().limited().until(Some(LATER)),
                ),
            ],
        ),
    ]);
}

// The top-level `resetsAt` and `utilization` belong to the window
// `rateLimitType` names: a window inferred from its own status takes
// neither, a window H7 does not show is ignored, and a rejection that names
// no window uses the top-level reset.
#[test]
fn top_level_fields_belong_to_the_named_window() {
    check(vec![
        (
            "the top-level use counts for its window",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"unifiedWindows": null, "utilization": 0.4}),
                    ),
                    reported().session(Some(0.4)).weekly(None),
                ),
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"unifiedWindows": null, "utilization": 0.7, "rateLimitType": "seven_day"}),
                    ),
                    reported().session(Some(0.4)).weekly(Some(0.7)),
                ),
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"unifiedWindows": null, "utilization": 0.9, "rateLimitType": "seven_day_opus"}),
                    ),
                    silent(),
                ),
            ],
        ),
        (
            "an inferred window takes neither the top-level reset nor use",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"resetsAt": LATER - 3600, "utilization": 0.4, "rateLimitType": null,
                        "unifiedWindows": {
                            "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
                            "seven_day": {"status": "rejected"}}}),
                    ),
                    reported().weekly(None),
                ),
                ev(
                    bare(json!({"overageStatus": "rejected", "rateLimitType": "seven_day"})),
                    reported().limited().until(None),
                ),
            ],
        ),
        (
            "a rejection that names no window uses its top-level reset",
            vec![ev(
                bare(
                    json!({"overageStatus": "rejected", "rateLimitType": null, "resetsAt": LATER - 3600}),
                ),
                reported().limited().until(Some(LATER - 3600)),
            )],
        ),
    ]);
}

// A rejection does not limit while extra usage (overage) is in use or
// allowed, by `isUsingOverage`, `overageStatus` or its own window entry.
// When extra usage is the named window and runs out, it limits until its
// own reset (`overageResetsAt`, or the last one known). On a plan window's
// rejection, `overageStatus: rejected` only says extra usage is not
// available: it adds no limiting window.
#[test]
fn extra_usage_keeps_turns_going_until_it_runs_out() {
    let overage_out = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    check(vec![
        (
            "a rejected plan window on extra usage",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"isUsingOverage": true, "overageStatus": "allowed"}),
                    ),
                    reported().open().paid(true).until(None),
                ),
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"isUsingOverage": false, "overageStatus": "allowed_warning"}),
                    ),
                    silent(),
                ),
                // Extra usage runs out too: now turns are refused.
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"isUsingOverage": false, "overageStatus": "rejected"}),
                    ),
                    reported().limited().paid(false).until(Some(PAST)),
                ),
            ],
        ),
        (
            "extra usage in use alone",
            vec![ev(
                rate_limit_with(
                    "rejected",
                    json!({"isUsingOverage": true, "overageStatus": "rejected"}),
                ),
                reported().open().paid(true),
            )],
        ),
        (
            "a reset seen on extra usage is kept when it runs out",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"isUsingOverage": true, "overageStatus": "allowed", "resetsAt": LATER}),
                    ),
                    reported().open().paid(true),
                ),
                ev(
                    bare(json!({"overageStatus": "rejected"})),
                    reported().limited().paid(false).until(Some(LATER)),
                ),
            ],
        ),
        (
            "extra usage running out resets at its own reset",
            vec![ev(
                bare(
                    json!({"rateLimitType": "overage", "overageStatus": "rejected",
                    "overageResetsAt": LATER}),
                ),
                reported().limited().paid(false).until(Some(LATER)),
            )],
        ),
        (
            "and a later rejection that names no reset keeps it",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"status": "allowed", "overageStatus": "allowed", "overageResetsAt": LATER}),
                    ),
                    left(),
                ),
                ev(bare(overage_out.clone()), reported().until(Some(LATER))),
            ],
        ),
        (
            "a passed nested overage reset does not hide overageResetsAt",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"status": "allowed", "overageStatus": "allowed",
                            "overageResetsAt": LATER, "unifiedWindows": {"overage": {"resetsAt": 1}}}),
                    ),
                    left(),
                ),
                ev(
                    bare(overage_out.clone()),
                    reported().limited().paid(false).until(Some(LATER)),
                ),
            ],
        ),
        (
            "extra usage shown by its own window entry, allowed then rejected",
            vec![
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": null, "unifiedWindows": {
                            "five_hour": {"status": "rejected", "resetsAt": LATER},
                            "overage": {"status": "allowed"}}}),
                    ),
                    reported().open().paid(true),
                ),
                ev(
                    rate_limit_with(
                        "rejected",
                        json!({"overageStatus": null, "resetsAt": LATER - 3600, "unifiedWindows": {
                            "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
                            "overage": {"status": "rejected", "resetsAt": LATER}}}),
                    ),
                    reported().limited().paid(false).until(Some(LATER)),
                ),
            ],
        ),
        (
            "named extra usage shown rejected both ways",
            vec![ev(
                bare(
                    json!({"rateLimitType": "overage", "overageStatus": "rejected",
                    "overageResetsAt": LATER, "unifiedWindows": {"overage": {"status": "rejected"}}}),
                ),
                reported().limited().paid(false).until(Some(LATER)),
            )],
        ),
        (
            "named extra usage still allowed",
            vec![ev(
                bare(json!({"rateLimitType": "overage", "overageStatus": "allowed"})),
                reported().open().paid(true).until(None),
            )],
        ),
        (
            "extra usage that is in use, then a new plan window",
            vec![
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"rateLimitType": "overage", "isUsingOverage": true, "overageStatus": "allowed"}),
                    ),
                    reported().open().paid(true),
                ),
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"isUsingOverage": false, "overageStatus": "allowed"}),
                    ),
                    reported().open().paid(false),
                ),
            ],
        ),
    ]);
}

// A window's use is cleared once the reset it belongs to has passed and a
// new one is known, when the info names no use; a use reported after the
// rollover is kept whichever arrives first.
#[test]
fn a_window_rolling_over_clears_its_old_use() {
    let full = |reset: u64| {
        rate_limit_with(
            "allowed",
            json!({"resetsAt": reset, "unifiedWindows": {
                "five_hour": {"utilization": 1.0, "resetsAt": reset, "status": "allowed"}}}),
        )
    };
    let fresh = rate_limit_with(
        "allowed",
        json!({"resetsAt": null, "unifiedWindows": {"five_hour": {"utilization": 0.05}}}),
    );
    let next = rate_limit_with(
        "allowed",
        json!({"resetsAt": LATER, "unifiedWindows": null}),
    );
    check(vec![
        (
            "a use from before the rollover",
            vec![
                ev(full(1), reported().session(Some(1.0))),
                ev(next.clone(), reported().session(None)),
            ],
        ),
        (
            "a reset still ahead keeps the use",
            vec![
                ev(full(LATER), left()),
                ev(
                    rate_limit_with(
                        "allowed",
                        json!({"resetsAt": LATER, "unifiedWindows": {"seven_day": {"utilization": 0.5}}}),
                    ),
                    reported().session(Some(1.0)).weekly(Some(0.5)),
                ),
            ],
        ),
        (
            "a new use, then the new reset",
            vec![
                ev(full(1), left()),
                ev(fresh.clone(), left()),
                ev(next.clone(), left().session(Some(0.05))),
            ],
        ),
        (
            "the new reset, then a new use",
            vec![
                ev(full(1), left()),
                ev(next.clone(), left()),
                ev(fresh.clone(), left().session(Some(0.05))),
            ],
        ),
        (
            "a use seen before its reset is known",
            vec![
                at(
                    NOW,
                    json!({"unifiedWindows": {"five_hour": {"utilization": 0.96}}}),
                    reported().session(Some(0.96)),
                ),
                at(
                    NOW,
                    json!({"rateLimitType": "five_hour", "resetsAt": NOW + 100}),
                    silent(),
                ),
                // It passes, and the next one is known: the use was the old
                // period's.
                at(
                    NOW + 200,
                    json!({"rateLimitType": "five_hour", "resetsAt": NOW + 18_000}),
                    reported().session(None),
                ),
            ],
        ),
    ]);
}

// An event that is not an object, is empty, or has a status H7 does not
// know reports nothing and leaves the limits as they were.
#[test]
fn a_malformed_event_keeps_the_limits() {
    check(vec![
        (
            "no info",
            vec![ev(Value::Null, silent()), ev(json!("wrong"), silent())],
        ),
        ("an empty info", vec![ev(json!({}), silent())]),
        (
            "a rejection kept through malformed events",
            vec![
                ev(rate_limit("rejected", Some(1.0)), reported().limited()),
                ev(Value::Null, silent().limited()),
                ev(json!("wrong"), silent().limited()),
                ev(json!({}), silent().limited()),
                ev(
                    rate_limit_with("rejected", json!({"status": "unknown"})),
                    silent().limited(),
                ),
                ev(
                    rate_limit("allowed", Some(0.0)),
                    reported().open().until(None),
                ),
            ],
        ),
    ]);
}

// A use is a fraction: out of range is clamped to 0 to 1.
#[test]
fn a_use_is_clamped_to_a_fraction() {
    check(vec![
        (
            "over 1",
            vec![ev(
                rate_limit("allowed_warning", Some(7.0)),
                reported().open().session(Some(1.0)),
            )],
        ),
        (
            "under 0",
            vec![ev(
                rate_limit("allowed", Some(-1.0)),
                reported().session(Some(0.0)),
            )],
        ),
    ]);
}
