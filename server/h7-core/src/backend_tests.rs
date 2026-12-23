//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Handle, Reply};
use h7_backend::{Approval, Backend as _, Event, Limits};
use serde_json::json;

use crate::gate::{GateRequest, Narrow, OfferChoice, Policy, Verdicts};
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

fn shell(vars: &[(&str, &str)]) -> crate::ThreadEnv {
    crate::ThreadEnv::capture(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())))
}

#[test]
fn two_threads_opened_from_two_shells_launch_in_their_own_environments() {
    let one = FakeBackend::new("fake").with_reply(Reply::Echo);
    let two = FakeBackend::new("fake").with_reply(Reply::Echo);
    let a = on(&one, None);
    let b = on(&two, None);
    a.set_env(Some(shell(&[
        ("PATH", "/one/bin"),
        ("VIRTUAL_ENV", "/one/.venv"),
    ])));
    b.set_env(Some(shell(&[("PATH", "/two/bin"), ("SECRET_TOKEN", "x")])));
    for (session, _) in [(&a, &one), (&b, &two)] {
        let events = session.subscribe();
        session.send("hi").unwrap();
        until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    }
    let a_env = &one.handles()[0].launch.env;
    let b_env = &two.handles()[0].launch.env;
    assert_eq!(a_env["PATH"].as_deref(), Some("/one/bin"));
    assert_eq!(a_env["VIRTUAL_ENV"].as_deref(), Some("/one/.venv"));
    assert_eq!(b_env["PATH"].as_deref(), Some("/two/bin"));
    assert_eq!(b_env["VIRTUAL_ENV"], None);
    assert!(!b_env.contains_key("SECRET_TOKEN"));
    assert!(
        a.env_lines()
            .contains(&"Python: venv /one/.venv".to_string())
    );
}

#[test]
fn a_thread_that_slept_resumes_in_the_environment_it_had() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = on(&fake, None);
    session.set_env(Some(shell(&[("PATH", "/one/bin")])));
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(session.transition().sleep());
    session.send("again").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[1].launch.resume.as_deref(), Some("fake-1"));
    assert_eq!(handles[1].launch.env, handles[0].launch.env);
    assert_eq!(handles[1].launch.env["PATH"].as_deref(), Some("/one/bin"));
}

#[test]
fn a_thread_without_a_kept_environment_launches_as_before() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = on(&fake, None);
    let events = session.subscribe();
    session.send("hi").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(fake.handles()[0].launch.env.is_empty());
}

/// A fake whose program lookup waits for the test: a PATH folder on a
/// drive that does not answer.
struct SlowLookup {
    fake: FakeBackend,
    entered: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
    gate: std::sync::Mutex<Receiver<()>>,
}

impl h7_backend::Backend for SlowLookup {
    fn id(&self) -> &str {
        self.fake.id()
    }
    fn name(&self) -> &str {
        self.fake.name()
    }
    fn caps(&self) -> h7_backend::Caps {
        self.fake.caps()
    }
    fn probe(&self) -> h7_backend::Probe {
        self.fake.probe()
    }
    fn catalog(&self) -> std::io::Result<h7_backend::Catalog> {
        self.fake.catalog()
    }
    fn spawn(
        &self,
        launch: &h7_backend::Launch,
    ) -> std::io::Result<(Box<dyn h7_backend::Driver>, Receiver<Event>)> {
        self.fake.spawn(launch)
    }
    fn program_for(&self, _: &h7_backend::Launch) -> std::io::Result<Option<PathBuf>> {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.gate.lock().unwrap().recv();
        Ok(Some(PathBuf::from("/slow/claude")))
    }
}

