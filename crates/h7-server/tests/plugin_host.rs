#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The plugin host extension point, driven through a stub host.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState, ToolKind};
use h7_protocol::input::{
    CompletionItem, MentionCompleteResult, MentionInfo, MentionItem, MentionRef, MessageRefused,
};
use h7_protocol::methods::SessionSendResult;
use h7_protocol::methods::{
    ClientInfo, ClientKind, Empty, HelloParams, HelloResult, ROLE_LABEL, ServerStatusResult,
    SessionCreateParams, SessionCreateResult, SessionEventParams, SessionListResult,
    SessionSubscribeResult, method,
};
use h7_protocol::os::{OsOp, OsRequestParams};
use h7_protocol::plugin::{ArgKind, ArgSpec, CommandCompleteResult};
use h7_protocol::plugin::{
    CommandInfo, CommandListResult, ConfigEntry, ConfigListResult, PluginInfo, PluginListResult,
    PluginState, SettingInfo, SettingKind, StatusSegment, StatusUpdatedParams, ToolCallResult,
    ToolInfo, ToolListResult,
};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_server::bus::{AfterRecord, Interceptor, ServerTopic};
use h7_server::input::{InputHooks, SubmitOutcome};
use h7_server::memory::{MemoryChange, Scope};
use h7_server::os_bridge::OsFallback;
use h7_server::plugins::{
    CommandArgs, CoreError, PluginError, PluginHost, SessionActions, StatusCx,
};
use h7_server::session::{LabelChanges, SessionError, WaitFor, WaitOutcome};
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::task::JoinHandle;

type ServerTask = JoinHandle<anyhow::Result<()>>;

const WAIT: Duration = Duration::from_secs(5);

struct Upper;

#[async_trait::async_trait]
impl Interceptor for Upper {
    async fn intercept(
        &self,
        _session_id: &str,
        event: AgentEvent,
        _after: &mut AfterRecord,
    ) -> Vec<AgentEvent> {
        match event {
            AgentEvent::AssistantText { text, partial } => vec![AgentEvent::AssistantText {
                text: text.to_uppercase(),
                partial,
            }],
            other => vec![other],
        }
    }
}

#[derive(Default)]
struct StubHost {
    record: Mutex<Vec<String>>,
    actions: Mutex<Option<Arc<dyn SessionActions>>>,
    changes: watch::Sender<u64>,
    status_dirty: watch::Sender<u64>,
    /// Status computations so far, per (session, state).
    calls: Mutex<HashMap<(String, String), u32>>,
    /// Whether the host has input hooks (`HookStub`).
    hooks: bool,
}

impl StubHost {
    fn note(&self, line: &str) {
        self.record.lock().unwrap().push(line.to_string());
    }

    fn record(&self) -> Vec<String> {
        self.record.lock().unwrap().clone()
    }

    /// The actions `start` was given; waits for `start` to have run.
    async fn actions(&self) -> Arc<dyn SessionActions> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            if let Some(actions) = self.actions.lock().unwrap().clone() {
                return actions;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the host was not started"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Whether `start` has finished: before it, the host has loaded nothing.
    fn started(&self) -> bool {
        self.actions.lock().unwrap().is_some()
    }

    fn bump_changes(&self) {
        self.changes.send_modify(|n| *n += 1);
    }

    fn bump_status_dirty(&self) {
        self.status_dirty.send_modify(|n| *n += 1);
    }

    fn info(state: PluginState) -> PluginInfo {
        PluginInfo {
            name: "stub".into(),
            state,
            detail: None,
            commands: vec!["hello".into()],
            tools: vec!["echo".into()],
            status: false,
            permissions: None,
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        }
    }
}

#[async_trait::async_trait]
impl PluginHost for StubHost {
    async fn start(&self, actions: Arc<dyn SessionActions>) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        *self.actions.lock().unwrap() = Some(actions);
        self.note("started");
    }

    async fn stop(&self) {
        self.note("stopped");
    }

    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(Upper)
    }

    fn commands(&self) -> Vec<CommandInfo> {
        let info = |name: &str| CommandInfo {
            name: name.into(),
            description: "says hello".into(),
            plugin: "stub".into(),
            args: vec![],
        };
        if !self.started() {
            return Vec::new();
        }
        // `model` is a built-in's name: the server must not list it twice.
        let mut list = vec![info("hello"), info("model")];
        if self.hooks {
            list.push(CommandInfo {
                name: "pick".into(),
                description: "picks".into(),
                plugin: "stub".into(),
                args: vec![ArgSpec {
                    name: "thing".into(),
                    kind: ArgKind::String,
                    description: String::new(),
                    values: vec![],
                    optional: false,
                }],
            });
        }
        list
    }

    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
        _client: Option<u64>,
    ) -> Result<(), PluginError> {
        let args = match args {
            CommandArgs::Text(text) => text,
            CommandArgs::Declared(map) => format!("{map:?}"),
        };
        match name {
            "hello" => {
                let actions = self.actions.lock().unwrap().clone().unwrap();
                actions
                    .notice(session_id, NoticeLevel::Info, format!("hello {args}"))
                    .map_err(|e| PluginError::Failed(e.to_string()))
            }
            "os-notify" | "os-get" | "os-set" => {
                let actions = self.actions.lock().unwrap().clone().unwrap();
                let op = match name {
                    "os-notify" => OsOp::Notify {
                        title: "stub".into(),
                        body: args,
                    },
                    "os-get" => OsOp::ClipboardGet,
                    _ => OsOp::ClipboardSet { text: args },
                };
                let result = actions.os("stub", op).await;
                let text = match (&result.text, &result.reason) {
                    (Some(text), _) => format!("os: ok {text}"),
                    (None, Some(reason)) => format!("os: {reason}"),
                    (None, None) => "os: ok".to_owned(),
                };
                actions
                    .notice(session_id, NoticeLevel::Info, text)
                    .map_err(|e| PluginError::Failed(e.to_string()))
            }
            "boom" => Err(PluginError::Failed("boom".into())),
            "slow" => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(())
            }
            other => Err(PluginError::UnknownCommand(other.into())),
        }
    }

    fn tools(&self) -> Vec<ToolInfo> {
        if !self.started() {
            return Vec::new();
        }
        vec![ToolInfo {
            name: "echo".into(),
            description: "echoes".into(),
            input_schema: json!({"type": "object"}),
        }]
    }

    async fn call_tool(
        &self,
        session_id: Option<&str>,
        name: &str,
        input: Value,
    ) -> ToolCallResult {
        self.note(&format!("call {session_id:?} {name}"));
        match name {
            "echo" => ToolCallResult {
                text: input["text"].as_str().unwrap_or_default().to_string(),
                is_error: false,
            },
            other => ToolCallResult {
                text: format!("unknown tool: {other}"),
                is_error: true,
            },
        }
    }

    async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment> {
        let state = serde_json::to_value(cx.state).unwrap();
        let state = state.as_str().unwrap();
        // The first answer for a session in a state is the bare state name (what the
        // status tests wait for); each recomputation after it is numbered.
        let n = {
            let mut calls = self.calls.lock().unwrap();
            let n = calls
                .entry((cx.session.clone(), state.to_string()))
                .or_insert(0);
            *n += 1;
            *n
        };
        let text = if n == 1 {
            state.to_string()
        } else {
            format!("{state} #{n}")
        };
        vec![StatusSegment {
            plugin: "stub".into(),
            text,
        }]
    }

    fn list(&self) -> Vec<PluginInfo> {
        if !self.started() {
            return Vec::new();
        }
        vec![Self::info(PluginState::Loaded)]
    }

    fn settings(&self) -> Vec<SettingInfo> {
        if !self.started() {
            return Vec::new();
        }
        vec![SettingInfo {
            plugin: "stub".into(),
            key: "greeting".into(),
            kind: SettingKind::String,
            default: json!("hello"),
            description: String::new(),
            values: Vec::new(),
        }]
    }

    async fn reload(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        match name {
            Some("nope") => Err(PluginError::NotFound("nope".into())),
            _ => Ok(self.list()),
        }
    }

    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError> {
        self.note(&format!("set_enabled {name} {enabled}"));
        Ok(Self::info(if enabled {
            PluginState::Loaded
        } else {
            PluginState::Disabled
        }))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn status_dirty(&self) -> watch::Receiver<u64> {
        self.status_dirty.subscribe()
    }

    fn input_hooks(&self) -> Option<Arc<dyn InputHooks>> {
        self.hooks
            .then(|| Arc::new(HookStub) as Arc<dyn InputHooks>)
    }
}

