//! The plugin manager inside a real (in-process) server with the fake
//! backend, driven by `h7_client::Client`. Each test writes plugin
//! directories into a `TempHome` before the server starts.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_client::{Client, ClientError, ConnectOptions};
use h7_plugin::manager::{ManagerOptions, PluginManager};
use h7_protocol::event::{AgentEvent, NoticeLevel};
use h7_protocol::methods::{
    ClientKind, Empty, SessionApproveParams, SessionCreateParams, SessionCreateResult,
    SessionEventParams, SessionSendParams, SessionSendResult, SessionSubscribeParams,
    SessionSubscribeResult, capability, method,
};
use h7_protocol::plugin::{
    CommandListResult, CommandRunParams, PermissionSet, PluginApprovalNeededParams,
    PluginApproveParams, PluginInfo, PluginListResult, PluginNameParams, PluginReloadParams,
    PluginState, StatusUpdatedParams, ToolCallResult, ToolListResult,
};
use h7_protocol::rpc::{Notification, code};
use h7_protocol::test_support::TempHome;
use h7_server::plugins::PluginHost;
use h7_server::{ServerConfig, run};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

fn place(home: &TempHome, name: &str, source: &str) {
    let dir = home.path().join("plugins").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("init.luau"), source).unwrap();
}

fn place_with_manifest(home: &TempHome, name: &str, manifest: &str, source: &str) {
    place(home, name, source);
    let dir = home.path().join("plugins").join(name);
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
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
    /// Every notification that is neither a session event nor a status update.
    others: Vec<Notification>,
}

async fn serve() -> Harness {
    serve_with(&[capability::COMMANDS]).await
}

