//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Reply};
use h7_backend::{Approval, Event, Limits};
use serde_json::json;

use crate::session::Session;

fn on(fake: &FakeBackend, mode: Option<&str>) -> Session {
    Session::on(
        Arc::new(fake.clone()),
        PathBuf::from("."),
        None,
        None,
        mode.map(String::from),
        Vec::new(),
        0,
    )
}

/// The first event `wanted` matches, within a few seconds.
fn until(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = events.recv_timeout(left).expect("the event comes");
        if wanted(&event) {
            return event;
        }
    }
}

#[test]
fn a_session_runs_its_turns_on_the_backend_it_was_given() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = on(&fake, Some("acceptEdits"));
    let events = session.subscribe();
    session.send("hi").unwrap();
    assert_eq!(
        until(&events, |e| matches!(e, Event::Text { .. })),
        Event::Text {
            text: "echo: hi".into()
        }
    );
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let handles = fake.handles();
    assert_eq!(handles.len(), 1);
    assert_eq!(handles[0].launch.mode.as_deref(), Some("acceptEdits"));
    assert_eq!(handles[0].launch.cwd, PathBuf::from("."));
    assert_eq!(
        handles[0].calls(),
        [Call::Send {
            text: "hi".into(),
            images: 0
        }]
    );
    assert_eq!(session.status().session_id.as_deref(), Some("fake-1"));
}

#[test]
fn approving_a_plan_in_plan_mode_asks_the_driver_to_leave_plan_mode() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, Some("plan"));
    let events = session.subscribe();
    session.send("plan it").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "ExitPlanMode".into(),
        input: json!({"plan": "do it"}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.approve("r1", Approval::Allow).unwrap();
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Allow,
            then_mode: Some("default".into()),
        })
    );
    assert_eq!(session.status().mode, "default");
}

#[test]
fn any_other_approval_leaves_the_mode_alone() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r2".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session
        .approve("r2", Approval::Deny("not now".into()))
        .unwrap();
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r2".into(),
            approval: Approval::Deny("not now".into()),
            then_mode: None,
        })
    );
}

#[test]
fn a_backend_that_cannot_start_fails_the_send() {
    let fake = FakeBackend::new("fake");
    fake.fail_spawn(Some("fake is not installed"));
    let session = on(&fake, None);
    let error = session.send("hi").unwrap_err();
    assert!(error.to_string().contains("not installed"), "{error}");
    assert!(fake.handles().is_empty());
}

#[test]
fn a_new_effort_restarts_the_driver_with_it_on_the_next_message() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.set_effort("high").unwrap();
    session.send("two").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[0].calls().last(), Some(&Call::Stop));
    assert_eq!(handles[1].launch.effort.as_deref(), Some("high"));
    // It continues the same chat.
    assert_eq!(handles[1].launch.resume.as_deref(), Some("fake-1"));
}

#[test]
fn interrupt_model_and_mode_go_to_the_running_driver() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    session.send("go").unwrap();
    session.interrupt().unwrap();
    session.set_model("big").unwrap();
    session.set_mode("acceptEdits").unwrap();
    let calls = fake.handles()[0].calls();
    assert!(calls.contains(&Call::Interrupt), "{calls:?}");
    assert!(calls.contains(&Call::SetModel("big".into())), "{calls:?}");
    assert!(
        calls.contains(&Call::SetMode("acceptEdits".into())),
        "{calls:?}"
    );
}

/// Hooks that pass every request and keep only the folder scope of its
/// offer (`offer_scopes = ["folder"]` in the approvals plugin).
struct FolderOnly;

impl crate::gate::Policy for FolderOnly {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }

    fn decide(
        &self,
        _: crate::gate::GateRequest,
        _: Duration,
        done: Box<dyn FnOnce(crate::gate::Verdicts) + Send>,
    ) {
        let only_folder = crate::gate::OfferChoice {
            suppress: false,
            scopes: Some(vec![crate::gate::RuleScope::Folder]),
        };
        done(crate::gate::Verdicts {
            answers: vec![("approvals".into(), crate::gate::Narrow::Pass, only_folder)],
            ..crate::gate::Verdicts::default()
        });
    }
}