fn start(host: Option<Arc<StubHost>>) -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: true,
        plugins: host.map(|h| h as Arc<dyn PluginHost>),
        ..Default::default()
    }))
}

fn start_with(host: Option<Arc<StubHost>>, os_fallback: OsFallback) -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: true,
        plugins: host.map(|h| h as Arc<dyn PluginHost>),
        os_fallback,
        ..Default::default()
    }))
}

async fn connect_retry() -> Stream {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match connect().await {
            Ok(stream) => return stream,
            Err(e) if tokio::time::Instant::now() >= deadline => panic!("connect failed: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

struct Conn {
    reader: MessageReader<ReadHalf<Stream>>,
    writer: WriteHalf<Stream>,
    next_id: u64,
    inbox: VecDeque<Notification>,
    responses: HashMap<u64, Response>,
}

impl Conn {
    async fn open() -> Conn {
        let (r, w) = tokio::io::split(connect_retry().await);
        Conn {
            reader: MessageReader::new(r),
            writer: w,
            next_id: 1,
            inbox: VecDeque::new(),
            responses: HashMap::new(),
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Response {
        let id = self.start(method, params).await;
        self.response(id).await
    }

    async fn start(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let msg = Message::Request(Request::new(id, method, params));
        write_message(&mut self.writer, &msg).await.unwrap();
        id
    }

    async fn response(&mut self, id: u64) -> Response {
        if let Some(resp) = self.responses.remove(&id) {
            return resp;
        }
        loop {
            match tokio::time::timeout(WAIT, self.reader.next())
                .await
                .expect("timed out waiting for a response")
                .unwrap()
            {
                Some(Message::Response(resp)) if resp.id == id => return resp,
                Some(Message::Response(resp)) => {
                    self.responses.insert(resp.id, resp);
                }
                Some(Message::Notification(n)) => self.inbox.push_back(n),
                other => panic!("expected a response, got {other:?}"),
            }
        }
    }

    /// Notifications are read (and dropped) until an `os.request` arrives.
    async fn next_os_request(&mut self) -> OsRequestParams {
        loop {
            let note = self.notification().await;
            if note.method == method::OS_REQUEST {
                return serde_json::from_value(note.params).unwrap();
            }
        }
    }

    /// [`Self::response`], for a request slower than `WAIT`.
    async fn slow_response(&mut self, id: u64, within: Duration) -> Response {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            match tokio::time::timeout_at(deadline, self.reader.next())
                .await
                .expect("timed out waiting for a response")
                .unwrap()
            {
                Some(Message::Response(resp)) if resp.id == id => return resp,
                Some(Message::Notification(n)) => self.inbox.push_back(n),
                other => panic!("expected the response, got {other:?}"),
            }
        }
    }

    async fn notification(&mut self) -> Notification {
        if let Some(n) = self.inbox.pop_front() {
            return n;
        }
        match tokio::time::timeout(WAIT, self.reader.next())
            .await
            .expect("timed out waiting for a notification")
            .unwrap()
        {
            Some(Message::Notification(n)) => n,
            other => panic!("expected a notification, got {other:?}"),
        }
    }

    async fn hello(&mut self, capabilities: &[&str]) -> HelloResult {
        let params = HelloParams {
            protocol_version: PROTOCOL_VERSION,
            client: ClientInfo {
                name: "test".into(),
                version: "0".into(),
                kind: ClientKind::Other,
                pid: std::process::id(),
                cwd: std::env::current_dir().unwrap(),
            },
            capabilities: capabilities.iter().map(|c| (*c).to_string()).collect(),
        };
        ok(self
            .request(method::HELLO, serde_json::to_value(params).unwrap())
            .await)
    }

    async fn create(&mut self, prompt: Option<&str>) -> String {
        let params = json!({"backend": "fake", "cwd": std::env::temp_dir(), "prompt": prompt});
        let result: SessionCreateResult = ok(self.request(method::SESSION_CREATE, params).await);
        result.session_id
    }

    async fn subscribe(&mut self, id: &str) {
        let params = json!({"session_id": id, "from_seq": 0});
        let _: SessionSubscribeResult = ok(self.request(method::SESSION_SUBSCRIBE, params).await);
    }

    /// The next notification, or None if none comes within `within`.
    async fn try_notification(&mut self, within: Duration) -> Option<Notification> {
        if let Some(n) = self.inbox.pop_front() {
            return Some(n);
        }
        match tokio::time::timeout(within, self.reader.next()).await {
            Ok(Ok(Some(Message::Notification(n)))) => Some(n),
            Ok(other) => panic!("expected a notification, got {other:?}"),
            Err(_) => None,
        }
    }

    /// Methods of the notifications up to and including the first
    /// `status.updated` whose text is `text`.
    async fn methods_until_status(&mut self, text: &str) -> Vec<String> {
        let mut methods = Vec::new();
        loop {
            let n = self.notification().await;
            let done = n.method == method::STATUS_UPDATED && {
                let p: StatusUpdatedParams = serde_json::from_value(n.params).unwrap();
                p.segments.len() == 1 && p.segments[0].text == text
            };
            methods.push(n.method);
            if done {
                return methods;
            }
        }
    }

    /// Events (in order) until `done` accepts them.
    async fn events_until(&mut self, done: impl Fn(&AgentEvent) -> bool) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        loop {
            let n = self.notification().await;
            if n.method == method::SESSION_EVENT {
                let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
                let stop = done(&p.event);
                events.push(p.event);
                if stop {
                    return events;
                }
            }
        }
    }
}

fn ok<T: serde::de::DeserializeOwned>(resp: Response) -> T {
    match resp.outcome {
        Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
        Outcome::Err(e) => panic!("unexpected error: {e}"),
    }
}

fn err(resp: Response) -> (i32, String) {
    match resp.outcome {
        Outcome::Err(e) => (e.code, e.message),
        Outcome::Ok(v) => panic!("unexpected success: {v}"),
    }
}

async fn stop(server: ServerTask) {
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("run must finish")
        .unwrap()
        .unwrap();
}

async fn shutdown(mut c: Conn, server: ServerTask) {
    let _: Empty = ok(c.request(method::SERVER_SHUTDOWN, json!({})).await);
    stop(server).await;
}

#[tokio::test]
async fn sessions_wait_for_the_plugins_to_start() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;

    // Sent right after hello, long before the host's 300 ms start is over.
    let id = c.create(Some("hi")).await;
    assert_eq!(host.record(), ["started"], "create returned before start");

    c.subscribe(&id).await;
    let events = c
        .events_until(|e| matches!(e, AgentEvent::TurnCompleted { .. }))
        .await;
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::AssistantText { text, partial: false } if text == "ECHO: HI"
        )),
        "{events:?}"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn plugin_and_config_queries_wait_for_the_plugins_to_start() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;

    // Sent right after hello, long before the host's 300 ms start is over.
    let entry: ConfigEntry = ok(c
        .request(method::CONFIG_GET, json!({"key": "plugins.stub.greeting"}))
        .await);
    assert_eq!(entry.value, json!("hello"));
    assert_eq!(
        host.record(),
        ["started"],
        "config.get answered before start"
    );
    let entries: ConfigListResult = ok(c.request(method::CONFIG_LIST, json!({})).await);
    assert_eq!(entries.entries.len(), 1, "{entries:?}");
    let plugins: PluginListResult = ok(c.request(method::PLUGIN_LIST, json!({})).await);
    assert_eq!(plugins.plugins.len(), 1, "{plugins:?}");
    let tools: ToolListResult = ok(c.request(method::TOOL_LIST, json!({})).await);
    // AgentTunnel's six built-ins, then the plugin's tool.
    assert_eq!(tools.tools.len(), 7, "{tools:?}");
    let commands: CommandListResult = ok(c.request(method::COMMAND_LIST, json!({})).await);
    assert!(
        commands.commands.iter().any(|c| c.name == "hello"),
        "{commands:?}"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn config_set_waits_for_the_plugins_to_start() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;

    let params = json!({"key": "plugins.stub.greeting", "value": "hi"});
    let _: Empty = ok(c.request(method::CONFIG_SET, params).await);
    assert_eq!(
        host.record(),
        ["started"],
        "config.set answered before start"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn hello_advertises_commands_and_plugins_only_with_a_host() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    let hello = c.hello(&[]).await;
    assert!(hello.capabilities.contains(&"commands".to_string()));
    assert!(hello.capabilities.contains(&"plugins".to_string()));
    assert!(hello.capabilities.contains(&"plugin_approvals".to_string()));
    assert!(hello.capabilities.contains(&"bridge_token".to_string()));
    shutdown(c, server).await;
    // Dropped before the second home is made: `TempHome` holds a process-wide lock.
    drop(_home);

    let _home = TempHome::new();
    let server = start(None);
    let mut c = Conn::open().await;
    let hello = c.hello(&[]).await;
    assert_eq!(
        hello.capabilities,
        [
            "turns",
            "approvals",
            "unsubscribe",
            "commands",
            "completion",
            "questions",
            "live_events",
            "tunnel",
            "resume",
            "session_model",
            "context_usage",
            "os"
        ]
    );
    let list: CommandListResult = ok(c.request(method::COMMAND_LIST, json!({})).await);
    let names: Vec<_> = list.commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["model", "permissions", "retry"]);
    let (code, _) = err(c.request(method::PLUGIN_LIST, json!({})).await);
    assert_eq!(code, code::METHOD_NOT_FOUND);
    // Without a host only AgentTunnel's built-ins are listed.
    let tools: ToolListResult = ok(c.request(method::TOOL_LIST, json!({})).await);
    assert!(
        tools.tools.iter().all(|t| t.name.starts_with("h7_")),
        "{tools:?}"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn command_run_reaches_the_host_and_its_notice_the_session() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let id = c.create(None).await;
    c.subscribe(&id).await;

    let list: CommandListResult = ok(c.request(method::COMMAND_LIST, json!({})).await);
    let names: Vec<_> = list
        .commands
        .iter()
        .map(|c| (c.name.as_str(), c.plugin.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("model", "h7"),
            ("permissions", "h7"),
            ("retry", "h7"),
            ("hello", "stub")
        ]
    );

    // The stub also lists `model`; the built-in runs, not the stub's.
    let _: Empty = ok(c
        .request(
            method::COMMAND_RUN,
            json!({"session_id": id, "name": "model", "args": "fake-2"}),
        )
        .await);
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(
        events.last(),
        Some(&AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "model: fake-2".into()
        })
    );

    let run =
        |name: &str, session: &str| json!({"session_id": session, "name": name, "args": "a b"});
    let _: Empty = ok(c.request(method::COMMAND_RUN, run("hello", &id)).await);
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(
        events.last(),
        Some(&AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "hello a b".into()
        })
    );

    let (code_, message) = err(c.request(method::COMMAND_RUN, run("nope", &id)).await);
    assert_eq!(code_, code::UNKNOWN_COMMAND);
    assert_eq!(message, "unknown command: /nope");
    let (code_, message) = err(c.request(method::COMMAND_RUN, run("boom", &id)).await);
    assert_eq!(code_, code::PLUGIN_FAILED);
    assert_eq!(message, "boom");
    let (code_, _) = err(c
        .request(method::COMMAND_RUN, run("hello", "missing"))
        .await);
    assert_eq!(code_, code::SESSION_NOT_FOUND);
    shutdown(c, server).await;
}

