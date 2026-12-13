//! The core primitives a plugin reaches through `h7.sessions`, end to end: a real (in-process)
//! server with the fake backend, the plugin manager, and the test-only plugins of
//! `tests/plugins/` (H7 ships none of them; the harness copies them into a temporary home).
//!
//! The `Harness` here is extended by the tests of later tasks.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

mod support;

use std::time::Duration;

use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState};
use h7_protocol::methods::{Empty, SessionInfo, method};
use h7_protocol::plugin::{
    CommandListResult, ConfigEntry, ConfigListResult, KeyBinding, PluginApproveParams,
    PluginListResult, PluginState,
};
use h7_protocol::rpc::code;
use serde_json::json;

use support::{Harness, WAIT};

#[tokio::test]
async fn ask_agent_starts_a_helper_and_returns_its_answer() {
    let h = Harness::start(&["ask"]).await;
    let s = h.session().await;
    let events = h
        .turn_approving_tools(&s, r#"call ask_agent {"question":"2+2?"}"#)
        .await;
    // The fake echoes: the helper answered "echo: 2+2?".
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { output, is_error: false, .. } if output == "echo: 2+2?")), "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::Tunnel { envelope, .. } if envelope.hop == 1 && envelope.body == "2+2?")),
        "{events:?}"
    );
    // The helper was closed.
    let live = |sessions: &[SessionInfo]| {
        sessions
            .iter()
            .filter(|i| i.state != SessionState::Exited)
            .count()
    };
    let mut sessions = h.sessions().await;
    for _ in 0..100 {
        if live(&sessions) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        sessions = h.sessions().await;
    }
    assert_eq!(live(&sessions), 1, "{sessions:?}");
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    h.finish().await;
}

#[tokio::test]
async fn read_access_cannot_drive() {
    let h = Harness::start(&["observer"]).await;
    let s = h.session().await;
    h.run_command(&s, "observe", "").await.unwrap();
    let text = h.last_notice(&s).await;
    assert!(text.contains(&format!("{s} idle")), "{text}");
    assert!(text.contains("first: session_started"), "{text}");
    assert!(text.ends_with("send: permission_denied"), "{text}");
    h.finish().await;
}

#[tokio::test]
async fn context_model_and_mode_from_a_command() {
    let h = Harness::start(&["observer"]).await;
    let s = h.session().await;
    h.run_command(&s, "context", "tabs").await.unwrap();
    let events = h.turn(&s, "go").await;
    assert!(events.contains(&AgentEvent::Context {
        text: "from observer: tabs".into(),
        from: "observer".into()
    }));
    h.run_command(&s, "switch", "fake-2").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "fake fake-1,fake-2 nil");
    assert_eq!(h.info(&s).await.model.as_deref(), Some("fake-2"));
    assert!(
        h.run_command(&s, "switch", "gpt")
            .await
            .unwrap_err()
            .message
            .contains("no model 'gpt'")
    );
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_cannot_loop_sessions_past_four_hops() {
    let h = Harness::start(&["looper"]).await;
    let a = h.session().await;
    let b = h.session().await;
    h.run_command(&a, "pair", &b).await.unwrap();
    // Wait until both are idle and stay idle for 300 ms.
    h.settle(&[&a, &b], Duration::from_millis(300)).await;
    let events: Vec<AgentEvent> = h
        .all_events(&a)
        .await
        .into_iter()
        .chain(h.all_events(&b).await)
        .collect();
    let hops = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Tunnel { envelope, .. } => Some(envelope.hop),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(hops.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
    let refused = events.iter().any(|e| {
        matches!(e, AgentEvent::Notice { level: NoticeLevel::Warn, text } if text.contains("more than 4 hops"))
    });
    assert!(refused, "{events:?}");
    h.finish().await;
}

#[tokio::test]
async fn memory_tools_share_project_memory_across_sessions() {
    let h = Harness::start(&["notes-memory"]).await;
    let project = h.project_dir();
    let a = h.session_in(&project).await;
    let b = h.session_in(&project).await;
    h.turn_approving_tools(&a, r#"call memory_write {"key":"style","value":"tabs"}"#)
        .await;
    let events = h
        .turn_approving_tools(&b, r#"call memory_read {"key":"style"}"#)
        .await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { output, .. } if output == "tabs")),
        "{events:?}"
    );
    let elsewhere = h.session().await;
    let events = h
        .turn_approving_tools(&elsewhere, r#"call memory_read {}"#)
        .await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { output, .. } if output == "[]")),
        "{events:?}"
    );
    for _ in 0..3 {
        h.run_command(&a, "count", "").await.unwrap();
    }
    // `command.run` answers before its notice reaches this client: wait for the third one.
    assert_eq!(h.wait_notice(&a, |text| text == "count 3").await, "count 3");
    h.finish().await;
}