async fn serve_with(capabilities: &[&str]) -> Harness {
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
            capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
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
        others: Vec::new(),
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
            _ => self.others.push(notification),
        }
    }

    /// Reads notifications until `done` holds. Fails when nothing arrives for `WAIT`: a turn of
    /// thousands of events on a loaded machine may take longer than that in all, but it never
    /// stalls.
    async fn until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        while !done(self) {
            match tokio::time::timeout(WAIT, self.notifications.recv()).await {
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

    async fn approve_plugin(
        &self,
        name: &str,
        permissions: PermissionSet,
        approved: bool,
    ) -> Result<PluginInfo, ClientError> {
        self.client
            .request(
                method::PLUGIN_APPROVE,
                PluginApproveParams {
                    name: name.into(),
                    permissions,
                    approved,
                },
            )
            .await
    }

    fn approvals_needed(&self) -> Vec<PluginApprovalNeededParams> {
        self.others
            .iter()
            .filter(|n| n.method == method::PLUGIN_APPROVAL_NEEDED)
            .map(|n| serde_json::from_value(n.params.clone()).unwrap())
            .collect()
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

const APPEND_A: &str =
    r#"h7.on("assistant_text", function(e) e.text = e.text .. "a" return e end)"#;
const APPEND_B: &str =
    r#"h7.on("assistant_text", function(e) e.text = e.text .. "b" return e end)"#;

#[tokio::test]
async fn plugins_load_in_name_order_and_change_events() {
    let home = TempHome::new();
    place(&home, "b", APPEND_B);
    place(&home, "a", APPEND_A);
    let mut h = serve().await;
    let events = h.turn("x").await;
    assert_eq!(Harness::last_text(&events), "echo: xab");
    let list = h.list().await;
    assert_eq!(
        list.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(list.iter().all(|i| i.state == PluginState::Loaded));
    h.finish().await;
}

#[tokio::test]
async fn a_dropped_event_is_not_recorded() {
    let home = TempHome::new();
    // The fake backend emits no `raw`; its `usage` stands in.
    place(&home, "p", r#"h7.on("usage", function() return false end)"#);
    let mut h = serve().await;
    let events = h.turn("x").await;
    assert!(
        !events.iter().any(|e| matches!(e, AgentEvent::Usage { .. })),
        "{events:?}"
    );
    assert_eq!(Harness::last_text(&events), "echo: x");
    h.finish().await;
}

#[tokio::test]
async fn a_hook_can_approve_a_request() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("approval_requested", function(e, ctx)
               if e.kind == "read" then ctx.approve(e.id, true) end
           end)"#,
    );
    let mut h = serve().await;
    let events = h.turn("ask read").await;
    assert_eq!(Harness::last_text(&events), "approved");

    h.send("ask shell").await;
    h.until("the shell request", |h| {
        h.events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
            .count()
            == 2
    })
    .await;
    h.settle(Duration::from_millis(300)).await;
    assert_eq!(h.ends(), 1, "the shell request waits for a client answer");
    h.approve("k1", true).await;
    h.until("the end", |h| h.ends() == 2).await;
    assert_eq!(Harness::last_text(&h.events()), "approved");
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_can_rewrite_the_message_and_the_answer() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("user_message", function(e)
               if e.text == "secret" then e.text = "***" end
               return e
           end)
           h7.on("approval_resolved", function(e) e.approved = false return e end)"#,
    );
    let mut h = serve().await;
    let events = h.turn("secret").await;
    assert_eq!(Harness::last_text(&events), "echo: ***");

    h.send("approve").await;
    h.until("the request", |h| {
        h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
    })
    .await;
    h.approve("a1", true).await;
    h.until("the end", |h| h.ends() == 2).await;
    assert_eq!(Harness::last_text(&h.events()), "denied");
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_cannot_turn_a_deny_into_an_allow() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("approval_resolved", function(e) e.approved = true return e end)"#,
    );
    let mut h = serve().await;
    h.send("approve").await;
    h.until("the request", |h| {
        h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
    })
    .await;
    h.approve("a1", false).await;
    h.until("the end", |h| h.ends() == 1).await;
    assert!(h.events().contains(&AgentEvent::ApprovalResolved {
        id: "a1".into(),
        approved: false
    }));
    assert_eq!(Harness::last_text(&h.events()), "denied");
    h.finish().await;
}

#[tokio::test]
async fn list_reports_every_state() {
    let home = TempHome::new();
    place(
        &home,
        "good",
        r#"h7.command("hi", function() end)
           h7.tool({ name = "t", description = "t", input_schema = { type = "object" } },
                   function() return "" end)
           h7.status(function() return "s" end)"#,
    );
    place(&home, "broken", r#"error("kaput")"#);
    place(&home, "off", "");
    place(&home, "Bad-Name", "");
    std::fs::write(home.path().join("plugins.json"), r#"{"disabled":["off"]}"#).unwrap();
    let h = serve().await;
    let list = h.list().await;
    assert_eq!(
        list.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
        ["broken", "good", "off"]
    );
    assert_eq!(list[0].state, PluginState::Failed);
    assert!(list[0].detail.as_deref().unwrap().contains("kaput"));
    assert_eq!(list[1].state, PluginState::Loaded);
    assert_eq!(
        (list[1].commands.clone(), list[1].tools.clone()),
        (vec!["hi".to_owned()], vec!["t".to_owned()])
    );
    assert!(list[1].status);
    assert_eq!(list[2].state, PluginState::Disabled);
    h.finish().await;
}

#[tokio::test]
async fn a_key_is_held_by_the_first_plugin_and_bad_completions_are_empty() {
    let home = TempHome::new();
    place(
        &home,
        "a",
        r#"h7.key("ctrl+r", "one")
           h7.command("cmd", { args = {
               { name = "boom", complete = function() error("no") end },
               { name = "wrong", complete = function() return 5 end },
               { name = "good", optional = true, complete = function() return { "xb", "xa", "y" } end },
           } }, function() end)"#,
    );
    place(
        &home,
        "b",
        r#"h7.key("ctrl+r", "two") h7.key("alt+x", "two")"#,
    );
    let h = serve().await;
    let list: CommandListResult = h
        .client
        .request(method::COMMAND_LIST, json!({}))
        .await
        .unwrap();
    let held: Vec<(&str, &str)> = list
        .keys
        .iter()
        .map(|k| (k.key.as_str(), k.plugin.as_str()))
        .collect();
    assert_eq!(held, [("ctrl+r", "a"), ("alt+x", "b")]);
    let b = h.info("b").await.unwrap();
    assert_eq!(b.detail.as_deref(), Some("key ctrl+r is held by a"));
    let ask = |args: &'static str| {
        let h = &h;
        async move {
            let result: h7_protocol::plugin::CommandCompleteResult = h
                .client
                .request(
                    method::COMMAND_COMPLETE,
                    h7_protocol::plugin::CommandCompleteParams {
                        session_id: h.session.clone(),
                        name: "cmd".into(),
                        args: args.into(),
                    },
                )
                .await
                .unwrap();
            result.candidates
        }
    };
    // A raise and a bad return give nothing, and are no fault: the plugin goes on.
    for _ in 0..7 {
        assert!(ask("").await.is_empty());
        assert!(ask("a ").await.is_empty());
    }
    assert_eq!(ask("a b x").await, ["xa", "xb"]);
    assert_eq!(h.info("a").await.unwrap().state, PluginState::Loaded);
    h.finish().await;
}

#[tokio::test]
async fn commands_and_tools_through_the_server() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.command({ name = "hello", description = "greets" },
                       function(args, ctx) ctx.notice("hello " .. args) end)
           h7.tool({ name = "echo", description = "echoes", input_schema = { type = "object" } },
                   function(input) return input.text end)"#,
    );
    place(
        &home,
        "q",
        r#"h7.command("hello", function() end)
           h7.tool({ name = "echo", description = "other", input_schema = { type = "object" } },
                   function() return "wrong" end)"#,
    );
    let mut h = serve().await;
    let commands: CommandListResult = h
        .client
        .request(method::COMMAND_LIST, json!({}))
        .await
        .unwrap();
    // The built-ins come first, then the plugins' commands.
    assert_eq!(commands.commands.len(), 4);
    assert_eq!(commands.commands[3].name, "hello");
    assert_eq!(commands.commands[3].plugin, "p");
    let q = h.info("q").await.unwrap();
    assert_eq!(q.state, PluginState::Loaded);
    assert!(q.commands.is_empty() && q.tools.is_empty());
    let detail = q.detail.unwrap();
    assert!(detail.contains("command /hello is held by p"), "{detail}");
    assert!(detail.contains("tool echo is held by p"), "{detail}");

    let _: Empty = h
        .client
        .request(
            method::COMMAND_RUN,
            CommandRunParams {
                session_id: h.session.clone(),
                name: "hello".into(),
                args: "x".into(),
            },
        )
        .await
        .unwrap();
    h.until("the notice", |h| {
        h.events().contains(&AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "[p] hello x".into(),
        })
    })
    .await;
    let unknown: Result<Empty, _> = h
        .client
        .request(
            method::COMMAND_RUN,
            CommandRunParams {
                session_id: h.session.clone(),
                name: "nope".into(),
                args: String::new(),
            },
        )
        .await;
    assert_eq!(rpc_code(&unknown.unwrap_err()), code::UNKNOWN_COMMAND);

    let tools: ToolListResult = h
        .client
        .request(method::TOOL_LIST, json!({}))
        .await
        .unwrap();
    // AgentTunnel's built-in `h7_*` tools come first, then the plugin's.
    let plugin_tools: Vec<_> = tools
        .tools
        .iter()
        .filter(|t| !t.name.starts_with("h7_"))
        .collect();
    assert_eq!(plugin_tools.len(), 1);
    assert_eq!(plugin_tools[0].description, "echoes");
    // Straight to the host: a `tool.call` needs the bridge token of a
    // session, which only the bridge the agent starts is given.
    let called: ToolCallResult = h
        .manager
        .call_tool(Some(&h.session), "echo", json!({"text": "direct"}))
        .await;
    assert_eq!(
        called,
        ToolCallResult {
            text: "direct".into(),
            is_error: false
        }
    );
    let missing: ToolCallResult = h
        .manager
        .call_tool(Some(&h.session), "nope", json!({}))
        .await;
    assert_eq!(
        missing,
        ToolCallResult {
            text: "unknown tool: nope".into(),
            is_error: true
        }
    );

    // Through the agent: the fake makes the call an MCP-capable agent would.
    h.send(r#"call echo {"text":"hi"}"#).await;
    h.until("the tool approval", |h| {
        h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
    })
    .await;
    h.approve("c1", true).await;
    h.until("the end", |h| h.ends() == 1).await;
    assert_eq!(Harness::last_text(&h.events()), "tool: hi");
    h.finish().await;
}