#[tokio::test]
async fn plugin_and_tool_methods_reach_the_host() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    c.hello(&["plugins"]).await;

    let list: PluginListResult = ok(c.request(method::PLUGIN_LIST, json!({})).await);
    assert_eq!(list.plugins.len(), 1);
    assert_eq!(list.plugins[0].name, "stub");
    assert_eq!(list.plugins[0].state, PluginState::Loaded);

    let (code_, _) = err(c
        .request(method::PLUGIN_RELOAD, json!({"name": "nope"}))
        .await);
    assert_eq!(code_, code::PLUGIN_NOT_FOUND);
    let reloaded: PluginListResult = ok(c.request(method::PLUGIN_RELOAD, json!({})).await);
    assert_eq!(reloaded.plugins.len(), 1);

    let info: PluginInfo = ok(c
        .request(method::PLUGIN_DISABLE, json!({"name": "stub"}))
        .await);
    assert_eq!(info.state, PluginState::Disabled);
    let info: PluginInfo = ok(c
        .request(method::PLUGIN_ENABLE, json!({"name": "stub"}))
        .await);
    assert_eq!(info.state, PluginState::Loaded);
    let record = host.record();
    assert!(
        record.contains(&"set_enabled stub false".to_string()),
        "{record:?}"
    );
    assert!(
        record.contains(&"set_enabled stub true".to_string()),
        "{record:?}"
    );

    let tools: ToolListResult = ok(c.request(method::TOOL_LIST, json!({})).await);
    assert_eq!(tools.tools.len(), 7);
    assert_eq!(tools.tools[0].name, "h7_sessions");
    assert_eq!(tools.tools[6].name, "echo");
    shutdown(c, server).await;
}

