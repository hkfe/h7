//! The 0.5 parser's rate-limit tests, run against [`RateLimits`] through a
//! stand-in parser that feeds it `rate_limit_event` lines.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::Limits;
use serde_json::{Value, json};

use super::RateLimits;

const TEXT: &str = include_str!("../../tests/fixtures/text.jsonl");
const TOOL: &str = include_str!("../../tests/fixtures/tool.jsonl");

/// Stands in for the parser: only `rate_limit_event` lines count.
struct Parser {
    limits: RateLimits,
    clock: Option<u64>,
}

impl Parser {
    fn new() -> Parser {
        Parser {
            limits: RateLimits::new(),
            clock: None,
        }
    }

    fn set_clock(&mut self, now_ms: u64) {
        self.clock = Some(now_ms);
    }

    fn line(&mut self, line: &str) -> Vec<Limits> {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        if value["type"] != "rate_limit_event" {
            return Vec::new();
        }
        let now = self.clock.unwrap_or_else(super::now_ms);
        self.limits
            .update(&value["rate_limit_info"], now)
            .into_iter()
            .collect()
    }
}

fn parse_all(fixture: &str) -> Vec<Limits> {
    let mut parser = Parser::new();
    fixture.lines().flat_map(|line| parser.line(line)).collect()
}

fn limits(events: Vec<Limits>) -> Vec<Limits> {
    events
}

#[test]
fn a_rate_limit_event_becomes_the_limits() {
    assert_eq!(
        limits(parse_all(TEXT)),
        [Limits {
            session: Some(0.25),
            weekly: Some(0.21),
            resets_at_ms: None,
            limited: false,
        }]
    );
}

#[test]
fn limits_are_reported_again_only_when_they_change() {
    // The two recorded events differ in the 5-hour window: 25%, then 26%.
    let seen = limits(parse_all(TOOL));
    let sessions: Vec<_> = seen.iter().map(|l| l.session).collect();
    assert_eq!(sessions, [Some(0.25), Some(0.26)]);
    let line = TEXT.lines().nth(2).unwrap();
    let mut parser = Parser::new();
    assert_eq!(limits(parser.line(line)).len(), 1);
    assert!(parser.line(line).is_empty());
}

/// A rate limit event in the recorded format, hand-built: `status` is
/// the top-level status, `five_hour` the 5-hour window's use.
fn rate_limit(status: &str, five_hour: Option<f64>) -> String {
    let mut windows = json!({});
    if let Some(utilization) = five_hour {
        windows["five_hour"] =
            json!({"utilization": utilization, "resetsAt": 1796593800, "status": status});
    }
    json!({"type": "rate_limit_event", "rate_limit_info": {
        "status": status, "resetsAt": 1796593800, "rateLimitType": "five_hour",
        "isUsingOverage": false, "unifiedWindows": windows}})
    .to_string()
}

#[test]
fn a_rejected_rate_limit_is_limited_until_its_reset() {
    let mut parser = Parser::new();
    parser.line(TEXT.lines().nth(2).unwrap());
    // The weekly window is not in this event: the last one known is kept.
    assert_eq!(
        limits(parser.line(&rate_limit("rejected", Some(1.0)))),
        [Limits {
            session: Some(1.0),
            weekly: Some(0.21),
            resets_at_ms: Some(1_796_593_800_000),
            limited: true,
        }]
    );
    assert_eq!(
        limits(parser.line(&rate_limit("allowed", Some(0.0)))),
        [Limits {
            session: Some(0.0),
            weekly: Some(0.21),
            resets_at_ms: None,
            limited: false,
        }]
    );
}

