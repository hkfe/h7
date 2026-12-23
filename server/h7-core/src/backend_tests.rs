//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Reply};
use h7_backend::{Approval, Event};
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

// "Send now" while idle took the message out of the queue before the
// backend had it: the server could keep the queue without it meanwhile
// (here, while the old CLI exits for a new effort), and a crash lost it.
#[test]
fn send_now_keeps_the_message_listed_until_the_backend_takes_it() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.set_effort("high").unwrap();
    let kept = crate::queue::Item {
        id: "q1".into(),
        rev: 1,
        text: "kept".into(),
        images: Vec::new(),
    };
    session.set_queue(vec![kept], 0);
    let go = fake.handles()[0].clone();
    let exit = fake.hold_stop();
    std::thread::scope(|scope| {
        let sending = scope.spawn(|| session.send_queued_now("q1", 1));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !go.calls().contains(&Call::Stop) {
            assert!(Instant::now() < deadline, "the old driver never stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
        // On its way: still in what the server keeps.
        let listed: Vec<String> = (session.snapshot().queued.iter())
            .map(|item| item.id.clone())
            .collect();
        assert_eq!(listed, ["q1"]);
        drop(exit);
        sending.join().unwrap().unwrap();
    });
    assert!(session.snapshot().queued.is_empty());
    assert_eq!(
        fake.handles()[1].calls(),
        [Call::Send {
            text: "kept".into(),
            images: 0
        }]
    );
}

// A queued message sent at a turn's end went to the running CLI: a new
// effort waiting was not applied to it.
#[test]
fn a_queued_message_at_a_turns_end_restarts_the_driver_for_a_new_effort() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    session.send("two").unwrap();
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    first.emit(Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error: false,
    });
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "two"),
    );
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[0].calls().last(), Some(&Call::Stop));
    assert_eq!(handles[1].launch.effort.as_deref(), Some("high"));
    assert_eq!(
        handles[1].calls(),
        [Call::Send {
            text: "two".into(),
            images: 0
        }]
    );
    assert!(session.status().busy);
    assert!(session.snapshot().queued.is_empty());
}

fn turn_ended() -> Event {
    turn_ended_with(false)
}

/// The ids of the queued messages, as the session lists them.
fn listed(session: &Session) -> Vec<String> {
    (session.snapshot().queued.iter())
        .map(|item| item.id.clone())
        .collect()
}

/// Waits until the running driver was asked to stop (a relaunch).
fn until_stopped(handle: &h7_backend::fake::Handle) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.calls().contains(&Call::Stop) {
        assert!(Instant::now() < deadline, "the old driver never stopped");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// `claude` exited after a turn's end took a queued message for a
// relaunch, before the relaunch ran: the message was in neither the
// queue nor the chat once another message cleared it, or the relaunch
// sent it with the rest of the queue paused and the thread not busy.
#[test]
fn a_message_taken_for_a_relaunch_waits_again_if_claude_exits_first() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    session.send("two").unwrap();
    session.send("three").unwrap();
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    {
        // The relaunch cannot start yet.
        let _held = session.transition();
        first.emit(turn_ended());
        // A second end takes no other message.
        first.emit(turn_ended());
        first.exit("crashed");
        until(&events, |e| matches!(e, Event::Ended { .. }));
        let snapshot = session.snapshot();
        assert_eq!(listed(&session), ["q1", "q2"]);
        assert!(snapshot.queue_paused);
        assert_eq!(snapshot.queue_waiting, ["q1", "q2"]);
        assert!(!snapshot.status.busy);
    }
    // The relaunch finds nothing to send: no driver starts.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.handles().len(), 1);
    // Another window's message goes; the queue still waits.
    session.send("four").unwrap();
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(
        handles[1].calls(),
        [Call::Send {
            text: "four".into(),
            images: 0
        }]
    );
    assert_eq!(listed(&session), ["q1", "q2"]);
}

