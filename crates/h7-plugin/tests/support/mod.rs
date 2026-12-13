//! The shared test harness: a real (in-process) server with the fake backend, the plugin manager,
//! and the test-only plugins of `tests/plugins/` (H7 ships none of them).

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
    CommandCompleteParams, CommandCompleteResult, CommandRunParams, StatusSegment,
    StatusUpdatedParams,
};
use h7_protocol::rpc::RpcError;
use h7_protocol::test_support::TempHome;
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::json;
use tokio::task::JoinHandle;

pub const WAIT: Duration = Duration::from_secs(10);

pub const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/");

/// The first-party plugins of the default registry: optional installs, never embedded.
pub const FIRST_PARTY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../h7-plugins/plugins-source/"
);

/// The events each subscribed session has delivered, in order.
pub type Events = Arc<Mutex<HashMap<String, Vec<AgentEvent>>>>;

/// The segments of the last `status.updated` of each session.
pub type Statuses = Arc<Mutex<HashMap<String, Vec<StatusSegment>>>>;

pub struct Harness {
    pub client: Client,
    pub manager: Arc<PluginManager>,
    pub events: Events,
    pub statuses: Statuses,
    /// The methods of the other notifications received, oldest first.
    pub others: Arc<Mutex<Vec<String>>>,
    pub collector: JoinHandle<()>,
    pub server: Option<JoinHandle<()>>,
    /// How many notices each session had when its last command was run.
    pub notice_marks: Mutex<HashMap<String, usize>>,
    /// Working directories of the sessions, kept for the life of the test.
    pub dirs: Mutex<Vec<tempfile::TempDir>>,
    // Last: the home (and the env lock) outlive everything above.
    _home: TempHome,
}