#[test]
fn dont_ask_again_from_a_window_without_scopes_allows_once_where_session_is_not_offered() {
    let home = tempfile::tempdir().unwrap();
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None).with_trust(home.path().join("h7"), home.path().join("claude"));
    session.set_policy(Arc::new(FolderOnly));
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "cargo test"}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    assert_eq!(session.offer_scopes("r1"), [crate::gate::RuleScope::Folder]);
    // A protocol-6 window sends "always" with no scope: it is not refused
    // (the window has already dropped the card), and no rule is kept.
    session.approve_always_unscoped("r1").unwrap();
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Allow,
            then_mode: None,
        })
    );
    assert!(session.rules().is_empty());
    assert!(!home.path().join("h7").join("rules.json").exists());
}

/// Unix ms now.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// The turn of `fake`'s first process hits the usage limit, which resets
/// at `resets_at_ms`, and ends refused (the session has seen its end).
fn hit_the_limit(fake: &FakeBackend, events: &Receiver<Event>, resets_at_ms: u64) {
    let handle = fake.handles()[0].clone();
    handle.emit(Event::Text {
        text: "working".into(),
    });
    handle.emit(Event::Limits(Limits {
        session: Some(1.0),
        weekly: Some(0.4),
        resets_at_ms: Some(resets_at_ms),
        limited: true,
    }));
    handle.emit(Event::TurnEnded {
        usage: serde_json::Value::Null,
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error: true,
    });
    until(
        events,
        |e| matches!(e, Event::Notice { text } if text.starts_with("limit reached")),
    );
    // The notice comes with the limit, while the turn still runs.
    until(events, |e| matches!(e, Event::TurnEnded { .. }));
}

#[test]
fn a_queued_message_is_the_resumed_run() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("fix it").unwrap();
    session.send("and this").unwrap();
    // The reset has passed: the wait is due when the turn ends, as the
    // queued message is sent.
    hit_the_limit(&fake, &events, now_ms() - 60_000);
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "and this"),
    );
    std::thread::sleep(Duration::from_millis(100));
    fake.handles()[0].emit(Event::TurnEnded {
        usage: serde_json::Value::Null,
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error: false,
    });
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    std::thread::sleep(Duration::from_millis(100));
    let continued = Call::Send {
        text: "continue".into(),
        images: 0,
    };
    assert!(!fake.handles()[0].calls().contains(&continued));
}

#[test]
fn a_turn_the_limit_cut_continues_once_it_resets() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("fix it").unwrap();
    // The reset has passed: it resumes at once.
    hit_the_limit(&fake, &events, now_ms() - 60_000);
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text == "limit reset · continuing"),
    );
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "continue"),
    );
    assert_eq!(
        fake.handles()[0].calls().last(),
        Some(&Call::Send {
            text: "continue".into(),
            images: 0
        })
    );
}

#[test]
fn esc_cancels_the_wait_without_interrupting_claude() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("fix it").unwrap();
    hit_the_limit(&fake, &events, now_ms() + 3_600_000);
    session.interrupt().unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text == "auto-resume cancelled"),
    );
    assert!(!fake.handles()[0].calls().contains(&Call::Interrupt));
}

#[test]
fn esc_in_an_idle_thread_does_not_reach_claude() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    fake.handles()[0].emit(Event::TurnEnded {
        usage: serde_json::Value::Null,
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error: false,
    });
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.interrupt().unwrap();
    assert!(!fake.handles()[0].calls().contains(&Call::Interrupt));
}

#[test]
fn closing_the_session_ends_the_wait() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("fix it").unwrap();
    hit_the_limit(&fake, &events, now_ms() + 3_600_000);
    session.close();
    // A message after the close is refused, and nothing waits any more.
    assert!(session.send("again").is_err());
    session.interrupt().unwrap();
    assert!(
        events
            .try_iter()
            .all(|e| !matches!(e, Event::Notice { text } if text == "auto-resume cancelled"))
    );
}