// During a relaunch the message on its way is listed first, but a
// change to the queue did not count it: `get` said it was gone, and a
// move landed one place off.
#[test]
fn queue_changes_during_a_relaunch_count_the_message_on_its_way() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    for text in ["two", "three", "four"] {
        session.send(text).unwrap();
    }
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    let exit = fake.hold_stop();
    first.emit(turn_ended());
    until_stopped(&first);
    assert_eq!(listed(&session), ["q1", "q2", "q3"]);
    assert_eq!(session.queued("q1", 1).unwrap().text, "two");
    let on_its_way = session.edit_queued("q1", 1, "changed").unwrap_err();
    assert!(
        matches!(on_its_way, crate::queue::QueueError::Gone(_)),
        "{on_its_way}"
    );
    // Place 1 as listed: right behind the message on its way.
    session.move_queued("q3", 1, 1).unwrap();
    assert_eq!(listed(&session), ["q1", "q3", "q2"]);
    drop(exit);
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "two"),
    );
    assert_eq!(listed(&session), ["q3", "q2"]);
}

// Claude started a turn of its own (after a background task) between a
// turn's end that took a queued message for a relaunch and the relaunch:
// the relaunch stopped the driver in the middle of that turn.
#[test]
fn a_relaunch_waits_for_a_turn_claude_started_itself() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    session.send("two").unwrap();
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    {
        // The relaunch cannot start yet.
        let _held = session.transition();
        first.emit(turn_ended());
        first.emit(Event::TextDelta {
            text: "A task finished".into(),
        });
        until(&events, |e| matches!(e, Event::TextDelta { .. }));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(!first.calls().contains(&Call::Stop), "{:?}", first.calls());
    assert_eq!(fake.handles().len(), 1);
    assert!(session.status().busy);
    assert_eq!(listed(&session), ["q1"]);
    // Its end sends the message, in a `claude` with the new effort.
    first.emit(turn_ended());
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "two"),
    );
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[0].calls().last(), Some(&Call::Stop));
    assert_eq!(handles[1].launch.effort.as_deref(), Some("high"));
    assert!(listed(&session).is_empty());
}

// A thread closed while a relaunch for its queued message waited for the
// old `claude` to exit: once out of the server's list (and so not held by
// a server that stops), the relaunch still started `claude` and sent it.
#[test]
fn a_session_closing_sends_no_message_a_relaunch_took() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    session.send("one").unwrap();
    session.send("two").unwrap();
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    let exit = fake.hold_stop();
    first.emit(turn_ended());
    until_stopped(&first);
    session.closing();
    drop(exit);
    // The relaunch gave up: the thread is idle, nothing was sent.
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.status().busy {
        assert!(Instant::now() < deadline, "the relaunch never gave up");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fake.handles().len(), 1, "no `claude` started");
    assert!(session.send("three").is_err());
    session.close();
    assert!(listed(&session).is_empty());
}

// A full queue took one more message while a relaunch sent its first: a
// failed relaunch put it back as the 65th, which a restart cut.
#[test]
fn the_message_on_its_way_counts_against_a_full_queue() {
    let fake = FakeBackend::new("fake");
    let session = Arc::new(on(&fake, None));
    let events = session.subscribe();
    session.send("one").unwrap();
    for n in 0..crate::queue::MAX_QUEUED {
        session.send(&format!("queued {n}")).unwrap();
    }
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    // The relaunch cannot start `claude`.
    fake.fail_spawn(Some("no claude"));
    let other = {
        // The relaunch waits for this; so does another window's message.
        let _held = session.transition();
        first.emit(turn_ended());
        until(&events, |e| matches!(e, Event::TurnEnded { .. }));
        assert_eq!(listed(&session).len(), crate::queue::MAX_QUEUED);
        let session = Arc::clone(&session);
        let other = std::thread::spawn(move || session.send("one too many"));
        std::thread::sleep(Duration::from_millis(100));
        other
    };
    // Whichever goes first, the message on its way still counts.
    let _ = other.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.snapshot().status.busy {
        assert!(Instant::now() < deadline, "the relaunch never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    let ids = listed(&session);
    assert_eq!(ids.len(), crate::queue::MAX_QUEUED, "{ids:?}");
    assert_eq!(ids[0], "q1");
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

/// Waits for a turn's end, and for the session to have acted on it.
fn ended(events: &Receiver<Event>, session: &Session) {
    until(events, |e| matches!(e, Event::TurnEnded { .. }));
    // Taken once the session is done with the event.
    let _ = session.snapshot();
}

/// A turn's end, failed or not.
fn turn_ended_with(is_error: bool) -> Event {
    Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 0,
        is_error,
    }
}

/// The texts the session sent to driver `handle`.
fn sends(handle: &h7_backend::fake::Handle) -> Vec<String> {
    (handle.calls().into_iter())
        .filter_map(|call| match call {
            Call::Send { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// The queue's texts now.
fn queued_texts(session: &Session) -> Vec<String> {
    (session.snapshot().queued.iter())
        .map(|item| item.text.clone())
        .collect()
}

// Esc means stop: the turn ended after an interrupt sent the next queued
// message at once, so the user could not stop a queue.
#[test]
fn an_interrupt_pauses_the_queue_and_the_turns_end_sends_nothing() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("next").unwrap();
    session.send("after that").unwrap();
    session.interrupt().unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.starts_with("Stopped")),
    );
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["next", "after that"]);
    let snapshot = session.snapshot();
    assert!(snapshot.queue_paused);
    assert!(!session.status().busy);

    // "Send now" goes on: that one, then the rest, one per turn.
    session.send_queued_now("q1", 1).unwrap();
    assert_eq!(sends(&handle), ["go", "next"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "next", "after that"]);
}

// What the user types after Esc is what they want next: it goes once
// the stopped turn ends; the messages queued before it wait.
#[test]
fn a_message_sent_after_an_interrupt_goes_and_the_queue_before_it_waits() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("old").unwrap();
    session.interrupt().unwrap();
    session.send("instead").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "instead"]);
    assert_eq!(queued_texts(&session), ["old"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "instead"]);
    assert!(session.snapshot().queue_paused);
}

