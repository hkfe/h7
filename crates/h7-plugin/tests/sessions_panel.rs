#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The `sessions-panel` test plugin end to end: an in-process server with the fake backend and
//! the plugin manager, driven by raw connections. The plugin is a test fixture, copied into a
//! temporary home by the test (H7 ships none).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use h7_plugin::config::PluginsFile;
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_plugin::permissions::read_manifest;
use h7_protocol::PROTOCOL_VERSION;
use h7_protocol::codec::{MessageReader, write_message};
use h7_protocol::methods::{
    ClientInfo, ClientKind, HelloParams, HelloResult, SessionCreateResult, method,
};
use h7_protocol::plugin::{PluginListResult, PluginState};
use h7_protocol::rpc::{Message, Notification, Outcome, Request, Response};
use h7_protocol::test_support::TempHome;
use h7_protocol::transport::{Stream, connect};
use h7_protocol::ui::{ListItem, PanelSpec, Region, StyleToken, UiEventKind, UiOp, UiPatchParams};
use h7_protocol::ui::{LiveValue, UiSnapshot, Widget};
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::{Value, json};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/");
const PANEL: &str = "sessions-panel/sessions";

fn copy_fixture(home: &TempHome, name: &str) -> PathBuf {
    let dir = home.path().join("plugins").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    for part in ["init.luau", "plugin.toml"] {
        let from = PathBuf::from(format!("{FIXTURES}{name}/{part}"));
        if from.exists() {
            std::fs::copy(&from, dir.join(part)).unwrap();
        }
    }
    dir
}

/// Copies the named fixture plugins into the home and approves what each `plugin.toml` asks for.
fn install(home: &TempHome, names: &[&str]) {
    let options = ManagerOptions::from_home();
    let mut file = PluginsFile::default();
    for name in names {
        let dir = copy_fixture(home, name);
        if let Some(manifest) = read_manifest(&dir).unwrap() {
            file.approved
                .insert((*name).to_owned(), manifest.permissions);
        }
    }
    file.save(&options.plugins_file).unwrap();
}

/// Copies the fixture without approving what it asks for.
fn place_unapproved(home: &TempHome, name: &str) {
    copy_fixture(home, name);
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
        let id = self.next_id;
        self.next_id += 1;
        let msg = Message::Request(Request::new(id, method, params));
        write_message(&mut self.writer, &msg).await.unwrap();
        loop {
            if let Some(resp) = self.responses.remove(&id) {
                return resp;
            }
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

    async fn create(&mut self) -> String {
        let params = json!({"backend": "fake", "cwd": std::env::temp_dir()});
        let result: SessionCreateResult = ok(self.request(method::SESSION_CREATE, params).await);
        result.session_id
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

    /// Every op of the `ui.patch`es that arrive within `within`.
    async fn ops_within(&mut self, within: Duration) -> Vec<UiOp> {
        let end = tokio::time::Instant::now() + within;
        let mut out = Vec::new();
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            match self.try_notification(left).await {
                Some(n) if n.method == method::UI_PATCH => {
                    let p: UiPatchParams = serde_json::from_value(n.params).unwrap();
                    out.extend(p.ops);
                }
                Some(_) => {}
                None => return out,
            }
        }
    }

    /// Patches until the panel's list satisfies `done` (within `within`); the list seen last.
    async fn list_until(
        &mut self,
        within: Duration,
        done: impl Fn(&[ListItem]) -> bool,
    ) -> Vec<ListItem> {
        let end = tokio::time::Instant::now() + within;
        let mut last = Vec::new();
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            let Some(n) = self.try_notification(left).await else {
                panic!("the list never matched; last seen {last:?}");
            };
            if n.method != method::UI_PATCH {
                continue;
            }
            let p: UiPatchParams = serde_json::from_value(n.params).unwrap();
            for op in p.ops {
                if let UiOp::Upsert { panel } = op
                    && panel.id == PANEL
                    && let Widget::List { items, .. } = panel.widget
                {
                    last = items;
                }
            }
            if done(&last) {
                return last;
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

struct Server {
    task: Option<JoinHandle<()>>,
    // Last: the home outlives everything above.
    _home: TempHome,
}

/// Starts a server on `home` (already holding its plugins).
async fn serve(home: TempHome) -> Server {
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
        task: Some(task),
        _home: home,
    }
}

impl Server {
    async fn window(&self) -> Conn {
        let mut c = Conn::open().await;
        c.hello(&["commands", "ui"]).await;
        c
    }

    async fn stop(mut self) {
        let mut c = Conn::open().await;
        c.hello(&["commands"]).await;
        let _ = c.request(method::SERVER_SHUTDOWN, json!({})).await;
        if let Some(task) = self.task.take() {
            tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        }
    }
}

async fn attach(c: &mut Conn) -> UiSnapshot {
    ok(c.request(method::UI_ATTACH, json!({})).await)
}

fn find<'a>(snapshot: &'a UiSnapshot, id: &str) -> &'a PanelSpec {
    snapshot
        .panels
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("no panel {id}: {snapshot:?}"))
}

