//! The core primitives a plugin reaches through `h7.sessions`, end to end: a real (in-process)
//! server with the fake backend, the plugin manager, and the test-only plugins of
//! `tests/plugins/` (H7 ships none of them; the harness copies them into a temporary home).
//!
//! The `Harness` here is extended by the tests of later tasks.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_client::{Client, ClientError, ConnectOptions};
use h7_plugin::config::PluginsFile;
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_plugin::permissions::read_manifest;
use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState};
use h7_protocol::methods::{
    ClientKind, Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult,
    SessionEventParams, SessionInfo, SessionListResult, SessionSendParams, SessionSendResult,
    SessionSubscribeParams, SessionSubscribeResult, capability, method,
};
use h7_protocol::plugin::{
    CommandCompleteParams, CommandCompleteResult, CommandListResult, CommandRunParams, ConfigEntry,
    ConfigListResult, KeyBinding, PluginApproveParams, PluginListResult, PluginState,
    StatusSegment, StatusUpdatedParams,
};
use h7_protocol::rpc::{RpcError, code};
use h7_protocol::test_support::TempHome;
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::json;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/");

/// The events each subscribed session has delivered, in order.
type Events = Arc<Mutex<HashMap<String, Vec<AgentEvent>>>>;

/// The segments of the last `status.updated` of each session.
type Statuses = Arc<Mutex<HashMap<String, Vec<StatusSegment>>>>;

struct Harness {
    client: Client,
    manager: Arc<PluginManager>,
    events: Events,
    statuses: Statuses,
    /// The methods of the other notifications received, oldest first.
    others: Arc<Mutex<Vec<String>>>,
    collector: JoinHandle<()>,
    server: Option<JoinHandle<()>>,
    /// How many notices each session had when its last command was run.
    notice_marks: Mutex<HashMap<String, usize>>,
    /// Working directories of the sessions, kept for the life of the test.
    dirs: Mutex<Vec<tempfile::TempDir>>,
    // Last: the home (and the env lock) outlive everything above.
    _home: TempHome,
}

/// Copies the named fixture plugins into the home and approves what each one's `plugin.toml` asks for.
fn install(home: &TempHome, names: &[&str], approve: bool) {
    let options = ManagerOptions::from_home();
    let mut file = PluginsFile::default();
    for name in names {
        let dir = home.path().join("plugins").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for part in ["init.luau", "plugin.toml"] {
            let from = PathBuf::from(format!("{FIXTURES}{name}/{part}"));
            if from.exists() {
                std::fs::copy(&from, dir.join(part)).unwrap();
            }
        }
        if let Some(manifest) = read_manifest(&dir).unwrap().filter(|_| approve) {
            file.approved
                .insert((*name).to_owned(), manifest.permissions);
        }
    }
    file.save(&options.plugins_file).unwrap();
}

impl Harness {
    async fn start(names: &[&str]) -> Harness {
        Harness::start_with(names, true).await
    }

    /// Like `start`, but nothing is approved: `plugins.json` carries no grants.
    async fn start_unapproved(names: &[&str]) -> Harness {
        Harness::start_with(names, false).await
    }

    async fn start_with(names: &[&str], approve: bool) -> Harness {
        let home = TempHome::new();
        install(&home, names, approve);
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
                capabilities: [
                    capability::COMMANDS,
                    capability::COMPLETION,
                    capability::PLUGIN_APPROVALS,
                ]
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
            };
            match Client::connect(options).await {
                Ok(client) => break client,
                Err(error) if Instant::now() > deadline => panic!("connect: {error}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        let mut notifications = client.take_notifications().unwrap();
        let events = Events::default();
        let sink = Arc::clone(&events);
        let statuses = Statuses::default();
        let status_sink = Arc::clone(&statuses);
        let others = Arc::new(Mutex::new(Vec::new()));
        let other_sink = Arc::clone(&others);
        let collector = tokio::spawn(async move {
            while let Some(notification) = notifications.recv().await {
                if notification.method == method::SESSION_EVENT {
                    let p: SessionEventParams =
                        serde_json::from_value(notification.params).unwrap();
                    sink.lock()
                        .unwrap()
                        .entry(p.session_id)
                        .or_default()
                        .push(p.event);
                } else if notification.method == method::STATUS_UPDATED {
                    let p: StatusUpdatedParams =
                        serde_json::from_value(notification.params).unwrap();
                    status_sink.lock().unwrap().insert(p.session_id, p.segments);
                } else {
                    other_sink.lock().unwrap().push(notification.method);
                }
            }
        });
        Harness {
            client,
            manager,
            events,
            statuses,
            others,
            collector,
            server: Some(server),
            notice_marks: Mutex::default(),
            dirs: Mutex::default(),
            _home: home,
        }
    }

    /// A fake session in a fresh temporary directory, subscribed from its start.
    async fn session(&self) -> String {
        let cwd = tempfile::tempdir().unwrap();
        let id = self.session_in(cwd.path()).await;
        self.dirs.lock().unwrap().push(cwd);
        id
    }

    /// A git repository on `branch` with one commit, in a temporary directory kept for the life of the test.
    fn git_repo(&self, branch: &str) -> PathBuf {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        self.dirs.lock().unwrap().push(dir);
        self.git(&path, &["init", "-q", "-b", branch]);
        std::fs::write(path.join("f.txt"), "x").unwrap();
        self.git(&path, &["add", "f.txt"]);
        self.git(
            &path,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "-m",
                "one",
            ],
        );
        path
    }

