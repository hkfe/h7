use h7_backend::{Event, LimitState, UsageCheck, UsageLimit};
use serde_json::{Value, json};

use super::read;
use crate::Mapper;

fn window(used: u64, minutes: u64, resets_at: u64) -> Value {
    json!({"usedPercent":used, "windowDurationMins":minutes, "resetsAt":resets_at})
}

fn limit(state: LimitState, used: f64, window: &str, resets_at: u64) -> UsageLimit {
    UsageLimit {
        state,
        used_percent: Some(used),
        resets_at: Some(resets_at),
        window: Some(window.into()),
    }
}

/// A chat's mapper; each call returns only the limits it told.
#[derive(Default)]
struct Chat(Mapper);

impl Chat {
    fn tell(&mut self, method: &str, params: Value) -> Vec<UsageLimit> {
        (self.0.notification(method, &params).into_iter())
            .filter_map(|event| match event {
                Event::UsageLimit(limit) => Some(limit),
                _ => None,
            })
            .collect()
    }

    fn update(&mut self, snapshot: Value) -> Vec<UsageLimit> {
        self.tell("account/rateLimits/updated", json!({"rateLimits":snapshot}))
    }

    fn used(&mut self, percent: u64) -> Vec<UsageLimit> {
        self.update(
            json!({"limitId":"codex", "primary":window(percent, 300, 1000),
            "secondary":window(20, 10080, 9000)}),
        )
    }

    fn turn(&mut self, status: &str, answered: bool) -> Vec<UsageLimit> {
        if answered {
            let item = json!({"type":"agentMessage", "id":"m", "text":"Hi"});
            assert_eq!(self.tell("item/completed", json!({"item":item})), []);
        }
        self.tell(
            "turn/completed",
            json!({"turn":{"id":"t", "status":status, "error":null}}),
        )
    }
}

fn refusal() -> Value {
    json!({"message":"You've hit your usage limit.", "codexErrorInfo":"usageLimitExceeded",
        "additionalDetails":null})
}

#[test]
fn a_limit_nears_is_refused_and_clears_only_with_an_answer() {
    let mut chat = Chat::default();
    assert_eq!(
        chat.used(20),
        [limit(LimitState::Ok, 20.0, "seven_day", 9000)]
    );
    assert_eq!(chat.used(89), []);
    assert_eq!(
        chat.used(90),
        [limit(LimitState::Warning, 90.0, "five_hour", 1000)]
    );
    let reached = limit(LimitState::Reached, 90.0, "five_hour", 1000);
    assert_eq!(
        chat.tell("error", json!({"error":refusal(), "willRetry":false})),
        [reached]
    );
    // The turn's own error repeats it.
    let turn = json!({"turn":{"id":"t", "status":"failed", "error":refusal()}});
    assert_eq!(chat.tell("turn/completed", turn), []);
    // Low percentages are no recovery, nor is a turn without an answer.
    assert_eq!(chat.used(1), []);
    assert_eq!(chat.turn("interrupted", true), []);
    assert_eq!(chat.turn("failed", true), []);
    assert_eq!(chat.turn("completed", false), []);
    assert_eq!(
        chat.turn("completed", true),
        [limit(LimitState::Ok, 20.0, "seven_day", 9000)]
    );
}

#[test]
fn a_failed_turn_tells_the_limit_before_it_ends() {
    let mut mapper = Mapper::new();
    let turn = json!({"turn":{"id":"t", "status":"failed", "error":refusal()}});
    let events = mapper.notification("turn/completed", &turn);
    assert!(
        matches!(&events[..], [Event::UsageLimit(limit), Event::TurnEnded { is_error: true, .. }]
            if *limit == UsageLimit::new(LimitState::Reached)),
        "{events:?}"
    );
    // Codex never gave a percentage: the answer alone clears it.
    let mut chat = Chat(mapper);
    assert_eq!(
        chat.turn("completed", true),
        [UsageLimit::new(LimitState::Ok)]
    );
}

#[test]
fn other_errors_and_retries_are_not_limits() {
    let mut chat = Chat::default();
    for info in [
        json!(null),
        json!("rateLimitExceeded"),
        json!("organizationSpendLimitExceeded"),
        json!("newThing"),
        json!({"httpConnectionFailed":{"httpStatusCode":429}}),
        json!(7),
    ] {
        let error = json!({"message":"usageLimitExceeded", "codexErrorInfo":info});
        assert_eq!(chat.tell("error", json!({"error":error})), [], "{error}");
    }
    assert_eq!(
        chat.tell("error", json!({"error":refusal(), "willRetry":true})),
        []
    );
}

