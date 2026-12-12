#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The plugin host extension point, driven through a stub host.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{
    ClientInfo, ClientKind, Empty, HelloParams, HelloResult, ServerStatusResult,
    SessionCreateResult, SessionEventParams, SessionSubscribeResult, method,
};
use h7_protocol::plugin::{
    CommandInfo, CommandListResult, PluginInfo, PluginListResult, PluginState, StatusSegment,
    StatusUpdatedParams, ToolCallResult, ToolInfo, ToolListResult,
};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_server::bus::{AfterRecord, Interceptor};
use h7_server::plugins::{CommandArgs, PluginError, PluginHost, SessionActions, StatusCx};
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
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
}

impl StubHost {
    fn note(&self, line: &str) {
        self.record.lock().unwrap().push(line.to_string());
    }

    fn record(&self) -> Vec<String> {
        self.record.lock().unwrap().clone()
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
        // `model` is a built-in's name: the server must not list it twice.
        vec![info("hello"), info("model")]
    }

    async fn run_command(
        &self,
        session_id: &str,
        name: &str,
        args: CommandArgs,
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
            "boom" => Err(PluginError::Failed("boom".into())),
            "slow" => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(())
            }
            other => Err(PluginError::UnknownCommand(other.into())),
        }
    }

    fn tools(&self) -> Vec<ToolInfo> {
        vec![ToolInfo {
            name: "echo".into(),
            description: "echoes".into(),
            input_schema: json!({"type": "object"}),
        }]
    }

    async fn call_tool(&self, name: &str, input: Value) -> ToolCallResult {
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
        vec![StatusSegment {
            plugin: "stub".into(),
            text: state.as_str().unwrap().to_string(),
        }]
    }

    fn list(&self) -> Vec<PluginInfo> {
        vec![Self::info(PluginState::Loaded)]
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

    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        tokio::sync::watch::channel(0).1
    }
}

fn start(host: Option<Arc<StubHost>>) -> ServerTask {
    tokio::spawn(run(ServerConfig {
        enable_fake_backend: true,
        plugins: host.map(|h| h as Arc<dyn PluginHost>),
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
async fn hello_advertises_commands_and_plugins_only_with_a_host() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    let hello = c.hello(&[]).await;
    assert!(hello.capabilities.contains(&"commands".to_string()));
    assert!(hello.capabilities.contains(&"plugins".to_string()));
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
            "completion"
        ]
    );
    let list: CommandListResult = ok(c.request(method::COMMAND_LIST, json!({})).await);
    let names: Vec<_> = list.commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["model", "mode"]);
    for name in [method::PLUGIN_LIST, method::TOOL_LIST] {
        let (code, _) = err(c.request(name, json!({})).await);
        assert_eq!(code, code::METHOD_NOT_FOUND, "{name}");
    }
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
    assert_eq!(names, [("model", "h7"), ("mode", "h7"), ("hello", "stub")]);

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
    assert_eq!(tools.tools.len(), 1);
    assert_eq!(tools.tools[0].name, "echo");
    let id = c.create(None).await;
    let result: ToolCallResult = ok(c
        .request(
            method::TOOL_CALL,
            json!({"name": "echo", "input": {"text": "hi"}, "session_id": id}),
        )
        .await);
    assert_eq!(
        result,
        ToolCallResult {
            text: "hi".into(),
            is_error: false
        }
    );
    shutdown(c, server).await;
}

/// A plugin tool runs only for a session's agent: a call that names no
/// session (a bridge started outside a session, say from a shell the agent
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

/// A call that names its session runs at once when the session's backend
/// does not gate tools (the fake, like Claude Code, asks itself); a call for
/// a session that does not exist does not run.
#[tokio::test]
async fn a_tool_call_naming_its_session() {
    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let id = c.create(None).await;

    let result: ToolCallResult = ok(c
        .request(
            method::TOOL_CALL,
            json!({"name": "echo", "input": {"text": "hi"}, "session_id": id}),
        )
        .await);
    assert_eq!(result.text, "hi");
    assert!(!result.is_error);

    let (code_, _) = err(c
        .request(
            method::TOOL_CALL,
            json!({"name": "echo", "input": {"text": "hi"}, "session_id": "nope"}),
        )
        .await);
    assert_eq!(code_, code::SESSION_NOT_FOUND);

    // An unknown tool is the host's answer: there is nothing to approve.
    let result: ToolCallResult = ok(c
        .request(
            method::TOOL_CALL,
            json!({"name": "ghost", "input": {}, "session_id": "nope"}),
        )
        .await);
    assert!(result.is_error);
    assert_eq!(result.text, "unknown tool: ghost");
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
    let last = log.lines().last().unwrap();
    assert!(last.contains("session_exited"), "{last}");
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