#[test]
fn a_slow_program_lookup_never_holds_the_session() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let (entered, looking) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let backend = SlowLookup {
        fake: fake.clone(),
        entered: std::sync::Mutex::new(entered),
        gate: std::sync::Mutex::new(gate),
    };
    assert_eq!(backend.id(), "fake");
    let session = Session::on(
        Arc::new(backend),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    let events = session.subscribe();
    let sending = {
        let session = session.clone();
        std::thread::spawn(move || session.send("hi"))
    };
    looking
        .recv_timeout(Duration::from_secs(5))
        .expect("it looks");
    // While the lookup waits, what other threads ask of the session is
    // answered (`Hub::save` takes its snapshot this way).
    let (done, answered) = std::sync::mpsc::channel();
    {
        let session = session.clone();
        std::thread::spawn(move || {
            let _ = session.snapshot();
            let _ = session.launch_env();
            let _ = done.send(());
        });
    }
    let held = answered.recv_timeout(Duration::from_secs(5)).is_err();
    release.send(()).unwrap();
    assert!(!held, "the lookup held the session's lock");
    sending.join().unwrap().unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    let handles = fake.handles();
    assert_eq!(
        handles[0].launch.program.as_deref(),
        Some(std::path::Path::new("/slow/claude"))
    );
}

#[test]
fn a_stop_while_the_program_is_looked_up_stops_the_launch() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let (entered, looking) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let backend = SlowLookup {
        fake: fake.clone(),
        entered: std::sync::Mutex::new(entered),
        gate: std::sync::Mutex::new(gate),
    };
    let session = Session::on(
        Arc::new(backend),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    let sending = {
        let session = session.clone();
        std::thread::spawn(move || session.send("hi"))
    };
    looking
        .recv_timeout(Duration::from_secs(5))
        .expect("it looks");
    session.interrupt().unwrap();
    release.send(()).unwrap();
    let sent = sending.join().unwrap();
    assert_eq!(
        sent.map_err(|e| e.kind()),
        Err(std::io::ErrorKind::Interrupted)
    );
    assert!(fake.handles().is_empty(), "no claude started");
    assert!(!session.status().busy);
    // The next message launches as usual.
    release.send(()).unwrap();
    let events = session.subscribe();
    session.send("again").unwrap();
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert_eq!(fake.handles().len(), 1);
}

/// A fake whose program is not on the launch's PATH.
struct NoProgram(FakeBackend);

impl h7_backend::Backend for NoProgram {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn name(&self) -> &str {
        self.0.name()
    }
    fn caps(&self) -> h7_backend::Caps {
        self.0.caps()
    }
    fn probe(&self) -> h7_backend::Probe {
        self.0.probe()
    }
    fn catalog(&self) -> std::io::Result<h7_backend::Catalog> {
        self.0.catalog()
    }
    fn spawn(
        &self,
        launch: &h7_backend::Launch,
    ) -> std::io::Result<(Box<dyn h7_backend::Driver>, Receiver<Event>)> {
        self.0.spawn(launch)
    }
    fn program_for(&self, _: &h7_backend::Launch) -> std::io::Result<Option<PathBuf>> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "fake is not on this thread's PATH",
        ))
    }
}