// A failed turn sent the next queued message as if all went well.
#[test]
fn a_failed_turn_pauses_the_queue() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("next").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.starts_with("After the failed turn")),
    );
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["next"]);
    assert!(session.snapshot().queue_paused);
}

// A "send now" given during a turn that then failed sent nothing: the
// failure paused the queue over it.
#[test]
fn a_message_sent_now_during_a_failed_turn_still_goes() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("later").unwrap();
    session.send("now").unwrap();
    session.send_queued_now("q2", 1).unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.starts_with("After the failed turn")),
    );
    // Taken once the session is done with the turn's end.
    let _ = session.snapshot();
    assert_eq!(sends(&handle), ["go", "now"]);
    assert_eq!(queued_texts(&session), ["later"]);
    handle.emit(turn_ended());
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "now"]);
    assert!(session.snapshot().queue_paused);
}

// A message sent now during a turn, then another moved ahead of it: the
// failed turn's end sends neither.
#[test]
fn a_message_moved_ahead_of_one_sent_now_ends_its_going_next() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("later").unwrap();
    session.send("now").unwrap();
    session.send_queued_now("q2", 1).unwrap();
    session.move_queued("q1", 1, 0).unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.starts_with("After the failed turn")),
    );
    let _ = session.snapshot();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["later", "now"]);
    assert!(session.snapshot().queue_paused);
}

// A message sent now, alone in the queue, moved past the end stayed first
// but no longer went next: the failed turn held it back.
#[test]
fn a_message_sent_now_moved_past_the_end_alone_still_goes() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("now").unwrap();
    session.send_queued_now("q1", 1).unwrap();
    session.move_queued("q1", 1, 2).unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(true));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "now"]);
    assert!(queued_texts(&session).is_empty());
}

// A turn's end took a queued message for a relaunch, then Claude started
// a turn of its own, which failed: its end still sent the message.
#[test]
fn a_failed_turn_keeps_a_message_an_earlier_turns_end_took() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("one").unwrap();
    session.send("two").unwrap();
    session.set_effort("high").unwrap();
    let first = fake.handles()[0].clone();
    {
        // The relaunch cannot start yet.
        let _held = session.transition();
        first.emit(turn_ended());
        first.emit(Event::TextDelta {
            text: "A task finished".into(),
        });
        until(&events, |e| matches!(e, Event::TextDelta { .. }));
    }
    std::thread::sleep(Duration::from_millis(200));
    first.emit(turn_ended_with(true));
    ended(&events, &session);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.handles().len(), 1);
    assert_eq!(sends(&first), ["one"]);
    assert_eq!(queued_texts(&session), ["two"]);
    let snapshot = session.snapshot();
    assert!(snapshot.queue_paused);
    assert!(!snapshot.status.busy);
}