/// A plugin tool runs only for a session's agent: a call without a bridge
/// token (a bridge started outside a session, say from a shell the agent
/// runs) is refused, never run without the session's gate.
#[tokio::test]
async fn a_tool_call_naming_no_session_is_refused() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    for name in ["echo", "ghost"] {
        let (code_, message) = err(c
            .request(
                method::TOOL_CALL,
                json!({"name": name, "input": {"text": "hi"}}),
            )
            .await);
        assert_eq!(code_, code::INVALID_PARAMS, "{message}");
        assert!(message.contains("session"), "{message}");
    }
    shutdown(c, server).await;
}

/// The server never trusts a claimed session: a call that names a real
/// session but presents no bridge token, or one that is not live, does not
/// run, whether the tool exists or not. (A call with a live token: the
/// handler tests, and the Codex end-to-end tests through the real bridge.)
#[tokio::test]
async fn a_tool_call_claiming_a_session_without_its_token_is_refused() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    stub.actions().await; // started
    let id = c.create(None).await;
    for name in ["echo", "ghost"] {
        for call in [
            json!({"name": name, "input": {"text": "hi"}, "session_id": id}),
            json!({"name": name, "input": {}, "session_id": id, "bridge_token": "f".repeat(64)}),
            json!({"name": name, "input": {}, "bridge_token": "f".repeat(64)}),
        ] {
            let (code_, message) = err(c.request(method::TOOL_CALL, call.clone()).await);
            assert_eq!(code_, code::INVALID_PARAMS, "{call}: {message}");
        }
    }
    assert_eq!(stub.record(), ["started".to_string()]);
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_slow_command_does_not_block_the_connection() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let id = c.create(None).await;

    let slow = c
        .start(
            method::COMMAND_RUN,
            json!({"session_id": id, "name": "slow", "args": ""}),
        )
        .await;
    let status = c.start(method::SERVER_STATUS, json!({})).await;
    // The status answer comes first: the connection reads the next message
    // while the command runs.
    let first = loop {
        match tokio::time::timeout(WAIT, c.reader.next())
            .await
            .unwrap()
            .unwrap()
        {
            Some(Message::Response(r)) => break r,
            Some(Message::Notification(_)) => {}
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(first.id, status, "the slow command answered first");
    let _: ServerStatusResult = ok(first);
    let _: Empty = ok(c.response(slow).await);
    shutdown(c, server).await;
}

#[tokio::test]
async fn shutdown_stops_the_host_once_after_the_sessions() {
    let home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let id = c.create(None).await;

    shutdown(c, server).await;
    let record = host.record();
    assert_eq!(record.last().map(String::as_str), Some("stopped"));
    assert_eq!(record.iter().filter(|l| *l == "stopped").count(), 1);

    let log =
        std::fs::read_to_string(home.path().join("sessions").join(format!("{id}.jsonl"))).unwrap();
    // A plain shutdown suspends the session, to come back after a restart.
    let last = log.lines().last().unwrap();
    assert!(last.contains("session_suspended"), "{last}");
}

fn is_turn_end(event: &AgentEvent) -> bool {
    matches!(event, AgentEvent::TurnCompleted { .. })
}

#[tokio::test]
async fn a_client_with_commands_gets_status_updates() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let id = c.create(Some("hi")).await;
    c.subscribe(&id).await;
    let methods = c.methods_until_status("idle").await;
    assert!(methods.contains(&method::SESSION_EVENT.to_string()));
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_client_without_commands_gets_no_status_updates() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let id = c.create(Some("hi")).await;
    c.subscribe(&id).await;
    c.events_until(is_turn_end).await;
    // Longer than the status interval, so a status would have been pushed.
    let mut seen = Vec::new();
    while let Some(n) = c.try_notification(Duration::from_millis(700)).await {
        seen.push(n.method);
    }
    assert!(
        !seen.iter().any(|m| m == method::STATUS_UPDATED),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .all(|m| m == method::SESSION_EVENT || m == method::SESSION_STATE),
        "{seen:?}"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_late_subscriber_gets_the_status_right_after_the_state() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut first = Conn::open().await;
    first.hello(&["commands"]).await;
    let id = first.create(Some("hi")).await;
    first.subscribe(&id).await;
    first.methods_until_status("idle").await;

    let mut late = Conn::open().await;
    late.hello(&["commands"]).await;
    late.subscribe(&id).await;
    let methods = late.methods_until_status("idle").await;
    let n = methods.len();
    assert_eq!(methods[n - 1], method::STATUS_UPDATED, "{methods:?}");
    assert_eq!(methods[n - 2], method::SESSION_STATE, "{methods:?}");
    drop(late);
    shutdown(first, server).await;
}

#[tokio::test]
async fn plugins_label_sessions_and_clients_see_the_labels() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let params = SessionCreateParams {
        backend: "fake".into(),
        cwd: std::env::temp_dir(),
        prompt: None,
        permission_mode: None,
        model: None,
    };
    let a = actions.create("stub", params).await.unwrap();
    let set: LabelChanges = [("role".to_string(), Some("reviewer".to_string()))].into();
    let now = actions.label(&a, set).unwrap();
    assert_eq!(now.get(ROLE_LABEL).map(String::as_str), Some("reviewer"));
    // Every client sees them through session.list.
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    let info = list.sessions.iter().find(|s| s.id == a).unwrap();
    assert_eq!(
        info.labels.get("role").map(String::as_str),
        Some("reviewer")
    );
    let bad: LabelChanges = [("Bad".to_string(), Some("x".to_string()))].into();
    assert!(matches!(
        actions.label(&a, bad),
        Err(CoreError::Session(SessionError::InvalidLabel(_)))
    ));
    shutdown(c, server).await;
}