#[test]
fn a_program_not_found_is_the_error_and_nothing_spawns() {
    let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
    let session = Session::on(
        Arc::new(NoProgram(fake.clone())),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    let error = session.send("hi").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains("not on this thread's PATH"));
    // The spawn would look again, with the session's lock held.
    assert!(fake.handles().is_empty());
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

/// Waits until `handle` was stopped: the session stops it after it says
/// `Ended`.
fn stopped(handle: &h7_backend::fake::Handle) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.calls().contains(&Call::Stop) {
        assert!(Instant::now() < deadline, "the driver is stopped");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A driver that started a chat and is working on a turn it never ends.
fn stuck(fake: &FakeBackend, timeout: Duration) -> (Session, Receiver<Event>) {
    let session = on(fake, None);
    session.set_stop_timeout(timeout);
    let events = session.subscribe();
    session.send("go").unwrap();
    fake.handles()[0].emit(Event::Started {
        session_id: "c1".into(),
        model: "fake".into(),
        cwd: ".".into(),
        permission_mode: "default".into(),
        tools: Vec::new(),
        mcp_servers: Vec::new(),
        slash_commands: Vec::new(),
    });
    until(&events, |e| matches!(e, Event::Started { .. }));
    (session, events)
}

#[test]
fn a_turn_that_ignores_an_interrupt_is_stopped_and_the_next_message_resumes() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    session.interrupt().unwrap();
    let ended = until(&events, |e| matches!(e, Event::Ended { .. }));
    let Event::Ended { reason } = ended else {
        unreachable!()
    };
    assert!(reason.contains("interrupt"), "{reason}");
    stopped(&fake.handles()[0]);
    let status = session.status();
    assert!(!status.busy && !status.running, "{status:?}");
    session.send("again").unwrap();
    let handles = fake.handles();
    assert_eq!(handles.len(), 2);
    assert_eq!(handles[1].launch.resume.as_deref(), Some("c1"));
}

#[test]
fn a_turn_that_ends_after_an_interrupt_keeps_its_process() {
    let fake = FakeBackend::new("fake");
    // Long enough that the turn's end reaches the session first.
    let timeout = Duration::from_secs(1);
    let (session, events) = stuck(&fake, timeout);
    session.interrupt().unwrap();
    fake.handles()[0].emit(Event::TurnEnded {
        usage: json!({}),
        cost_usd: 0.0,
        duration_ms: 0,
        context_tokens: 0,
        context_window: 0,
        is_error: true,
    });
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    std::thread::sleep(timeout + Duration::from_millis(300));
    assert!(!fake.handles()[0].calls().contains(&Call::Stop));
    assert!(session.status().running);
    // A later turn that ignores nothing is not stopped either.
    session.send("next").unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(!fake.handles()[0].calls().contains(&Call::Stop));
}

#[test]
fn an_open_ask_defers_the_stop_until_it_is_answered() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !handle.calls().contains(&Call::Stop),
        "the user is still asked"
    );
    assert!(
        !handle.calls().contains(&Call::Interrupt),
        "the interrupt waits for the ask"
    );
    assert!(session.waiting());
    let answered = Instant::now();
    session.approve("r1", Approval::Allow).unwrap();
    handle.emit(Event::ApprovalCancelled {
        request_id: "r1".into(),
    });
    until(&events, |e| matches!(e, Event::Ended { .. }));
    // It went once the ask closed, after the answer.
    let calls = handle.calls();
    let interrupt = calls.iter().position(|c| *c == Call::Interrupt);
    let approve = calls.iter().position(|c| matches!(c, Call::Approve { .. }));
    assert!(interrupt > approve && approve.is_some(), "{calls:?}");
    // The turn got the whole timeout again once it was answered.
    assert!(answered.elapsed() >= Duration::from_millis(100));
    stopped(&handle);
}

/// Hooks that never answer: a request stays held until the deadline.
/// Each request they are asked about is sent on.
struct Silent(Sender<()>);

impl Policy for Silent {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }
    fn decide(&self, _: GateRequest, _: Duration, _: Box<dyn FnOnce(Verdicts) + Send>) {
        let _ = self.0.send(());
    }
}

#[test]
fn a_request_the_hooks_hold_defers_the_stop() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(50));
    let (asked, held) = mpsc::channel();
    session.set_policy(Arc::new(Silent(asked)));
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: None,
    });
    // Held before the interrupt: the hooks were asked.
    held.recv_timeout(Duration::from_secs(5)).unwrap();
    session.interrupt().unwrap();
    // Shown once the hooks' deadline passes, long after the timeout: the
    // stop waited for it. Until then there is no card, so nothing to answer.
    until(&events, |e| {
        if let Event::Notice { text } = e {
            assert!(!text.contains("open approval"), "{text}");
        }
        matches!(e, Event::ApprovalNeeded { .. })
    });
    assert!(!handle.calls().contains(&Call::Stop));
    assert!(!handle.calls().contains(&Call::Interrupt));
    let answered = Instant::now();
    session.approve("r1", Approval::Deny("no".into())).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(answered.elapsed() >= Duration::from_millis(50));
    stopped(&handle);
}