// A turn that ends well still sends the next queued message, and an
// interrupt while idle pauses nothing.
#[test]
fn without_a_stop_or_a_failure_the_queue_goes_on() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    session.interrupt().unwrap();
    session.send("two").unwrap();
    session.send("three").unwrap();
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "two", "three"]);
    assert!(!session.snapshot().queue_paused);
}

/// A fake backend that takes a message in the middle of a turn.
fn steering() -> FakeBackend {
    FakeBackend::new("fake").with_caps(h7_backend::Caps {
        text_deltas: true,
        resume: true,
        steer: true,
        ..h7_backend::Caps::default()
    })
}

/// The running turn waits on approval `id`: the moment the steer
/// fixture proves a line goes into the same turn.
fn waiting_on_approval(handle: &h7_backend::fake::Handle, events: &Receiver<Event>, id: &str) {
    handle.emit(Event::ApprovalNeeded {
        request_id: id.into(),
        tool: "Bash".into(),
        input: json!({"command": "echo one"}),
        tool_use_id: None,
    });
    until(events, |e| matches!(e, Event::ApprovalNeeded { .. }));
}

// ctrl+enter (D10): where the backend takes a message mid-turn, it goes
// into the running turn at once while the turn waits on an approval,
// and the turn's end sends nothing more.
#[test]
fn a_steered_message_goes_into_the_running_turn() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    waiting_on_approval(&handle, &events, "r1");
    session.steer_with("also the docs", &[]).unwrap();
    assert_eq!(sends(&handle), ["go", "also the docs"]);
    until(
        &events,
        |e| matches!(e, Event::UserMessage { text } if text == "also the docs"),
    );
    assert!(queued_texts(&session).is_empty());
    assert!(session.status().busy);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "also the docs"]);
    assert!(!session.status().busy);
}

// A slash command steered while the turn waits on an approval is not
// written into it: it goes first in the queue, and the user is told.
#[test]
fn a_steered_slash_command_goes_first_in_the_queue() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    waiting_on_approval(&handle, &events, "r1");
    session.steer_with("/compact", &[]).unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("a command never goes")),
    );
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["/compact"]);
}

// Elsewhere ctrl+enter queues the message first, sent when the turn
// ends, and says so.
#[test]
fn without_steering_a_steered_message_goes_first_in_the_queue() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("later").unwrap();
    session.steer_with("now", &[]).unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("first")),
    );
    let handle = fake.handles()[0].clone();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["now", "later"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "now"]);
}

// With no turn running a steered message is a plain send.
#[test]
fn a_steered_message_while_idle_is_sent() {
    let fake = steering();
    let session = on(&fake, None);
    session.steer_with("hello", &[]).unwrap();
    assert_eq!(sends(&fake.handles()[0]), ["hello"]);
    assert!(session.status().busy);
}

// Esc means stop: a stopped turn takes nothing more; the message goes
// first once it ends.
#[test]
fn a_stopped_turn_is_not_steered() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.interrupt().unwrap();
    session.steer_with("instead", &[]).unwrap();
    let handle = fake.handles()[0].clone();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["instead"]);
    handle.emit(turn_ended_with(true));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "instead"]);
}

// Each launch answers for itself: an old CLI and an updated one side by
// side, one steered, the other not, though both share one backend.
#[test]
fn each_launch_says_whether_it_is_steered() {
    let fake = steering();
    let (old, new) = (on(&fake, None), on(&fake, None));
    let (old_events, new_events) = (old.subscribe(), new.subscribe());
    fake.launch_steering(false);
    old.send("go").unwrap();
    fake.launch_steering(true);
    new.send("go").unwrap();
    let [old_cli, new_cli] = [0, 1].map(|i| fake.handles()[i].clone());
    waiting_on_approval(&old_cli, &old_events, "r1");
    waiting_on_approval(&new_cli, &new_events, "r1");
    old.steer_with("also the docs", &[]).unwrap();
    new.steer_with("also the docs", &[]).unwrap();
    until(
        &old_events,
        |e| matches!(e, Event::Notice { text } if text.contains("this CLI cannot")),
    );
    assert_eq!(sends(&old_cli), ["go"]);
    assert_eq!(queued_texts(&old), ["also the docs"]);
    assert_eq!(sends(&new_cli), ["go", "also the docs"]);
    assert!(queued_texts(&new).is_empty());
}