    /// Runs git in `dir`; it must succeed.
    fn git(&self, dir: &std::path::Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The segments of the session's last `status.updated` (none yet: empty).
    async fn status(&self, session: &str) -> Vec<StatusSegment> {
        self.statuses
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    /// The segments, once `until` accepts them; at most 3 s.
    async fn wait_status(
        &self,
        session: &str,
        until: impl Fn(&[StatusSegment]) -> bool,
    ) -> Vec<StatusSegment> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let segments = self.status(session).await;
            if until(&segments) {
                return segments;
            }
            assert!(
                Instant::now() < deadline,
                "no matching status: {segments:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A temporary project directory (it has a `.git`), kept for the life of the test.
    fn project_dir(&self) -> PathBuf {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let path = dir.path().to_path_buf();
        self.dirs.lock().unwrap().push(dir);
        path
    }

    /// Runs `command` every 50 ms until its notice satisfies `until`, for at most one second;
    /// returns the last notice either way.
    async fn poll_notice(
        &self,
        session: &str,
        command: &str,
        until: impl Fn(&str) -> bool,
    ) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            self.run_command(session, command, "").await.unwrap();
            let text = self.last_notice(session).await;
            if until(&text) || tokio::time::Instant::now() >= deadline {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A fake session in `cwd`, subscribed from its start.
    async fn session_in(&self, cwd: &std::path::Path) -> String {
        let created: SessionCreateResult = self
            .client
            .request(
                method::SESSION_CREATE,
                SessionCreateParams {
                    backend: "fake".into(),
                    cwd: cwd.to_path_buf(),
                    // A session without a prompt stays `starting`: the first turn makes it idle.
                    prompt: Some("hello".into()),
                    permission_mode: None,
                },
            )
            .await
            .unwrap();
        let _: SessionSubscribeResult = self
            .client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: created.session_id.clone(),
                    from_seq: 0,
                },
            )
            .await
            .unwrap();
        self.until("the first turn", || {
            self.events
                .lock()
                .unwrap()
                .get(&created.session_id)
                .is_some_and(|events| {
                    events
                        .iter()
                        .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
                })
                .then_some(())
        })
        .await;
        created.session_id
    }

    /// Everything the session has delivered so far.
    async fn all_events(&self, session: &str) -> Vec<AgentEvent> {
        self.events
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    fn count(&self, session: &str) -> usize {
        self.events.lock().unwrap().get(session).map_or(0, Vec::len)
    }

    /// Polls until `found` returns a value (or fails after `WAIT`).
    async fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(value) = found() {
                return value;
            }
            assert!(tokio::time::Instant::now() < deadline, "waiting for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn send(&self, session: &str, text: &str) {
        let _: SessionSendResult = self
            .client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: session.into(),
                    text: text.into(),
                },
            )
            .await
            .unwrap();
    }

    /// Sends `text` and returns the events of its turn, up to `TurnCompleted`.
    async fn turn(&self, session: &str, text: &str) -> Vec<AgentEvent> {
        self.run_turn(session, text, false).await
    }

    /// Like `turn`, and answers every approval request with yes.
    async fn turn_approving_tools(&self, session: &str, text: &str) -> Vec<AgentEvent> {
        self.run_turn(session, text, true).await
    }

    async fn run_turn(&self, session: &str, text: &str, approve: bool) -> Vec<AgentEvent> {
        let start = self.count(session);
        self.send(session, text).await;
        let mut answered = 0;
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let events = self.all_events(session).await[start..].to_vec();
            if approve {
                let asked: Vec<String> = events
                    .iter()
                    .filter_map(|e| match e {
                        AgentEvent::ApprovalRequested { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .collect();
                for id in &asked[answered..] {
                    let _: Empty = self
                        .client
                        .request(
                            method::SESSION_APPROVE,
                            SessionApproveParams {
                                session_id: session.into(),
                                approval_id: id.clone(),
                                approved: true,
                            },
                        )
                        .await
                        .unwrap();
                }
                answered = asked.len();
            }
            if events
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
            {
                return events;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiting for the end of the turn; events: {events:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn run_command(&self, session: &str, name: &str, args: &str) -> Result<(), RpcError> {
        let marks = self.notices(session).len();
        self.notice_marks
            .lock()
            .unwrap()
            .insert(session.to_owned(), marks);
        let result: Result<Empty, ClientError> = self
            .client
            .request(
                method::COMMAND_RUN,
                CommandRunParams {
                    session_id: session.into(),
                    name: name.into(),
                    args: args.into(),
                },
            )
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(ClientError::Rpc(error)) => Err(error),
            Err(other) => panic!("not an RPC error: {other:?}"),
        }
    }

    /// What `command.complete` answers for the arguments typed so far.
    async fn complete(&self, session: &str, name: &str, args: &str) -> Vec<String> {
        let result: CommandCompleteResult = self
            .request(
                method::COMMAND_COMPLETE,
                serde_json::to_value(CommandCompleteParams {
                    session_id: session.into(),
                    name: name.into(),
                    args: args.into(),
                })
                .unwrap(),
            )
            .await
            .unwrap();
        result.candidates
    }

    /// Forgets the notifications received so far (those of other kinds than session events and
    /// status updates).
    fn forget_notifications(&self) {
        self.others.lock().unwrap().clear();
    }

    /// Waits up to `within` for a notification of `method` received since the last
    /// `forget_notifications`.
    async fn expect_notification(&self, method: &str, within: Duration) {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if self.others.lock().unwrap().iter().any(|m| m == method) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no {method} notification"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A plain request on the harness's client.
    async fn request<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, RpcError> {
        match self.client.request(method, params).await {
            Ok(value) => Ok(value),
            Err(ClientError::Rpc(error)) => Err(error),
            Err(other) => panic!("not an RPC error: {other:?}"),
        }
    }

    fn notices(&self, session: &str) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .get(session)
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text,
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The newest info notice that arrived after the last `run_command` on the session.
    async fn last_notice(&self, session: &str) -> String {
        let mark = self
            .notice_marks
            .lock()
            .unwrap()
            .get(session)
            .copied()
            .unwrap_or(0);
        self.until("a notice", || {
            let notices = self.notices(session);
            (notices.len() > mark).then(|| notices.last().cloned().unwrap())
        })
        .await
    }

    async fn sessions(&self) -> Vec<SessionInfo> {
        let result: SessionListResult = self
            .client
            .request(method::SESSION_LIST, json!({}))
            .await
            .unwrap();
        result.sessions
    }

    async fn info(&self, session: &str) -> SessionInfo {
        self.sessions()
            .await
            .into_iter()
            .find(|i| i.id == session)
            .expect("the session is listed")
    }

    /// Waits until every session is idle with nothing queued and has stayed quiet for `quiet`.
    async fn settle(&self, sessions: &[&str], quiet: Duration) {
        let deadline = tokio::time::Instant::now() + 4 * WAIT;
        loop {
            let before = self.snapshot(sessions).await;
            tokio::time::sleep(quiet).await;
            let after = self.snapshot(sessions).await;
            let idle = after
                .iter()
                .all(|i| i.state == SessionState::Idle && i.queued == 0);
            let steady = before
                .iter()
                .zip(&after)
                .all(|(b, a)| b.last_seq == a.last_seq);
            if idle && steady {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the sessions did not settle: {after:?}"
            );
        }
    }

    async fn snapshot(&self, sessions: &[&str]) -> Vec<SessionInfo> {
        let all = self.sessions().await;
        sessions
            .iter()
            .map(|id| all.iter().find(|i| i.id == *id).cloned().unwrap())
            .collect()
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
        self.collector.abort();
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}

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
            .any(|e| matches!(e, AgentEvent::Relay { hop: 1, text, .. } if text == "2+2?")),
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
            AgentEvent::Relay { hop, .. } => Some(*hop),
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
    assert_eq!(h.last_notice(&a).await, "count 3");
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

#[tokio::test]
async fn timers_run_and_stop() {
    let h = Harness::start(&["files"]).await;
    let s = h.session().await;
    tokio::time::sleep(Duration::from_millis(450)).await;
    h.run_command(&s, "ticks", "").await.unwrap();
    // The timers started when the plugin loaded: `after(50)` added 100, `every(100)` ticked at least 3 times.
    let n: u32 = h.last_notice(&s).await.parse().unwrap();
    assert!(n >= 103, "{n}");
    h.run_command(&s, "stop-ticks", "").await.unwrap();
    h.run_command(&s, "ticks", "").await.unwrap();
    let stopped: u32 = h.last_notice(&s).await.parse().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.run_command(&s, "ticks", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await.parse::<u32>().unwrap(), stopped);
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
                key: "alt+m".into(),
                command: "model".into(),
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
        [("model", "h7"), ("mode", "h7")]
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