#[tokio::test]
async fn a_command_can_send_to_its_session() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.command("again", function(args, ctx) ctx.send("again") end)"#,
    );
    let mut h = serve().await;
    let _: Empty = h
        .client
        .request(
            method::COMMAND_RUN,
            CommandRunParams {
                session_id: h.session.clone(),
                name: "again".into(),
                args: String::new(),
            },
        )
        .await
        .unwrap();
    h.until("the second turn", |h| h.ends() == 1).await;
    assert_eq!(Harness::last_text(&h.events()), "echo: again");
    h.finish().await;
}

#[tokio::test]
async fn status_segments_reach_the_client() {
    let home = TempHome::new();
    place(&home, "p", "h7.status(function(ctx) return ctx.state end)");
    let mut h = serve().await;
    h.turn("x").await;
    h.until("an idle segment", |h| {
        h.statuses.iter().any(|s| {
            s.segments
                .iter()
                .any(|g| g.plugin == "p" && g.text == "idle")
        })
    })
    .await;
    h.finish().await;
}

const BAD_HOOK: &str = r#"h7.on("assistant_text", function() while true do end end)"#;
const BANG: &str = r#"h7.on("assistant_text", function(e) e.text = e.text .. "!" return e end)"#;

/// The longest time between two consecutive whole or partial texts of `events`' arrival.
fn longest_gap(h: &Harness, from: usize) -> Duration {
    let times: Vec<Instant> = h.log[from..]
        .iter()
        .filter(|(_, e, _)| matches!(e, AgentEvent::AssistantText { .. }))
        .map(|(_, _, t)| *t)
        .collect();
    times
        .windows(2)
        .map(|w| w[1] - w[0])
        .max()
        .unwrap_or_default()
}

/// Runs turns until plugin `name` is disabled by its faults. Each of its hooks that starts and
/// overruns is a fault; one still queued behind the stuck one at its deadline is skipped without
/// a fault, so how many turns that takes depends on timing.
async fn turns_until_failed(h: &mut Harness, name: &str) -> PluginInfo {
    let deadline = Instant::now() + WAIT;
    loop {
        let info = h.info(name).await.unwrap();
        if info.state == PluginState::Failed {
            return info;
        }
        assert!(Instant::now() < deadline, "{name} never failed: {info:?}");
        h.turn("more").await;
    }
}

#[tokio::test]
async fn a_faulty_plugin_is_stopped_without_disturbing_the_session() {
    let home = TempHome::new();
    place(&home, "bad", BAD_HOOK);
    place(&home, "good", BANG);
    let mut h = serve().await;

    let start = h.log.len();
    let events = h.turn("x").await;
    assert_eq!(Harness::last_text(&events), "echo: x!");
    let gap = longest_gap(&h, start);
    assert!(gap < Duration::from_millis(150), "{gap:?} between texts");

    let info = turns_until_failed(&mut h, "bad").await;
    assert!(
        info.detail
            .as_deref()
            .unwrap()
            .contains("disabled after 5 faults"),
        "{info:?}"
    );

    let start = h.log.len();
    let events = h.turn("z").await;
    assert_eq!(Harness::last_text(&events), "echo: z!");
    let texts = h.log[start..]
        .iter()
        .filter(|(_, e, _)| matches!(e, AgentEvent::AssistantText { .. }))
        .count();
    let gap = longest_gap(&h, start);
    assert!(
        gap < Duration::from_millis(50),
        "{gap:?} between {texts} texts"
    );
    assert!(
        !h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::SessionExited { .. })),
        "the session never exited"
    );
    h.finish().await;
}

#[tokio::test]
async fn reload_picks_up_changes() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "1" return e end)"#,
    );
    let mut h = serve().await;
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x1");

    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "2" return e end)"#,
    );
    let reloaded = h.reload(Some("p")).await.unwrap();
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].state, PluginState::Loaded);
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2");

    // A new directory appears, a removed one disappears, after a full reload.
    place(
        &home,
        "q",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "q" return e end)"#,
    );
    assert!(h.info("q").await.is_none());
    h.reload(None).await.unwrap();
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2q");
    std::fs::remove_dir_all(home.path().join("plugins").join("p")).unwrap();
    h.reload(None).await.unwrap();
    assert!(h.info("p").await.is_none());
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: xq");
    h.finish().await;
}

