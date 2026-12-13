#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plugin UI end to end: an in-process server with the fake backend and the plugin manager,
//! driven by raw connections. Every plugin here is written into a temporary home by the test
//! (H7 ships none).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{
    ClientInfo, ClientKind, HelloParams, HelloResult, SessionCreateResult, SessionEventParams,
    SessionSubscribeResult, method,
};
use h7_protocol::plugin::CommandRunParams;
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response, code};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_protocol::ui::{UiOp, UiPatchParams, UiSnapshot};
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

fn place(home: &TempHome, name: &str, source: &str) {
    let dir = home.path().join("plugins").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.luau"), source).unwrap();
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

struct Server {
    manager: Arc<PluginManager>,
    task: Option<JoinHandle<()>>,
    // Last: the home outlives everything above.
    home: TempHome,
}

impl Server {
    /// Starts a server whose home holds `plugins` (name, source).
    async fn start(plugins: &[(&str, &str)]) -> Server {
        let home = TempHome::new();
        for (name, source) in plugins {
            place(&home, name, source);
        }
        let manager = PluginManager::new(ManagerOptions::from_home());
        let mut changes = PluginHost::changes(&*manager);
        let host = Arc::clone(&manager);
        let task = tokio::spawn(async {
            run(ServerConfig {
                enable_fake_backend: true,
                take_start_lock: true,
                plugins: Some(host),
                ..Default::default()
            })
            .await
            .unwrap();
        });
        tokio::time::timeout(WAIT, changes.wait_for(|n| *n > 0))
            .await
            .expect("the plugins start")
            .unwrap();
        Server {
            manager,
            task: Some(task),
            home,
        }
    }

    /// A connection that said hello with the `ui` capability, and its client id.
    async fn window(&self) -> (Conn, u64) {
        let mut c = Conn::open().await;
        let hello = c.hello(&["commands", "ui"]).await;
        (c, hello.client_id)
    }

    async fn stop(mut self) {
        let mut c = Conn::open().await;
        c.hello(&["commands"]).await;
        let _ = c.request(method::SERVER_SHUTDOWN, json!({})).await;
        if let Some(task) = self.task.take() {
            tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        }
        let _ = &self.manager;
        let _ = &self.home;
    }
}

async fn attach(c: &mut Conn) -> UiSnapshot {
    ok(c.request(method::UI_ATTACH, json!({})).await)
}

/// The ops of the next `ui.patch` for this window.
async fn patch(c: &mut Conn) -> Vec<UiOp> {
    loop {
        let n = c.notification().await;
        if n.method == method::UI_PATCH {
            let p: UiPatchParams = serde_json::from_value(n.params).unwrap();
            return p.ops;
        }
    }
}

/// Ops of every patch until `done` accepts the ops gathered so far.
async fn ops_until(c: &mut Conn, done: impl Fn(&[UiOp]) -> bool) -> Vec<UiOp> {
    let mut ops = Vec::new();
    loop {
        ops.extend(patch(c).await);
        if done(&ops) {
            return ops;
        }
    }
}

/// Every op that arrives within `within`.
async fn ops_within(c: &mut Conn, within: Duration) -> Vec<UiOp> {
    let end = tokio::time::Instant::now() + within;
    let mut out = Vec::new();
    loop {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match c.try_notification(left).await {
            Some(n) if n.method == method::UI_PATCH => {
                let p: UiPatchParams = serde_json::from_value(n.params).unwrap();
                out.extend(p.ops);
            }
            Some(_) => {}
            None => return out,
        }
    }
}

fn toast_texts(ops: &[UiOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|op| match op {
            UiOp::Toast { toast } => Some(toast.text.clone()),
            _ => None,
        })
        .collect()
}

fn has_upsert(ops: &[UiOp], id: &str) -> bool {
    ops.iter()
        .any(|op| matches!(op, UiOp::Upsert { panel } if panel.id == id))
}

fn has_remove(ops: &[UiOp], id: &str) -> bool {
    ops.iter()
        .any(|op| matches!(op, UiOp::Remove { id: removed } if removed == id))
}

async fn run_command(c: &mut Conn, session: &str, name: &str) {
    let params = CommandRunParams {
        session_id: session.into(),
        name: name.into(),
        args: String::new(),
    };
    let _: Value = ok(c
        .request(method::COMMAND_RUN, serde_json::to_value(params).unwrap())
        .await);
}

const PANEL_A: &str = r#"h7.ui.panel{ id = "a", region = "bottom", title = "A",
    widget = { type = "text", lines = { "hello" } } }"#;