#[tokio::test]
async fn core_actions_reach_the_sessions() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let cwd = std::env::temp_dir();
    let new = |cwd: &std::path::Path| SessionCreateParams {
        backend: "fake".into(),
        cwd: cwd.to_path_buf(),
        prompt: None,
        permission_mode: None,
        model: None,
    };
    let a = actions.create("stub", new(&cwd)).await.unwrap();
    let b = actions.create("stub", new(&cwd)).await.unwrap();
    assert_eq!(actions.list().len(), 2);
    assert_eq!(
        actions.backend_info(&a).unwrap().models,
        ["fake-1", "fake-2"]
    );
    actions.attach(&b, "stub", "ctx".into()).unwrap();
    let turn = actions.relay("stub", &a, &b, "ping".into()).await.unwrap();
    let outcome = actions
        .wait(&b, WaitFor::Turn(turn), Duration::from_secs(5))
        .await
        .unwrap();
    // The fake's turn result is its echo of what it was sent: the attached context, then the message.
    assert_eq!(
        outcome.turn.unwrap().result.as_deref(),
        Some("echo: ctx\n\nping")
    );
    let history = actions.history(&b, 0, 100).unwrap();
    assert!(
        history
            .iter()
            .any(|(_, e)| matches!(e, AgentEvent::Tunnel { envelope, .. } if envelope.hop == 1))
    );
    assert!(matches!(
        actions.set_model(&a, "nope".into()).await,
        Err(CoreError::Session(SessionError::Unsupported(_)))
    ));
    let memory = actions.memory().unwrap();
    let mut topics = actions.topics().unwrap();
    memory
        .set(&Scope::Global, "k", json!(1), Some("stub"))
        .unwrap();
    assert!(matches!(
        topics.recv().await.unwrap(),
        ServerTopic::MemoryChanged(MemoryChange { by: Some(_), .. })
    ));
    assert_eq!(
        actions.project_root(&a).unwrap(),
        h7_server::project::project_root(&std::env::temp_dir())
    );
    actions.interrupt(&a).await.unwrap();
    actions.close(&a).await.unwrap();
    assert!(matches!(
        actions
            .wait(&a, WaitFor::Exited, Duration::from_secs(1))
            .await,
        Ok(WaitOutcome {
            state: SessionState::Exited,
            ..
        })
    ));
    assert_eq!(actions.setting("stub", "nothing"), None);
    shutdown(c, server).await;
}

#[tokio::test]
async fn plugins_cannot_pick_a_mode_that_never_asks() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let new = |mode: Option<&str>| SessionCreateParams {
        backend: "fake".into(),
        cwd: std::env::temp_dir(),
        prompt: None,
        permission_mode: mode.map(str::to_string),
        model: None,
    };
    let a = actions.create("stub", new(None)).await.unwrap();
    // Only the modes the backend lists as asking are open to plugins: an
    // allow-list, so `acceptEdits` (edits without asking) and any mode a
    // backend adds later are refused too.
    for mode in [
        "bypassPermissions",
        "dontAsk",
        "full-access",
        "acceptEdits",
        "PLAN",
    ] {
        let error = actions.create("stub", new(Some(mode))).await.unwrap_err();
        assert!(
            matches!(error, CoreError::Denied(_)) && error.to_string().contains("ask"),
            "{mode}: {error}"
        );
    }
    assert_eq!(actions.list().len(), 1);
    // Modes that still ask stay open to a session a plugin creates.
    let b = actions.create("stub", new(Some("plan"))).await.unwrap();
    assert_eq!(
        actions.backend("fake").map(|info| info.asking_modes),
        Some(&["default", "plan"][..])
    );
    assert_eq!(actions.backend("nope"), None);

    // A session the user started in a mode that does not ask: a plugin's
    // relay into it is not refused but held for the user, who denies it
    // here; relaying out of it is free.
    let params =
        json!({"backend": "fake", "cwd": std::env::temp_dir(), "permission_mode": "acceptEdits"});
    let wild: SessionCreateResult = ok(c.request(method::SESSION_CREATE, params).await);
    let wild = wild.session_id;
    let turn = actions.relay("stub", &a, &wild, "hi".into()).await.unwrap();
    let held = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let found = actions
                .history(&wild, 0, 200)
                .unwrap()
                .into_iter()
                .find_map(|(_, e)| match e {
                    AgentEvent::ApprovalRequested {
                        id, kind, input, ..
                    } if id.starts_with("h7-msg-") => Some((id, kind, input)),
                    _ => None,
                });
            if let Some(found) = found {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the relay is held for the user");
    assert_eq!(held.1, ToolKind::Tunnel);
    assert_eq!(held.2["from"], "plugin:stub");
    assert_eq!(held.2["mode"], "acceptEdits");
    let _: Value = ok(c
        .request(
            method::SESSION_APPROVE,
            json!({"session_id": wild, "approval_id": held.0, "approved": false}),
        )
        .await);
    let outcome = actions
        .wait(&wild, WaitFor::Turn(turn), Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        format!("{outcome:?}").contains("message from plugin:stub was denied"),
        "{outcome:?}"
    );
    actions.relay("stub", &wild, &b, "hi".into()).await.unwrap();
    shutdown(c, server).await;
}

/// The `fake_codex` example of this crate, built once per test run.
fn fake_codex() -> std::path::PathBuf {
    static EXE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let output = std::process::Command::new(cargo)
            .args([
                "build",
                "--quiet",
                "-p",
                "h7-server",
                "--example",
                "fake_codex",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(std::process::Stdio::inherit())
            .output()
            .expect("run cargo build");
        assert!(output.status.success(), "building fake_codex failed");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "fake_codex")
            .filter_map(|m| m["executable"].as_str().map(std::path::PathBuf::from))
            .next_back()
            .expect("cargo reported no executable for fake_codex")
    })
    .clone()
}