// The first interrupt's watchdog does not stop a later interrupted turn
// of the same process before that turn's own timeout.
#[test]
fn a_second_interrupt_gets_its_own_timeout() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(400);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    handle.emit(Event::TurnEnded {
        usage: json!({}),
        cost_usd: 0.0,
        duration_ms: 0,
        context_tokens: 0,
        context_window: 0,
        is_error: true,
    });
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.send("next").unwrap();
    std::thread::sleep(timeout / 2);
    let second = Instant::now();
    session.interrupt().unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(second.elapsed() >= timeout, "{:?}", second.elapsed());
    stopped(&handle);
}

// An ask answered before the watchdog's first look still gives the turn
// the whole timeout from the answer.
#[test]
fn an_ask_answered_early_gives_the_turn_the_whole_timeout_again() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(400);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let answered = Instant::now();
    session.approve("r1", Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(answered.elapsed() >= timeout, "{:?}", answered.elapsed());
    stopped(&handle);
}

#[test]
fn an_interrupt_that_could_not_be_sent_still_stops_the_turn() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    fake.fail_interrupt(true);
    assert!(session.interrupt().is_err());
    let ended = until(&events, |e| matches!(e, Event::Ended { .. }));
    let Event::Ended { reason } = ended else {
        unreachable!()
    };
    assert!(reason.contains("interrupt"), "{reason}");
    stopped(&fake.handles()[0]);
    assert!(!session.status().running);
}

#[test]
fn a_backend_that_cannot_resume_is_not_stopped() {
    let caps = h7_backend::Caps {
        resume: false,
        ..h7_backend::Caps::default()
    };
    let fake = FakeBackend::new("fake").with_caps(caps);
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    session.interrupt().unwrap();
    let notice = until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("cannot resume")),
    );
    let Event::Notice { text } = notice else {
        unreachable!()
    };
    assert!(text.contains("cannot resume"), "{text}");
    std::thread::sleep(Duration::from_millis(300));
    let handle = &fake.handles()[0];
    assert!(handle.calls().contains(&Call::Interrupt));
    assert!(!handle.calls().contains(&Call::Stop));
    let status = session.status();
    assert!(status.busy && status.running, "{status:?}");
}

/// Hooks that deny every request at once: the user never sees one.
struct Denies;

impl Policy for Denies {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }
    fn decide(&self, _: GateRequest, _: Duration, done: Box<dyn FnOnce(Verdicts) + Send>) {
        done(Verdicts {
            answers: vec![(
                "guard".into(),
                Narrow::Deny {
                    reason: "no".into(),
                },
                OfferChoice::default(),
            )],
            missing: Vec::new(),
            lost: Vec::new(),
        });
    }
}