#[tokio::test]
async fn panels_appear_for_every_window() {
    let server = Server::start(&[("p", PANEL_A)]).await;
    let (mut one, _) = server.window().await;
    let (mut two, _) = server.window().await;
    for c in [&mut one, &mut two] {
        let snapshot = attach(c).await;
        assert!(
            snapshot.panels.iter().any(|p| p.id == "p/a"),
            "{snapshot:?}"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn a_submit_runs_the_handler_and_its_toast_reaches_that_window() {
    let source = r#"h7.ui.panel{ id = "a", region = "bottom",
        widget = { type = "list", items = { { id = "x", text = "X" } } },
        on_submit = function(item, ctx) ctx.notify("picked " .. item) end }"#;
    let server = Server::start(&[("p", source)]).await;
    let (mut one, _) = server.window().await;
    let (mut two, _) = server.window().await;
    attach(&mut one).await;
    attach(&mut two).await;
    let answer = one
        .request(
            method::UI_EVENT,
            json!({"panel": "p/a", "event": {"kind": "submit", "item": "x"}}),
        )
        .await;
    let _: Value = ok(answer);
    let ops = ops_until(&mut one, |ops| !toast_texts(ops).is_empty()).await;
    assert_eq!(toast_texts(&ops), vec!["picked x".to_owned()]);
    assert!(
        toast_texts(&ops_within(&mut two, Duration::from_millis(300)).await).is_empty(),
        "the other window got the toast"
    );
    server.stop().await;
}

#[tokio::test]
async fn a_command_opens_an_overlay_on_its_window_only() {
    let source = r#"h7.command("pick", function(_, ctx)
        ctx.overlay{ id = "pick", widget = { type = "picker", items = { { id = "a", text = "A" } } },
            on_submit = function(item, c) c.switch_session(c.session) end }
    end)"#;
    let server = Server::start(&[("p", source)]).await;
    let (mut one, id1) = server.window().await;
    let (mut two, _) = server.window().await;
    let session = one.create(None).await;
    one.subscribe(&session).await;
    attach(&mut one).await;
    attach(&mut two).await;
    let overlay = format!("p/pick@{id1}");

    run_command(&mut one, &session, "pick").await;
    let ops = ops_until(&mut one, |ops| has_upsert(ops, &overlay)).await;
    assert!(has_upsert(&ops, &overlay));
    assert!(
        ops_within(&mut two, Duration::from_millis(300))
            .await
            .is_empty()
    );

    let answer = one
        .request(
            method::UI_EVENT,
            json!({"panel": overlay, "session_id": session,
                   "event": {"kind": "submit", "item": "a"}}),
        )
        .await;
    let _: Value = ok(answer);
    let ops = ops_until(&mut one, |ops| {
        has_remove(ops, &overlay)
            && ops.iter().any(
                |op| matches!(op, UiOp::SwitchSession { session_id } if *session_id == session),
            )
    })
    .await;
    assert!(has_remove(&ops, &overlay));
    server.stop().await;
}

#[tokio::test]
async fn the_same_overlay_in_two_windows_keeps_each_windows_handlers() {
    // Each open captures the window that opened it; a submit must run that window's handler.
    let source = r#"h7.command("pick", function(_, ctx)
        local opener = ctx.client
        ctx.overlay{ id = "pick", widget = { type = "picker", items = { { id = "a", text = "A" } } },
            on_submit = function(item, c) c.notify("opened by " .. opener .. ", sent by " .. c.client) end }
    end)"#;
    let server = Server::start(&[("p", source)]).await;
    let (mut one, id1) = server.window().await;
    let (mut two, id2) = server.window().await;
    let session = one.create(None).await;
    attach(&mut one).await;
    attach(&mut two).await;
    let (pick1, pick2) = (format!("p/pick@{id1}"), format!("p/pick@{id2}"));

    run_command(&mut one, &session, "pick").await;
    ops_until(&mut one, |ops| has_upsert(ops, &pick1)).await;
    run_command(&mut two, &session, "pick").await;
    ops_until(&mut two, |ops| has_upsert(ops, &pick2)).await;

    for (c, panel) in [(&mut one, &pick1), (&mut two, &pick2)] {
        let answer = c
            .request(
                method::UI_EVENT,
                json!({"panel": panel, "event": {"kind": "submit", "item": "a"}}),
            )
            .await;
        let _: Value = ok(answer);
    }
    let ops = ops_until(&mut one, |ops| !toast_texts(ops).is_empty()).await;
    assert_eq!(
        toast_texts(&ops),
        vec![format!("opened by {id1}, sent by {id1}")]
    );
    let ops = ops_until(&mut two, |ops| !toast_texts(ops).is_empty()).await;
    assert_eq!(
        toast_texts(&ops),
        vec![format!("opened by {id2}, sent by {id2}")]
    );
    server.stop().await;
}