fn hint_of(items: &[ListItem], id: &str) -> Option<(String, StyleToken)> {
    let item = items.iter().find(|i| i.id == id)?;
    // A hint with pending approvals starts with a "! " span; the state is the last span.
    let span = item.hint.last()?;
    Some((span.text.clone(), span.style))
}

fn has_state(items: &[ListItem], id: &str, state: &str, style: StyleToken) -> bool {
    hint_of(items, id) == Some((state.to_owned(), style))
}

async fn started() -> Server {
    let home = TempHome::new();
    install(&home, &["sessions-panel"]);
    serve(home).await
}

#[tokio::test]
async fn the_sidebar_lists_sessions_and_follows_their_state() {
    let server = started().await;
    let mut window = server.window().await;
    let snapshot = attach(&mut window).await;
    let panel = find(&snapshot, PANEL);
    assert_eq!(panel.region, Region::Sidebar);
    assert_eq!(panel.title, "Sessions");
    assert_eq!(panel.width, Some(34));
    assert_eq!(panel.events, vec![UiEventKind::Submit]);
    match &panel.widget {
        Widget::List { items, empty } => {
            assert!(items.is_empty());
            assert_eq!(empty, "no sessions");
        }
        other => panic!("{other:?}"),
    }

    let a = window.create().await;
    let b = window.create().await;
    // A session with no first prompt is `starting` until its first turn ends.
    window
        .list_until(Duration::from_secs(2), |items| {
            has_state(items, &a, "starting", StyleToken::Warn)
                && has_state(items, &b, "starting", StyleToken::Warn)
        })
        .await;
    for id in [&a, &b] {
        let _: Value = ok(window
            .request(
                method::SESSION_SEND,
                json!({"session_id": id, "text": "hi"}),
            )
            .await);
    }
    window
        .list_until(Duration::from_secs(2), |items| {
            has_state(items, &a, "idle", StyleToken::Ok)
                && has_state(items, &b, "idle", StyleToken::Ok)
        })
        .await;

    // The fake's slow script waits 500 ms before it finishes the turn.
    let _: Value = ok(window
        .request(
            method::SESSION_SEND,
            json!({"session_id": a, "text": "slow"}),
        )
        .await);
    window
        .list_until(Duration::from_secs(2), |items| {
            has_state(items, &a, "running", StyleToken::Accent)
        })
        .await;
    window
        .list_until(Duration::from_secs(3), |items| {
            has_state(items, &a, "idle", StyleToken::Ok)
        })
        .await;
    server.stop().await;
}

#[tokio::test]
async fn an_unchanged_list_sends_no_patches() {
    let server = started().await;
    let mut window = server.window().await;
    attach(&mut window).await;
    let a = window.create().await;
    let _: Value = ok(window
        .request(method::SESSION_SEND, json!({"session_id": a, "text": "hi"}))
        .await);
    window
        .list_until(Duration::from_secs(3), |items| {
            has_state(items, &a, "idle", StyleToken::Ok)
        })
        .await;
    // Let any trailing patch land, then watch ten timer ticks.
    window.ops_within(Duration::from_millis(300)).await;
    let ops = window.ops_within(Duration::from_secs(1)).await;
    assert!(ops.is_empty(), "{ops:?}");
    server.stop().await;
}