/// Copies the named fixture plugins into the home and, with `approve`, approves what each one's
/// `plugin.toml` asks for. A name in `manifests` gets that text as its `plugin.toml` instead of the
/// fixture's (for values only known at run time, such as a test server's port).
/// With `first_party`, the plugins come from `FIRST_PARTY` instead, whole folders.
fn install(
    home: &TempHome,
    names: &[&str],
    approve: bool,
    manifests: &[(&str, String)],
    first_party: bool,
) {
    let options = ManagerOptions::from_home();
    let mut file = PluginsFile::default();
    for name in names {
        let dir = home.path().join("plugins").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        if first_party {
            // As `h7 plugin install` would: the whole plugin folder.
            copy_tree(&PathBuf::from(format!("{FIRST_PARTY}{name}")), &dir);
        }
        for part in ["init.luau", "plugin.toml"].iter().filter(|_| !first_party) {
            let from = PathBuf::from(format!("{FIXTURES}{name}/{part}"));
            if from.exists() {
                std::fs::copy(&from, dir.join(part)).unwrap();
            }
        }
        if let Some((_, text)) = manifests.iter().find(|(n, _)| n == name) {
            std::fs::write(dir.join("plugin.toml"), text).unwrap();
        }
        if let Some(manifest) = read_manifest(&dir).unwrap().filter(|_| approve) {
            file.approved
                .insert((*name).to_owned(), manifest.permissions);
        }
    }
    // As approving in the UI would: the library versions in use (all installed by now).
    let approved: Vec<String> = file.approved.keys().cloned().collect();
    for name in approved {
        let dependencies = file.approved[&name].dependencies.clone();
        for lib in dependencies.keys() {
            let dir = home.path().join("plugins").join(lib);
            if let Some(version) = read_manifest(&dir).ok().flatten().and_then(|m| m.version) {
                file.approved_libraries
                    .entry(name.clone())
                    .or_default()
                    .insert(lib.clone(), version.to_string());
            }
        }
    }
    file.save(&options.plugins_file).unwrap();
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

impl Harness {
    pub async fn start(names: &[&str]) -> Harness {
        Harness::launch(names, true, &[], false).await
    }

    /// Like `start`, with first-party plugins from `h7-plugins/plugins-source/`, approved.
    pub async fn start_first_party(names: &[&str]) -> Harness {
        Harness::launch(names, true, &[], true).await
    }

    /// Like `start`, but nothing is approved: `plugins.json` carries no grants.
    pub async fn start_unapproved(names: &[&str]) -> Harness {
        Harness::launch(names, false, &[], false).await
    }

    /// Like `start`, with run-time `plugin.toml` texts for some of the plugins (see `install`).
    pub async fn start_with(names: &[&str], manifests: &[(&str, String)]) -> Harness {
        Harness::launch(names, true, manifests, false).await
    }

    async fn launch(
        names: &[&str],
        approve: bool,
        manifests: &[(&str, String)],
        first_party: bool,
    ) -> Harness {
        let home = TempHome::new();
        install(&home, names, approve, manifests, first_party);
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
    pub async fn session(&self) -> String {
        let cwd = tempfile::tempdir().unwrap();
        let id = self.session_in(cwd.path()).await;
        self.dirs.lock().unwrap().push(cwd);
        id
    }

    /// A git repository on `branch` with one commit, in a temporary directory kept for the life of the test.
    pub fn git_repo(&self, branch: &str) -> PathBuf {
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
    pub fn git(&self, dir: &std::path::Path, args: &[&str]) {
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
    pub async fn status(&self, session: &str) -> Vec<StatusSegment> {
        self.statuses
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    /// The segments, once `until` accepts them; at most 3 s.
    pub async fn wait_status(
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
    pub fn project_dir(&self) -> PathBuf {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let path = dir.path().to_path_buf();
        self.dirs.lock().unwrap().push(dir);
        path
    }

    /// Runs `command` every 50 ms until its notice satisfies `until`, for at most one second;
    /// returns the last notice either way.
    pub async fn poll_notice(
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
    pub async fn session_in(&self, cwd: &std::path::Path) -> String {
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
                    model: None,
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

    /// Subscribes to a session someone else made (a workflow's), replaying its log from the start.
    pub async fn watch(&self, session: &str) {
        let _: SessionSubscribeResult = self
            .client
            .request(
                method::SESSION_SUBSCRIBE,
                SessionSubscribeParams {
                    session_id: session.to_owned(),
                    from_seq: 0,
                },
            )
            .await
            .unwrap();
    }

    /// Everything the session has delivered so far.
    pub async fn all_events(&self, session: &str) -> Vec<AgentEvent> {
        self.events
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or_default()
    }

    pub fn count(&self, session: &str) -> usize {
        self.events.lock().unwrap().get(session).map_or(0, Vec::len)
    }

    /// Polls until `found` returns a value (or fails after `WAIT`).
    pub async fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(value) = found() {
                return value;
            }
            assert!(tokio::time::Instant::now() < deadline, "waiting for {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn send(&self, session: &str, text: &str) {
        let _: SessionSendResult = self
            .client
            .request(
                method::SESSION_SEND,
                SessionSendParams {
                    session_id: session.into(),
                    text: text.into(),
                    mentions: Vec::new(),
                },
            )
            .await
            .unwrap();
    }

    /// Sends `text` and returns the events of its turn, up to `TurnCompleted`.
    pub async fn turn(&self, session: &str, text: &str) -> Vec<AgentEvent> {
        self.run_turn(session, text, false).await
    }

    /// Like `turn`, and answers every approval request with yes.
    pub async fn turn_approving_tools(&self, session: &str, text: &str) -> Vec<AgentEvent> {
        self.run_turn(session, text, true).await
    }

    pub async fn run_turn(&self, session: &str, text: &str, approve: bool) -> Vec<AgentEvent> {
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

    pub async fn run_command(&self, session: &str, name: &str, args: &str) -> Result<(), RpcError> {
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
    pub async fn complete(&self, session: &str, name: &str, args: &str) -> Vec<String> {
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
    pub fn forget_notifications(&self) {
        self.others.lock().unwrap().clear();
    }

    /// Waits up to `within` for a notification of `method` received since the last
    /// `forget_notifications`.
    pub async fn expect_notification(&self, method: &str, within: Duration) {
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
    pub async fn request<T: serde::de::DeserializeOwned>(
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

    pub fn notices(&self, session: &str) -> Vec<String> {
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
                } => Some(unnamed(text)),
                _ => None,
            })
            .collect()
    }

    /// The newest info notice that arrived after the last `run_command` on the session.
    pub async fn last_notice(&self, session: &str) -> String {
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

    pub async fn sessions(&self) -> Vec<SessionInfo> {
        let result: SessionListResult = self
            .client
            .request(method::SESSION_LIST, json!({}))
            .await
            .unwrap();
        result.sessions
    }

    pub async fn info(&self, session: &str) -> SessionInfo {
        self.sessions()
            .await
            .into_iter()
            .find(|i| i.id == session)
            .expect("the session is listed")
    }

    /// Waits until every session is idle with nothing queued and has stayed quiet for `quiet`.
    pub async fn settle(&self, sessions: &[&str], quiet: Duration) {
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

    pub async fn snapshot(&self, sessions: &[&str]) -> Vec<SessionInfo> {
        let all = self.sessions().await;
        sessions
            .iter()
            .map(|id| all.iter().find(|i| i.id == *id).cloned().unwrap())
            .collect()
    }

    /// Shuts the server down and waits for it.
    pub async fn finish(mut self) {
        let _: Result<Empty, _> = self
            .client
            .request(method::SERVER_SHUTDOWN, json!({}))
            .await;
        if let Some(server) = self.server.take() {
            let _ = tokio::time::timeout(WAIT, server).await;
        }
    }

    /// The text of the last `Notice` in `session`, once it satisfies `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_notice(&self, session: &str, until: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let last = self
                .all_events(session)
                .await
                .into_iter()
                .rev()
                .find_map(|e| match e {
                    AgentEvent::Notice { text, .. } => Some(unnamed(&text)),
                    _ => None,
                });
            if let Some(text) = &last
                && until(text)
            {
                return text.clone();
            }
            assert!(
                Instant::now() < deadline,
                "no matching notice in {session} within 10 s; the last was {last:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The first session satisfying `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_session(&self, until: impl Fn(&SessionInfo) -> bool) -> SessionInfo {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(info) = self.sessions().await.into_iter().find(|s| until(s)) {
                return info;
            }
            assert!(
                Instant::now() < deadline,
                "no matching session within 10 s: {:?}",
                self.sessions().await
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Every event of `session` once one of them satisfies `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_event(
        &self,
        session: &str,
        until: impl Fn(&AgentEvent) -> bool,
    ) -> Vec<AgentEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let events = self.all_events(session).await;
            if events.iter().any(&until) {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "no matching event in {session} within 10 s: {events:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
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

/// A plugin's notice without the `[plugin] ` the server puts before it, so a
/// test reads what the plugin said.
pub fn unnamed(text: &str) -> String {
    match text
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "))
    {
        Some((_, said)) => said.to_owned(),
        None => text.to_owned(),
    }
}