#[tokio::test]
async fn a_window_without_ui_gets_no_overlay_and_no_toast() {
    let source = r#"h7.command("pick", function(_, ctx)
            ctx.overlay{ id = "pick", widget = { type = "picker", items = { { id = "a", text = "A" } } } }
        end)
        h7.command("say", function(_, ctx) ctx.notify("hi") end)"#;
    let server = Server::start(&[("p", source)]).await;
    // A window that said `ui` but never attached, and one that cannot show plugin UI at all.
    let (mut unattached, _) = server.window().await;
    let mut plain = Conn::open().await;
    plain.hello(&["commands"]).await;
    let session = unattached.create(None).await;
    for c in [&mut unattached, &mut plain] {
        for name in ["pick", "say"] {
            let params = CommandRunParams {
                session_id: session.clone(),
                name: name.into(),
                args: String::new(),
            };
            let (error_code, message) = err(c
                .request(method::COMMAND_RUN, serde_json::to_value(params).unwrap())
                .await);
            assert_eq!(error_code, code::PLUGIN_FAILED, "{message}");
            assert!(message.contains("ui.attach"), "{message}");
        }
    }
    // Nothing was kept for the window to find once it does attach.
    let snapshot = attach(&mut unattached).await;
    assert!(snapshot.panels.is_empty(), "{snapshot:?}");
    server.stop().await;
}

#[tokio::test]
async fn a_handler_error_is_shown_to_the_window() {
    let source = r#"h7.ui.panel{ id = "a", region = "bottom",
        widget = { type = "list", items = { { id = "x", text = "X" } } },
        on_submit = function() error("nope") end }"#;
    let server = Server::start(&[("p", source)]).await;
    let (mut one, _) = server.window().await;
    attach(&mut one).await;
    let answer = one
        .request(
            method::UI_EVENT,
            json!({"panel": "p/a", "event": {"kind": "submit", "item": "x"}}),
        )
        .await;
    let (error_code, _) = err(answer);
    assert_eq!(error_code, code::PLUGIN_FAILED);
    let ops = ops_until(&mut one, |ops| !toast_texts(ops).is_empty()).await;
    assert!(toast_texts(&ops)[0].contains("nope"), "{ops:?}");
    server.stop().await;
}

#[tokio::test]
async fn custom_events_are_formatted_by_their_plugin() {
    let source = r#"h7.ui.formatter("result", function(d) return { "n = " .. d.n } end)
        h7.command("emit", function(_, ctx) ctx.emit("result", { n = 3 }) end)"#;
    let server = Server::start(&[("p", source)]).await;
    let (mut one, _) = server.window().await;
    let session = one.create(None).await;
    one.subscribe(&session).await;
    run_command(&mut one, &session, "emit").await;
    let events = one
        .events_until(|e| matches!(e, AgentEvent::Custom { .. }))
        .await;
    match events.last().unwrap() {
        AgentEvent::Custom {
            plugin, name, view, ..
        } => {
            assert_eq!((plugin.as_str(), name.as_str()), ("p", "result"));
            let view = view.as_ref().expect("a view");
            assert_eq!(view.lines.len(), 1);
            assert_eq!(view.lines[0].text, "n = 3");
        }
        other => panic!("{other:?}"),
    }
    server.stop().await;
}

