//! Plugin instances end to end: each test writes an `init.luau` into a temp
//! directory and starts a real instance (its own thread) on it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use h7_plugin::instance::{Budgets, Health, InstanceConfig, PluginHandle};
use h7_plugin::limits::{DEFAULT_MEMORY_BYTES, HOOK_BUDGET};
use h7_protocol::event::{AgentEvent, SessionState, ToolKind};
use h7_protocol::plugin::CommandInfo;
use h7_server::plugins::StatusCx;
use serde_json::json;

/// A started plugin and the directory it lives in.
struct Plugin {
    handle: PluginHandle,
    _dir: tempfile::TempDir,
}

impl Deref for Plugin {
    type Target = PluginHandle;
    fn deref(&self) -> &PluginHandle {
        &self.handle
    }
}

/// The default budgets, with those that are a fraction of a second made long. A test that
/// checks what a handler does must not see a fault because a loaded runner ran it late (a hook
/// that changed an id, say, then counted one fault too many). The tests of a budget set it.
fn roomy() -> Budgets {
    let roomy = Duration::from_secs(10);
    Budgets {
        hook: roomy,
        status: roomy,
        format: roomy,
        ..Budgets::default()
    }
}

fn config(dir: &tempfile::TempDir) -> InstanceConfig {
    InstanceConfig {
        name: "t".into(),
        dir: dir.path().to_path_buf(),
        memory_bytes: DEFAULT_MEMORY_BYTES,
        budgets: roomy(),
        link: None,
        grants: h7_plugin::permissions::Grants::none("t", dir.path()),
        status_dirty: None,
        test_globals: None,
        manifest: None,
        libraries: Vec::new(),
        peers: None,
        log_sink: None,
    }
}

async fn start(source: &str) -> Result<Plugin, String> {
    start_with(source, |_| {}).await
}

async fn start_with(
    source: &str,
    tweak: impl FnOnce(&mut InstanceConfig),
) -> Result<Plugin, String> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("init.luau"), source).unwrap();
    let mut config = config(&dir);
    tweak(&mut config);
    let handle = PluginHandle::start(config).await?;
    Ok(Plugin { handle, _dir: dir })
}

fn text(text: &str) -> AgentEvent {
    AgentEvent::AssistantText {
        text: text.into(),
        partial: false,
    }
}

