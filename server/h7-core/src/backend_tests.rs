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

#[test]
fn interactive_defaults_and_plugin_sessions_remain_claude() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    assert_eq!(
        core.new_thread(temp.path().into(), None)
            .unwrap()
            .backend_id(),
        "claude"
    );
    std::fs::write(
        temp.path().join("config.toml"),
        "default_backend = 'codex'\n[backends.codex]\nenabled = true\n",
    )
    .unwrap();
    assert_eq!(
        core.new_thread(temp.path().into(), None)
            .unwrap()
            .backend_id(),
        "codex"
    );
    assert_eq!(
        core.open(crate::Open::New(temp.path().into()))
            .unwrap()
            .backend_id(),
        "claude"
    );
    assert_eq!(
        core.restore_thread("claude", "chat", temp.path().into())
            .unwrap()
            .backend_id(),
        "claude"
    );
}

#[test]
fn codex_does_not_inherit_claude_model_aliases() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("config.toml"),
        "default_backend = 'codex'\nmodel = 'sonnet'\neffort = 'high'\n[backends.codex]\nenabled = true\n").unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let session = core.new_thread(temp.path().into(), None).unwrap();
    assert_eq!(session.status().model, None);
    assert_eq!(session.status().effort, None);
}

#[test]
fn missing_codex_reports_the_program_and_configuration_key() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing-codex");
    let mut settings = toml::Table::new();
    settings.insert("default_backend".into(), "codex".into());
    let mut codex = toml::Table::new();
    codex.insert("enabled".into(), true.into());
    codex.insert(
        "program".into(),
        missing.to_string_lossy().to_string().into(),
    );
    let mut backends = toml::Table::new();
    backends.insert("codex".into(), codex.into());
    settings.insert("backends".into(), backends.into());
    std::fs::write(
        temp.path().join("config.toml"),
        toml::to_string(&settings).unwrap(),
    )
    .unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let session = core.new_thread(temp.path().into(), None).unwrap();
    let error = session.send("hello").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains("missing-codex"));
    assert!(error.to_string().contains("backends.codex.program"));
    assert!(!session.status().busy);
}

#[test]
fn disabled_codex_can_be_restored_but_cannot_start() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let session = core
        .restore_thread("codex", "saved-thread", temp.path().into())
        .unwrap();
    assert_eq!(session.backend_id(), "codex");
    assert_eq!(session.status().session_id.as_deref(), Some("saved-thread"));
    let error = core.check_backend_enabled(&session).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("enabled = true"));
}

#[test]
fn interactive_sessions_resolve_all_registered_backends() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    for id in ["gemini", "custom"] {
        std::fs::write(temp.path().join("config.toml"), format!(
            "default_backend = '{id}'\n[backends.gemini]\nenabled = true\n[backends.custom]\nkind = 'acp'\ncommand = ['test-agent']\nenabled = true\n")).unwrap();
        assert_eq!(
            core.new_thread(temp.path().into(), None)
                .unwrap()
                .backend_id(),
            id
        );
        assert_eq!(
            core.restore_thread(id, "saved", temp.path().into())
                .unwrap()
                .backend_id(),
            id
        );
    }
}

#[test]
fn broken_edits_keep_last_valid_backend_configuration() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    let core = crate::Core::new(home.path().into(), home.path().join("claude")).unwrap();
    std::fs::write(&config, "[").unwrap();
    assert_eq!(
        core.new_thread(home.path().into(), None)
            .unwrap()
            .backend_id(),
        "claude"
    );
    std::fs::write(
        &config,
        "default_backend='codex'\n[backends.codex]\nenabled=true",
    )
    .unwrap();
    let session = core.new_thread(home.path().into(), None).unwrap();
    assert_eq!(session.backend_id(), "codex");
    std::fs::write(&config, "[").unwrap();
    assert_eq!(
        core.new_thread(home.path().into(), None)
            .unwrap()
            .backend_id(),
        "codex"
    );
    assert!(core.check_backend_enabled(&session).is_ok());
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    assert!(core.check_backend_enabled(&session).is_ok());
    std::fs::remove_dir(&config).unwrap();
    std::fs::write(
        &config,
        "default_backend='claude'\n[backends.codex]\nenabled=false",
    )
    .unwrap();
    assert_eq!(
        core.new_thread(home.path().into(), None)
            .unwrap()
            .backend_id(),
        "claude"
    );
    assert!(core.check_backend_enabled(&session).is_err());
}

#[test]
fn an_explicit_backend_overrides_the_default() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("config.toml"),
        "default_backend = 'codex'\n[backends.codex]\nenabled = true\n[backends.gemini]\nenabled = true\n",
    )
    .unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let on = |backend| {
        core.new_thread(temp.path().into(), backend)
            .unwrap()
            .backend_id()
            .to_string()
    };
    assert_eq!(on(None), "codex");
    assert_eq!(on(Some("gemini")), "gemini");
    assert_eq!(on(Some("claude")), "claude");
}

/// Why `core` cannot start a new thread on `backend` in `cwd`.
fn refused(core: &crate::Core, cwd: &std::path::Path, backend: Option<&str>) -> std::io::Error {
    match core.new_thread(cwd.into(), backend) {
        Ok(session) => panic!("started on {}", session.backend_id()),
        Err(error) => error,
    }
}

#[test]
fn an_explicit_disabled_backend_is_refused_with_how_to_enable_it() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let error = refused(&core, temp.path(), Some("codex"));
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(error.to_string().contains("[backends.codex]"), "{error}");
    assert!(error.to_string().contains("enabled = true"), "{error}");
}

#[test]
fn an_explicit_unknown_backend_is_refused_by_name() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let error = refused(&core, temp.path(), Some("nonesuch"));
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "Unknown backend 'nonesuch'");
    // The default's error still names the setting.
    std::fs::write(
        temp.path().join("config.toml"),
        "default_backend = 'nonesuch'\n",
    )
    .unwrap();
    let error = refused(&core, temp.path(), None);
    assert_eq!(error.to_string(), "Unknown default_backend 'nonesuch'");
}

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
