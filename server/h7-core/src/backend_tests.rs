//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Handle, Reply};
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

    fn decide(&self, _: crate::gate::GateRequest, _: Duration, done: Done) {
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

// A child's approval that comes after its parent failed it is never
// shown: the driver gets a deny instead.
#[test]
fn a_request_of_a_failed_child_is_denied_unseen() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    let nested = |parent: &str, event: Event| Event::Nested {
        parent: parent.into(),
        event: Box::new(event),
    };
    let task = |id: &str| Event::ToolCall {
        id: id.into(),
        name: "Task".into(),
        input: json!({"description": id}),
    };
    handle.emit(task("outer"));
    handle.emit(nested("outer", task("inner")));
    let bash = Event::ToolCall {
        id: "bash-1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    };
    handle.emit(nested("inner", bash));
    handle.emit(Event::ToolResult {
        id: "outer".into(),
        output: "Interrupted.".into(),
        is_error: true,
    });
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: Some("bash-1".into()),
    });
    handle.emit(Event::Text {
        text: "after".into(),
    });
    let mut seen = Vec::new();
    loop {
        let event = until(&events, |_| true);
        if matches!(event, Event::Text { .. }) {
            break;
        }
        seen.push(event);
    }
    assert!(!seen.iter().any(|e| matches!(
        e,
        Event::ApprovalNeeded { .. } | Event::ApprovalCancelled { .. }
    )));
    assert!(!session.waiting());
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Deny("its agent ended".into()),
            then_mode: None,
        })
    );
}

// A child's open approval when its parent fails it is withdrawn: clients
// drop the card, and the driver gets a deny.
#[test]
fn an_open_request_of_a_failed_child_is_denied() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    let nested = |parent: &str, event: Event| Event::Nested {
        parent: parent.into(),
        event: Box::new(event),
    };
    let task = |id: &str| Event::ToolCall {
        id: id.into(),
        name: "Task".into(),
        input: json!({"description": id}),
    };
    handle.emit(task("outer"));
    handle.emit(nested("outer", task("inner")));
    let bash = Event::ToolCall {
        id: "bash-1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    };
    handle.emit(nested("inner", bash));
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: Some("bash-1".into()),
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    handle.emit(Event::ToolResult {
        id: "outer".into(),
        output: "Interrupted.".into(),
        is_error: true,
    });
    until(
        &events,
        |e| matches!(e, Event::ApprovalCancelled { request_id } if request_id == "r1"),
    );
    assert!(!session.waiting());
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Deny("its agent ended".into()),
            then_mode: None,
        })
    );
}

type Done = Box<dyn FnOnce(crate::gate::Verdicts) + Send>;

/// Hooks that hold every request until the test answers it.
#[derive(Default)]
struct Held(std::sync::Mutex<Vec<Done>>);

impl crate::gate::Policy for Held {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }
    fn decide(&self, _: crate::gate::GateRequest, _: Duration, done: Done) {
        self.0.lock().unwrap().push(done);
    }
}

/// Starts `outer`, its child `inner`, and the child's `ls` call `bash-1`.
fn child_runs_ls(handle: &Handle) {
    let nested = |parent: &str, event: Event| Event::Nested {
        parent: parent.into(),
        event: Box::new(event),
    };
    let task = |id: &str| Event::ToolCall {
        id: id.into(),
        name: "Task".into(),
        input: json!({"description": id}),
    };
    handle.emit(task("outer"));
    handle.emit(nested("outer", task("inner")));
    let bash = Event::ToolCall {
        id: "bash-1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    };
    handle.emit(nested("inner", bash));
}

fn child_asks(handle: &Handle) {
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: Some("bash-1".into()),
    });
}

fn parent_interrupted(handle: &Handle) {
    handle.emit(Event::ToolResult {
        id: "outer".into(),
        output: "Interrupted.".into(),
        is_error: true,
    });
}

fn ls_rule() -> Vec<crate::rules::Rule> {
    vec![crate::rules::Rule::Command {
        tool: "Bash".into(),
        words: vec!["ls".into()],
    }]
}

// A "don't ask again" rule does not allow a request of a failed child: it
// is denied, as one that would be shown is.
#[test]
fn a_rule_never_allows_a_request_of_a_failed_child() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    session.set_rules(ls_rule());
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    child_runs_ls(&handle);
    parent_interrupted(&handle);
    child_asks(&handle);
    handle.emit(Event::Text {
        text: "after".into(),
    });
    until(&events, |e| matches!(e, Event::Text { .. }));
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Deny("its agent ended".into()),
            then_mode: None,
        })
    );
}

// The same for a request held for the hooks while its agent failed: hooks
// that pass, with a rule that covers it, still do not allow it.
#[test]
fn passing_hooks_never_allow_a_request_whose_agent_failed_meanwhile() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    session.set_rules(ls_rule());
    let hooks = Arc::new(Held::default());
    session.set_policy(hooks.clone());
    // The hooks answer below, not the deadline: the real one would ask,
    // and that ask is withdrawn too, so the pass would test nothing.
    session.set_deadline(Duration::from_secs(3600));
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    child_runs_ls(&handle);
    child_asks(&handle);
    parent_interrupted(&handle);
    handle.emit(Event::Text {
        text: "after".into(),
    });
    until(&events, |e| matches!(e, Event::Text { .. }));
    let done = hooks.0.lock().unwrap().pop().expect("the hooks were asked");
    done(crate::gate::Verdicts {
        answers: vec![(
            "guard".into(),
            crate::gate::Narrow::Pass,
            Default::default(),
        )],
        ..Default::default()
    });
    assert!(!session.waiting());
    assert_eq!(
        handle.calls().last(),
        Some(&Call::Approve {
            request_id: "r1".into(),
            approval: Approval::Deny("its agent ended".into()),
            then_mode: None,
        })
    );
}