// Only the main agent's request: a subagent's open request alone is not
// a moment the fixtures prove, so the message waits for the turn's end.
#[test]
fn a_subagents_request_alone_is_not_steered() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ToolCall {
        id: "t1".into(),
        name: "Task".into(),
        input: json!({"description": "look around"}),
    });
    handle.emit(Event::ApprovalNeeded {
        request_id: "sub".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: Some("t1".into()),
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.steer_with("now", &[]).unwrap();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["now"]);
    // The main agent asks too: now it is steered.
    waiting_on_approval(&handle, &events, "r1");
    session.steer_with("also", &[]).unwrap();
    assert_eq!(sends(&handle), ["go", "also"]);
}

// A question the main agent asks is not an approval the fixtures prove:
// the message waits for the turn's end.
#[test]
fn a_pending_question_is_not_steered() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::Question {
        request_id: "q1".into(),
        questions: Vec::new(),
        input: json!({"questions": []}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::Question { .. }));
    session.steer_with("now", &[]).unwrap();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["now"]);
}

/// Hooks that never answer: each request stays held for them.
struct Silent;

impl crate::gate::Policy for Silent {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }

    fn decide(
        &self,
        _: crate::gate::GateRequest,
        _: Duration,
        _: Box<dyn FnOnce(crate::gate::Verdicts) + Send>,
    ) {
    }
}

/// Emits `text` and waits for it: every event before it is folded.
fn synced(handle: &h7_backend::fake::Handle, events: &Receiver<Event>, text: &str) {
    handle.emit(Event::Text { text: text.into() });
    until(
        events,
        |e| matches!(e, Event::Text { text: t } if t == text),
    );
}

// Held for the hooks, a subagent's request is still a subagent's: alone
// it does not make the turn steerable. The main agent's held one does.
#[test]
fn a_subagents_request_held_for_the_hooks_is_not_steered() {
    let fake = steering();
    let session = on(&fake, None);
    session.set_policy(Arc::new(Silent));
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ToolCall {
        id: "t1".into(),
        name: "Task".into(),
        input: json!({"description": "look around"}),
    });
    handle.emit(Event::ApprovalNeeded {
        request_id: "sub".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: Some("t1".into()),
    });
    synced(&handle, &events, "one");
    session.steer_with("now", &[]).unwrap();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["now"]);
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "echo one"}),
        tool_use_id: None,
    });
    synced(&handle, &events, "two");
    session.steer_with("also", &[]).unwrap();
    assert_eq!(sends(&handle), ["go", "also"]);
}

// "Send now" on a queued message steers it into the running turn too;
// the others wait for the turn's end as before.
#[test]
fn send_now_steers_a_queued_message_into_the_running_turn() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("a").unwrap();
    session.send("b").unwrap();
    let handle = fake.handles()[0].clone();
    waiting_on_approval(&handle, &events, "r1");
    session.send_queued_now("q2", 1).unwrap();
    assert_eq!(sends(&handle), ["go", "b"]);
    assert_eq!(queued_texts(&session), ["a"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "b", "a"]);
}

// Steered while Claude writes its reply (no approval open), the line
// could end a turn of its own: it goes first in the queue instead. Two
// turns' ends then send it once, at the first, and the second leaves
// the session idle with the rest of the queue still waiting its turn.
#[test]
fn a_steer_outside_an_approval_waits_for_the_turns_end() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("later").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::Text {
        text: "All done".into(),
    });
    until(&events, |e| matches!(e, Event::Text { .. }));
    session.steer_with("now", &[]).unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("only while it waits on an approval")),
    );
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["now", "later"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "now"]);
    assert_eq!(queued_texts(&session), ["later"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "now", "later"]);
}

// An approval answered, the turn no longer waits: "send now" puts the
// message next instead of steering it.
#[test]
fn send_now_after_the_approval_is_answered_goes_next() {
    let fake = steering();
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    session.send("a").unwrap();
    let handle = fake.handles()[0].clone();
    waiting_on_approval(&handle, &events, "r1");
    session.approve("r1", Approval::Allow).unwrap();
    session.send_queued_now("q1", 1).unwrap();
    assert_eq!(sends(&handle), ["go"]);
    assert_eq!(queued_texts(&session), ["a"]);
    handle.emit(turn_ended_with(false));
    ended(&events, &session);
    assert_eq!(sends(&handle), ["go", "a"]);
}