#[tokio::test]
async fn new_sessions_reach_plugins_that_hooked_session_created() {
    let h = Harness::start(&["session-watch"]).await;
    let s = h.session().await;
    let heard = h.poll_notice(&s, "created", |t| t.contains(&s)).await;
    assert_eq!(heard, format!("{s}:fake:user"));
    h.finish().await;
}

#[tokio::test]
async fn memory_changes_reach_hooked_plugins() {
    let h = Harness::start(&["notes-memory", "memory-watch"]).await;
    let s = h.session().await;
    h.run_command(&s, "poke", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "project: permission_denied");
    h.run_command(&s, "count", "").await.unwrap();
    // Topics are delivered asynchronously: poll the watcher for up to 1 s.
    let heard = h
        .poll_notice(&s, "heard", |t| t.contains("project:notes-memory/count"))
        .await;
    assert!(heard.contains("global:poked:memory-watch"), "{heard}");
    assert!(
        heard.contains("project:notes-memory/count:notes-memory"),
        "{heard}"
    );
    // The test plugin's /remember writes are heard too, signed by it.
    h.run_command(&s, "remember", "x").await.unwrap();
    let heard = h
        .poll_notice(&s, "heard", |t| t.contains("notes-memory/note/"))
        .await;
    assert!(
        heard.contains("project:notes-memory/note/000002:notes-memory"),
        "{heard}"
    );
    h.finish().await;
}

#[tokio::test]
async fn remember_and_recall_live_only_in_the_test_plugin() {
    let h = Harness::start(&["notes-memory"]).await;
    let project = h.project_dir();
    let a = h.session_in(&project).await;
    h.run_command(&a, "remember", "we use tabs").await.unwrap();
    let b = h.session_in(&project).await;
    h.run_command(&b, "recall", "").await.unwrap();
    assert_eq!(h.last_notice(&b).await, "- we use tabs");
    let events = h.turn(&b, "go").await;
    assert!(
        events.contains(&AgentEvent::Context {
            text: "Notes the user asked you to recall:\n- we use tabs".into(),
            from: "notes-memory".into()
        }),
        "{events:?}"
    );
    h.finish().await;
    // Without the plugin, H7 has no such commands.
    let bare = Harness::start(&[]).await;
    let s = bare.session().await;
    let error = bare.run_command(&s, "remember", "x").await.unwrap_err();
    assert_eq!(error.code, h7_protocol::rpc::code::UNKNOWN_COMMAND);
    bare.finish().await;
}

#[tokio::test]
async fn git_status_shows_the_branch() {
    let h = Harness::start(&["git-status"]).await;
    let repo = h.git_repo("feature-x");
    let s = h.session_in(&repo).await;
    let segment = h
        .wait_status(&s, |segments| {
            segments.iter().any(|x| x.plugin == "git-status")
        })
        .await;
    assert_eq!(segment[0].text, "\u{2387} feature-x");
    h.git(&repo, &["checkout", "-q", "-b", "other"]);
    let segment = h
        .wait_status(&s, |segments| {
            segments.iter().any(|x| x.text == "\u{2387} other")
        })
        .await;
    assert_eq!(segment.len(), 1);
    // A cwd that is not a repository has no segment.
    let plain = h.session().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(h.status(&plain).await.is_empty());
}

#[tokio::test]
async fn files_and_programs_stay_inside_their_grants() {
    let h = Harness::start(&["files"]).await;
    let project = h.project_dir();
    std::fs::write(project.join("a.txt"), "hello").unwrap();
    let s = h.session_in(&project).await;
    h.run_command(&s, "files", "").await.unwrap();
    assert_eq!(
        h.last_notice(&s).await,
        "exists true\nread hello\nlist .git:dir,a.txt:file\nwrite project permission_denied\ncurl permission_denied"
    );
    assert!(!project.join("b.txt").exists());
}

