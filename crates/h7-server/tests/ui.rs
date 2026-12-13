#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `ui.attach` and the per-client UI patches, driven through a stub host.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{
    ClientInfo, ClientKind, Empty, HelloParams, HelloResult, SessionCreateResult,
    SessionEventParams, SessionSubscribeResult, method,
};
use h7_protocol::plugin::{
    CommandInfo, PluginInfo, PluginState, StatusSegment, ToolCallResult, ToolInfo,
};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_protocol::ui::*;
use h7_server::bus::{AfterRecord, Interceptor};
use h7_server::plugins::{CommandArgs, Origin, PluginError, PluginHost, SessionActions, StatusCx};
use h7_server::ui::UiHub;
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::task::JoinHandle;

type ServerTask = JoinHandle<anyhow::Result<()>>;

const WAIT: Duration = Duration::from_secs(5);

struct Pass;

#[async_trait::async_trait]
impl Interceptor for Pass {
    async fn intercept(
        &self,
        _session_id: &str,
        event: AgentEvent,
        _after: &mut AfterRecord,
    ) -> Vec<AgentEvent> {
        vec![event]
    }
}

#[derive(Default)]
struct StubHost {
    actions: Mutex<Option<Arc<dyn SessionActions>>>,
    changes: watch::Sender<u64>,
    calls: Mutex<Vec<String>>,
}

impl StubHost {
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

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    async fn hub(&self) -> UiHub {
        self.actions().await.ui().unwrap()
    }
}

#[async_trait::async_trait]
impl PluginHost for StubHost {
    async fn start(&self, actions: Arc<dyn SessionActions>) {
        *self.actions.lock().unwrap() = Some(actions);
    }

    async fn stop(&self) {}

    fn interceptor(&self) -> Arc<dyn Interceptor> {
        Arc::new(Pass)
    }

    fn commands(&self) -> Vec<CommandInfo> {
        vec![]
    }

