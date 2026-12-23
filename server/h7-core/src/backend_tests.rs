//! Sessions on a scripted backend ([`FakeBackend`]): what the session asks
//! of its driver, with no process at all.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use h7_backend::fake::{Call, FakeBackend, Reply};
use h7_backend::{Approval, Backend, Caps, Catalog, Event, ModelInfo};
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
fn a_default_backend_that_cannot_start_opens_claude_with_a_notice() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let config = temp.path().join("config.toml");
    for (text, why) in [
        (
            "default_backend = 'codx'\n",
            "\"codx\" is not a backend H7 knows",
        ),
        (
            "default_backend = 'codex'\n[backends.codex]\nenabled = false\n",
            "set enabled = true under [backends.codex]",
        ),
        (
            "default_backend = 'codex'\n[backends.codex]\nenabled = true\nmodel = 'gpt-5'\n",
            "unknown field `model`",
        ),
        ("default_backend = true\n", "must be a string"),
    ] {
        std::fs::write(&config, text).unwrap();
        let new = core.start_thread(temp.path().into(), None).unwrap();
        assert_eq!(new.session.backend_id(), "claude", "{text}");
        let notice = new.notice.clone().unwrap_or_default();
        assert!(notice.contains(why), "{text}: {notice}");
        assert!(notice.contains("Claude Code"), "{notice}");
        assert!(new.log.contains(&notice), "{text}: {:?}", new.log);
        // Logged once per configuration, shown on every new thread.
        let again = core.start_thread(temp.path().into(), None).unwrap();
        assert_eq!(again.notice, new.notice);
        assert!(again.log.is_empty(), "{:?}", again.log);
        assert_eq!(
            core.new_thread(temp.path().into(), None)
                .unwrap()
                .backend_id(),
            "claude"
        );
    }
    std::fs::write(&config, "default_backend = 'claude'\n").unwrap();
    let new = core.start_thread(temp.path().into(), None).unwrap();
    assert!(new.notice.is_none() && new.log.is_empty());
}

#[test]
fn listing_and_new_threads_agree_while_the_config_is_broken() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.toml");
    std::fs::write(
        &config,
        "default_backend = 'codex'\n[backends.codex]\nenabled = true\n",
    )
    .unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    std::fs::write(&config, "[").unwrap();
    let listed = core.backends().registry.list();
    assert!(
        listed.iter().any(|b| b.id == "codex" && b.enabled),
        "{listed:?}"
    );
    assert_eq!(
        core.start_thread(temp.path().into(), None)
            .unwrap()
            .session
            .backend_id(),
        "codex"
    );
    assert!(core.backend_config_warning().is_some());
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
    core.trust_folder(temp.path()).unwrap();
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
    // Named only by default_backend, it falls back to Claude Code instead
    // (see a_default_backend_that_cannot_start_opens_claude_with_a_notice).
    std::fs::write(
        temp.path().join("config.toml"),
        "default_backend = 'nonesuch'\n",
    )
    .unwrap();
    let new = core.start_thread(temp.path().into(), None).unwrap();
    assert_eq!(new.session.backend_id(), "claude");
    assert!(new.notice.is_some());
}

#[test]
fn another_agent_needs_a_trusted_folder_even_without_claude_settings() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing-codex");
    std::fs::write(
        temp.path().join("config.toml"),
        format!(
            "default_backend = 'codex'\n[backends.codex]\nenabled = true\nprogram = {:?}\n",
            missing.to_string_lossy()
        ),
    )
    .unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    // No .claude settings and no .mcp.json: Claude Code could start here
    // untrusted, but Codex reads the folder's own config.
    let session = core.new_thread(temp.path().into(), None).unwrap();
    let error = session.send("hello").unwrap_err();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error}"
    );
    assert!(error.to_string().contains("trust"), "{error}");
    // Trusted, it goes on to start Codex (missing here).
    core.trust_folder(temp.path()).unwrap();
    let session = core.new_thread(temp.path().into(), None).unwrap();
    let error = session.send("hello").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
}