// A turn that ignores the interrupt and keeps making tool calls the hooks
// decide alone is still stopped on time.
#[test]
fn requests_the_hooks_decide_alone_do_not_put_the_stop_off() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(300);
    let (session, events) = stuck(&fake, timeout);
    session.set_policy(Arc::new(Denies));
    let handle = fake.handles()[0].clone();
    let interrupted = Instant::now();
    session.interrupt().unwrap();
    let calls = handle.clone();
    let busy = std::thread::spawn(move || {
        let mut n = 0;
        while !calls.calls().contains(&Call::Stop) && interrupted.elapsed() < Duration::from_secs(4)
        {
            n += 1;
            calls.emit(Event::ApprovalNeeded {
                request_id: format!("r{n}"),
                tool: "Bash".into(),
                input: json!({"command": "ls"}),
                tool_use_id: None,
            });
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(
        interrupted.elapsed() < Duration::from_secs(2),
        "{:?}",
        interrupted.elapsed()
    );
    stopped(&handle);
    busy.join().unwrap();
}

/// The notice that says an interrupt is held for an open ask.
fn held(event: &Event) -> bool {
    matches!(event, Event::Notice { text } if text.contains("interrupt waits"))
}

fn ask(handle: &h7_backend::fake::Handle, id: &str, call: Option<&str>) {
    handle.emit(Event::ApprovalNeeded {
        request_id: id.into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        tool_use_id: call.map(String::from),
    });
}

fn turn_ended(handle: &h7_backend::fake::Handle) {
    handle.emit(Event::TurnEnded {
        usage: json!({}),
        cost_usd: 0.0,
        duration_ms: 0,
        context_tokens: 0,
        context_window: 0,
        is_error: false,
    });
}

fn interrupts(handle: &h7_backend::fake::Handle) -> usize {
    let calls = handle.calls();
    calls.iter().filter(|c| **c == Call::Interrupt).count()
}

/// Hooks that deny each request after a delay (well under the hooks'
/// deadline, so none is shown even on a slow runner): their checks overlap
/// while the turn keeps making tool calls. The first check is sent on, and
/// is decided only once the test says go.
struct SlowDenies(Duration, Sender<()>, Mutex<Option<Receiver<()>>>);

impl Policy for SlowDenies {
    fn active(&self, _: &std::path::Path) -> bool {
        true
    }
    fn decide(&self, _: GateRequest, _: Duration, done: Box<dyn FnOnce(Verdicts) + Send>) {
        let _ = self.1.send(());
        let delay = self.0;
        let go = self.2.lock().unwrap().take();
        std::thread::spawn(move || {
            if let Some(go) = go {
                let _ = go.recv_timeout(Duration::from_secs(5));
            }
            std::thread::sleep(delay);
            done(Verdicts {
                answers: vec![(
                    "guard".into(),
                    Narrow::Deny {
                        reason: "no".into(),
                    },
                    OfferChoice::default(),
                )],
                missing: Vec::new(),
                lost: Vec::new(),
            });
        });
    }
}

// Hook checks started after the interrupt was held never hold it: only
// the one held when it came does, until the hooks decide it.
#[test]
fn hook_checks_after_a_held_interrupt_do_not_hold_it_for_ever() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    let (asked, checks) = mpsc::channel();
    let (go, gate) = mpsc::channel();
    let hooks = SlowDenies(Duration::from_millis(50), asked, Mutex::new(Some(gate)));
    session.set_policy(Arc::new(hooks));
    let handle = fake.handles()[0].clone();
    ask(&handle, "r0", None);
    checks.recv_timeout(Duration::from_secs(5)).unwrap();
    let interrupted = Instant::now();
    session.interrupt().unwrap();
    until(&events, held);
    go.send(()).unwrap();
    let calls = handle.clone();
    let busy = std::thread::spawn(move || {
        let mut n = 0;
        while !calls.calls().contains(&Call::Stop) && interrupted.elapsed() < Duration::from_secs(4)
        {
            n += 1;
            ask(&calls, &format!("r{n}"), None);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(
        interrupted.elapsed() < Duration::from_secs(2),
        "{:?}",
        interrupted.elapsed()
    );
    assert_eq!(interrupts(&handle), 1);
    stopped(&handle);
    busy.join().unwrap();
}

// A subagent's card outlives the turn: the interrupt still waits for it,
// and, with no turn left to stop, nothing is stopped.
#[test]
fn a_subagents_open_ask_holds_the_interrupt_after_the_turn() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ToolCall {
        id: "task-1".into(),
        name: "Task".into(),
        input: json!({"description": "look around"}),
    });
    ask(&handle, "sub", Some("task-1"));
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    turn_ended(&handle);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    assert!(session.waiting());
    session.interrupt().unwrap();
    until(&events, held);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(interrupts(&handle), 0, "the interrupt waits for the ask");
    session.approve("sub", Approval::Allow).unwrap();
    // The held one goes once the ask closes; with no turn, nothing is
    // stopped.
    let deadline = Instant::now() + Duration::from_secs(5);
    while interrupts(&handle) == 0 {
        assert!(Instant::now() < deadline, "the held interrupt goes");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(interrupts(&handle), 1);
    assert!(!handle.calls().contains(&Call::Stop));
    assert!(session.status().running);
}

// Interrupted again after the ask closed but before the held one went:
// that one goes at once, the held one is done, and nothing is stopped.
#[test]
fn an_interrupt_after_the_ask_closed_replaces_the_held_one() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ToolCall {
        id: "task-1".into(),
        name: "Task".into(),
        input: json!({"description": "look around"}),
    });
    ask(&handle, "sub", Some("task-1"));
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    turn_ended(&handle);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    {
        // The watchdog waits for the launch lock: the held interrupt
        // cannot go before the second one.
        let _held = session.transition();
        session.approve("sub", Approval::Allow).unwrap();
        session.interrupt().unwrap();
        assert_eq!(interrupts(&handle), 1);
    }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(interrupts(&handle), 1);
    assert!(!handle.calls().contains(&Call::Stop));
    assert!(session.status().running);
}

// An interrupt held while no turn ran is not sent to a turn Claude starts
// on its own meanwhile.
#[test]
fn a_turn_claude_starts_during_an_idle_hold_is_not_interrupted() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_millis(100));
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ToolCall {
        id: "task-1".into(),
        name: "Task".into(),
        input: json!({"description": "look around"}),
    });
    ask(&handle, "sub", Some("task-1"));
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    turn_ended(&handle);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    handle.emit(Event::TextDelta {
        text: "back from the task".into(),
    });
    until(&events, |e| matches!(e, Event::TextDelta { .. }));
    session.approve("sub", Approval::Allow).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(interrupts(&handle), 0);
    assert!(!handle.calls().contains(&Call::Stop));
    assert!(session.status().running);
}