    async fn run_command(
        &self,
        _session_id: &str,
        name: &str,
        _args: CommandArgs,
        client: Option<u64>,
    ) -> Result<(), PluginError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("run {name} client={client:?}"));
        if name == "hello" {
            Ok(())
        } else {
            Err(PluginError::UnknownCommand(name.into()))
        }
    }

    async fn ui_event(
        &self,
        origin: &Origin,
        panel: &PanelSpec,
        event: UiEvent,
    ) -> Result<(), PluginError> {
        self.calls.lock().unwrap().push(format!(
            "ui {} {} client={} session={}",
            panel.id,
            serde_json::to_string(&event).unwrap(),
            origin.client.unwrap(),
            origin.session.clone().unwrap_or_default()
        ));
        if matches!(&event, UiEvent::Submit { item: Some(i), .. } if i == "boom") {
            return Err(PluginError::Failed("boom".into()));
        }
        Ok(())
    }

    async fn format(&self, plugin: &str, name: &str, data: &Value) -> Option<Block> {
        (plugin == "stub" && name == "result").then(|| Block {
            lines: vec![Span::styled(
                format!("result: {}", data["n"]),
                StyleToken::Ok,
            )],
            diff: None,
        })
    }

    fn tools(&self) -> Vec<ToolInfo> {
        vec![]
    }

    async fn call_tool(
        &self,
        _session_id: Option<&str>,
        name: &str,
        _input: Value,
    ) -> ToolCallResult {
        ToolCallResult {
            text: format!("unknown tool: {name}"),
            is_error: true,
        }
    }

    async fn status(&self, _cx: &StatusCx) -> Vec<StatusSegment> {
        vec![]
    }

    fn list(&self) -> Vec<PluginInfo> {
        vec![]
    }

    async fn reload(&self, _name: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
        Ok(vec![])
    }

    async fn set_enabled(&self, name: &str, enabled: bool) -> Result<PluginInfo, PluginError> {
        Ok(PluginInfo {
            name: name.into(),
            state: if enabled {
                PluginState::Loaded
            } else {
                PluginState::Disabled
            },
            detail: None,
            commands: vec![],
            tools: vec![],
            status: false,
            permissions: None,
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        })
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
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

fn text(plugin: &str, local: &str, body: &str) -> PanelSpec {
    PanelSpec {
        id: panel_id(plugin, local, None),
        plugin: plugin.into(),
        region: Region::Bottom,
        title: String::new(),
        order: 0,
        width: None,
        height: None,
        session: None,
        client: None,
        events: vec![],
        widget: Widget::Text {
            lines: vec![vec![Span::plain(body)]],
        },
    }
}

fn overlay(plugin: &str, local: &str, client: u64) -> PanelSpec {
    PanelSpec {
        id: panel_id(plugin, local, Some(client)),
        region: Region::Overlay,
        client: Some(client),
        ..text(plugin, local, "o")
    }
}

fn body(panel: &PanelSpec) -> String {
    match &panel.widget {
        Widget::Text { lines } => lines[0][0].text.clone(),
        other => panic!("not text: {other:?}"),
    }
}

/// The next `ui.patch`, skipping other notifications.
async fn patch(c: &mut Conn) -> UiPatchParams {
    loop {
        let n = c.notification().await;
        if n.method == method::UI_PATCH {
            return serde_json::from_value(n.params).unwrap();
        }
    }
}

/// Every `ui.patch` that arrives within `within`.
async fn patches_for(c: &mut Conn, within: Duration) -> Vec<UiPatchParams> {
    let end = tokio::time::Instant::now() + within;
    let mut out = Vec::new();
    loop {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match c.try_notification(left).await {
            Some(n) if n.method == method::UI_PATCH => {
                out.push(serde_json::from_value(n.params).unwrap());
            }
            Some(_) => {}
            None => return out,
        }
    }
}

async fn attach(c: &mut Conn) -> UiSnapshot {
    ok(c.request(method::UI_ATTACH, json!({})).await)
}

fn toast(text: &str) -> Toast {
    Toast {
        plugin: "stub".into(),
        text: text.into(),
        level: NoticeLevel::Info,
        timeout_ms: 1000,
    }
}

#[tokio::test]
async fn attach_returns_a_snapshot_then_patches_follow() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    hub.upsert(text("stub", "a", "one")).unwrap();

    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let snapshot = attach(&mut c).await;
    assert_eq!(snapshot.panels.len(), 1);
    assert_eq!(snapshot.panels[0].id, "stub/a");
    assert_eq!(body(&snapshot.panels[0]), "one");

    hub.upsert(text("stub", "a", "two")).unwrap();
    let p = patch(&mut c).await;
    assert_eq!(
        p.ops,
        vec![UiOp::Upsert {
            panel: text("stub", "a", "two")
        }]
    );

    hub.remove("stub/a");
    let p = patch(&mut c).await;
    assert_eq!(
        p.ops,
        vec![UiOp::Remove {
            id: "stub/a".into()
        }]
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_burst_of_updates_is_coalesced_and_ends_on_the_last() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    attach(&mut c).await;

    for i in 0..200 {
        hub.upsert(text("stub", "a", &i.to_string())).unwrap();
    }
    let patches = patches_for(&mut c, Duration::from_millis(600)).await;
    assert!(!patches.is_empty());
    assert!(patches.len() <= 15, "{} patches", patches.len());
    let last = patches
        .iter()
        .flat_map(|p| p.ops.iter())
        .filter_map(|op| match op {
            UiOp::Upsert { panel } if panel.id == "stub/a" => Some(body(panel)),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(last, "199");
    shutdown(c, server).await;
}

#[tokio::test]
async fn a_patch_reaches_only_the_client_whose_overlay_it_is() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    let mut a = Conn::open().await;
    let a_id = a.hello(&["commands"]).await.client_id;
    let mut b = Conn::open().await;
    b.hello(&["commands"]).await;
    attach(&mut a).await;
    attach(&mut b).await;

    hub.upsert(overlay("stub", "pick", a_id)).unwrap();
    let p = patch(&mut a).await;
    assert!(matches!(&p.ops[..], [UiOp::Upsert { panel }] if panel.client == Some(a_id)));
    assert!(
        patches_for(&mut b, Duration::from_millis(300))
            .await
            .is_empty()
    );

    drop(a);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while !hub.visible(a_id).values().all(|p| p.client.is_none()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "overlay not removed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    shutdown(b, server).await;
}

#[tokio::test]
async fn toasts_and_switches_are_directed() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    let mut a = Conn::open().await;
    let a_id = a.hello(&["commands"]).await.client_id;
    let mut b = Conn::open().await;
    let b_id = b.hello(&["commands"]).await.client_id;
    attach(&mut a).await;
    attach(&mut b).await;

    assert!(hub.toast(Some(a_id), toast("only a")));
    let p = patch(&mut a).await;
    assert!(matches!(&p.ops[..], [UiOp::Toast { toast }] if toast.text == "only a"));
    assert!(
        patches_for(&mut b, Duration::from_millis(300))
            .await
            .is_empty()
    );

    assert!(hub.toast(None, toast("all")));
    for c in [&mut a, &mut b] {
        let p = patch(c).await;
        assert!(matches!(&p.ops[..], [UiOp::Toast { toast }] if toast.text == "all"));
    }

    hub.switch_session(b_id, "s1".into());
    let p = patch(&mut b).await;
    assert_eq!(
        p.ops,
        vec![UiOp::SwitchSession {
            session_id: "s1".into()
        }]
    );
    assert!(
        patches_for(&mut a, Duration::from_millis(300))
            .await
            .is_empty()
    );
    shutdown(a, server).await;
}

#[tokio::test]
async fn attach_twice_replaces_the_forwarder() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    hub.upsert(text("stub", "a", "one")).unwrap();
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    attach(&mut c).await;
    let second = attach(&mut c).await;
    assert_eq!(second.panels.len(), 1);

    hub.upsert(text("stub", "a", "two")).unwrap();
    let patches = patches_for(&mut c, Duration::from_millis(400)).await;
    assert_eq!(patches.len(), 1, "{patches:?}");
    assert_eq!(patches[0].ops.len(), 1);
    shutdown(c, server).await;
}

#[tokio::test]
async fn ui_needs_a_plugin_host() {
    let _home = TempHome::new();
    let server = start(None);
    let mut c = Conn::open().await;
    let hello = c.hello(&["commands"]).await;
    assert!(!hello.capabilities.contains(&"ui".to_string()));
    assert!(!hello.capabilities.contains(&"ui_chrome".to_string()));
    let (code, _) = err(c.request(method::UI_ATTACH, json!({})).await);
    assert_eq!(code, code::METHOD_NOT_FOUND);
    shutdown(c, server).await;
    drop(_home);

    let _home = TempHome::new();
    let server = start(Some(Arc::new(StubHost::default())));
    let mut c = Conn::open().await;
    let hello = c.hello(&["commands"]).await;
    assert!(hello.capabilities.contains(&"ui".to_string()));
    assert!(hello.capabilities.contains(&"ui_chrome".to_string()));
    shutdown(c, server).await;
}

fn with_events(mut panel: PanelSpec, events: &[UiEventKind]) -> PanelSpec {
    panel.events = events.to_vec();
    panel
}

fn event_params(panel: &str, session: &str, event: UiEvent) -> Value {
    serde_json::to_value(UiEventParams {
        panel: panel.into(),
        session_id: Some(session.into()),
        event,
    })
    .unwrap()
}

#[tokio::test]
async fn a_widget_event_reaches_the_owner_with_its_origin() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    hub.upsert(with_events(text("stub", "a", "x"), &[UiEventKind::Submit]))
        .unwrap();
    let mut c = Conn::open().await;
    let id = c.hello(&["commands"]).await.client_id;
    attach(&mut c).await;
    let params = event_params(
        "stub/a",
        "s1",
        UiEvent::Submit {
            item: Some("x".into()),
            text: None,
        },
    );
    let _: Empty = ok(c.request(method::UI_EVENT, params).await);
    assert_eq!(
        host.calls(),
        vec![format!(
            "ui stub/a {{\"kind\":\"submit\",\"item\":\"x\"}} client={id} session=s1"
        )]
    );
    shutdown(c, server).await;
}