fn status_cx(session: &str) -> StatusCx {
    StatusCx {
        session: session.into(),
        state: SessionState::Idle,
        model: None,
        input_tokens: 0,
        output_tokens: 0,
        cost_usd: None,
        cwd: std::env::temp_dir(),
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// ---- load, stop -----------------------------------------------------------

#[tokio::test]
async fn a_plugin_loads_and_reports_what_it_registered() {
    let p = start(
        r#"
        h7.on("assistant_text", function() end)
        h7.command({ name = "notes", description = "List notes" }, function() end)
        h7.tool({ name = "note_add", description = "Save", input_schema = { type = "object" } }, function() return "" end)
        h7.status(function() return "x" end)
    "#,
    )
    .await
    .unwrap();
    assert!(p.hooks("assistant_text") && !p.hooks("raw"));
    assert_eq!(p.loaded().hooks, 1);
    assert_eq!(
        p.loaded().commands,
        vec![CommandInfo {
            name: "notes".into(),
            description: "List notes".into(),
            plugin: String::new(),
            args: vec![],
        }]
    );
    assert_eq!(p.loaded().tools[0].name, "note_add");
    assert!(p.loaded().status);
    assert_eq!(p.name(), "t");
    p.stop().await;
}

#[tokio::test]
async fn a_syntax_error_fails_the_load() {
    let error = start("local = 1").await.err().unwrap();
    assert!(error.contains("init.luau:1"), "{error}");
}

#[tokio::test]
async fn a_raising_init_fails_the_load() {
    let error = start(r#"error("no")"#).await.err().unwrap();
    assert!(error.contains("no"), "{error}");
}

#[tokio::test]
async fn a_spinning_init_fails_within_the_load_budget() {
    let started = Instant::now();
    let error = start_with("while true do end", |c| c.budgets.load = ms(200))
        .await
        .err()
        .unwrap();
    assert!(error.contains("time budget"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_missing_init_fails_the_load() {
    let dir = tempfile::tempdir().unwrap();
    let error = PluginHandle::start(config(&dir)).await.err().unwrap();
    assert!(error.contains("init.luau"), "{error}");
}

#[tokio::test]
async fn require_of_the_standard_library_points_at_h7() {
    let error = start(r#"require("@h7/mailbox")"#).await.err().unwrap();
    assert!(error.contains("h7.mailbox"), "{error}");
    // Any other `@name` is a library, which plugin.toml must declare.
    let error = start(r#"require("@x")"#).await.err().unwrap();
    assert!(
        error.contains("'@x' is not a declared dependency"),
        "{error}"
    );
}

#[tokio::test]
async fn require_stays_inside_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("util.luau"), "return { n = 7 }").unwrap();
    std::fs::write(
        dir.path().join("init.luau"),
        r#"local util = require("util")
           h7.tool({ name = "n", description = "n", input_schema = { type = "object" } },
                   function() return tostring(util.n) end)"#,
    )
    .unwrap();
    let p = PluginHandle::start(config(&dir)).await.unwrap();
    assert_eq!(p.tool("n", json!({})).await.text, "7");
    p.stop().await;

    std::fs::write(dir.path().join("init.luau"), r#"require("../x")"#).unwrap();
    let error = PluginHandle::start(config(&dir)).await.err().unwrap();
    assert!(error.contains("require"), "{error}");
}

static ENDED: AtomicBool = AtomicBool::new(false);

struct SetOnDrop;
impl Drop for SetOnDrop {
    fn drop(&mut self) {
        ENDED.store(true, Ordering::SeqCst);
    }
}

fn watch_the_state(lua: &mlua::Lua) -> mlua::Result<()> {
    lua.set_app_data(SetOnDrop);
    Ok(())
}

#[tokio::test]
async fn stop_ends_the_thread() {
    let p = start_with("", |c| c.test_globals = Some(watch_the_state))
        .await
        .unwrap();
    assert!(!ENDED.load(Ordering::SeqCst));
    p.stop().await;
    let started = Instant::now();
    while !ENDED.load(Ordering::SeqCst) {
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the state lives"
        );
        tokio::time::sleep(ms(10)).await;
    }
    assert!(matches!(*p.health().borrow(), Health::Stopped(_)));
}

#[tokio::test]
async fn stop_of_a_spinning_plugin_returns_after_the_grace() {
    let p = Arc::new(
        start_with(
            r#"h7.command("spin", function() while true do end end)"#,
            |c| c.budgets.stop_grace = ms(200),
        )
        .await
        .unwrap(),
    );
    let spinner = Arc::clone(&p);
    tokio::spawn(async move { spinner.command("s", "spin", "").await });
    tokio::time::sleep(ms(50)).await;
    let started = Instant::now();
    p.stop().await;
    assert!(started.elapsed() < Duration::from_secs(1));
}

// ---- hooks ----------------------------------------------------------------

#[tokio::test]
async fn unchanged_dropped_changed() {
    let p = start(
        r#"h7.on("assistant_text", function(event)
               if event.text == "keep" then return nil end
               if event.text == "drop" then return false end
               event.text = string.upper(event.text)
               return event
           end)"#,
    )
    .await
    .unwrap();
    let kept = p.hook("s1", text("keep")).await;
    assert_eq!(kept.event, Some(text("keep")));
    assert_eq!(p.hook("s1", text("drop")).await.event, None);
    assert_eq!(p.hook("s1", text("abc")).await.event, Some(text("ABC")));
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn handlers_of_one_plugin_run_in_registration_order() {
    let p = start(
        r#"h7.on("assistant_text", function(e) e.text = e.text .. "1" return e end)
           h7.on("*", function(e) e.text = e.text .. "2" return e end)"#,
    )
    .await
    .unwrap();
    assert_eq!(p.hook("s", text("a")).await.event, Some(text("a12")));
}

#[tokio::test]
async fn ctx_session_and_approve() {
    let p = start(
        r#"h7.on("assistant_text", function(e, ctx)
               ctx.approve("a1", true)
               e.text = ctx.session
               return e
           end)"#,
    )
    .await
    .unwrap();
    let result = p.hook("s1", text("x")).await;
    assert_eq!(result.event, Some(text("s1")));
    assert_eq!(result.after.approvals, vec![("a1".to_string(), true)]);
}

fn approval(id: &str) -> AgentEvent {
    AgentEvent::ApprovalRequested {
        id: id.into(),
        tool: "shell".into(),
        kind: ToolKind::Shell,
        input: json!({}),
    }
}

#[tokio::test]
async fn a_changed_id_is_refused_without_a_fault() {
    let p = start(r#"h7.on("approval_requested", function(e) e.id = "zzz" return e end)"#)
        .await
        .unwrap();
    assert_eq!(
        p.hook("s", approval("a1")).await.event,
        Some(approval("a1"))
    );
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn dropping_an_approval_request_is_refused() {
    let p = start(r#"h7.on("approval_requested", function() return false end)"#)
        .await
        .unwrap();
    assert_eq!(
        p.hook("s", approval("a1")).await.event,
        Some(approval("a1"))
    );
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn a_raising_hook_is_a_fault() {
    let p = start(r#"h7.on("assistant_text", function() error("x") end)"#)
        .await
        .unwrap();
    assert_eq!(p.hook("s", text("a")).await.event, Some(text("a")));
    assert_eq!(p.faults(), 1);
}

#[tokio::test]
async fn a_bad_return_is_a_fault() {
    let p = start(
        r#"h7.on("assistant_text", function(e)
               if e.text == "num" then return 42 end
               return { type = "nope" }
           end)"#,
    )
    .await
    .unwrap();
    assert_eq!(p.hook("s", text("num")).await.event, Some(text("num")));
    assert_eq!(p.faults(), 1);
    assert_eq!(p.hook("s", text("t")).await.event, Some(text("t")));
    assert_eq!(p.faults(), 2);
}

async fn cut_at_the_budget(source: &str) {
    let p = start_with(source, |c| c.budgets.hook = HOOK_BUDGET)
        .await
        .unwrap();
    let started = Instant::now();
    let result = p.hook("s", text("a")).await;
    assert!(started.elapsed() < ms(1000), "took {:?}", started.elapsed());
    assert_eq!(result.event, Some(text("a")));
    assert_eq!(p.faults(), 1);
}

#[tokio::test]
async fn a_slow_hook_is_cut_at_the_budget() {
    cut_at_the_budget(r#"h7.on("assistant_text", function() while true do end end)"#).await;
    cut_at_the_budget(
        r#"h7.on("assistant_text", function()
               while true do pcall(function() while true do end end) end
           end)"#,
    )
    .await;
    cut_at_the_budget(
        r#"h7.on("assistant_text", function()
               table.sort({ 3, 2, 1 }, function(a, b) while true do end return a < b end)
           end)"#,
    )
    .await;
}

#[tokio::test]
async fn a_waiting_hook_is_cut_too() {
    let p = start_with(
        r#"h7.on("assistant_text", function(e)
               if e.text == "wait" then h7.sleep(10000) end
               e.text = "seen"
               return e
           end)"#,
        |c| c.budgets.hook = HOOK_BUDGET,
    )
    .await
    .unwrap();
    let started = Instant::now();
    assert_eq!(p.hook("s", text("wait")).await.event, Some(text("wait")));
    // Cut at the budget: long before the sleep ends, however late a loaded runner wakes it.
    assert!(started.elapsed() < ms(1000), "{:?}", started.elapsed());
    assert_eq!(p.hook("s", text("go")).await.event, Some(text("seen")));
}

#[tokio::test]
async fn a_hook_that_sleeps_briefly_still_changes_the_event() {
    // What is tested is that a hook may yield and still answer, not how late a 10 ms timer
    // fires on a loaded machine: the budget (`roomy`) is far beyond the sleep.
    let p =
        start(r#"h7.on("assistant_text", function(e) h7.sleep(10) e.text = "late" return e end)"#)
            .await
            .unwrap();
    assert_eq!(p.hook("s", text("a")).await.event, Some(text("late")));
}

#[tokio::test]
async fn five_faults_stop_the_plugin() {
    let p = start(r#"h7.on("assistant_text", function() error("x") end)"#)
        .await
        .unwrap();
    for _ in 0..5 {
        p.hook("s", text("a")).await;
    }
    match p.health().borrow().clone() {
        Health::Stopped(why) => assert!(why.starts_with("disabled after 5 faults: "), "{why}"),
        other => panic!("{other:?}"),
    }
    let started = Instant::now();
    assert_eq!(p.hook("s", text("a")).await.event, Some(text("a")));
    assert!(started.elapsed() < ms(5));
    assert_eq!(p.faults(), 5);
}

#[tokio::test]
async fn memory_is_a_fault_and_the_state_recovers() {
    let p = start_with(
        r#"h7.on("assistant_text", function(e)
               if e.text == "big" then local s = string.rep("x", 16 * 1024 * 1024) end
               e.text = "ok"
               return e
           end)"#,
        |c| c.memory_bytes = 4 * 1024 * 1024,
    )
    .await
    .unwrap();
    assert_eq!(p.hook("s", text("big")).await.event, Some(text("big")));
    assert_eq!(p.faults(), 1);
    assert_eq!(p.hook("s", text("small")).await.event, Some(text("ok")));
    assert_eq!(*p.health().borrow(), Health::Running);
}

#[tokio::test]
async fn an_oversized_event_is_passed_on_untouched() {
    let p = start(
        r#"local calls = 0
           h7.on("assistant_text", function(e) calls = calls + 1 return nil end)
           h7.tool({ name = "calls", description = "c", input_schema = { type = "object" } },
                   function() return tostring(calls) end)"#,
    )
    .await
    .unwrap();
    let big = text(&"x".repeat(2 * 1024 * 1024));
    assert_eq!(p.hook("s", big.clone()).await.event, Some(big));
    assert_eq!(p.faults(), 0);
    assert_eq!(p.tool("calls", json!({})).await.text, "0");
    assert_eq!(p.hook("s", text("a")).await.event, Some(text("a")));
    assert_eq!(p.tool("calls", json!({})).await.text, "1");
}

#[tokio::test]
async fn uninterested_plugins_are_skipped() {
    let p = start(r#"h7.on("assistant_text", function() end)"#)
        .await
        .unwrap();
    let raw = AgentEvent::Raw {
        backend: "b".into(),
        data: json!({}),
    };
    assert_eq!(p.hook("s", raw.clone()).await.event, Some(raw));
    assert_eq!(p.queued_jobs(), 0);
    p.hook("s", text("a")).await;
    assert_eq!(p.queued_jobs(), 1);
}

// ---- commands -------------------------------------------------------------

#[tokio::test]
async fn command_runs_with_args_and_ctx() {
    let p = start(
        r#"local seen = ""
           h7.command("c", function(args, ctx) seen = args .. "|" .. ctx.session end)
           h7.tool({ name = "seen", description = "s", input_schema = { type = "object" } },
                   function() return seen end)"#,
    )
    .await
    .unwrap();
    p.command("s1", "c", "a b").await.unwrap();
    assert_eq!(p.tool("seen", json!({})).await.text, "a b|s1");
}

#[tokio::test]
async fn a_raising_command_is_an_error_not_a_fault() {
    let p = start(r#"h7.command("c", function() error("boom") end)"#)
        .await
        .unwrap();
    let error = p.command("s", "c", "").await.unwrap_err();
    assert!(error.contains("boom"), "{error}");
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn a_command_overrun_is_an_error() {
    let p = start_with(
        r#"h7.command("c", function() while true do end end)"#,
        |c| c.budgets.command = ms(100),
    )
    .await
    .unwrap();
    let error = p.command("s", "c", "").await.unwrap_err();
    assert!(error.contains("time budget"), "{error}");
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn an_unknown_command_is_an_error() {
    let p = start("").await.unwrap();
    let error = p.command("s", "nope", "").await.unwrap_err();
    assert!(error.contains("unknown command"), "{error}");
}

// ---- tools ----------------------------------------------------------------

#[tokio::test]
async fn tool_results() {
    let p = start_with(
        r#"local function tool(name, f)
               h7.tool({ name = name, description = name, input_schema = { type = "object" } }, f)
           end
           tool("string", function() return "hello" end)
           tool("table", function() return { a = 1 } end)
           tool("nil", function() end)
           tool("table_error", function() error({ message = "bad" }) end)
           tool("error", function() error("x") end)
           tool("sleep", function() h7.sleep(5000) return "late" end)
           tool("echo", function(input) return input.text end)"#,
        |c| c.budgets.tool = ms(100),
    )
    .await
    .unwrap();
    let r = p.tool("string", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), ("hello", false));
    let r = p.tool("table", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), (r#"{"a":1}"#, false));
    let r = p.tool("nil", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), ("", false));
    let r = p.tool("table_error", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), ("bad", true));
    let r = p.tool("error", json!({})).await;
    assert!(r.is_error && r.text.contains('x'));
    assert!(!r.text.contains("stack traceback"), "{}", r.text);
    let r = p.tool("sleep", json!({})).await;
    assert_eq!(
        (r.text.as_str(), r.is_error),
        ("plugin tool timed out", true)
    );
    let r = p.tool("echo", json!({ "text": "hi" })).await;
    assert_eq!((r.text.as_str(), r.is_error), ("hi", false));
    let r = p.tool("missing", json!({})).await;
    assert!(r.is_error);
    let big = json!({ "text": "x".repeat(1024 * 1024 + 1) });
    assert!(p.tool("echo", big).await.is_error);
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn a_tool_may_ask_for_a_longer_budget_and_gets_the_caller_session() {
    let p = start_with(
        r#"h7.tool({ name = "short", description = "s", input_schema = { type = "object" } },
                   function() h7.sleep(300) return "late" end)
           h7.tool({ name = "long", description = "s", input_schema = { type = "object" },
                     timeout_ms = 5000 },
                   function(_, ctx) h7.sleep(300) return tostring(ctx.session) end)"#,
        |c| c.budgets.tool = ms(100),
    )
    .await
    .unwrap();
    let r = p.tool("short", json!({})).await;
    assert_eq!(
        (r.text.as_str(), r.is_error),
        ("plugin tool timed out", true)
    );
    let r = p.tool("long", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), ("nil", false));
    let r = p.tool_for(Some("s1"), "long", json!({})).await;
    assert_eq!((r.text.as_str(), r.is_error), ("s1", false));
}

// ---- status ---------------------------------------------------------------

#[tokio::test]
async fn status_results() {
    let p = start(
        r#"h7.status(function(ctx)
               if ctx.session == "a" then return "ready\nmore" end
               if ctx.session == "b" then return string.rep("x", 50) end
               if ctx.session == "c" then return nil end
               error("x")
           end)"#,
    )
    .await
    .unwrap();
    assert_eq!(p.status(&status_cx("a")).await.as_deref(), Some("ready"));
    assert_eq!(p.status(&status_cx("b")).await, Some("x".repeat(32)));
    assert_eq!(p.status(&status_cx("c")).await, None);
    assert_eq!(p.faults(), 0);
    assert_eq!(p.status(&status_cx("d")).await, None);
    assert_eq!(p.faults(), 1);

    let plain = start("").await.unwrap();
    assert_eq!(plain.status(&status_cx("a")).await, None);
    assert_eq!(plain.queued_jobs(), 0);
}

static TICKS: AtomicU32 = AtomicU32::new(0);

/// `tick()`: counts in `TICKS`. Installed through `InstanceConfig.test_globals`.
fn tick_global(lua: &mlua::Lua) -> mlua::Result<()> {
    let tick = h7_plugin::api::host_fn(lua, |_, ()| {
        TICKS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })?;
    lua.globals().set("tick", tick)
}

#[tokio::test]
async fn tasks_end_with_the_plugin() {
    let p = start_with(
        r#"h7.command("bg", function()
               h7.task.spawn(function() while true do h7.sleep(20) tick() end end)
           end)"#,
        |c| c.test_globals = Some(tick_global),
    )
    .await
    .unwrap();
    p.command("s1", "bg", "").await.unwrap();
    tokio::time::sleep(ms(200)).await;
    assert!(TICKS.load(Ordering::SeqCst) > 0);
    p.stop().await;
    let stopped = TICKS.load(Ordering::SeqCst);
    tokio::time::sleep(ms(200)).await;
    assert_eq!(TICKS.load(Ordering::SeqCst), stopped);
}

// ---- UI: widget events and formatters --------------------------------------

/// Session actions with a UI hub; `send` and `notice` are never called here.
struct UiActions(h7_server::ui::UiHub);

#[async_trait::async_trait]
impl h7_server::plugins::SessionActions for UiActions {
    async fn send(&self, _: &str, _: String) -> Result<u64, h7_server::session::SessionError> {
        Err(h7_server::session::SessionError::ShuttingDown)
    }
    fn notice(
        &self,
        _: &str,
        _: h7_protocol::event::NoticeLevel,
        _: String,
    ) -> Result<(), h7_server::session::SessionError> {
        Ok(())
    }
    fn ui(&self) -> Option<h7_server::ui::UiHub> {
        Some(self.0.clone())
    }
}

/// `start_with` plus a link to `hub` on the test's runtime.
async fn start_ui(
    source: &str,
    hub: &h7_server::ui::UiHub,
    tweak: impl FnOnce(&mut InstanceConfig),
) -> Plugin {
    let actions = Arc::new(UiActions(hub.clone()));
    start_with(source, |c| {
        c.link = Some(h7_plugin::link::SessionLink {
            runtime: tokio::runtime::Handle::current(),
            actions,
        });
        tweak(c);
    })
    .await
    .unwrap()
}

fn origin(client: u64, session: &str) -> h7_server::plugins::Origin {
    h7_server::plugins::Origin {
        client: Some(client),
        session: Some(session.into()),
    }
}

/// The next toast text the hub broadcast.
fn next_toast(directed: &mut tokio::sync::broadcast::Receiver<h7_server::ui::Directed>) -> String {
    match directed.try_recv().expect("a toast").op {
        h7_protocol::ui::UiOp::Toast { toast } => toast.text,
        other => panic!("unexpected {other:?}"),
    }
}

const PANEL_WITH_HANDLERS: &str = r#"
    h7.ui.panel{ id = "l", region = "sidebar",
        widget = { type = "list", items = { { id = "a", text = "A" } } },
        on_submit = function(item, ctx)
            h7.ui.notify(item .. " " .. tostring(ctx.client) .. " " .. tostring(ctx.session))
        end,
        on_cancel = function(ctx) h7.ui.notify("closed " .. ctx.client) end }
"#;

#[tokio::test]
async fn ui_handlers_run_with_item_and_ctx() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let (_, mut directed) = hub.subscribe();
    let p = start_ui(PANEL_WITH_HANDLERS, &hub, |_| {}).await;
    let result = p
        .ui_event(
            "l",
            false,
            UiEvent::Submit {
                item: Some("a".into()),
                text: None,
            },
            origin(2, "s"),
        )
        .await;
    assert_eq!(result, Ok(()));
    assert_eq!(next_toast(&mut directed), "a 2 s");
}

#[tokio::test]
async fn cancel_handlers_get_only_ctx() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let (_, mut directed) = hub.subscribe();
    let p = start_ui(PANEL_WITH_HANDLERS, &hub, |_| {}).await;
    let result = p
        .ui_event("l", false, UiEvent::Cancel, origin(2, "s"))
        .await;
    assert_eq!(result, Ok(()));
    assert_eq!(next_toast(&mut directed), "closed 2");
}

#[tokio::test]
async fn a_missing_handler_is_ok() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let (_, mut directed) = hub.subscribe();
    let p = start_ui(PANEL_WITH_HANDLERS, &hub, |_| {}).await;
    let selected = p
        .ui_event(
            "l",
            false,
            UiEvent::Select { item: "a".into() },
            origin(2, "s"),
        )
        .await;
    assert_eq!(selected, Ok(()));
    let unknown = p
        .ui_event("nope", false, UiEvent::Cancel, origin(2, "s"))
        .await;
    assert_eq!(unknown, Ok(()));
    assert!(directed.try_recv().is_err());
}

#[tokio::test]
async fn a_raising_handler_is_an_error_not_a_fault() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let p = start_ui(
        r#"h7.ui.panel{ id = "l", region = "sidebar",
            widget = { type = "list", items = { { id = "a", text = "A" } } },
            on_submit = function() error("nope") end }"#,
        &hub,
        |_| {},
    )
    .await;
    let error = p
        .ui_event(
            "l",
            false,
            UiEvent::Submit {
                item: Some("a".into()),
                text: None,
            },
            origin(2, "s"),
        )
        .await
        .unwrap_err();
    assert!(error.contains("nope"), "{error}");
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn a_slow_handler_is_cut_at_the_ui_budget() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let p = start_ui(
        r#"h7.ui.panel{ id = "l", region = "sidebar",
            widget = { type = "list", items = { { id = "a", text = "A" } } },
            on_submit = function() while true do end end }"#,
        &hub,
        |c| c.budgets.ui = ms(100),
    )
    .await;
    let started = Instant::now();
    let error = p
        .ui_event(
            "l",
            false,
            UiEvent::Submit {
                item: Some("a".into()),
                text: None,
            },
            origin(2, "s"),
        )
        .await
        .unwrap_err();
    assert!(started.elapsed() < ms(400), "{:?}", started.elapsed());
    assert!(error.contains("time budget"), "{error}");
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn an_overlay_closes_with_its_event() {
    use h7_protocol::ui::UiEvent;
    let hub = h7_server::ui::UiHub::new();
    let (_, mut directed) = hub.subscribe();
    hub.attach(3);
    let p = start_ui(
        r#"h7.command({ name = "pick", description = "d" }, function(args, ctx)
            ctx.overlay({ id = "o", widget = { type = "picker", items = { { id = "x", text = "X" } } },
                on_submit = function(item, ctx) ctx.notify("got " .. item) end })
        end)"#,
        &hub,
        |_| {},
    )
    .await;
    let opened = p
        .command_with(
            "s",
            "pick",
            h7_server::plugins::CommandArgs::Text(String::new()),
            Some(3),
        )
        .await;
    assert_eq!(opened, Ok(()));
    assert!(hub.get("t/o@3").is_some());
    let event = UiEvent::Submit {
        item: Some("x".into()),
        text: None,
    };
    assert_eq!(
        p.ui_event("t/o@3", true, event.clone(), origin(3, "s"))
            .await,
        Ok(())
    );
    assert_eq!(next_toast(&mut directed), "got x");
    // The handlers went with the overlay: a second submit does nothing.
    assert_eq!(
        p.ui_event("t/o@3", true, event, origin(3, "s")).await,
        Ok(())
    );
    assert!(directed.try_recv().is_err());
}

#[tokio::test]
async fn formatters_make_blocks() {
    use h7_protocol::ui::{Block, Span, StyleToken};
    let p = start(
        r#"h7.ui.formatter("r", function(d) return { "n = " .. d.n, { text = "ok", style = "ok" } } end)"#,
    )
    .await
    .unwrap();
    let block = p.format("r", &json!({ "n": 3 })).await;
    assert_eq!(
        block,
        Some(Block {
            lines: vec![Span::plain("n = 3"), Span::styled("ok", StyleToken::Ok)],
            diff: None,
        })
    );
    assert_eq!(p.format("missing", &json!({})).await, None);
    assert_eq!(p.faults(), 0);
}

#[tokio::test]
async fn a_bad_formatter_is_a_fault() {
    let p = start_with(
        r#"
        h7.ui.formatter("num", function() return 42 end)
        h7.ui.formatter("raise", function() error("boom") end)
        h7.ui.formatter("slow", function() while true do end end)
    "#,
        |c| c.budgets.format = ms(50),
    )
    .await
    .unwrap();
    assert_eq!(p.format("num", &json!({})).await, None);
    assert_eq!(p.faults(), 1);
    assert_eq!(p.format("raise", &json!({})).await, None);
    assert_eq!(p.faults(), 2);
    let started = Instant::now();
    assert_eq!(p.format("slow", &json!({})).await, None);
    assert!(started.elapsed() < ms(300), "{:?}", started.elapsed());
    assert_eq!(p.faults(), 3);
}