/// Runs `ticks` and returns the count it noticed. The caller has waited for the notice of every
/// earlier command, so the next notice is this one's.
async fn ticks(h: &Harness, s: &str) -> u32 {
    h.run_command(s, "ticks", "").await.unwrap();
    h.last_notice(s).await.parse().unwrap()
}

#[tokio::test]
async fn timers_run_and_stop() {
    let h = Harness::start(&["files"]).await;
    let s = h.session().await;
    // The timers started when the plugin loaded: `after(50)` adds 100, `every(100)` adds 1 a tick.
    // Polled, so a slow machine only takes longer.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let n = ticks(&h, &s).await;
        if n >= 103 {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{n}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    h.run_command(&s, "stop-ticks", "").await.unwrap();
    h.wait_notice(&s, |n| n == "stopped").await;
    let stopped = ticks(&h, &s).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ticks(&h, &s).await, stopped);
}

#[tokio::test]
async fn settings_come_from_config_and_change_live() {
    let h = Harness::start(&["configurable"]).await;
    let s = h.session().await;
    h.run_command(&s, "greet", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "hello low");
    let list: ConfigListResult = h.request(method::CONFIG_LIST, json!({})).await.unwrap();
    assert_eq!(
        list.entries
            .iter()
            .map(|e| e.key.as_str())
            .collect::<Vec<_>>(),
        [
            "plugins.configurable.greeting",
            "plugins.configurable.level",
            "plugins.configurable.loud"
        ]
    );
    h.request::<Empty>(
        method::CONFIG_SET,
        json!({"key": "plugins.configurable.loud", "value": "true"}),
    )
    .await
    .unwrap();
    h.request::<Empty>(
        method::CONFIG_SET,
        json!({"key": "plugins.configurable.level", "value": "high"}),
    )
    .await
    .unwrap();
    h.run_command(&s, "greet", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "HELLO high");
    let error = h
        .request::<Empty>(
            method::CONFIG_SET,
            json!({"key": "plugins.configurable.level", "value": "max"}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            code::INVALID_SETTING,
            "plugins.configurable.level: expected one of: low, high"
        )
    );
    let error = h
        .request::<ConfigEntry>(method::CONFIG_GET, json!({"key": "plugins.nope.x"}))
        .await
        .unwrap_err();
    assert_eq!(error.code, code::INVALID_SETTING);
    let entry: ConfigEntry = h
        .request(
            method::CONFIG_GET,
            json!({"key": "plugins.configurable.loud"}),
        )
        .await
        .unwrap();
    assert_eq!((entry.value, entry.is_set), (json!(true), true));
    h.request::<Empty>(
        method::CONFIG_SET,
        json!({"key": "plugins.configurable.loud"}),
    )
    .await
    .unwrap();
    let entry: ConfigEntry = h
        .request(
            method::CONFIG_GET,
            json!({"key": "plugins.configurable.loud"}),
        )
        .await
        .unwrap();
    assert_eq!((entry.value, entry.is_set), (json!(false), false));
}

#[tokio::test]
async fn declared_arguments_reach_the_plugin_parsed() {
    let h = Harness::start(&["review"]).await;
    let project = h.project_dir();
    let s = h.session_in(&project).await;
    h.run_command(&s, "review", r#"src/a.rs style be "very" careful"#)
        .await
        .unwrap();
    assert_eq!(
        h.last_notice(&s).await,
        format!(
            "{}|style|be \"very\" careful",
            project.join("src/a.rs").display()
        )
    );
    h.run_command(&s, "review", "x.rs").await.unwrap();
    assert!(h.last_notice(&s).await.ends_with("x.rs|nil|nil"));
    let error = h.run_command(&s, "review", "x.rs loud").await.unwrap_err();
    assert_eq!(
        error.message,
        "usage: /review <file> [focus] [note\u{2026}] (focus must be one of: bugs, style, tests)"
    );
    h.run_command(&s, "plain", "  a  b ").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "plain:a  b");
}