#[tokio::test]
async fn a_reload_that_fails_keeps_the_running_version() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "1" return e end)"#,
    );
    let mut h = serve().await;
    place(&home, "p", "this is not luau");
    let error = h.reload(Some("p")).await.unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_FAILED);
    assert!(error.to_string().contains("init.luau:1"), "{error}");
    let info = h.info("p").await.unwrap();
    assert_eq!(info.state, PluginState::Loaded);
    let detail = info.detail.unwrap();
    assert!(
        detail.contains("running version stays") && detail.contains("init.luau:1"),
        "{detail}"
    );
    // The old hook still runs.
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x1");

    // An init.luau that raises keeps it too.
    place(&home, "p", r#"error("not yet")"#);
    let error = h.reload(Some("p")).await.unwrap_err();
    assert!(error.to_string().contains("not yet"), "{error}");
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x1");

    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "2" return e end)"#,
    );
    h.reload(Some("p")).await.unwrap();
    let info = h.info("p").await.unwrap();
    assert_eq!(info.state, PluginState::Loaded);
    assert_eq!(info.detail, None);
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2");
    h.finish().await;
}

/// The watcher's reload path, fed a batch of changed paths by hand (the
/// OS events and the debounce are tested in `h7_server::file_watch`).
#[tokio::test]
async fn a_changed_file_reloads_only_its_plugin_and_keeps_sessions() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "1" return e end)"#,
    );
    place(
        &home,
        "q",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "q" return e end)"#,
    );
    let mut h = serve().await;
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x1q");
    let host: Arc<dyn PluginHost> = h.manager.clone();
    let plugins = home.path().join("plugins");

    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "2" return e end)"#,
    );
    let batch = BTreeSet::from([
        plugins.join("p").join("init.luau"),
        plugins.join("q").join("notes.json"),
    ]);
    let outcome = h7_server::file_watch::reload_touched(&host, None, &plugins, &batch).await;
    assert_eq!(outcome.len(), 1, "only p's code changed");
    assert!(outcome[0].1.is_ok());
    // Same session, new hook.
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2q");

    place(&home, "p", "not luau (");
    let outcome = h7_server::file_watch::reload_touched(&host, None, &plugins, &batch).await;
    assert!(outcome[0].1.is_err());
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2q");
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_that_never_loaded_still_fails_on_a_bad_reload() {
    let home = TempHome::new();
    place(&home, "p", "this is not luau");
    let mut h = serve().await;
    assert_eq!(h.info("p").await.unwrap().state, PluginState::Failed);
    let error = h.reload(Some("p")).await.unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_FAILED);
    assert_eq!(h.info("p").await.unwrap().state, PluginState::Failed);
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x");
    h.finish().await;
}

#[tokio::test]
async fn reload_revives_a_failed_plugin() {
    let home = TempHome::new();
    place(&home, "p", BAD_HOOK);
    let mut h = serve().await;
    let info = turns_until_failed(&mut h, "p").await;
    assert!(info.detail.unwrap().contains("disabled after 5 faults"));

    place(&home, "p", BANG);
    h.reload(Some("p")).await.unwrap();
    assert_eq!(h.info("p").await.unwrap().state, PluginState::Loaded);
    assert_eq!(Harness::last_text(&h.turn("z").await), "echo: z!");
    h.finish().await;
}

#[tokio::test]
async fn disable_and_enable() {
    let home = TempHome::new();
    place(&home, "p", BANG);
    let mut h = serve().await;
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x!");

    let info = h.named(method::PLUGIN_DISABLE, "p").await.unwrap();
    assert_eq!(info.state, PluginState::Disabled);
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join("plugins.json")).unwrap()).unwrap();
    assert_eq!(file, json!({"disabled": ["p"]}));
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x");
    let error = h.named(method::PLUGIN_DISABLE, "nope").await.unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_NOT_FOUND);
    h.finish().await;

    let mut h = serve().await;
    assert_eq!(h.info("p").await.unwrap().state, PluginState::Disabled);
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x");
    let info = h.named(method::PLUGIN_ENABLE, "p").await.unwrap();
    assert_eq!(info.state, PluginState::Loaded);
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x!");
    let error = h.named(method::PLUGIN_ENABLE, "nope").await.unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_NOT_FOUND);
    h.finish().await;
}

#[tokio::test]
async fn events_flow_during_a_reload() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "1" return e end)"#,
    );
    let mut h = serve().await;
    place(
        &home,
        "p",
        r#"h7.sleep(1000)
           h7.on("assistant_text", function(e) e.text = e.text .. "2" return e end)"#,
    );
    let reload = h.client.start_request::<_, PluginListResult>(
        method::PLUGIN_RELOAD,
        PluginReloadParams {
            name: Some("p".into()),
            force: false,
        },
    );
    tokio::pin!(reload);
    let start = h.log.len();
    let events = h.turn("drip 200").await;
    // The new version sleeps 1 s while it loads (half its load budget); the reload's answer still being on its way
    // when the whole turn has arrived means the events did not wait for it. Asked, not timed.
    assert!(
        futures_util::FutureExt::now_or_never(reload.as_mut()).is_none(),
        "the turn ended before the reload did"
    );
    reload.await.unwrap();

    let texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 200);
    for (i, text) in texts.iter().enumerate() {
        let line = format!("line {}", i + 1);
        assert!(
            text == &format!("{line}1") || text == &format!("{line}2"),
            "{text}"
        );
    }
    let seqs: Vec<u64> = h.log[start..].iter().map(|(s, _, _)| *s).collect();
    assert!(
        seqs.windows(2).all(|w| w[1] == w[0] + 1),
        "seqs are consecutive: {seqs:?}"
    );
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2");
    h.finish().await;
}

#[tokio::test]
async fn no_plugins_dir_is_fine() {
    let _home = TempHome::new();
    let mut h = serve().await;
    assert!(h.list().await.is_empty());
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x");
    h.finish().await;
}