#[test]
fn a_used_up_window_is_reached_unless_credits_pay() {
    let mut chat = Chat::default();
    // Both used up: the later reset counts.
    let full = json!({"primary":window(100, 300, 1000), "secondary":window(100, 10080, 9000)});
    assert_eq!(
        chat.update(full.clone()),
        [limit(LimitState::Reached, 100.0, "seven_day", 9000)]
    );
    // An answered turn does not clear a window that is still used up.
    assert_eq!(chat.turn("completed", true), []);

    let mut paying = Chat::default();
    let mut credited = full;
    credited["credits"] = json!({"hasCredits":true, "unlimited":false, "balance":"5"});
    credited["rateLimitReachedType"] = json!("rate_limit_reached");
    assert_eq!(
        paying.update(credited.clone()),
        [limit(LimitState::Warning, 100.0, "seven_day", 9000)]
    );
    // Sparse: credits left out are still there.
    credited["credits"] = json!(null);
    assert_eq!(paying.update(credited.clone()), []);
    credited["rateLimitReachedType"] = json!("workspace_member_usage_limit_reached");
    assert_eq!(
        paying.update(credited),
        [limit(LimitState::Reached, 100.0, "seven_day", 9000)]
    );
}

#[test]
fn a_models_own_limit_counts_only_when_it_refuses() {
    let mut chat = Chat::default();
    let own = json!({"limitId":"codex_other", "primary":window(95, 60, 500)});
    assert_eq!(chat.update(own), []);
    assert_eq!(
        chat.tell("error", json!({"error":refusal()})),
        [limit(LimitState::Reached, 95.0, "60_minutes", 500)]
    );
}

#[test]
fn odd_updates_say_nothing() {
    let mut chat = Chat::default();
    for snapshot in [
        json!(null),
        json!([]),
        json!({}),
        json!({"primary":null, "secondary":null}),
        json!({"primary":{"usedPercent":"9"}, "rateLimitReachedType":"someday"}),
    ] {
        assert_eq!(chat.update(snapshot.clone()), [], "{snapshot}");
    }
    assert_eq!(
        chat.update(
            json!({"primary":{"usedPercent":95, "windowDurationMins":"x",
            "resetsAt":1796593800000_u64}})
        ),
        [UsageLimit {
            state: LimitState::Warning,
            used_percent: Some(95.0),
            resets_at: Some(1796593800),
            window: None,
        }]
    );
}

fn known(result: Value) -> (LimitState, Option<bool>) {
    match read(&result) {
        UsageCheck::Known { limit, allowed } => (limit.state, allowed),
        other => panic!("{other:?} from {result}"),
    }
}

#[test]
fn a_read_goes_by_what_codex_allows() {
    let limits = |used| json!({"primary":window(used, 300, 1000), "secondary":null});
    assert_eq!(
        read(&json!({"ordinaryUsageAllowed":true, "rateLimits":limits(33)})),
        UsageCheck::Known {
            limit: limit(LimitState::Ok, 33.0, "five_hour", 1000),
            allowed: Some(true),
        }
    );
    for (allowed, used, state) in [
        (json!(true), 95, LimitState::Warning),
        (json!(true), 100, LimitState::Warning),
        (json!(false), 3, LimitState::Reached),
        (json!(null), 3, LimitState::Ok),
        (json!(null), 95, LimitState::Warning),
        (json!(null), 100, LimitState::Reached),
        (json!("yes"), 100, LimitState::Reached),
    ] {
        let result = json!({"ordinaryUsageAllowed":allowed, "rateLimits":limits(used)});
        assert_eq!(
            known(result),
            (state, allowed.as_bool()),
            "{allowed} {used}"
        );
    }
    let mut credited = limits(100);
    credited["credits"] = json!({"unlimited":true});
    assert_eq!(
        known(json!({"ordinaryUsageAllowed":false, "rateLimits":credited})),
        (LimitState::Warning, Some(false))
    );
    // No percentages, but a plain word.
    assert_eq!(
        known(json!({"ordinaryUsageAllowed":false})),
        (LimitState::Reached, Some(false))
    );
    for nothing in [
        json!(null),
        json!({}),
        json!({"rateLimits":{"primary":null}}),
    ] {
        assert!(
            matches!(read(&nothing), UsageCheck::Unknown { .. }),
            "{nothing}"
        );
    }
}
