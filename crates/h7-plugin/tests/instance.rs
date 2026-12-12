//! Plugin instances end to end: each test writes an `init.luau` into a temp
//! directory and starts a real instance (its own thread) on it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use h7_plugin::instance::{Budgets, Health, InstanceConfig, PluginHandle};
use h7_plugin::limits::DEFAULT_MEMORY_BYTES;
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

fn config(dir: &tempfile::TempDir) -> InstanceConfig {
    InstanceConfig {
        name: "t".into(),
        dir: dir.path().to_path_buf(),
        memory_bytes: DEFAULT_MEMORY_BYTES,
        budgets: Budgets::default(),
        link: None,
        grants: h7_plugin::permissions::Grants::none("t", dir.path()),
        status_dirty: None,
        test_globals: None,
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
    for name in ["@h7/mailbox", "@x"] {
        let error = start(&format!("require({name:?})")).await.err().unwrap();
        assert!(error.contains("h7.mailbox"), "{error}");
    }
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
    let p = start(source).await.unwrap();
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
    let p = start(
        r#"h7.on("assistant_text", function(e)
               if e.text == "wait" then h7.sleep(1000) end
               e.text = "seen"
               return e
           end)"#,
    )
    .await
    .unwrap();
    let started = Instant::now();
    assert_eq!(p.hook("s", text("wait")).await.event, Some(text("wait")));
    assert!(started.elapsed() < ms(150), "{:?}", started.elapsed());
    assert_eq!(p.hook("s", text("go")).await.event, Some(text("seen")));
}

#[tokio::test]
async fn a_hook_that_sleeps_briefly_still_changes_the_event() {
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