#[tokio::test]
async fn a_spinning_plugin_does_not_delay_shutdown() {
    let home = TempHome::new();
    place(
        &home,
        "spin",
        r#"h7.on("*", function() while true do end end)"#,
    );
    let mut h = serve().await;
    h.turn("x").await;
    let started = Instant::now();
    let _: Result<Empty, _> = h.client.request(method::SERVER_SHUTDOWN, json!({})).await;
    let server = h.server.take().unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("the server stops within 3 s")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn twenty_plugins_one_interested() {
    let home = TempHome::new();
    for i in 0..20 {
        let source = if i == 7 { BANG } else { "-- nothing to hook" };
        place(&home, &format!("p{i:02}"), source);
    }
    let mut h = serve().await;
    assert_eq!(h.list().await.len(), 20);
    let events = h.turn("burst 2000").await;
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::AssistantText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 2000);
    for (i, text) in texts.iter().enumerate() {
        assert_eq!(*text, format!("line {}!", i + 1));
    }
    let seqs: Vec<u64> = h.log.iter().map(|(s, _, _)| *s).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
    for (name, queued) in h.manager.queued_jobs() {
        if name == "p07" {
            assert!(queued >= 2000, "{name}: {queued}");
        } else {
            assert_eq!(queued, 0, "{name} was woken");
        }
    }
    h.finish().await;
}

#[tokio::test]
async fn twenty_reloads_during_a_turn() {
    let home = TempHome::new();
    place(&home, "p", BANG);
    let mut h = serve().await;
    let start = h.log.len();
    h.send("drip 2000").await;
    for _ in 0..20 {
        h.reload(Some("p")).await.unwrap();
    }
    h.until("the end of the turn", |h| h.ends() == 1).await;
    let texts: Vec<String> = h.log[start..]
        .iter()
        .filter_map(|(_, e, _)| match e {
            AgentEvent::AssistantText { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 2000, "none is lost");
    for (i, text) in texts.iter().enumerate() {
        let line = format!("line {}", i + 1);
        assert!(text == &line || text == &format!("{line}!"), "{text}");
    }
    let seqs: Vec<u64> = h.log.iter().map(|(s, _, _)| *s).collect();
    assert!(
        seqs.iter().copied().eq(1..=seqs.len() as u64),
        "seqs are 1..=N: {seqs:?}"
    );
    h.finish().await;
}

const APPROVING: &[&str] = &[capability::COMMANDS, capability::PLUGIN_APPROVALS];

const G_SOURCE: &str = r#"
    h7.command({ name = "g", description = "git thing" }, function() end)
    h7.on("assistant_text", function(e) e.text = e.text .. "g" return e end)
"#;

fn exec(programs: &[&str]) -> PermissionSet {
    PermissionSet {
        exec: programs.iter().map(|p| (*p).to_owned()).collect(),
        ..Default::default()
    }
}

async fn command_names(h: &Harness) -> Vec<String> {
    let list: CommandListResult = h
        .client
        .request(method::COMMAND_LIST, json!({}))
        .await
        .unwrap();
    list.commands.into_iter().map(|c| c.name).collect()
}

#[tokio::test]
async fn a_plugin_with_permissions_waits_for_approval() {
    let home = TempHome::new();
    place_with_manifest(&home, "g", "[permissions]\nexec = [\"git\"]\n", G_SOURCE);
    let mut h = serve_with(APPROVING).await;
    h.until("approval needed", |h| {
        h.others
            .iter()
            .any(|n| n.method == method::PLUGIN_APPROVAL_NEEDED)
    })
    .await;
    let asked = h.approvals_needed();
    assert_eq!(asked[0].plugin.name, "g");
    assert_eq!(asked[0].plugin.state, PluginState::NeedsApproval);
    assert_eq!(asked[0].plugin.permissions, Some(exec(&["git"])));
    assert!(!command_names(&h).await.contains(&"g".to_owned()));
    let events = h.turn("x").await;
    assert_eq!(Harness::last_text(&events), "echo: x", "nothing of g runs");

    let info = h.approve_plugin("g", exec(&["git"]), true).await.unwrap();
    assert_eq!(info.state, PluginState::Loaded);
    assert!(command_names(&h).await.contains(&"g".to_owned()));
    let events = h.turn("y").await;
    assert_eq!(Harness::last_text(&events), "echo: yg");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join("plugins.json")).unwrap()).unwrap();
    assert_eq!(saved["approved"]["g"]["exec"], json!(["git"]));
    h.finish().await;

    // A second server on the same home loads it without asking.
    let mut h = serve_with(APPROVING).await;
    assert_eq!(h.info("g").await.unwrap().state, PluginState::Loaded);
    h.settle(Duration::from_millis(200)).await;
    assert!(h.approvals_needed().is_empty());
    h.finish().await;
}

#[tokio::test]
async fn a_changed_manifest_asks_again() {
    let home = TempHome::new();
    place_with_manifest(&home, "g", "[permissions]\nexec = [\"git\"]\n", G_SOURCE);
    let mut h = serve_with(APPROVING).await;
    h.until("approval needed", |h| !h.approvals_needed().is_empty())
        .await;
    h.approve_plugin("g", exec(&["git"]), true).await.unwrap();
    let events = h.turn("a").await;
    assert_eq!(Harness::last_text(&events), "echo: ag");

    let manifest = home.path().join("plugins").join("g").join("plugin.toml");
    std::fs::write(&manifest, "[permissions]\nexec = [\"git\", \"make\"]\n").unwrap();
    let before = h.approvals_needed().len();
    let reloaded = h.reload(Some("g")).await.unwrap();
    assert_eq!(reloaded[0].state, PluginState::NeedsApproval);
    assert_eq!(reloaded[0].permissions, Some(exec(&["git", "make"])));
    h.until("a second ask", |h| h.approvals_needed().len() > before)
        .await;
    let events = h.turn("b").await;
    assert_eq!(
        Harness::last_text(&events),
        "echo: b",
        "the old grant is not used"
    );
    // Even a narrower set is asked again.
    std::fs::write(&manifest, "[permissions]\nexec = []\nsessions = \"read\"\n").unwrap();
    let reloaded = h.reload(Some("g")).await.unwrap();
    assert_eq!(reloaded[0].state, PluginState::NeedsApproval);
    h.finish().await;
}