#[tokio::test]
async fn a_plugin_cannot_widen_a_codex_session() {
    let _home = TempHome::new();
    // SAFETY: `TempHome` holds the env lock for the whole test.
    unsafe { std::env::set_var("H7_CODEX_BIN", fake_codex()) };
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    // The stub host holds no grant at all: what any plugin can reach.
    let actions = stub.actions().await;
    let codex = |mode: &str| SessionCreateParams {
        backend: "codex".into(),
        cwd: std::env::temp_dir(),
        prompt: None,
        permission_mode: Some(mode.into()),
        model: None,
    };
    // Neither the mode that never asks nor Codex's workspace-write default
    // (and plugins have no way to switch a session's mode at all).
    for mode in ["full-access", "default"] {
        let error = actions.create("stub", codex(mode)).await.unwrap_err();
        assert!(matches!(error, CoreError::Denied(_)), "{mode}: {error}");
    }
    // A mode in which Codex asks stays open to plugins.
    let id = actions.create("stub", codex("read-only")).await.unwrap();
    assert_eq!(
        actions
            .list()
            .into_iter()
            .find(|s| s.id == id)
            .and_then(|s| s.mode)
            .as_deref(),
        Some("read-only")
    );
    actions.close(&id).await.unwrap();
    // SAFETY: as above.
    unsafe { std::env::remove_var("H7_CODEX_BIN") };
    shutdown(c, server).await;
}

#[tokio::test]
async fn the_user_can_grant_one_plugin_a_mode_that_never_asks() {
    let _home = TempHome::new();
    std::fs::write(
        h7_protocol::paths::config_file(),
        "[plugins.dispatch]\nallow_modes = [\"bypassPermissions\"]\n",
    )
    .unwrap();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let new = |mode: &str| SessionCreateParams {
        backend: "fake".into(),
        cwd: std::env::temp_dir(),
        prompt: None,
        permission_mode: Some(mode.to_string()),
        model: None,
    };
    assert_eq!(actions.allowed_modes("dispatch"), ["bypassPermissions"]);
    assert!(actions.allowed_modes("other").is_empty());
    // Granted: dispatch may start a session in bypass, and say so in it.
    let a = actions
        .create("dispatch", new("bypassPermissions"))
        .await
        .unwrap();
    let said = actions
        .history(&a, 0, 100)
        .unwrap()
        .into_iter()
        .any(|(_, event)| {
            matches!(event, AgentEvent::Notice { text, .. }
            if text == "dispatch started a session in bypass (granted in config.toml)")
        });
    assert!(said, "{:?}", actions.history(&a, 0, 100));
    // Codex's name for the same mode is granted with it.
    actions
        .create("dispatch", new("full-access"))
        .await
        .unwrap();
    // Not granted: other modes, and every other plugin.
    let error = actions
        .create("dispatch", new("acceptEdits"))
        .await
        .unwrap_err();
    assert!(matches!(error, CoreError::Denied(_)), "{error}");
    let error = actions
        .create("other", new("bypassPermissions"))
        .await
        .unwrap_err();
    assert!(matches!(error, CoreError::Denied(_)), "{error}");
    // Sending into such a session: dispatch's message runs unasked, another
    // plugin's is held for the user.
    let b = actions.create("dispatch", new("plan")).await.unwrap();
    actions
        .relay("dispatch", &b, &a, "go".into())
        .await
        .unwrap();
    actions.relay("other", &b, &a, "go".into()).await.unwrap();
    let held = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let found =
                actions
                    .history(&a, 0, 200)
                    .unwrap()
                    .into_iter()
                    .find_map(|(_, e)| match e {
                        AgentEvent::ApprovalRequested { id, input, .. }
                            if id.starts_with("h7-msg-") =>
                        {
                            Some(input)
                        }
                        _ => None,
                    });
            if let Some(found) = found {
                break found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the other plugin's message is held for the user");
    assert_eq!(held["from"], "plugin:other");
    shutdown(c, server).await;
}

#[test]
fn no_plugin_can_write_the_grant() {
    let _home = TempHome::new();
    let path = h7_protocol::paths::config_file();
    let config = h7_server::config::ConfigStore::new(path.clone());
    let error = config
        .set_plugin_value(
            "dispatch",
            "allow_modes",
            Some(json!(["bypassPermissions"])),
        )
        .unwrap_err();
    assert!(error.to_string().contains("allow_modes"), "{error}");
    std::fs::write(
        &path,
        "[plugins.dispatch]\nallow_modes = [\"bypassPermissions\"]\n",
    )
    .unwrap();
    assert!(
        config
            .set_plugin_value("dispatch", "allow_modes", None)
            .is_err()
    );
    assert_eq!(
        config.plugin_value("dispatch", "allow_modes"),
        Some(json!(["bypassPermissions"]))
    );
    // Nor declare it as a setting, which `config.set` could then write.
    assert!(!h7_protocol::plugin::is_setting_key("allow_modes"));
}

#[tokio::test]
async fn tool_calls_carry_their_session() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    stub.actions().await; // started
    let id = c.create(None).await;
    let call = |session: Option<&str>| json!({"name": "echo", "input": {"text": "hi"}, "session_id": session});
    // A call without a bridge token never reaches the host, whatever it claims.
    for session in [Some(id.as_str()), None] {
        let (code, _) = err(c.request(method::TOOL_CALL, call(session)).await);
        assert_eq!(code, code::INVALID_PARAMS);
    }
    assert_eq!(stub.record(), ["started".to_string()]);

    // A fake session making the call itself passes its own id.
    c.subscribe(&id).await;
    let _: Value = ok(c
        .request(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "call echo {\"text\":\"x\"}"}),
        )
        .await);
    c.events_until(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
        .await;
    let _: Value = ok(c
        .request(
            method::SESSION_APPROVE,
            json!({"session_id": id, "approval_id": "c1", "approved": true}),
        )
        .await);
    c.events_until(is_turn_end).await;
    assert_eq!(
        stub.record().last().cloned(),
        Some(format!("call Some({id:?}) echo"))
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn command_changed_reaches_completion_clients() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut a = Conn::open().await;
    a.hello(&["completion"]).await;
    let mut b = Conn::open().await;
    b.hello(&[]).await;

    stub.bump_changes();
    let n = a.notification().await;
    assert_eq!(n.method, method::COMMAND_CHANGED);
    assert!(
        b.try_notification(Duration::from_millis(300))
            .await
            .is_none()
    );
    drop(b);
    shutdown(a, server).await;
}

#[tokio::test]
async fn status_dirty_recomputes_the_segments() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let id = c.create(Some("hi")).await;
    c.subscribe(&id).await;
    c.methods_until_status("idle").await;

    stub.bump_status_dirty();
    loop {
        let n = c.notification().await;
        if n.method == method::STATUS_UPDATED {
            let p: StatusUpdatedParams = serde_json::from_value(n.params).unwrap();
            if p.segments
                .first()
                .is_some_and(|s| s.text.starts_with("idle #"))
            {
                break;
            }
        }
    }
    shutdown(c, server).await;
}