#[tokio::test]
async fn enter_on_a_row_switches_that_window_only() {
    let server = started().await;
    let mut one = server.window().await;
    let mut two = server.window().await;
    attach(&mut one).await;
    attach(&mut two).await;
    let a = one.create().await;
    one.list_until(Duration::from_secs(2), |items| {
        items.iter().any(|i| i.id == a)
    })
    .await;
    two.ops_within(Duration::from_millis(300)).await;

    let answer = one
        .request(
            method::UI_EVENT,
            json!({"panel": PANEL, "event": {"kind": "submit", "item": a}}),
        )
        .await;
    let _: Value = ok(answer);
    let ops = one.ops_within(Duration::from_millis(500)).await;
    let switches: Vec<&UiOp> = ops
        .iter()
        .filter(|op| matches!(op, UiOp::SwitchSession { .. }))
        .collect();
    assert!(
        matches!(switches.as_slice(), [UiOp::SwitchSession { session_id }] if *session_id == a),
        "{ops:?}"
    );
    let other = two.ops_within(Duration::from_millis(300)).await;
    assert!(
        !other
            .iter()
            .any(|op| matches!(op, UiOp::SwitchSession { .. })),
        "{other:?}"
    );
    server.stop().await;
}

#[tokio::test]
async fn without_its_grant_the_panel_is_not_shown() {
    let home = TempHome::new();
    place_unapproved(&home, "sessions-panel");
    let server = serve(home).await;
    let mut window = server.window().await;
    let list: PluginListResult = ok(window.request(method::PLUGIN_LIST, json!({})).await);
    let info = list
        .plugins
        .iter()
        .find(|p| p.name == "sessions-panel")
        .expect("listed");
    assert_eq!(info.state, PluginState::NeedsApproval);
    let snapshot = attach(&mut window).await;
    assert!(snapshot.panels.is_empty(), "{snapshot:?}");
    server.stop().await;
}

#[tokio::test]
async fn the_chrome_fixture_fills_the_bars_and_picks_inline() {
    let home = TempHome::new();
    install(&home, &["chrome"]);
    let server = serve(home).await;
    let mut window = Conn::open().await;
    let hello = window.hello(&["commands", "ui"]).await;
    assert!(hello.capabilities.contains(&"ui_chrome".to_owned()));
    let snapshot = attach(&mut window).await;
    let header = find(&snapshot, "chrome/header");
    assert_eq!((header.region, header.order), (Region::Header, 10));
    let Widget::Bar { segments } = &header.widget else {
        panic!("{:?}", header.widget)
    };
    assert_eq!(segments[0].text, " h7.dev ");
    assert_eq!(segments[2].value, Some(LiveValue::Model));
    assert_eq!(
        find(&snapshot, "chrome/statusline").region,
        Region::Statusline
    );

    let session = window.create().await;
    let _: Value = ok(window
        .request(
            method::COMMAND_RUN,
            json!({"session_id": session, "name": "colour"}),
        )
        .await);
    let pick = format!("chrome/pick@{}", hello.client_id);
    let ops = window.ops_within(Duration::from_millis(500)).await;
    let opened = ops.iter().find_map(|op| match op {
        UiOp::Upsert { panel } if panel.id == pick => Some(panel.clone()),
        _ => None,
    });
    let opened = opened.unwrap_or_else(|| panic!("no picker: {ops:?}"));
    assert_eq!(opened.region, Region::Inline);
    assert_eq!(opened.client, Some(hello.client_id));

    let _: Value = ok(window
        .request(
            method::UI_EVENT,
            json!({"panel": pick, "session_id": session, "event": {"kind": "submit", "item": "2"}}),
        )
        .await);
    let ops = window.ops_within(Duration::from_millis(500)).await;
    assert!(
        ops.iter()
            .any(|op| matches!(op, UiOp::Remove { id } if *id == pick)),
        "the answer closes it: {ops:?}"
    );
    assert!(
        ops.iter().any(|op| matches!(op, UiOp::Upsert { panel }
            if panel.id == "chrome/header"
                && matches!(&panel.widget, Widget::Bar { segments }
                    if segments[0].fg.as_deref() == Some("#5f87ff")))),
        "the value comes back to on_pick: {ops:?}"
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, UiOp::Toast { toast } if toast.text == "header is #5f87ff")),
        "{ops:?}"
    );
    server.stop().await;
}