// After a held interrupt went, one held again for a later ask goes as
// soon as that ask closes, not a whole timeout later.
#[test]
fn an_interrupt_held_again_goes_once_the_later_ask_closes() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_secs(3));
    let handle = fake.handles()[0].clone();
    let wait_for = |n: usize| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while interrupts(&handle) < n {
            assert!(Instant::now() < deadline, "interrupt {n} goes");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    session.approve("r1", Approval::Allow).unwrap();
    wait_for(1);
    ask(&handle, "r2", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    let answered = Instant::now();
    session.approve("r2", Approval::Allow).unwrap();
    wait_for(2);
    assert!(
        answered.elapsed() < Duration::from_secs(1),
        "{:?}",
        answered.elapsed()
    );
    assert!(!handle.calls().contains(&Call::Stop));
}

// An ask opened after the interrupt went holds a second interrupt, which
// goes again once the ask closes.
#[test]
fn an_interrupt_repeated_during_a_later_ask_goes_again() {
    let fake = FakeBackend::new("fake");
    // Long enough that the ask reaches the session before the stop.
    let (session, events) = stuck(&fake, Duration::from_secs(1));
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    assert_eq!(interrupts(&handle), 1);
    session.approve("r1", Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert_eq!(interrupts(&handle), 2);
    stopped(&handle);
}

// Held again by a card and answered, an interrupt repeated during a hook
// check before the held one went again stays held: it still goes once the
// check ends.
#[test]
fn a_repeat_during_a_hook_check_keeps_the_held_interrupt() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_secs(3));
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    assert_eq!(interrupts(&handle), 1);
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    let (asked, checks) = mpsc::channel();
    let (go, gate) = mpsc::channel();
    {
        // The watchdog waits for the launch lock: the held interrupt
        // cannot go before the repeat.
        let _held = session.transition();
        session.approve("r1", Approval::Allow).unwrap();
        let hooks = SlowDenies(Duration::from_millis(10), asked, Mutex::new(Some(gate)));
        session.set_policy(Arc::new(hooks));
        ask(&handle, "r2", None);
        checks.recv_timeout(Duration::from_secs(5)).unwrap();
        session.interrupt().unwrap();
        assert_eq!(interrupts(&handle), 1);
    }
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while interrupts(&handle) < 2 {
        assert!(Instant::now() < deadline, "the held interrupt goes again");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!handle.calls().contains(&Call::Stop));
}

