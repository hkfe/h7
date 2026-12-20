//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Reply};
use h7_backend::{Approval, Backend as _, Event};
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