/// Input hooks with fixed answers: refuses "secret", rewrites "shout x" to "X", takes 300 ms for "slow…".
struct HookStub;

#[async_trait::async_trait]
impl InputHooks for HookStub {
    fn mentions(&self) -> Vec<MentionInfo> {
        vec![MentionInfo {
            name: "files".into(),
            description: "Files".into(),
            plugin: "stub".into(),
        }]
    }

    async fn mention_complete(&self, _session_id: &str, query: &str) -> Vec<MentionItem> {
        ["notes", "readme"]
            .iter()
            .filter(|v| v.starts_with(query))
            .map(|v| MentionItem {
                provider: "files".into(),
                value: (*v).into(),
                label: format!("{v}.md"),
                detail: String::new(),
            })
            .collect()
    }

    async fn complete_items(
        &self,
        _s: &str,
        _c: &str,
        _a: &str,
        prefix: &str,
    ) -> Vec<CompletionItem> {
        vec![CompletionItem {
            value: format!("{prefix}x"),
            label: "X".into(),
            detail: "an x".into(),
        }]
    }

    async fn on_submit(&self, _session_id: Option<&str>, text: String) -> SubmitOutcome {
        if text.contains("secret") {
            return SubmitOutcome::Refused {
                plugin: "stub".into(),
                reason: "no secrets".into(),
            };
        }
        if let Some(rest) = text.strip_prefix("shout ") {
            return SubmitOutcome::Rewritten {
                text: rest.to_uppercase(),
                by: vec!["stub".into()],
            };
        }
        if text.starts_with("slow") {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        SubmitOutcome::Keep(text)
    }

    async fn expand(&self, _session_id: &str, mentions: &[MentionRef]) -> Vec<(String, String)> {
        mentions
            .iter()
            .map(|m| ("stub".to_string(), format!("about {}", m.value)))
            .collect()
    }
}

fn hooked() -> Arc<StubHost> {
    Arc::new(StubHost {
        hooks: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn the_pre_send_chain_refuses_and_rewrites_before_anything_is_recorded() {
    let _home = TempHome::new();
    let server = start(Some(hooked()));
    let mut c = Conn::open().await;
    let hello = c.hello(&["input_hooks"]).await;
    assert!(hello.capabilities.iter().any(|x| x == "input_hooks"));
    let id = c.create(None).await;
    c.subscribe(&id).await;
    let resp = c
        .request(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "my secret"}),
        )
        .await;
    let Outcome::Err(error) = resp.outcome else {
        panic!("the refused message was accepted")
    };
    assert_eq!(error.code, code::MESSAGE_REFUSED);
    assert_eq!(error.message, "refused by stub: no secrets");
    let data: MessageRefused = serde_json::from_value(error.data.unwrap()).unwrap();
    assert_eq!(
        data,
        MessageRefused {
            plugin: "stub".into(),
            reason: "no secrets".into()
        }
    );
    let sent: SessionSendResult = ok(c
        .request(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "shout hi"}),
        )
        .await);
    assert_eq!(sent.rewritten_by.as_deref(), Some("stub"));
    let events = c.events_until(is_turn_end).await;
    let lines: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::UserMessage { text, .. } => Some(format!("user: {text}")),
            AgentEvent::Notice { text, .. } => Some(format!("notice: {text}")),
            _ => None,
        })
        .collect();
    assert_eq!(lines, ["notice: message rewritten by stub", "user: HI"]);
    assert!(
        !format!("{events:?}").contains("secret"),
        "nothing of the refused message is recorded"
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_refused_prompt_creates_no_session() {
    let _home = TempHome::new();
    let server = start(Some(hooked()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let params = json!({"backend": "fake", "cwd": std::env::temp_dir(), "prompt": "a secret"});
    let (code_, message) = err(c.request(method::SESSION_CREATE, params).await);
    assert_eq!(
        (code_, message.as_str()),
        (code::MESSAGE_REFUSED, "refused by stub: no secrets")
    );
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    assert!(list.sessions.is_empty());
    shutdown(c, server).await;
}

#[tokio::test]
async fn mentions_and_rich_items_reach_the_hooks() {
    let _home = TempHome::new();
    let server = start(Some(hooked()));
    let mut c = Conn::open().await;
    c.hello(&["commands", "completion", "input_hooks"]).await;
    let list: CommandListResult = ok(c.request(method::COMMAND_LIST, json!({})).await);
    assert_eq!(
        list.mentions,
        [MentionInfo {
            name: "files".into(),
            description: "Files".into(),
            plugin: "stub".into()
        }]
    );
    let id = c.create(None).await;
    let found: MentionCompleteResult = ok(c
        .request(
            method::MENTION_COMPLETE,
            json!({"session_id": id, "query": "no"}),
        )
        .await);
    assert_eq!(found.items.len(), 1);
    assert_eq!(
        (found.items[0].value.as_str(), found.items[0].label.as_str()),
        ("notes", "notes.md")
    );
    let (code_, _) = err(c
        .request(
            method::MENTION_COMPLETE,
            json!({"session_id": "nope", "query": ""}),
        )
        .await);
    assert_eq!(code_, code::SESSION_NOT_FOUND);
    let done: CommandCompleteResult = ok(c
        .request(
            method::COMMAND_COMPLETE,
            json!({"session_id": id, "name": "pick", "args": "ab"}),
        )
        .await);
    assert_eq!(done.candidates, ["abx"]);
    assert_eq!(done.items[0].label, "X");
    c.subscribe(&id).await;
    let _: SessionSendResult = ok(c
        .request(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "look at @notes",
                   "mentions": [{"provider": "files", "value": "notes"}]}),
        )
        .await);
    let events = c.events_until(is_turn_end).await;
    assert!(events.iter().any(|e| matches!(e,
        AgentEvent::Context { text, from } if text == "about notes" && from == "stub")));
    // The fake echoes the context it was given before the message (the stub host upper-cases it).
    assert!(events.iter().any(|e| matches!(e,
        AgentEvent::AssistantText { text, .. }
            if text.contains("ABOUT NOTES") && text.contains("LOOK AT @NOTES"))));
    shutdown(c, server).await;
}

#[tokio::test]
async fn sends_keep_their_order_and_an_interrupt_does_not_wait_for_hooks() {
    let _home = TempHome::new();
    let server = start(Some(hooked()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let id = c.create(None).await;
    c.subscribe(&id).await;
    let slow = c
        .start(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "slow one"}),
        )
        .await;
    let fast = c
        .start(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "fast two"}),
        )
        .await;
    let _: Empty = ok(c
        .request(method::SESSION_INTERRUPT, json!({"session_id": id}))
        .await);
    assert!(
        !c.responses.contains_key(&slow),
        "the interrupt was answered while the slow hook still ran"
    );
    let _: SessionSendResult = ok(c.response(slow).await);
    let _: SessionSendResult = ok(c.response(fast).await);
    let mut users = Vec::new();
    while users.len() < 2 {
        let n = c.notification().await;
        if n.method == method::SESSION_EVENT {
            let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
            if let AgentEvent::UserMessage { text, .. } = p.event {
                users.push(text);
            }
        }
    }
    assert_eq!(users, ["slow one", "fast two"]);
    shutdown(c, server).await;
}