#[test]
fn a_claude_permission_mode_reaches_only_backends_that_offer_it() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("config.toml"),
        "permission_mode = 'acceptEdits'\n[backends.codex]\nenabled = true\n[backends.custom]\nkind = 'acp'\ncommand = ['test-agent']\nenabled = true\n",
    )
    .unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let mode = |backend| {
        let session = core.new_thread(temp.path().into(), Some(backend)).unwrap();
        session.status().mode
    };
    assert_eq!(mode("claude"), "acceptEdits");
    assert_eq!(mode("codex"), "acceptEdits");
    // An ACP agent names its own modes: it starts in its default rather
    // than refuse a Claude one before the first prompt.
    assert_eq!(mode("custom"), "default");
    let restored = (core.restore_thread("custom", "saved", temp.path().into())).unwrap();
    assert_eq!(restored.status().mode, "default");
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
    let fake = FakeBackend::new("fake")
        .with_reply(Reply::Echo)
        .with_catalog(Catalog {
            efforts: vec!["high".into()],
            ..Catalog::default()
        });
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

#[test]
fn an_effort_is_one_its_backend_lists() {
    let model = |efforts: &[&str]| ModelInfo {
        id: "m".into(),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        ..ModelInfo::default()
    };
    let fake = FakeBackend::new("fake").with_catalog(Catalog {
        efforts: vec!["low".into()],
        models: vec![model(&["low", "turbo"])],
        ..Catalog::default()
    });
    let session = on(&fake, None);
    session.set_effort("turbo").unwrap();
    assert_eq!(session.status().effort.as_deref(), Some("turbo"));
    let wrong = session.set_effort("max").unwrap_err();
    assert_eq!(wrong.kind(), std::io::ErrorKind::InvalidInput);
    assert!(wrong.to_string().contains("low, turbo"), "{wrong}");
    session.set_effort("default").unwrap();
    assert_eq!(session.status().effort, None);

    // A backend that lists none takes only `default`.
    let session = on(&FakeBackend::new("bare"), None);
    let wrong = session.set_effort("high").unwrap_err();
    assert!(wrong.to_string().contains("takes no effort"), "{wrong}");
    session.set_effort("default").unwrap();
}