#[tokio::test]
async fn a_failed_plugin_takes_its_panels_with_it() {
    let source = format!(
        r#"{PANEL_A}
        h7.on("assistant_text", function() error("x") end)"#
    );
    let server = Server::start(&[("p", &source)]).await;
    let (mut one, _) = server.window().await;
    let session = one.create(None).await;
    one.subscribe(&session).await;
    attach(&mut one).await;
    // Each fake turn says three things; five faults stop the plugin.
    for _ in 0..3 {
        let _: Value = ok(one
            .request(
                method::SESSION_SEND,
                json!({"session_id": session, "text": "hi"}),
            )
            .await);
    }
    let ops = ops_until(&mut one, |ops| {
        has_remove(ops, "p/a") && !toast_texts(ops).is_empty()
    })
    .await;
    let toast = ops
        .iter()
        .find_map(|op| match op {
            UiOp::Toast { toast } => Some(toast.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(toast.plugin, "h7");
    assert!(
        toast.text.starts_with("plugin p stopped:"),
        "{}",
        toast.text
    );
    assert_eq!(toast.level, NoticeLevel::Warn);
    server.stop().await;
}

#[tokio::test]
async fn a_failed_reload_puts_the_old_panels_back_and_says_so() {
    let v1 = format!(
        "{PANEL_A}\nh7.ui.panel{{ id = \"b\", region = \"bottom\", title = \"B\", widget = {{ type = \"text\", lines = {{ \"b\" }} }} }}"
    );
    let server = Server::start(&[("p", &v1)]).await;
    let (mut one, _) = server.window().await;
    attach(&mut one).await;
    // The new version draws `a` again, differently, then fails.
    let broken = PANEL_A.replace("title = \"A\"", "title = \"half\"") + "\nerror(\"boom\")";
    place(&server.home, "p", &broken);
    let reply = one
        .request(method::PLUGIN_RELOAD, json!({"name": "p"}))
        .await;
    assert!(
        matches!(reply.outcome, h7_protocol::rpc::Outcome::Err(_)),
        "{reply:?}"
    );
    let ops = ops_until(&mut one, |ops| {
        toast_texts(ops)
            .iter()
            .any(|t| t.contains("running version stays"))
    })
    .await;
    assert!(
        toast_texts(&ops).iter().any(|t| t.contains("boom")),
        "{ops:?}"
    );
    let snapshot = attach(&mut one).await;
    let titles: Vec<_> = snapshot
        .panels
        .iter()
        .map(|p| (p.id.as_str(), p.title.as_str()))
        .collect();
    assert_eq!(titles, [("p/a", "A"), ("p/b", "B")], "{snapshot:?}");

    // A good version that draws only `a` replaces it, and `b` goes.
    place(
        &server.home,
        "p",
        &PANEL_A.replace("title = \"A\"", "title = \"two\""),
    );
    let _: Value = ok(one
        .request(method::PLUGIN_RELOAD, json!({"name": "p"}))
        .await);
    let ops = ops_until(&mut one, |ops| has_remove(ops, "p/b")).await;
    assert!(!has_remove(&ops, "p/a"), "{ops:?}");
    let snapshot = attach(&mut one).await;
    let titles: Vec<_> = snapshot
        .panels
        .iter()
        .map(|p| (p.id.as_str(), p.title.as_str()))
        .collect();
    assert_eq!(titles, [("p/a", "two")], "{snapshot:?}");
    server.stop().await;
}

#[tokio::test]
async fn reload_replaces_panels_and_disable_removes_them() {
    let v1 = PANEL_A.replace("title = \"A\"", "title = \"one\"");
    let server = Server::start(&[("p", &v1)]).await;
    let (mut one, _) = server.window().await;
    attach(&mut one).await;
    place(
        &server.home,
        "p",
        &PANEL_A.replace("title = \"A\"", "title = \"two\""),
    );
    let _: Value = ok(one
        .request(method::PLUGIN_RELOAD, json!({"name": "p"}))
        .await);
    let ops = ops_until(&mut one, |ops| {
        ops.iter().any(
            |op| matches!(op, UiOp::Upsert { panel } if panel.id == "p/a" && panel.title == "two"),
        )
    })
    .await;
    // The last word on p/a is an upsert, never a removal.
    let last = ops.iter().rev().find(|op| match op {
        UiOp::Upsert { panel } => panel.id == "p/a",
        UiOp::Remove { id } => id == "p/a",
        _ => false,
    });
    assert!(matches!(last, Some(UiOp::Upsert { .. })), "{ops:?}");

    let _: Value = ok(one
        .request(method::PLUGIN_DISABLE, json!({"name": "p"}))
        .await);
    let ops = ops_until(&mut one, |ops| has_remove(ops, "p/a")).await;
    assert!(toast_texts(&ops).is_empty());
    assert!(
        toast_texts(&ops_within(&mut one, Duration::from_millis(300)).await).is_empty(),
        "a disable is not a failure"
    );
    server.stop().await;
}