#[tokio::test]
async fn events_for_missing_or_foreign_panels_are_refused() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    let mut a = Conn::open().await;
    a.hello(&["commands"]).await;
    let mut b = Conn::open().await;
    let b_id = b.hello(&["commands"]).await.client_id;
    attach(&mut b).await;
    hub.upsert(with_events(
        overlay("stub", "pick", b_id),
        &[UiEventKind::Cancel],
    ))
    .unwrap();

    let none = event_params("stub/none", "s1", UiEvent::Cancel);
    let (c1, _) = err(a.request(method::UI_EVENT, none).await);
    assert_eq!(c1, code::UI_PANEL_NOT_FOUND);
    let foreign = event_params(&format!("stub/pick@{b_id}"), "s1", UiEvent::Cancel);
    let (c2, _) = err(a.request(method::UI_EVENT, foreign).await);
    assert_eq!(c2, code::UI_PANEL_NOT_FOUND);
    // The refused event neither ran the handler nor closed B's overlay.
    assert!(host.calls().is_empty());
    assert!(hub.get(&format!("stub/pick@{b_id}")).is_some());
    drop(b);
    shutdown(a, server).await;
}

#[tokio::test]
async fn an_overlay_goes_on_submit_or_cancel_even_if_the_handler_fails() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    let mut a = Conn::open().await;
    let a_id = a.hello(&["commands"]).await.client_id;
    attach(&mut a).await;

    let first = with_events(overlay("stub", "one", a_id), &[UiEventKind::Submit]);
    let first_id = first.id.clone();
    hub.upsert(first).unwrap();
    let _ = patch(&mut a).await;
    let params = event_params(
        &first_id,
        "s1",
        UiEvent::Submit {
            item: Some("boom".into()),
            text: None,
        },
    );
    let (code_, message) = err(a.request(method::UI_EVENT, params).await);
    assert_eq!(code_, code::PLUGIN_FAILED);
    assert_eq!(message, "boom");
    assert!(hub.get(&first_id).is_none());
    let p = patch(&mut a).await;
    assert_eq!(p.ops, vec![UiOp::Remove { id: first_id }]);

    let second = overlay("stub", "two", a_id);
    let second_id = second.id.clone();
    hub.upsert(second).unwrap();
    let _ = patch(&mut a).await;
    let before = host.calls().len();
    let _: Empty = ok(a
        .request(
            method::UI_EVENT,
            event_params(&second_id, "s1", UiEvent::Cancel),
        )
        .await);
    assert_eq!(host.calls().len(), before);
    assert!(hub.get(&second_id).is_none());
    shutdown(a, server).await;
}