#[test]
fn codex_takes_its_own_efforts_not_claudes() {
    let session = Session::on(
        Arc::new(h7_codex::CodexBackend::new("codex")),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    session.set_effort("minimal").unwrap();
    assert_eq!(session.status().effort.as_deref(), Some("minimal"));
    let wrong = session.set_effort("max").unwrap_err();
    assert!(wrong.to_string().contains("not max"), "{wrong}");
    // And a configured effort it does not take is left out.
    let session = Session::on(
        Arc::new(h7_codex::CodexBackend::new("codex")),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    )
    .with_effort(Some("max".into()));
    assert_eq!(session.status().effort, None);
}

#[test]
fn a_session_has_its_backends_caps() {
    let caps = Caps {
        fork: true,
        history: true,
        ..Caps::default()
    };
    let fake = FakeBackend::new("fake").with_caps(caps.clone());
    assert_eq!(on(&fake, None).caps(), caps);
    let claude = h7_claude::ClaudeBackend::new("claude");
    let session = Session::on(
        Arc::new(claude.clone()),
        PathBuf::from("."),
        None,
        None,
        None,
        Vec::new(),
        0,
    );
    assert_eq!(session.caps(), claude.caps());
}

#[test]
fn caps_of_configured_backends() {
    let temp = tempfile::tempdir().unwrap();
    let core = crate::Core::new(temp.path().into(), temp.path().join("claude")).unwrap();
    let claude = core.backend_caps("claude").unwrap();
    assert!(claude.fork && claude.history && claude.resume);
    // Codex is known even while disabled.
    let codex = core.backend_caps("codex").unwrap();
    assert!(!codex.fork && !codex.history && codex.resume);
    assert_eq!(core.backend_caps("future"), None);
    std::fs::write(
        temp.path().join("config.toml"),
        "[backends.stub]\nkind = 'acp'\ncommand = ['stub-agent']\nenabled = true\n",
    )
    .unwrap();
    assert!(!core.backend_caps("stub").unwrap().resume);
}

/// A session on `fake` that keeps rules in a home of its own, with an
/// approval for `tool` open as `r1`.
fn asking(
    fake: &FakeBackend,
    home: &std::path::Path,
    tool: &str,
    input: serde_json::Value,
) -> (Session, h7_backend::fake::Handle) {
    let session = on(fake, None).with_trust(home.join("h7"), home.join("claude"));
    let events = session.subscribe();
    session.send("go").unwrap();
    let handle = fake.handles()[0].clone();
    handle.emit(Event::ApprovalNeeded {
        request_id: "r1".into(),
        tool: tool.into(),
        input,
        tool_use_id: None,
    });
    until(&events, |e| matches!(e, Event::ApprovalNeeded { .. }));
    (session, handle)
}

#[test]
fn a_codex_patch_is_offered_for_its_folder_but_never_everywhere() {
    use crate::gate::RuleScope;
    let home = tempfile::tempdir().unwrap();
    let src = home.path().join("p").join("src");
    let input = json!({"changes": [
        {"path": src.join("a.rs"), "kind": {"type": "add"}, "diff": ""},
        {"path": src.join("x").join("b.rs"), "kind": {"type": "add"}, "diff": ""},
    ]});
    let fake = FakeBackend::new("fake");
    let (session, _) = asking(&fake, home.path(), "Patch", input);
    // No hooks: the offer is core's.
    assert_eq!(session.offer("r1"), None);
    assert_eq!(
        session.offer_scopes("r1"),
        [RuleScope::Session, RuleScope::Folder]
    );
    assert!(session.approve_always_in("r1", RuleScope::Global).is_err());
    assert!(!home.path().join("h7").join("rules.json").exists());
    session.approve_always_in("r1", RuleScope::Folder).unwrap();
    let kept = crate::home::read_rules(&home.path().join("h7")).unwrap();
    assert_eq!(
        kept.folders.values().flatten().collect::<Vec<_>>(),
        [&crate::Rule::Files {
            tool: "Patch".into(),
            dir: src,
        }]
    );
    assert!(kept.global.is_empty());
}

#[test]
fn a_codex_patch_of_a_protected_file_or_a_permission_request_offers_nothing() {
    use crate::gate::RuleScope;
    let home = tempfile::tempdir().unwrap();
    let src = home.path().join("p");
    let patch = json!({"changes": [
        {"path": src.join("a.rs"), "kind": {"type": "add"}, "diff": ""},
        {"path": src.join(".git").join("config"), "kind": {"type": "update"}, "diff": ""},
    ]});
    let permissions = json!({"permissions": {"network": {"enabled": true}}});
    for (tool, input) in [("Patch", patch), ("Permissions", permissions)] {
        let fake = FakeBackend::new("fake");
        let (session, handle) = asking(&fake, home.path(), tool, input);
        assert!(session.offer_scopes("r1").is_empty(), "{tool}");
        assert!(
            session.approve_always_in("r1", RuleScope::Folder).is_err(),
            "{tool}"
        );
        // "Always" with no rule to keep allows this one request.
        session.approve_always("r1").unwrap();
        assert_eq!(
            handle.calls().last(),
            Some(&Call::Approve {
                request_id: "r1".into(),
                approval: Approval::Allow,
                then_mode: None,
            }),
            "{tool}"
        );
        assert!(session.rules().is_empty(), "{tool}");
        assert!(
            !home.path().join("h7").join("rules.json").exists(),
            "{tool}"
        );
    }
}