#[test]
fn a_rate_limit_event_without_its_info_says_nothing() {
    let mut parser = Parser::new();
    assert!(parser.line(r#"{"type":"rate_limit_event"}"#).is_empty());
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":"wrong"}"#)
            .is_empty()
    );
}

/// `rate_limit`'s event with the given `rate_limit_info` fields replaced.
fn rate_limit_with(status: &str, fields: Value) -> String {
    let mut event: Value = serde_json::from_str(&rate_limit(status, Some(1.0))).unwrap();
    for (key, value) in fields.as_object().unwrap() {
        event["rate_limit_info"][key] = value.clone();
    }
    event.to_string()
}

#[test]
fn a_rejected_plan_window_on_extra_usage_is_not_limited() {
    let mut parser = Parser::new();
    let overage = json!({"isUsingOverage": true, "overageStatus": "allowed"});
    let seen = limits(parser.line(&rate_limit_with("rejected", overage)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    let warning = json!({"isUsingOverage": false, "overageStatus": "allowed_warning"});
    assert!(
        parser
            .line(&rate_limit_with("rejected", warning))
            .is_empty()
    );
    // Extra usage runs out too: now turns are refused.
    let refused = json!({"isUsingOverage": false, "overageStatus": "rejected"});
    let seen = limits(parser.line(&rate_limit_with("rejected", refused)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(1_796_593_800_000));
}

#[test]
fn using_extra_usage_alone_keeps_a_rejected_plan_window_open() {
    let mut parser = Parser::new();
    let using = json!({"isUsingOverage": true, "overageStatus": "rejected"});
    let seen = limits(parser.line(&rate_limit_with("rejected", using)));
    assert!(!seen[0].limited);
}

#[test]
fn a_weekly_rejection_resets_with_the_weekly_window() {
    let mut parser = Parser::new();
    let weekly = json!({
        "rateLimitType": "seven_day", "resetsAt": 1797000000, "overageStatus": "rejected",
        "unifiedWindows": {
            "five_hour": {"utilization": 0.3, "resetsAt": 1796593800, "status": "allowed"},
            "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
        },
    });
    let seen = limits(parser.line(&rate_limit_with("rejected", weekly)));
    assert_eq!(
        seen,
        [Limits {
            session: Some(0.3),
            weekly: Some(1.0),
            resets_at_ms: Some(1_797_000_000_000),
            limited: true,
        }]
    );
}

/// A reset in Unix seconds that has not passed yet (2100-01-01).
const LATER: u64 = 4_102_444_800;

/// No reset anywhere in the event and no window use.
fn bare(fields: Value) -> String {
    let mut info = json!({"resetsAt": null, "unifiedWindows": null});
    for (key, value) in fields.as_object().unwrap() {
        info[key] = value.clone();
    }
    rate_limit_with("rejected", info)
}

#[test]
fn a_rejection_without_its_reset_falls_back() {
    let mut parser = Parser::new();
    // No top-level `resetsAt`: the limiting window's is used.
    let partial = json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", partial)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // Neither: the last reset known is kept.
    let seen = limits(parser.line(&bare(
        json!({"overageStatus": "rejected", "utilization": 0.99}),
    )));
    assert_eq!(seen[0].session, Some(0.99));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_seen_before_the_rejection_is_kept() {
    let mut parser = Parser::new();
    let warning = json!({"status": "allowed_warning", "resetsAt": LATER, "utilization": 0.9});
    let seen = limits(parser.line(&rate_limit_with("allowed_warning", warning)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_seen_on_extra_usage_is_kept_when_it_runs_out() {
    let mut parser = Parser::new();
    let using = json!({"isUsingOverage": true, "overageStatus": "allowed", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", using)));
    assert!(!seen[0].limited);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_that_has_passed_is_not_kept() {
    let mut parser = Parser::new();
    // The window's reset, 1796593800, is in the past.
    let warning = json!({"status": "allowed_warning"});
    parser.line(&rate_limit_with("allowed_warning", warning));
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn extra_usage_running_out_resets_at_its_own_reset() {
    let mut parser = Parser::new();
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected",
        "overageResetsAt": LATER});
    let seen = limits(parser.line(&bare(overage)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A later one that names no reset keeps it.
    let mut parser = Parser::new();
    let allowed = json!({"status": "allowed", "overageStatus": "allowed",
        "overageResetsAt": LATER});
    parser.line(&rate_limit_with("allowed", allowed));
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    let seen = limits(parser.line(&bare(overage)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_passed_nested_overage_reset_does_not_hide_overage_resets_at() {
    let mut parser = Parser::new();
    let allowed = json!({"status": "allowed", "overageStatus": "allowed",
        "overageResetsAt": LATER, "unifiedWindows": {"overage": {"resetsAt": 1}}});
    parser.line(&rate_limit_with("allowed", allowed));
    let overage = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    let seen = limits(parser.line(&bare(overage)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_in_an_event_without_a_status_is_kept() {
    let mut parser = Parser::new();
    // No known status, only the five-hour window's use and reset.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"five_hour": {"utilization": 0.8, "resetsAt": LATER}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert_eq!(seen[0].session, Some(0.8));
    assert!(!seen[0].limited);
    // The five-hour rejection that follows names no reset.
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_only_event_is_kept() {
    let mut parser = Parser::new();
    // No status and no use: nothing to report, but the reset is kept.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "five_hour", "resetsAt": LATER}});
    assert!(parser.line(&update.to_string()).is_empty());
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_reset_learned_after_the_rejection_waits_for_the_next_status() {
    let mut parser = Parser::new();
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // The window's reset, in an event with no status: only the use changes.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"five_hour": {"utilization": 1.0, "resetsAt": LATER}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // The next rejection, which names no reset, uses it.
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // Another window's reset does not count.
    let mut parser = Parser::new();
    parser.line(&bare(json!({"overageStatus": "rejected"})));
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "seven_day", "resetsAt": LATER}});
    assert!(parser.line(&update.to_string()).is_empty());
    assert!(
        parser
            .line(&bare(json!({"overageStatus": "rejected"})))
            .is_empty()
    );
}

#[test]
fn a_passed_reset_does_not_replace_one_still_ahead() {
    let mut parser = Parser::new();
    let rejected = json!({"overageStatus": "rejected", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", rejected)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A stale update with no status.
    let stale = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "five_hour", "resetsAt": 1}});
    parser.line(&stale.to_string());
    let seen = parser.line(&bare(
        json!({"overageStatus": "rejected", "utilization": 0.99}),
    ));
    let seen = limits(seen);
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_inferred_window_keeps_its_own_reset() {
    let mut parser = Parser::new();
    // The top-level reset is the five-hour window's, an hour sooner.
    let info = json!({"resetsAt": LATER - 3600, "rateLimitType": null, "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day_opus": {"status": "rejected", "resetsAt": LATER}}});
    parser.line(&rate_limit_with("allowed", info));
    let opus = json!({"overageStatus": "rejected", "rateLimitType": "seven_day_opus"});
    let seen = limits(parser.line(&bare(opus)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_rejection_with_a_passed_reset_keeps_the_one_still_ahead() {
    let mut parser = Parser::new();
    let ahead = json!({"overageStatus": "rejected", "resetsAt": LATER});
    let seen = limits(parser.line(&rate_limit_with("rejected", ahead)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A second rejection names only resets that have passed.
    let passed = json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 0.99, "resetsAt": 1, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", passed)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // A passed top-level reset does not hide the window's own.
    let mut parser = Parser::new();
    let info = json!({"overageStatus": "rejected", "resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_inferred_window_does_not_take_the_top_level_reset_or_use() {
    let mut parser = Parser::new();
    // The top-level reset and use are the five-hour window's.
    let info = json!({"resetsAt": LATER - 3600, "utilization": 0.4, "rateLimitType": null,
    "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day": {"status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", info)));
    assert_eq!(seen[0].weekly, None);
    let weekly = json!({"overageStatus": "rejected", "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&bare(weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_rejection_that_names_no_window_uses_its_top_level_reset() {
    let mut parser = Parser::new();
    let rejected = json!({"overageStatus": "rejected", "rateLimitType": null,
        "resetsAt": LATER - 3600});
    let seen = limits(parser.line(&bare(rejected)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some((LATER - 3600) * 1000));
}

#[test]
fn a_reset_is_not_kept_for_another_window() {
    let mut parser = Parser::new();
    // A five-hour reset that has not passed yet.
    let session = json!({"overageStatus": "rejected", "resetsAt": LATER, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", session)));
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
    // The weekly window now binds, with no reset of its own anywhere.
    let weekly = json!({"resetsAt": null, "overageStatus": "rejected", "unifiedWindows": null,
        "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&rate_limit_with("rejected", weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_rejection_without_its_window_uses_the_one_rejected_window() {
    let mut parser = Parser::new();
    let info = json!({"resetsAt": null, "rateLimitType": null, "overageStatus": "rejected",
    "unifiedWindows": {
        "five_hour": {"utilization": 0.3, "resetsAt": 1796593800, "status": "allowed"},
        "seven_day": {"utilization": 1.0, "resetsAt": 1797000000, "status": "rejected"},
    }});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(1_797_000_000_000));
    // Two rejected windows: both must reset, so the later reset counts,
    // never the top-level one.
    let mut parser = Parser::new();
    let both = json!({"resetsAt": LATER - 7200, "rateLimitType": null,
    "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"},
        "seven_day": {"utilization": 1.0, "resetsAt": LATER, "status": "rejected"},
    }});
    let seen = limits(parser.line(&rate_limit_with("rejected", both)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_rejected_window_counts_whatever_window_is_named() {
    let mut parser = Parser::new();
    // The named five-hour window is allowed, the weekly one rejected.
    let info = json!({"rateLimitType": "five_hour", "resetsAt": LATER - 3600,
    "overageStatus": "rejected", "unifiedWindows": {
        "five_hour": {"status": "allowed", "resetsAt": LATER - 3600},
        "seven_day": {"status": "rejected", "resetsAt": LATER}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", info)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn a_use_from_before_the_window_rolled_over_is_cleared() {
    let mut parser = Parser::new();
    // The five-hour window is full; its reset has passed.
    let full = json!({"resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": 1, "status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", full)));
    assert_eq!(seen[0].session, Some(1.0));
    // A new reset, no use: the old use is stale.
    let next = json!({"resetsAt": LATER, "unifiedWindows": null});
    let seen = limits(parser.line(&rate_limit_with("allowed", next)));
    assert_eq!(seen[0].session, None);
    // A reset still ahead keeps the use.
    let mut parser = Parser::new();
    let full = json!({"resetsAt": LATER, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER, "status": "allowed"}}});
    parser.line(&rate_limit_with("allowed", full));
    let next = json!({"resetsAt": LATER, "unifiedWindows": {"seven_day": {"utilization": 0.5}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", next)));
    assert_eq!((seen[0].session, seen[0].weekly), (Some(1.0), Some(0.5)));
}

#[test]
fn a_use_after_the_window_rolled_over_is_kept_in_either_order() {
    // The old reset has passed: a use with no reset, and a new reset with
    // no use, arrive in either order.
    let full = json!({"resetsAt": 1, "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": 1, "status": "allowed"}}});
    let fresh = rate_limit_with(
        "allowed",
        json!({"resetsAt": null, "unifiedWindows": {"five_hour": {"utilization": 0.05}}}),
    );
    let next = rate_limit_with(
        "allowed",
        json!({"resetsAt": LATER, "unifiedWindows": null}),
    );
    for order in [[&fresh, &next], [&next, &fresh]] {
        let mut parser = Parser::new();
        parser.line(&rate_limit_with("allowed", full.clone()));
        let seen: Vec<_> = order
            .iter()
            .flat_map(|line| limits(parser.line(line)))
            .collect();
        assert_eq!(seen.last().unwrap().session, Some(0.05));
    }
}

/// A rejection that names no window, with both plan windows rejected.
fn both_rejected(five_hour: Value, seven_day: Value) -> String {
    bare(
        json!({"overageStatus": "rejected", "rateLimitType": null, "unifiedWindows": {
        "five_hour": five_hour, "seven_day": seven_day}}),
    )
}

#[test]
fn one_of_several_rejected_windows_does_not_bring_its_earlier_reset() {
    // Whether or not the rejection names one of the windows.
    for named in [json!(null), json!("five_hour")] {
        let mut parser = Parser::new();
        let rejection = bare(
            json!({"overageStatus": "rejected", "rateLimitType": named.clone(),
        "unifiedWindows": {
            "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
            "seven_day": {"status": "rejected", "resetsAt": LATER}}}),
        );
        let seen = limits(parser.line(&rejection));
        assert!(seen[0].limited, "{named}");
        assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000), "{named}");
        // No status; only the five-hour window is shown, still rejected.
        let update = json!({"type": "rate_limit_event", "rate_limit_info": {
            "unifiedWindows": {"five_hour": {"status": "rejected", "resetsAt": LATER - 3600}}}});
        assert!(parser.line(&update.to_string()).is_empty());
        // No status; the five-hour window allowed again: the weekly one
        // still limits.
        let update = json!({"type": "rate_limit_event", "rate_limit_info": {
            "unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.1}}}});
        let seen = limits(parser.line(&update.to_string()));
        assert!(seen[0].limited, "{named}");
        assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000), "{named}");
    }
}

#[test]
fn a_reset_learned_late_for_one_of_several_rejected_windows_counts() {
    let mut parser = Parser::new();
    // The weekly window names no reset: when the rejection ends is unknown.
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected", "resetsAt": LATER - 3600}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // No status; the weekly reset is kept for the next rejection.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"seven_day": {"resetsAt": LATER}}}});
    assert!(parser.line(&update.to_string()).is_empty());
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected"}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn only_a_status_ends_a_rejection() {
    let mut parser = Parser::new();
    let ahead = json!({"overageStatus": "rejected", "resetsAt": LATER - 3600,
    "unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": LATER - 3600, "status": "rejected"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", ahead)));
    assert!(seen[0].limited);
    // No status: the window shown allowed in a new period, extra usage in
    // use or allowed, or a new reset. Only the use changes.
    let updates = [
        json!({"unifiedWindows": {"five_hour": {"status": "allowed", "utilization": 0.02,
            "resetsAt": LATER}}}),
        json!({"rateLimitType": "five_hour", "isUsingOverage": true, "utilization": 0.03}),
        json!({"rateLimitType": "five_hour", "overageStatus": "allowed", "utilization": 0.04,
            "unifiedWindows": {"overage": {"status": "allowed"}}}),
        json!({"rateLimitType": "five_hour", "resetsAt": LATER, "utilization": 0.05}),
    ];
    for update in updates {
        let line = json!({"type": "rate_limit_event", "rate_limit_info": update.clone()});
        let seen = limits(parser.line(&line.to_string()));
        assert!(seen[0].limited, "{update}");
        assert_eq!(
            seen[0].resets_at_ms,
            Some((LATER - 3600) * 1000),
            "{update}"
        );
    }
    let allowed = json!({"unifiedWindows": {"five_hour": {"status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("allowed", allowed)));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

/// A time for tests that set the parser's clock, in Unix seconds (2033).
const NOW: u64 = 2_000_000_000;

#[test]
fn a_passed_reset_does_not_cancel_a_new_rejection() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let warning = json!({"resetsAt": NOW + 100, "unifiedWindows": {
        "five_hour": {"utilization": 0.9, "resetsAt": NOW + 100, "status": "allowed_warning"}}});
    parser.line(&rate_limit_with("allowed_warning", warning));
    // The warning's reset passes; then a rejection that names no reset.
    parser.set_clock((NOW + 200) * 1000);
    let seen = limits(parser.line(&bare(json!({"overageStatus": "rejected"}))));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
    // No status: a new five-hour reset does not end the rejection.
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": {
        "five_hour": {"utilization": 1.0, "resetsAt": NOW + 18_000}}}});
    let seen = limits(parser.line(&update.to_string()));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_passed_window_does_not_block_the_next_deadline() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected", "resetsAt": NOW + 100}),
        json!({"status": "rejected", "resetsAt": NOW + 200}),
    )));
    assert_eq!(seen[0].resets_at_ms, Some((NOW + 200) * 1000));
    // The five-hour reset passes, and the weekly one moves later.
    parser.set_clock((NOW + 150) * 1000);
    let update = json!({"type": "rate_limit_event", "rate_limit_info": {
        "unifiedWindows": {"seven_day": {"resetsAt": NOW + 300}}}});
    assert!(parser.line(&update.to_string()).is_empty());
    // The next status names only the weekly window: its new reset counts.
    let weekly = json!({"overageStatus": "rejected", "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&bare(weekly)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some((NOW + 300) * 1000));
    // Both still shown rejected: the five-hour window's new reset is
    // unknown, so the deadline is too.
    let seen = limits(parser.line(&both_rejected(
        json!({"status": "rejected"}),
        json!({"status": "rejected"}),
    )));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_use_seen_before_its_reset_is_cleared_after_the_rollover() {
    let mut parser = Parser::new();
    parser.set_clock(NOW * 1000);
    let event = |info: Value| json!({"type": "rate_limit_event", "rate_limit_info": info});
    let use_only = event(json!({"unifiedWindows": {"five_hour": {"utilization": 0.96}}}));
    let seen = limits(parser.line(&use_only.to_string()));
    assert_eq!(seen[0].session, Some(0.96));
    // The reset, on its own: nothing to report yet.
    let reset = event(json!({"rateLimitType": "five_hour", "resetsAt": NOW + 100}));
    assert!(parser.line(&reset.to_string()).is_empty());
    // It passes, and the next one is known: the use was the old period's.
    parser.set_clock((NOW + 200) * 1000);
    let next = event(json!({"rateLimitType": "five_hour", "resetsAt": NOW + 18_000}));
    let seen = limits(parser.line(&next.to_string()));
    assert_eq!(seen[0].session, None);
}

#[test]
fn a_nested_overage_status_counts_both_ways() {
    let mut parser = Parser::new();
    // Extra usage shown allowed only by its own window entry.
    let allowed = json!({"overageStatus": null, "unifiedWindows": {
        "five_hour": {"status": "rejected", "resetsAt": LATER},
        "overage": {"status": "allowed"}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", allowed)));
    assert!(!seen[0].limited);
    // And shown rejected the same way: it limits too.
    let rejected = json!({"overageStatus": null, "resetsAt": LATER - 3600, "unifiedWindows": {
        "five_hour": {"status": "rejected", "resetsAt": LATER - 3600},
        "overage": {"status": "rejected", "resetsAt": LATER}}});
    let seen = limits(parser.line(&rate_limit_with("rejected", rejected)));
    assert!(seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, Some(LATER * 1000));
}

#[test]
fn an_empty_rate_limit_info_says_nothing() {
    let mut parser = Parser::new();
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":{}}"#)
            .is_empty()
    );
}

#[test]
fn the_top_level_utilization_counts_for_its_window() {
    let mut parser = Parser::new();
    let session = json!({"unifiedWindows": null, "utilization": 0.4});
    let seen = limits(parser.line(&rate_limit_with("allowed", session)));
    assert_eq!(seen[0].session, Some(0.4));
    assert_eq!(seen[0].weekly, None);
    let weekly = json!({"unifiedWindows": null, "utilization": 0.7, "rateLimitType": "seven_day"});
    let seen = limits(parser.line(&rate_limit_with("allowed", weekly)));
    assert_eq!((seen[0].session, seen[0].weekly), (Some(0.4), Some(0.7)));
    // A window H7 does not show is ignored.
    let other =
        json!({"unifiedWindows": null, "utilization": 0.9, "rateLimitType": "seven_day_opus"});
    assert!(parser.line(&rate_limit_with("allowed", other)).is_empty());
}

#[test]
fn a_malformed_rate_limit_keeps_a_rejection() {
    let mut parser = Parser::new();
    let rejected = limits(parser.line(&rate_limit("rejected", Some(1.0))));
    assert!(rejected[0].limited);
    assert!(
        parser
            .line(r#"{"type":"rate_limit_event","rate_limit_info":{}}"#)
            .is_empty()
    );
    assert!(
        parser
            .line(&rate_limit_with("rejected", json!({"status": "unknown"})))
            .is_empty()
    );
    let seen = limits(parser.line(&rate_limit("allowed", Some(0.0))));
    assert!(!seen[0].limited);
    assert_eq!(seen[0].resets_at_ms, None);
}

#[test]
fn a_utilization_out_of_range_is_clamped() {
    let mut parser = Parser::new();
    let seen = limits(parser.line(&rate_limit("allowed_warning", Some(7.0))));
    assert_eq!(seen[0].session, Some(1.0));
    assert!(!seen[0].limited);
    let seen = limits(parser.line(&rate_limit("allowed", Some(-1.0))));
    assert_eq!(seen[0].session, Some(0.0));
}

#[test]
fn current_is_the_last_reported_limits() {
    let line = TEXT.lines().nth(2).unwrap();
    let info = &serde_json::from_str::<Value>(line).unwrap()["rate_limit_info"];
    let mut limits = RateLimits::new();
    assert_eq!(limits.current(), None);
    let reported = limits.update(info, 0).unwrap();
    assert_eq!(limits.current(), Some(&reported));
    // An unchanged event reports nothing and keeps the last limits.
    assert_eq!(limits.update(info, 0), None);
    assert_eq!(limits.current(), Some(&reported));
}

// A reset at this very millisecond has passed: the next one ahead counts,
// else the first named.
#[test]
fn a_reset_at_now_is_not_ahead() {
    assert_eq!(super::first_ahead([Some(5), Some(9)], 5_000), Some(9_000));
    assert_eq!(super::first_ahead([Some(9), Some(7)], 5_000), Some(9_000));
    assert_eq!(super::first_ahead([Some(1), Some(5)], 5_000), Some(1_000));
    assert_eq!(super::first_ahead([None, None], 5_000), None);
    let mut limits = RateLimits::new();
    limits.resets.insert("five_hour".into(), 5_000);
    assert_eq!(limits.reset_ahead("five_hour", 5_000), None);
    assert_eq!(limits.reset_ahead("five_hour", 4_999), Some(5_000));
}

// A reset that has just passed does not replace one still ahead.
#[test]
fn a_reset_at_now_does_not_replace_one_ahead() {
    let mut limits = RateLimits::new();
    limits.resets.insert("five_hour".into(), 9_000);
    let info = json!({"unifiedWindows": {"five_hour": {"resetsAt": 5}}});
    limits.remember_resets(&info, "", None, 5_000);
    assert_eq!(limits.resets.get("five_hour"), Some(&9_000));
}

// Extra usage counts as rejected by `overageStatus` only when it is the
// named window and says so, and only once.
#[test]
fn extra_usage_is_shown_rejected_once_and_only_when_it_is() {
    let allowed = json!({"rateLimitType": "overage", "overageStatus": "allowed"});
    assert!(super::shown_rejected(&allowed).is_empty());
    let both = json!({"rateLimitType": "overage", "overageStatus": "rejected",
                      "unifiedWindows": {"overage": {"status": "rejected"}}});
    assert_eq!(super::shown_rejected(&both), ["overage"]);
    let top = json!({"rateLimitType": "overage", "overageStatus": "rejected"});
    assert_eq!(super::shown_rejected(&top), ["overage"]);
}
