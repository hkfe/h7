//! The three test-only example plugins (`tests/plugins/`), end to end in an
//! in-process server with the fake backend. H7 ships none of them: the
//! tests copy them into a temporary home by hand.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_client::{Client, ClientError, ConnectOptions};
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{
    ClientKind, Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult,
    SessionEventParams, SessionListResult, SessionSendParams, SessionSendResult,
    SessionSubscribeParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::plugin::{
    CommandListResult, CommandRunParams, PluginInfo, PluginListResult, PluginNameParams,
    PluginReloadParams, PluginState, StatusUpdatedParams, ToolListResult,
};
use h7_protocol::rpc::{Notification, code};
use h7_protocol::test_support::TempHome;
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/");

/// Copies the named fixture plugins into the home's `plugins/`.
fn install(home: &TempHome, names: &[&str]) {
    for name in names {
        let dir = home.path().join("plugins").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(format!("{FIXTURES}{name}/init.luau"), dir.join("init.luau")).unwrap();
    }
}

fn place(home: &TempHome, name: &str, source: &str) {
    let dir = home.path().join("plugins").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.luau"), source).unwrap();
}

/// A running server, a connected client subscribed to one session, and what it has seen.
struct Harness {
    client: Client,
    manager: Arc<PluginManager>,
    notifications: mpsc::Receiver<Notification>,
    server: Option<JoinHandle<()>>,
    session: String,
    /// Every event of the session with its seq and arrival time.
    log: Vec<(u64, AgentEvent, Instant)>,
    statuses: Vec<StatusUpdatedParams>,
}

async fn serve() -> Harness {
    let manager = PluginManager::new(ManagerOptions::from_home());
    let mut changes = PluginHost::changes(&*manager);
    let host = Arc::clone(&manager);
    let server = tokio::spawn(async {
        run(ServerConfig {
            enable_fake_backend: true,
            take_start_lock: true,
            plugins: Some(host),
            ..Default::default()
        })
        .await
        .unwrap();
    });
    // The plugins have started once the manager reports its first change.
    tokio::time::timeout(WAIT, changes.wait_for(|n| *n > 0))
        .await
        .expect("the plugins start")
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let mut client = loop {
        let options = ConnectOptions {
            autostart: false,
            kind: ClientKind::Other,
            capabilities: vec![capability::COMMANDS.to_owned()],
        };
        match Client::connect(options).await {
            Ok(client) => break client,
            Err(error) if Instant::now() > deadline => panic!("connect: {error}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    let notifications = client.take_notifications().unwrap();
    let created: SessionCreateResult = client
        .request(
            method::SESSION_CREATE,
            SessionCreateParams {
                backend: "fake".into(),
                cwd: std::env::temp_dir(),
                prompt: None,
                permission_mode: None,
                model: None,
            },
        )
        .await
        .unwrap();
    let _: SessionSubscribeResult = client
        .request(
            method::SESSION_SUBSCRIBE,
            SessionSubscribeParams {
                session_id: created.session_id.clone(),
                from_seq: 0,
            },
        )
        .await
        .unwrap();
    Harness {
        client,
        manager,
        notifications,
        server: Some(server),
        session: created.session_id,
        log: Vec::new(),
        statuses: Vec::new(),
    }
}

impl Harness {
    fn take(&mut self, notification: Notification) {
        match notification.method.as_str() {
            method::SESSION_EVENT => {
                let p: SessionEventParams = serde_json::from_value(notification.params).unwrap();
                if p.session_id == self.session {
                    self.log.push((p.seq, p.event, Instant::now()));
                }
            }
            method::STATUS_UPDATED => {
                self.statuses
                    .push(serde_json::from_value(notification.params).unwrap());
            }
            _ => {}
        }
    }

    /// Reads notifications until `done` holds (or fails after `WAIT`).
    async fn until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !done(self) {
            match tokio::time::timeout_at(deadline, self.notifications.recv()).await {
                Ok(Some(notification)) => self.take(notification),
                other => panic!("waiting for {what}: {other:?}; log: {:?}", self.events()),
            }
        }
    }

    /// Reads whatever arrives within `quiet`.
    async fn settle(&mut self, quiet: Duration) {
        while let Ok(Some(notification)) =
            tokio::time::timeout(quiet, self.notifications.recv()).await
        {
            self.take(notification);
        }
    }

    fn events(&self) -> Vec<AgentEvent> {
        self.log.iter().map(|(_, e, _)| e.clone()).collect()
    }

    fn ends(&self) -> usize {
        self.log
            .iter()
            .filter(|(_, e, _)| matches!(e, AgentEvent::TurnCompleted { .. }))
            .count()
    }

    async fn send(&self, text: &str) {
        let _: SessionSendResult = self
            .client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: self.session.clone(),
                    text: text.into(),
                    mentions: Vec::new(),
                },
            )
            .await
            .unwrap();
    }

    /// Sends `text` and returns the events of its turn, up to `TurnCompleted`.
    async fn turn(&mut self, text: &str) -> Vec<AgentEvent> {
        let (start, ends) = (self.log.len(), self.ends());
        self.send(text).await;
        self.until("the end of the turn", |h| h.ends() > ends).await;
        self.log[start..]
            .iter()
            .map(|(_, e, _)| e.clone())
            .collect()
    }

    async fn approve(&self, id: &str, approved: bool) {
        let _: Empty = self
            .client
            .request(
                method::SESSION_APPROVE,
                SessionApproveParams {
                    session_id: self.session.clone(),
                    approval_id: id.into(),
                    approved,
                },
            )
            .await
            .unwrap();
    }

    async fn list(&self) -> Vec<PluginInfo> {
        let result: PluginListResult = self
            .client
            .request(method::PLUGIN_LIST, json!({}))
            .await
            .unwrap();
        result.plugins
    }

    async fn info(&self, name: &str) -> Option<PluginInfo> {
        self.list().await.into_iter().find(|i| i.name == name)
    }

    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, ClientError> {
        let result: PluginListResult = self
            .client
            .request(
                method::PLUGIN_RELOAD,
                PluginReloadParams {
                    name: name.map(Into::into),
                    force: false,
                },
            )
            .await?;
        Ok(result.plugins)
    }

    async fn named(&self, method: &str, name: &str) -> Result<PluginInfo, ClientError> {
        self.client
            .request(method, PluginNameParams { name: name.into() })
            .await
    }

    /// The last whole text of the events.
    fn last_text(events: &[AgentEvent]) -> String {
        events
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::AssistantText {
                    text,
                    partial: false,
                } => Some(text.clone()),
                _ => None,
            })
            .unwrap()
    }

    /// Shuts the server down and waits for it.
    async fn finish(mut self) {
        let _: Result<Empty, _> = self
            .client
            .request(method::SERVER_SHUTDOWN, json!({}))
            .await;
        if let Some(server) = self.server.take() {
            let _ = tokio::time::timeout(WAIT, server).await;
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}

fn rpc_code(error: &ClientError) -> i32 {
    match error {
        ClientError::Rpc(rpc) => rpc.code,
        other => panic!("not an RPC error: {other:?}"),
    }
}

/// Every whole or partial assistant text of `events`.
fn texts(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::AssistantText { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

async fn run_command(h: &Harness, name: &str, args: &str) {
    let _: Empty = h
        .client
        .request(
            method::COMMAND_RUN,
            CommandRunParams {
                session_id: h.session.clone(),
                name: name.into(),
                args: args.into(),
            },
        )
        .await
        .unwrap();
}

fn has_notice(h: &Harness, text: &str) -> bool {
    // The server names a plugin's notice: `[plugin] text`.
    h.events().iter().any(|e| {
        matches!(e, AgentEvent::Notice { level: NoticeLevel::Info, text: said }
            if said.split_once("] ").is_some_and(|(_, rest)| rest == text))
    })
}

async fn pending(h: &Harness) -> u32 {
    let list: SessionListResult = h
        .client
        .request(method::SESSION_LIST, json!({}))
        .await
        .unwrap();
    list.sessions
        .iter()
        .find(|s| s.id == h.session)
        .unwrap()
        .pending_approvals
}

#[tokio::test]
async fn redact_masks_keys_in_assistant_text() {
    let home = TempHome::new();
    install(&home, &["redact"]);
    let mut h = serve().await;
    for (said, recorded) in [
        (
            "my key is sk-test-1234567890abcdef",
            "echo: my key is sk-***",
        ),
        ("token ghp_abcDEF123", "echo: token ghp_***"),
        ("id AKIA0123456789ABCDEF", "echo: id AKIA***"),
        ("nothing here", "echo: nothing here"),
    ] {
        let events = h.turn(said).await;
        assert_eq!(Harness::last_text(&events), recorded);
    }
    assert!(
        texts(&h.events()).iter().all(|t| !t.contains("sk-test-")),
        "no key was recorded"
    );
    h.finish().await;
}

#[tokio::test]
async fn notes_tool_command_and_status() {
    let home = TempHome::new();
    install(&home, &["notes"]);
    let mut h = serve().await;

    h.send(r#"call note_add {"text":"buy milk"}"#).await;
    h.until("the approval", |h| {
        h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
    })
    .await;
    h.approve("c1", true).await;
    h.until("the end", |h| h.ends() == 1).await;
    assert_eq!(Harness::last_text(&h.events()), "tool: saved note 1");

    run_command(&h, "notes", "").await;
    h.until("the list", |h| has_notice(h, "1. buy milk")).await;
    h.until("the status", |h| {
        h.statuses.iter().any(|s| {
            s.segments
                .iter()
                .any(|g| g.plugin == "notes" && g.text == "1 note")
        })
    })
    .await;

    // A bad call is an error turn that says why.
    let before = h.log.len();
    h.send("call note_add {}").await;
    h.until("the second approval", |h| {
        h.events()[before..]
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
    })
    .await;
    h.approve("c1", true).await;
    h.until("the second end", |h| h.ends() == 2).await;
    let reply = Harness::last_text(&h.events());
    assert!(reply.contains("text must be a non-empty string"), "{reply}");
    assert!(matches!(
        h.events().last(),
        Some(AgentEvent::TurnCompleted { is_error: true, .. })
    ));

    // Notes live in the plugin's memory: a reload forgets them.
    h.reload(Some("notes")).await.unwrap();
    run_command(&h, "notes", "").await;
    h.until("the empty list", |h| has_notice(h, "no notes"))
        .await;
    h.finish().await;
}

#[tokio::test]
async fn auto_read_approves_reads_and_searches_only() {
    let home = TempHome::new();
    install(&home, &["auto-read"]);
    let mut h = serve().await;

    for kind in ["read", "search"] {
        let start = h.log.len();
        let events = h.turn(&format!("ask {kind}")).await;
        assert_eq!(Harness::last_text(&events), "approved");
        let events = h.events();
        let mut after_request = events[start..]
            .iter()
            .skip_while(|e| !matches!(e, AgentEvent::ApprovalRequested { .. }))
            .skip(1);
        assert_eq!(
            after_request.next(),
            Some(&AgentEvent::ApprovalResolved {
                id: "k1".into(),
                approved: true
            }),
            "the resolution is recorded right after the request"
        );
    }

    h.send("ask shell").await;
    h.until("the request", |h| {
        h.events().iter().any(|e| {
            matches!(
                e,
                AgentEvent::ApprovalRequested {
                    kind: h7_protocol::event::ToolKind::Shell,
                    ..
                }
            )
        })
    })
    .await;
    h.settle(Duration::from_millis(300)).await;
    assert_eq!(pending(&h).await, 1, "a shell command still asks");
    h.approve("k1", false).await;
    h.until("the end", |h| h.ends() == 3).await;
    assert_eq!(Harness::last_text(&h.events()), "denied");
    h.finish().await;
}

#[tokio::test]
async fn all_three_together() {
    let home = TempHome::new();
    install(&home, &["redact", "notes", "auto-read"]);
    let mut h = serve().await;
    let list = h.list().await;
    assert_eq!(
        list.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
        ["auto-read", "notes", "redact"]
    );
    assert!(list.iter().all(|i| i.state == PluginState::Loaded));

    // The notes tool is a plugin tool, not a read: it still asks.
    h.send(r#"call note_add {"text":"x"}"#).await;
    h.until("the request", |h| {
        h.events().iter().any(|e| {
            matches!(
                e,
                AgentEvent::ApprovalRequested {
                    kind: h7_protocol::event::ToolKind::Plugin,
                    ..
                }
            )
        })
    })
    .await;
    h.settle(Duration::from_millis(300)).await;
    assert_eq!(pending(&h).await, 1);
    h.approve("c1", true).await;
    h.until("the end", |h| h.ends() == 1).await;
    assert_eq!(Harness::last_text(&h.events()), "tool: saved note 1");
    h.finish().await;
}

#[tokio::test]
async fn a_fresh_home_has_no_plugins() {
    let home = TempHome::new();
    let mut h = serve().await;
    assert!(h.list().await.is_empty());
    let commands: CommandListResult = h
        .client
        .request(method::COMMAND_LIST, json!({}))
        .await
        .unwrap();
    // Only the built-ins: no plugin command.
    assert!(commands.commands.iter().all(|c| c.plugin == "h7"));
    let tools: ToolListResult = h
        .client
        .request(method::TOOL_LIST, json!({}))
        .await
        .unwrap();
    // Only AgentTunnel's built-ins: no plugin tool.
    assert!(
        tools.tools.iter().all(|t| t.name.starts_with("h7_")),
        "{tools:?}"
    );
    h.turn("x").await;
    assert!(
        !home.path().join("plugins").exists(),
        "H7 creates no plugins directory"
    );
    h.finish().await;
}

#[tokio::test]
async fn help_cannot_be_taken() {
    let home = TempHome::new();
    place(&home, "greedy", r#"h7.command("help", function() end)"#);
    let h = serve().await;
    let info = h.info("greedy").await.unwrap();
    assert_eq!(info.state, PluginState::Failed);
    let detail = info.detail.unwrap();
    assert!(detail.contains("/help is a built-in command"), "{detail}");
    let commands: CommandListResult = h
        .client
        .request(method::COMMAND_LIST, json!({}))
        .await
        .unwrap();
    assert!(commands.commands.iter().all(|c| c.name != "help"));
    let unknown: Result<Empty, _> = h
        .client
        .request(
            method::COMMAND_RUN,
            CommandRunParams {
                session_id: h.session.clone(),
                name: "help".into(),
                args: String::new(),
            },
        )
        .await;
    assert_eq!(rpc_code(&unknown.unwrap_err()), code::UNKNOWN_COMMAND);
    h.finish().await;
}