#[tokio::test]
async fn a_stale_approval_is_refused() {
    let home = TempHome::new();
    place_with_manifest(
        &home,
        "g",
        "[permissions]\nexec = [\"git\", \"make\"]\n",
        G_SOURCE,
    );
    let h = serve_with(APPROVING).await;
    let error = h
        .approve_plugin("g", exec(&["git"]), true)
        .await
        .unwrap_err();
    assert_eq!(rpc_code(&error), code::APPROVAL_STALE);
    assert_eq!(h.info("g").await.unwrap().state, PluginState::NeedsApproval);
    let error = h
        .approve_plugin("nope", exec(&["git"]), true)
        .await
        .unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_NOT_FOUND);
    // The order and repeats of a set do not matter.
    let info = h
        .approve_plugin("g", exec(&["make", "git", "git"]), true)
        .await
        .unwrap();
    assert_eq!(info.state, PluginState::Loaded);
    h.finish().await;
}

#[tokio::test]
async fn denying_disables() {
    let home = TempHome::new();
    place_with_manifest(&home, "g", "[permissions]\nexec = [\"git\"]\n", G_SOURCE);
    let h = serve_with(APPROVING).await;
    h.approve_plugin("g", exec(&["git"]), true).await.unwrap();
    let info = h.approve_plugin("g", exec(&["git"]), false).await.unwrap();
    assert_eq!(info.state, PluginState::Disabled);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join("plugins.json")).unwrap()).unwrap();
    assert_eq!(saved["disabled"], json!(["g"]));
    assert!(saved.get("approved").is_none(), "{saved}");
    let info = h.named(method::PLUGIN_ENABLE, "g").await.unwrap();
    assert_eq!(info.state, PluginState::NeedsApproval, "asked again");
    h.finish().await;
}

#[tokio::test]
async fn a_broken_manifest_fails_the_plugin() {
    let home = TempHome::new();
    place_with_manifest(&home, "g", "[permissions]\nnetwork = true\n", G_SOURCE);
    let h = serve_with(APPROVING).await;
    let info = h.info("g").await.unwrap();
    assert_eq!(info.state, PluginState::Failed);
    assert!(info.detail.unwrap().contains("net = ["));
    h.finish().await;
}

#[tokio::test]
async fn an_empty_permission_list_loads_without_asking() {
    let home = TempHome::new();
    place_with_manifest(
        &home,
        "g",
        "[plugin]\ndescription = \"x\"\n[permissions]\n",
        G_SOURCE,
    );
    let h = serve_with(APPROVING).await;
    assert_eq!(h.info("g").await.unwrap().state, PluginState::Loaded);
    h.finish().await;
}

#[tokio::test]
async fn a_plugin_needing_a_newer_api_is_not_loaded_and_says_why() {
    let home = TempHome::new();
    place_with_manifest(
        &home,
        "future",
        "[plugin]\napi = 3\n",
        "h7.log.info('never')",
    );
    place_with_manifest(
        &home,
        "today",
        "[plugin]\napi = 2\nversion = \"1.4.0\"\n",
        "assert(h7.api_version == 2)\nassert(h7.plugin.version == '1.4.0')",
    );
    let h = serve().await;
    let list = h.list().await;
    let future = list.iter().find(|p| p.name == "future").unwrap();
    assert_eq!(future.state, PluginState::Failed);
    assert_eq!(
        future.detail.as_deref(),
        Some("plugin.toml: needs H7 plugin API 3; this H7 has 2. Update H7 to use this plugin.")
    );
    let today = list.iter().find(|p| p.name == "today").unwrap();
    assert_eq!(today.state, PluginState::Loaded, "{:?}", today.detail);
    h.finish().await;
}

/// A plugin whose `/start` spawns a named task that sends to the session, then waits until
/// `/finish`. Its hook marks texts with `mark`.
fn busy_plugin(mark: &str) -> String {
    format!(
        r#"local done = false
h7.command("start", function(args, ctx)
    h7.task.spawn(function()
        ctx.send("from task")
        while not done do h7.sleep(20) end
    end, {{ name = "waiting for CI", timeout = 120000 }})
end)
h7.command("finish", function() done = true end)
h7.on("assistant_text", function(e) e.text = e.text .. "{mark}" return e end)"#
    )
}

impl Harness {
    async fn command(&self, name: &str) {
        let _: Empty = self
            .client
            .request(
                method::COMMAND_RUN,
                CommandRunParams {
                    session_id: self.session.clone(),
                    name: name.into(),
                    args: String::new(),
                },
            )
            .await
            .unwrap();
    }

    async fn reload_forced(&self, name: &str) -> Result<Vec<PluginInfo>, ClientError> {
        let result: PluginListResult = self
            .client
            .request(
                method::PLUGIN_RELOAD,
                PluginReloadParams {
                    name: Some(name.into()),
                    force: true,
                },
            )
            .await?;
        Ok(result.plugins)
    }

    /// Starts the busy plugin's task and waits for the turn it sent.
    async fn start_task(&mut self) {
        let ends = self.ends();
        self.command("start").await;
        self.until("the task's turn", |h| h.ends() > ends).await;
    }
}