// A second interrupt while one is held sends nothing, and a turn that
// ends on its own drops the held one.
#[test]
fn a_held_interrupt_is_dropped_when_the_turn_ends() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(100);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    session.interrupt().unwrap();
    until(&events, held);
    until(&events, held);
    assert_eq!(interrupts(&handle), 0);
    turn_ended(&handle);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    std::thread::sleep(timeout + Duration::from_millis(50) + Duration::from_millis(300));
    assert_eq!(interrupts(&handle), 0);
    assert!(!handle.calls().contains(&Call::Stop));
    assert!(session.status().running);
}

// A first launch that hangs before it starts the chat is stopped too, and
// the user is told the next message starts a new chat.
#[test]
fn a_launch_stopped_before_the_chat_started_says_the_chat_is_new() {
    let fake = FakeBackend::new("fake");
    let session = on(&fake, None);
    session.set_stop_timeout(Duration::from_millis(100));
    let events = session.subscribe();
    session.send("go").unwrap();
    session.interrupt().unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("new one")),
    );
    stopped(&fake.handles()[0]);
    session.send("again").unwrap();
    assert_eq!(fake.handles()[1].launch.resume, None);
}

// A backend that cannot resume is stopped too while it has no chat yet:
// there is none to lose.
#[test]
fn a_backend_that_cannot_resume_is_stopped_before_the_chat_started() {
    let caps = h7_backend::Caps {
        resume: false,
        ..h7_backend::Caps::default()
    };
    let fake = FakeBackend::new("fake").with_caps(caps);
    let session = on(&fake, None);
    session.set_stop_timeout(Duration::from_millis(100));
    let events = session.subscribe();
    session.send("go").unwrap();
    session.interrupt().unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    stopped(&fake.handles()[0]);
    assert!(!session.status().running);
}

// An ask opened after the interrupt went, and answered just before the
// timeout, gives the turn the whole timeout from the answer.
#[test]
fn an_ask_after_the_interrupt_gives_the_turn_the_whole_timeout_again() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(1000);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    std::thread::sleep(Duration::from_millis(500));
    let answered = Instant::now();
    session.approve("r1", Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(answered.elapsed() >= timeout, "{:?}", answered.elapsed());
    assert_eq!(interrupts(&handle), 1);
    stopped(&handle);
}

// An ask Claude withdraws was not answered: the stop keeps the deadline
// the interrupt set, rather than giving the turn the whole timeout again.
#[test]
fn an_ask_claude_withdraws_keeps_the_stop_deadline() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(1000);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    std::thread::sleep(timeout + Duration::from_millis(200));
    assert!(!handle.calls().contains(&Call::Stop), "the user is asked");
    let withdrawn = Instant::now();
    handle.emit(Event::ApprovalCancelled {
        request_id: "r1".into(),
    });
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(
        withdrawn.elapsed() < timeout / 2,
        "{:?}",
        withdrawn.elapsed()
    );
    stopped(&handle);
}

// An interrupt repeated while the card is shown, then the ask withdrawn:
// the interrupt goes again, but the turn keeps the first deadline.
#[test]
fn a_repeated_interrupt_keeps_the_deadline_when_the_ask_is_withdrawn() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(1000);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    session.interrupt().unwrap();
    ask(&handle, "r1", None);
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    std::thread::sleep(timeout + Duration::from_millis(200));
    assert!(!handle.calls().contains(&Call::Stop), "the user is asked");
    let withdrawn = Instant::now();
    handle.emit(Event::ApprovalCancelled {
        request_id: "r1".into(),
    });
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(
        withdrawn.elapsed() < timeout / 2,
        "{:?}",
        withdrawn.elapsed()
    );
    assert_eq!(interrupts(&handle), 2);
    stopped(&handle);
}

// A hook check of a turn that ended is over: it holds no interrupt of the
// next turn, and its card is never shown.
#[test]
fn a_hook_check_ends_with_its_turn() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_secs(5));
    let (asked, checks) = mpsc::channel();
    session.set_policy(Arc::new(Silent(asked)));
    let handle = fake.handles()[0].clone();
    ask(&handle, "r1", None);
    checks.recv_timeout(Duration::from_secs(5)).unwrap();
    turn_ended(&handle);
    until(&events, |e| matches!(e, Event::TurnEnded { .. }));
    session.send("next").unwrap();
    session.interrupt().unwrap();
    assert_eq!(interrupts(&handle), 1, "nothing holds the interrupt");
    // Past the hooks' deadline: the dead check is not shown.
    std::thread::sleep(crate::gate::GATE_DEADLINE * 2);
    while let Ok(event) = events.try_recv() {
        assert!(!held(&event), "{event:?}");
        assert!(!matches!(event, Event::ApprovalNeeded { .. }), "{event:?}");
    }
}