#[tokio::test]
async fn completion_by_core_and_by_plugin() {
    let h = Harness::start(&["review"]).await;
    let project = h.project_dir();
    std::fs::create_dir(project.join("src")).unwrap();
    let s = h.session_in(&project).await;
    let complete = |args: &'static str| h.complete(&s, "review", args);
    assert_eq!(complete("sr").await, ["src/"]);
    assert_eq!(complete("src/ t").await, ["tests"]);
    assert_eq!(complete("src/ tests q").await, ["quickly"]);
    assert_eq!(
        complete("src/ tests ").await,
        ["carefully", "please", "quickly"]
    );
    // Built-ins complete through the same method.
    assert_eq!(h.complete(&s, "model", "fake-").await, ["fake-1", "fake-2"]);
}

#[tokio::test]
async fn keys_are_listed_and_changes_are_announced() {
    let h = Harness::start(&["review"]).await;
    let list: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    assert_eq!(
        list.keys,
        [
            KeyBinding {
                key: "ctrl+r".into(),
                command: "review".into(),
                args: "README.md bugs".into(),
                plugin: "review".into()
            },
            KeyBinding {
                key: "alt+p".into(),
                command: "plain".into(),
                args: String::new(),
                plugin: "review".into()
            },
        ]
    );
    let review = list.commands.iter().find(|c| c.name == "review").unwrap();
    assert_eq!(review.args.len(), 3);
    // A reload announces a change to completion clients.
    h.forget_notifications();
    h.request::<PluginListResult>(method::PLUGIN_RELOAD, json!({"name": "review"}))
        .await
        .unwrap();
    h.expect_notification(method::COMMAND_CHANGED, Duration::from_secs(1))
        .await;
}

#[tokio::test]
async fn every_test_plugin_loads_together() {
    let names = [
        "ask",
        "configurable",
        "files",
        "git-status",
        "looper",
        "memory-watch",
        "notes-memory",
        "observer",
        "review",
        "redact",
        "notes",
        "auto-read",
        "coop-lab",
        "review-loop",
        "sessions-panel",
    ];
    let h = Harness::start(&names).await;
    let list: PluginListResult = h.request(method::PLUGIN_LIST, json!({})).await.unwrap();
    for info in &list.plugins {
        assert_eq!(info.state, PluginState::Loaded, "{info:?}");
    }
    let mut sorted = names.to_vec();
    sorted.sort();
    assert_eq!(
        list.plugins
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        sorted
    );
    // Built-ins come first and no plugin took one of their names.
    let commands: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    assert_eq!(
        commands.commands[..2]
            .iter()
            .map(|c| (c.name.as_str(), c.plugin.as_str()))
            .collect::<Vec<_>>(),
        [("model", "h7"), ("permissions", "h7")]
    );
    let s = h.session().await;
    let events = h.turn(&s, "hello").await;
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnCompleted {
            is_error: false,
            ..
        })
    ));
}

#[tokio::test]
async fn an_unapproved_plugin_runs_nothing() {
    let h = Harness::start_unapproved(&["files"]).await;
    let list: PluginListResult = h.request(method::PLUGIN_LIST, json!({})).await.unwrap();
    let files = list.plugins.iter().find(|p| p.name == "files").unwrap();
    assert_eq!(files.state, PluginState::NeedsApproval, "{files:?}");
    let asked = files
        .permissions
        .clone()
        .expect("it lists what it asks for");
    assert!(!asked.is_empty());
    let commands: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    assert!(
        commands.commands.iter().all(|c| c.plugin != "files"),
        "{commands:?}"
    );
    let s = h.session().await;
    // Its timers never tick: the plugin is not running.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let error = h.run_command(&s, "ticks", "").await.unwrap_err();
    assert_eq!(error.code, code::UNKNOWN_COMMAND, "{error:?}");

    // Approving it starts it; its timers count from the approval, not from the server's start.
    let _: Empty = h
        .request(
            method::PLUGIN_APPROVE,
            serde_json::to_value(PluginApproveParams {
                name: "files".into(),
                permissions: asked,
                approved: true,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let list: PluginListResult = h.request(method::PLUGIN_LIST, json!({})).await.unwrap();
    let files = list.plugins.iter().find(|p| p.name == "files").unwrap();
    assert_eq!(files.state, PluginState::Loaded, "{files:?}");
    h.run_command(&s, "ticks", "").await.unwrap();
    let n: u32 = h.last_notice(&s).await.parse().unwrap();
    assert!(n < 110, "counted from the approval: {n}");
}