#[tokio::test]
async fn a_running_task_shows_by_name_and_a_reload_without_force_is_refused() {
    let home = TempHome::new();
    place(&home, "p", &busy_plugin("1"));
    let mut h = serve().await;
    h.start_task().await;
    let info = h.info("p").await.unwrap();
    assert_eq!(info.tasks.len(), 1, "{info:?}");
    assert_eq!(info.tasks[0].name, "waiting for CI");
    assert!(info.tasks[0].started_at_ms > 0);
    assert!(!info.reload_pending);

    let error = h.reload(Some("p")).await.unwrap_err();
    assert_eq!(rpc_code(&error), code::PLUGIN_BUSY);
    let ClientError::Rpc(rpc) = &error else {
        panic!("{error:?}")
    };
    assert!(rpc.message.contains("waiting for CI"), "{}", rpc.message);
    assert_eq!(rpc.data, Some(json!({ "tasks": ["waiting for CI"] })));
    // Every plugin at once is refused too.
    assert_eq!(
        rpc_code(&h.reload(None).await.unwrap_err()),
        code::PLUGIN_BUSY
    );

    // Once the task ends, the reload goes through.
    h.command("finish").await;
    let deadline = Instant::now() + WAIT;
    while !h.info("p").await.unwrap().tasks.is_empty() {
        assert!(Instant::now() < deadline, "the task never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(h.reload(Some("p")).await.is_ok());
    h.finish().await;
}

#[tokio::test]
async fn a_forced_reload_cancels_the_task_and_says_so_in_its_session() {
    let home = TempHome::new();
    place(&home, "p", &busy_plugin("1"));
    let mut h = serve().await;
    h.start_task().await;
    place(&home, "p", &busy_plugin("2"));
    let infos = h.reload_forced("p").await.unwrap();
    assert!(infos[0].tasks.is_empty(), "{infos:?}");
    h.until("the cancel notice", |h| {
        h.events().iter().any(|e| {
            matches!(e, AgentEvent::Notice { level: NoticeLevel::Warn, text }
                if text == "plugin p: task \"waiting for CI\" was cancelled (the plugin reloaded)")
        })
    })
    .await;
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x2");
    h.finish().await;
}

#[tokio::test]
async fn a_watcher_reload_waits_for_a_running_task_and_runs_when_it_ends() {
    let home = TempHome::new();
    place(&home, "p", &busy_plugin("1"));
    let mut h = serve().await;
    h.start_task().await;
    let host: Arc<dyn PluginHost> = h.manager.clone();
    let plugins = home.path().join("plugins");
    place(&home, "p", &busy_plugin("2"));
    let batch = BTreeSet::from([plugins.join("p").join("init.luau")]);
    let outcome = h7_server::file_watch::reload_touched(&host, None, &plugins, &batch).await;
    assert!(outcome[0].1.is_ok());
    let info = h.info("p").await.unwrap();
    assert!(info.reload_pending, "{info:?}");
    assert_eq!(info.tasks.len(), 1);
    // The old version still runs, and a second change keeps the reload pending.
    assert_eq!(Harness::last_text(&h.turn("x").await), "echo: x1");
    h7_server::file_watch::reload_touched(&host, None, &plugins, &batch).await;
    assert!(h.info("p").await.unwrap().reload_pending);

    h.command("finish").await;
    let deadline = Instant::now() + WAIT;
    loop {
        let info = h.info("p").await.unwrap();
        if !info.reload_pending && info.tasks.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "the reload never ran: {info:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The pending mark goes when the reload starts; the new version answers once it is in.
    loop {
        let text = Harness::last_text(&h.turn("x").await);
        if text == "echo: x2" {
            break;
        }
        assert_eq!(text, "echo: x1");
        assert!(Instant::now() < deadline, "the new version never answered");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // No task was cancelled, so no notice.
    assert!(
        !h.events()
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("cancelled"))),
        "{:?}",
        h.events()
    );
    h.finish().await;
}

#[tokio::test]
async fn tasks_without_a_name_are_task_and_their_id_and_several_run_at_once() {
    let home = TempHome::new();
    place(
        &home,
        "p",
        r#"local done = false
h7.command("go", function()
    for _ = 1, 2 do
        h7.task.spawn(function()
            -- A task may spawn another while it runs.
            h7.task.spawn(function() while not done do h7.sleep(20) end end, { name = "child" })
            while not done do h7.sleep(20) end
        end)
    end
end)
h7.command("stop", function() done = true end)"#,
    );
    let h = serve().await;
    h.command("go").await;
    let deadline = Instant::now() + WAIT;
    let names = loop {
        let mut names: Vec<String> = h
            .info("p")
            .await
            .unwrap()
            .tasks
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        if names.len() == 4 {
            break names;
        }
        assert!(Instant::now() < deadline, "{names:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(names, ["child", "child", "task 1", "task 2"]);
    h.command("stop").await;
    h.finish().await;
}

// ----- durable jobs (h7.job) -----

/// A job that checkpoints `step = "half"` and then waits forever, unless it
/// resumes from that checkpoint: then it ends with whether it was resumed.
const JOBS: &str = r#"h7.job.define("ship", function(job, args)
    local s = job.state
    if s ~= nil and s.step == "half" then
        job:progress("resumed at half")
        return { resumed = job.resumed, text = args.text }
    end
    job:checkpoint({ step = "half" })
    job:progress("waiting for CI")
    while true do h7.sleep(20) end
end)
h7.command("start", function(args) h7.job.start("ship", { text = "x" }, { key = "issue-1" }) end)"#;

fn jobs() -> h7_server::jobs::JobStore {
    h7_server::jobs::JobStore::for_plugin("j")
}

async fn until_job(
    what: &str,
    done: impl Fn(&h7_server::jobs::JobRecord) -> bool,
) -> h7_server::jobs::JobRecord {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(job) = jobs().list().into_iter().find(|j| done(j)) {
            return job;
        }
        assert!(Instant::now() < deadline, "{what}: {:?}", jobs().list());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_job_checkpoints_survives_a_reload_and_resumes_from_its_checkpoint() {
    use h7_protocol::plugin::JobStatus;
    let home = TempHome::new();
    place(&home, "j", JOBS);
    let h = serve().await;
    h.command("start").await;
    let job = until_job("the checkpoint", |j| j.info.progress == "waiting for CI").await;
    assert_eq!(job.state, json!({ "step": "half" }));
    assert_eq!(job.info.key.as_deref(), Some("issue-1"));
    // The job shows as a task but does not hold up a reload: it resumes.
    let info = h.info("j").await.unwrap();
    assert_eq!(info.tasks.len(), 1, "{info:?}");
    assert!(info.tasks[0].name.starts_with("job ship "), "{info:?}");
    h.reload(Some("j")).await.unwrap();
    let done = until_job("the resumed end", |j| j.info.status.is_final()).await;
    assert_eq!(done.info.status, JobStatus::Done, "{done:?}");
    assert_eq!(done.result, json!({ "resumed": true, "text": "x" }));
    assert_eq!(done.info.resumes, 1);
    assert_eq!(done.info.progress, "resumed at half");
    // The jobs as the CLI sees them.
    let listed: h7_protocol::plugin::PluginJobsResult = h
        .client
        .request(
            method::PLUGIN_JOBS,
            h7_protocol::plugin::PluginJobsParams::default(),
        )
        .await
        .unwrap();
    assert_eq!(listed.jobs.len(), 1);
    assert_eq!(listed.jobs[0].status, JobStatus::Done);
    h.finish().await;
}

/// The job store is a file: a slow disk must not hold the plugin's thread. While the store is
/// stalled for longer than a poll may last (UNRESPONSIVE_AFTER), the job's once-a-second cancel
/// check reads it; the plugin stays up and its commands still answer.
#[tokio::test]
async fn a_stalled_job_store_does_not_make_the_plugin_unresponsive() {
    use h7_protocol::plugin::JobStatus;
    let home = TempHome::new();
    place(
        &home,
        "j",
        &format!("{JOBS}\nh7.command(\"ping\", function(_, ctx) ctx.notice(\"pong\") end)"),
    );
    let h = serve().await;
    h.command("start").await;
    until_job("the checkpoint", |j| j.info.progress == "waiting for CI").await;
    let stall = h7_plugin::limits::UNRESPONSIVE_AFTER + Duration::from_secs(2);
    let stalled_at = Instant::now();
    jobs().stall_for(stall);
    // Answered while the store is still stalled.
    h.command("ping").await;
    assert!(
        stalled_at.elapsed() < stall,
        "the command waited for the store"
    );
    tokio::time::sleep(stall - stalled_at.elapsed() + Duration::from_millis(500)).await;
    let info = h.info("j").await.unwrap();
    assert_eq!(info.state, PluginState::Loaded, "{info:?}");
    let job = until_job("the job", |j| j.info.progress == "waiting for CI").await;
    assert_eq!(job.info.status, JobStatus::Running);
    h.finish().await;
}

/// What a server start finds in the store: a job to resume, one nobody
/// defines any more, one in a crash loop.
#[tokio::test]
async fn a_server_start_resumes_jobs_fails_undefined_ones_and_stops_a_crash_loop() {
    use h7_protocol::plugin::JobStatus;
    let home = TempHome::new();
    place(&home, "j", JOBS);
    let store = jobs();
    let resume = store
        .create("ship", None, json!({ "text": "y" }), 1)
        .unwrap();
    store
        .checkpoint(&resume.info.id, json!({ "step": "half" }))
        .unwrap();
    let gone = store.create("gone", None, json!(null), 2).unwrap();
    let looping = store
        .create("ship", None, json!({ "text": "z" }), 3)
        .unwrap();
    store
        .update(&looping.info.id, |j| {
            // The next resume is the one that fails it.
            j.resumes_since_checkpoint = h7_server::jobs::MAX_RESUMES_WITHOUT_CHECKPOINT - 1;
            Ok(())
        })
        .unwrap();
    let h = serve().await;
    let id = |job: &h7_server::jobs::JobRecord| job.info.id.clone();
    let (r, g, l) = (id(&resume), id(&gone), id(&looping));
    let ended = |want: String| {
        move |j: &h7_server::jobs::JobRecord| j.info.id == want && j.info.status.is_final()
    };
    let resumed = until_job("the resumed job", ended(r)).await;
    assert_eq!(resumed.info.status, JobStatus::Done);
    assert_eq!(resumed.result, json!({ "resumed": true, "text": "y" }));
    let gone = until_job("the undefined job", ended(g)).await;
    assert_eq!(gone.info.status, JobStatus::Failed);
    assert_eq!(gone.error.as_deref(), Some("job gone is no longer defined"));
    let looping = until_job("the crash loop", ended(l)).await;
    assert_eq!(looping.info.status, JobStatus::Failed);
    assert!(
        looping
            .error
            .as_deref()
            .is_some_and(|e| e.contains("without a new checkpoint")),
        "{looping:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn a_job_cancelled_from_outside_ends_cancelled() {
    use h7_protocol::plugin::{JobInfo, JobStatus, PluginJobCancelParams};
    let home = TempHome::new();
    place(&home, "j", JOBS);
    let h = serve().await;
    h.command("start").await;
    let job = until_job("the checkpoint", |j| j.info.progress == "waiting for CI").await;
    let asked: JobInfo = h
        .client
        .request(
            method::PLUGIN_JOB_CANCEL,
            PluginJobCancelParams {
                id: job.info.id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(asked.status, JobStatus::Running);
    let ended = until_job("the cancel", |j| j.info.status.is_final()).await;
    assert_eq!(ended.info.status, JobStatus::Cancelled);
    // The key is free again.
    assert!(
        jobs()
            .create("ship", Some("issue-1".into()), json!(null), 9)
            .is_ok()
    );
    h.finish().await;
}
