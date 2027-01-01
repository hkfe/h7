use h7_backend_contract::{EventBody as Event, Limits, TurnStatus};
use serde_json::{Value, json};

use super::read;
use crate::Mapper;

fn window(used: u64, minutes: u64, resets_at: u64) -> Value {
    json!({"usedPercent":used, "windowDurationMins":minutes, "resetsAt":resets_at})
}

fn limits(session: f64, weekly: f64, limited: Option<u64>) -> Limits {
    Limits {
        session: Some(session),
        weekly: Some(weekly),
        resets_at_ms: limited,
        limited: limited.is_some(),
        paid_extra: false,
    }
}

/// A chat's mapper; each call returns only the limits it told.
#[derive(Default)]
struct Chat(Mapper);

impl Chat {
    fn tell(&mut self, method: &str, params: Value) -> Vec<Limits> {
        (self.0.notification(method, &params).into_iter())
            .filter_map(|event| match event {
                Event::Limits(limits) => Some(limits),
                _ => None,
            })
            .collect()
    }

    fn used(&mut self, percent: u64) -> Vec<Limits> {
        let snapshot = json!({"limitId":"codex", "primary":window(percent, 300, 1000),
                              "secondary":window(20, 10080, 9000)});
        self.tell("account/rateLimits/updated", json!({"rateLimits":snapshot}))
    }

    fn turn(&mut self, status: &str, answered: bool) -> Vec<Limits> {
        if answered {
            let item = json!({"type":"agentMessage", "id":"m", "text":"Hi"});
            assert_eq!(self.tell("item/completed", json!({"item":item})), []);
        }
        let turn = json!({"turn":{"id":"t", "status":status, "error":null}});
        self.tell("turn/completed", turn)
    }
}

fn refusal() -> Value {
    json!({"message":"You've hit your usage limit.", "codexErrorInfo":"usageLimitExceeded",
           "additionalDetails":null})
}

#[test]
fn a_limit_is_refused_and_clears_only_with_an_answer() {
    let mut chat = Chat::default();
    assert_eq!(chat.used(90), [limits(0.9, 0.2, None)]);
    assert_eq!(chat.used(90), [], "nothing new");
    let error = json!({"error":refusal(), "willRetry":false});
    assert_eq!(
        chat.tell("error", error),
        [limits(0.9, 0.2, Some(1_000_000))]
    );
    // The turn's own error repeats it.
    let turn = json!({"turn":{"id":"t", "status":"failed", "error":refusal()}});
    assert_eq!(chat.tell("turn/completed", turn), []);
    // Low percentages are no recovery, nor is a turn without an answer.
    assert_eq!(chat.used(1), []);
    assert_eq!(chat.turn("interrupted", true), []);
    assert_eq!(chat.turn("completed", false), []);
    assert_eq!(chat.turn("completed", true), [limits(0.01, 0.2, None)]);
}

#[test]
fn a_failed_turn_tells_the_limit_before_it_ends() {
    let mut mapper = Mapper::new();
    let turn = json!({"turn":{"id":"t", "status":"failed", "error":refusal()}});
    let events = mapper.notification("turn/completed", &turn);
    assert!(
        matches!(&events[..], [Event::Limits(l), Event::TurnEnded { status: TurnStatus::Failed, .. }]
            if l.limited && l.resets_at_ms.is_none()),
        "{events:?}"
    );
    // Codex never gave a percentage: the answer alone clears it.
    assert_eq!(Chat(mapper).turn("completed", true), [Limits::default()]);
}

#[test]
fn a_full_window_is_a_limit_unless_more_is_paid_for() {
    let mut chat = Chat::default();
    assert_eq!(chat.used(100), [limits(1.0, 0.2, Some(1_000_000))]);
    let mut chat = Chat::default();
    let paid = json!({"rateLimits":{"primary":window(100, 300, 1000),
                      "secondary":window(20, 10080, 9000), "credits":{"hasCredits":true}}});
    assert_eq!(
        chat.tell("account/rateLimits/updated", paid),
        [Limits {
            paid_extra: true,
            ..limits(1.0, 0.2, None)
        }]
    );
    // Credits that are not needed yet are not in use.
    let left = json!({"rateLimits":{"primary":window(99, 300, 1000)}});
    assert_eq!(
        chat.tell("account/rateLimits/updated", left),
        [limits(0.99, 0.2, None)]
    );
}

#[test]
fn other_errors_retries_and_other_limits_say_nothing() {
    let mut chat = Chat::default();
    for info in [
        json!(null),
        json!("rateLimitExceeded"),
        json!("newThing"),
        json!({"httpConnectionFailed":{"httpStatusCode":429}}),
    ] {
        let error = json!({"message":"usageLimitExceeded", "codexErrorInfo":info});
        assert_eq!(chat.tell("error", json!({"error":error})), [], "{error}");
    }
    let error = json!({"error":refusal(), "willRetry":true});
    assert_eq!(chat.tell("error", error), []);
    let other = json!({"rateLimits":{"limitId":"other-model", "primary":window(100, 300, 1000)}});
    assert_eq!(chat.tell("account/rateLimits/updated", other), []);
}

#[test]
fn a_read_says_what_is_left_or_that_it_does_not_know() {
    let two = json!({"primary":window(42, 300, 1000), "secondary":window(100, 10080, 9000)});
    let ask = |allowed: Value| read(&json!({"rateLimits":two, "ordinaryUsageAllowed":allowed}));
    // Codex's own word counts before the percentages.
    assert_eq!(ask(json!(true)), Some(limits(0.42, 1.0, None)));
    assert_eq!(ask(json!(false)), Some(limits(0.42, 1.0, Some(9_000_000))));
    assert_eq!(ask(json!(null)), Some(limits(0.42, 1.0, Some(9_000_000))));
    assert_eq!(
        read(&json!({"ordinaryUsageAllowed":true})),
        Some(Limits::default())
    );
    for odd in [json!({}), json!(null), json!({"rateLimits":{"primary":7}})] {
        assert_eq!(read(&odd), None, "{odd}");
    }
}