#[tokio::test]
async fn an_event_the_panel_does_not_handle_is_ignored() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let hub = host.hub().await;
    hub.upsert(with_events(text("stub", "a", "x"), &[UiEventKind::Submit]))
        .unwrap();
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let params = event_params("stub/a", "s1", UiEvent::Select { item: "x".into() });
    let _: Empty = ok(c.request(method::UI_EVENT, params).await);
    assert!(host.calls().is_empty());
    shutdown(c, server).await;
}

async fn create_session(c: &mut Conn) -> String {
    let params = json!({"backend": "fake", "cwd": std::env::temp_dir()});
    let result: SessionCreateResult = ok(c.request(method::SESSION_CREATE, params).await);
    result.session_id
}

#[tokio::test]
async fn a_command_knows_its_client() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let mut c = Conn::open().await;
    let id = c.hello(&["commands"]).await.client_id;
    let session = create_session(&mut c).await;
    let params = json!({"session_id": session, "name": "hello", "args": ""});
    let _: Empty = ok(c.request(method::COMMAND_RUN, params).await);
    assert_eq!(host.calls(), vec![format!("run hello client=Some({id})")]);
    shutdown(c, server).await;
}

#[tokio::test]
async fn custom_events_are_formatted_once_and_recorded() {
    let _home = TempHome::new();
    let host = Arc::new(StubHost::default());
    let server = start(Some(host.clone()));
    let actions = host.actions().await;
    let mut c = Conn::open().await;
    c.hello(&["commands"]).await;
    let session = create_session(&mut c).await;
    let first = actions
        .emit(&session, "stub", "result", json!({"n": 3}))
        .await
        .unwrap();
    let second = actions
        .emit(&session, "stub", "other", json!({}))
        .await
        .unwrap();
    assert!(second > first);

    // Replay from 0 reads both back from the log.
    let params = json!({"session_id": session, "from_seq": 0});
    let _: SessionSubscribeResult = ok(c.request(method::SESSION_SUBSCRIBE, params).await);
    let mut customs = Vec::new();
    while customs.len() < 2 {
        let n = c.notification().await;
        if n.method != method::SESSION_EVENT {
            continue;
        }
        let p: SessionEventParams = serde_json::from_value(n.params).unwrap();
        if let AgentEvent::Custom { .. } = p.event {
            customs.push((p.seq, p.event));
        }
    }
    assert_eq!(customs[0].0, first);
    assert_eq!(
        customs[0].1,
        AgentEvent::Custom {
            plugin: "stub".into(),
            name: "result".into(),
            data: json!({"n": 3}),
            view: Some(Block {
                lines: vec![Span::styled("result: 3", StyleToken::Ok)],
                diff: None,
            }),
        }
    );
    assert_eq!(
        customs[1].1,
        AgentEvent::Custom {
            plugin: "stub".into(),
            name: "other".into(),
            data: json!({}),
            view: None,
        }
    );
    shutdown(c, server).await;
}