#[tokio::test]
async fn without_hooks_mentions_are_ignored_and_mention_complete_is_unknown() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    let hello = c.hello(&["input_hooks"]).await;
    assert!(!hello.capabilities.iter().any(|x| x == "input_hooks"));
    let id = c.create(None).await;
    let (code_, _) = err(c
        .request(
            method::MENTION_COMPLETE,
            json!({"session_id": id, "query": ""}),
        )
        .await);
    assert_eq!(code_, code::METHOD_NOT_FOUND);
    let sent: SessionSendResult = ok(c
        .request(
            method::SESSION_SEND,
            json!({"session_id": id, "text": "hi @x", "mentions": [{"provider": "files", "value": "x"}]}),
        )
        .await);
    assert_eq!(sent.rewritten_by, None);
    shutdown(c, server).await;
}

fn notice_texts(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn run_params(session: &str, name: &str, args: &str) -> Value {
    json!({"session_id": session, "name": name, "args": args})
}

#[tokio::test]
async fn os_requests_go_to_the_window_the_user_last_used() {
    let home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut a = Conn::open().await;
    let hello = a.hello(&["commands", "os"]).await;
    assert!(hello.capabilities.contains(&"os".to_string()));
    let mut b = Conn::open().await;
    b.hello(&["commands", "os"]).await;
    let session = a.create(None).await;
    a.subscribe(&session).await;

    // `a` runs the command: `a` is the window the user last used, so `a` is asked, though `b`
    // connected later.
    let run = a
        .start(method::COMMAND_RUN, run_params(&session, "os-get", ""))
        .await;
    let request = a.next_os_request().await;
    assert_eq!(
        (request.plugin.as_str(), &request.op),
        ("stub", &OsOp::ClipboardGet)
    );
    // Another window cannot answer it.
    let answer = json!({"id": request.id, "result": {"ok": true, "text": "stolen"}});
    let (code, _) = err(b.request(method::OS_RESPOND, answer).await);
    assert_eq!(code, code::INVALID_PARAMS);
    let answer = json!({"id": request.id, "result": {"ok": true, "text": "copied"}});
    let _: Empty = ok(a.request(method::OS_RESPOND, answer).await);
    let _: Value = ok(a.response(run).await);
    let events = a
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(notice_texts(&events), ["os: ok copied"]);
    // An answer to an id that is no longer pending is refused too.
    let answer = json!({"id": request.id, "result": {"ok": true}});
    let (code, _) = err(a.request(method::OS_RESPOND, answer).await);
    assert_eq!(code, code::INVALID_PARAMS);
    drop(b);
    shutdown(a, server).await;
    drop(home);
}

#[tokio::test]
async fn without_a_window_the_server_falls_back_or_says_no_window() {
    let home = TempHome::new();
    let fake = Arc::new(h7_os::FakeOs::new());
    let server = start_with(
        Some(Arc::new(StubHost::default())),
        OsFallback::Backend(fake.clone()),
    );
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await; // no `os`: this window cannot do OS actions
    let session = c.create(None).await;
    c.subscribe(&session).await;
    for (name, args) in [("os-notify", "built"), ("os-set", "x"), ("os-get", "")] {
        let run = c
            .start(method::COMMAND_RUN, run_params(&session, name, args))
            .await;
        let _: Value = ok(c.response(run).await);
    }
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { text, .. } if text == "os: no_window"))
        .await;
    assert_eq!(notice_texts(&events), ["os: ok", "os: ok", "os: no_window"]);
    assert_eq!(
        fake.calls(),
        [
            h7_os::FakeCall::Notify(h7_os::Notification {
                title: "stub".into(),
                body: "built".into()
            }),
            h7_os::FakeCall::ClipboardSet("x".into()),
        ],
        "the server never reads the clipboard for a plugin when nobody is there"
    );
    shutdown(c, server).await;
    drop(home);
}

#[tokio::test]
async fn with_the_fallback_off_nothing_reaches_the_desktop() {
    let home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let session = c.create(None).await;
    c.subscribe(&session).await;
    let run = c
        .start(method::COMMAND_RUN, run_params(&session, "os-notify", "x"))
        .await;
    let _: Value = ok(c.response(run).await);
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(notice_texts(&events), ["os: no_window"]);
    shutdown(c, server).await;
    drop(home);
}

#[tokio::test]
async fn a_window_that_never_answers_times_out() {
    let home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands", "os"]).await;
    let session = c.create(None).await;
    c.subscribe(&session).await;
    let started = std::time::Instant::now();
    let run = c
        .start(method::COMMAND_RUN, run_params(&session, "os-notify", "x"))
        .await;
    let _ignored = c.next_os_request().await;
    let timeout = h7_server::os_bridge::OS_REQUEST_TIMEOUT;
    let _: Value = ok(c.slow_response(run, timeout + WAIT).await);
    assert!(started.elapsed() >= timeout);
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(notice_texts(&events), ["os: timeout"]);
    shutdown(c, server).await;
    drop(home);
}

#[tokio::test]
async fn a_window_that_leaves_ends_its_requests_as_no_window() {
    let home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let session = c.create(None).await;
    c.subscribe(&session).await;
    let mut window = Conn::open().await;
    window.hello(&["os"]).await;
    let run = c
        .start(method::COMMAND_RUN, run_params(&session, "os-notify", "x"))
        .await;
    let _request = window.next_os_request().await;
    drop(window);
    let _: Value = ok(c.response(run).await);
    let events = c
        .events_until(|e| matches!(e, AgentEvent::Notice { .. }))
        .await;
    assert_eq!(notice_texts(&events), ["os: no_window"]);
    shutdown(c, server).await;
    drop(home);
}

#[tokio::test]
async fn hello_advertises_os_and_unknown_ids_are_refused() {
    let home = TempHome::new();
    let server = start(None);
    let mut c = Conn::open().await;
    assert!(c.hello(&[]).await.capabilities.contains(&"os".to_string()));
    let answer = json!({"id": 42, "result": {"ok": true}});
    let (code, _) = err(c.request(method::OS_RESPOND, answer).await);
    assert_eq!(code, code::INVALID_PARAMS);
    shutdown(c, server).await;
    drop(home);
}