// A question holds the interrupt like an approval, until it is answered.
#[test]
fn an_open_question_holds_the_interrupt_until_it_is_answered() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(100);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    handle.emit(Event::Question {
        request_id: "q1".into(),
        questions: vec![h7_backend::Question {
            question: "Which?".into(),
            header: "Pick".into(),
            multi_select: false,
            options: vec![h7_backend::QuestionOption {
                label: "A".into(),
                description: String::new(),
            }],
        }],
        input: json!({"questions": [{"question": "Which?"}]}),
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::Question { .. }));
    session.interrupt().unwrap();
    until(&events, held);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(interrupts(&handle), 0, "the interrupt waits for the answer");
    assert!(!handle.calls().contains(&Call::Stop));
    let answered = Instant::now();
    let answers = [("Which?".to_string(), "A".to_string())].into();
    session.answer("q1", answers).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(answered.elapsed() >= timeout, "{:?}", answered.elapsed());
    assert_eq!(interrupts(&handle), 1);
    stopped(&handle);
}

// With several asks open, the interrupt waits for the last of them.
#[test]
fn several_open_asks_hold_the_interrupt_until_the_last_closes() {
    let fake = FakeBackend::new("fake");
    let timeout = Duration::from_millis(100);
    let (session, events) = stuck(&fake, timeout);
    let handle = fake.handles()[0].clone();
    ask(&handle, "r1", None);
    ask(&handle, "r2", None);
    until(
        &events,
        |e| matches!(e, Event::ApprovalNeeded { request_id, .. } if request_id == "r2"),
    );
    session.interrupt().unwrap();
    until(&events, held);
    session.approve("r1", Approval::Allow).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(interrupts(&handle), 0, "r2 is still open");
    assert!(!handle.calls().contains(&Call::Stop));
    let answered = Instant::now();
    session.approve("r2", Approval::Allow).unwrap();
    until(&events, |e| matches!(e, Event::Ended { .. }));
    assert!(answered.elapsed() >= timeout, "{:?}", answered.elapsed());
    assert_eq!(interrupts(&handle), 1);
    stopped(&handle);
}

// An interrupt that could not be sent does not count as gone: a retry
// that meets a hook check is held, says so, and goes once the hooks decide.
#[test]
fn a_retry_after_a_failed_interrupt_waits_for_the_hooks_and_goes() {
    let fake = FakeBackend::new("fake");
    let (session, events) = stuck(&fake, Duration::from_secs(3));
    let handle = fake.handles()[0].clone();
    fake.fail_interrupt(true);
    assert!(session.interrupt().is_err());
    fake.fail_interrupt(false);
    let (asked, checks) = mpsc::channel();
    let (go, gate) = mpsc::channel();
    let hooks = SlowDenies(Duration::from_millis(10), asked, Mutex::new(Some(gate)));
    session.set_policy(Arc::new(hooks));
    ask(&handle, "r1", None);
    checks.recv_timeout(Duration::from_secs(5)).unwrap();
    session.interrupt().unwrap();
    until(
        &events,
        |e| matches!(e, Event::Notice { text } if text.contains("waits for the hooks")),
    );
    assert_eq!(interrupts(&handle), 0);
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while interrupts(&handle) == 0 {
        assert!(Instant::now() < deadline, "the retry goes");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!handle.calls().contains(&Call::Stop));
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
        |e| matches!(e, Event::UserMessage { text, .. } if text == "and this"),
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
        |e| matches!(e, Event::UserMessage { text, .. } if text == "continue"),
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
