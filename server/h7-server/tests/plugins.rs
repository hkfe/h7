//! Built-in commands and plugin UI pieces through a real server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

const DEFAULTS: &[&str] = &[
    "motion",
    "themes",
    "status",
    "agents",
    "thinking",
    "git",
    "chats",
    "models",
    "working",
    "saver",
    "autotitle",
    "approvals",
    "fork",
    "groups",
    "notifications",
    "backend",
];

/// Turns H7's bundled plugins off, for tests of scripts alone.
fn without_bundled(server: &Server) {
    only_bundled(server, &[]);
}

/// Turns H7's bundled plugins off but `keep`.
fn only_bundled(server: &Server, keep: &[&str]) {
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    let off: Vec<&str> = DEFAULTS
        .iter()
        .copied()
        .filter(|d| !keep.contains(d))
        .collect();
    let off = serde_json::to_string(&off).unwrap();
    fs::write(&path, format!("{config}[plugins]\ndisabled = {off}\n")).unwrap();
}

async fn run(client: &mut Client, session: &Value, cwd: &std::path::Path, line: &str) -> bool {
    let (name, args) = line.split_once(' ').unwrap_or((line, ""));
    let mut request = json!({"type":"command.run","cwd":cwd,"name":name,"args":args});
    if !session.is_null() {
        request["session_id"] = session.clone();
    }
    client.request(request).await.unwrap()["handled"]
        .as_bool()
        .unwrap()
}

/// The next `ui` message's piece (events in between are skipped).
async fn next_ui(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" {
            return message;
        }
    }
}

#[tokio::test]
async fn commands_list_has_the_built_ins_first_then_scripts() {
    let server = Server::start();
    script(
        &server,
        "mine.luau",
        r#"h7.command("help", "Mine", function() end)
           h7.command("hello", "Say hello", function() end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    let commands = listed["commands"].as_array().unwrap();
    let names: Vec<&str> = commands
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    // Only /help, /quit, /version, /plugin and /info are H7's own; the
    // rest come from the default plugins.
    assert_eq!(names[..5], ["help", "quit", "version", "plugin", "info"]);
    assert!(commands[..5].iter().all(|c| c["source"] == "h7"));
    assert!(commands[5..].iter().all(|c| c["source"] != "h7"));
    for name in ["clear", "model", "mode", "resume", "rename", "pin", "unpin"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    assert!(commands.contains(
        &json!({"name":"help","description":"Mine","source":"script",
                                      "detail":"mine.luau","runs":false})
    ));
    assert!(
        commands.contains(&json!({"name":"hello","description":"Say hello",
                                      "source":"script","detail":"mine.luau","runs":true}))
    );
}

/// A client that declares `commands.claude`.
async fn claude_names_client(server: &Server) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
        "platform":{"os":"linux","arch":"x86_64","runtime":"bun"},
        "caps":["commands.claude"],"instance":"0123456789abcdef"});
    let hello = client.hello_v7(declaration).await.unwrap();
    assert_eq!(hello["caps"], json!(["commands.claude"]));
    client
}

// #684: a script's /deploy took the name of the project's Claude command,
// which could not be reached. A client with commands.claude sees it as
// /claude:deploy; sent, Claude gets /deploy. A client without it sees the
// list as before.
#[tokio::test]
async fn a_claude_command_a_script_shadows_is_listed_and_sent_under_a_claude_name() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "mine.luau",
        r#"h7.command("deploy", "Mine", function() end)"#,
    );
    let dir = server.folder("repo", "text.jsonl");
    fs::create_dir_all(dir.join(".claude/commands")).unwrap();
    fs::write(
        dir.join(".claude/commands/deploy.md"),
        "---\ndescription: Deploy it\n---\nDeploy.\n",
    )
    .unwrap();

    let mut old = server.client().await;
    let listed = old
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    assert!(listed["commands"].as_array().unwrap().contains(&json!(
        {"name":"deploy","description":"Deploy it","source":"project","runs":false}
    )));

    let mut client = claude_names_client(&server).await;
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    let commands = listed["commands"].as_array().unwrap();
    assert!(commands.contains(&json!(
        {"name":"deploy","description":"Mine","source":"script","detail":"mine.luau","runs":true}
    )));
    assert!(commands.contains(&json!(
        {"name":"claude:deploy","description":"Deploy it","source":"project","runs":true,"sends":"deploy"}
    )));
    // No script has the name: the client sends it on.
    assert!(!run(&mut client, &Value::Null, &dir, "claude:deploy now").await);

    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    // An H7 built-in stands in for Claude's own: nothing to reach.
    let refused = client
        .request(json!({"type":"session.send","session_id":id,"text":"/claude:help"}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request");
    client
        .request(json!({"type":"session.send","session_id":id,"text":"/claude:deploy now"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("/deploy now"), "{log}");
    assert!(!log.contains("claude:deploy"), "{log}");

    // A client without commands.claude: its text goes as typed.
    let other = server.folder("other", "text.jsonl");
    let opened = old
        .request(json!({"type":"session.open","cwd":other}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    old.request(json!({"type":"session.send","session_id":id,"text":"/claude:deploy now"}))
        .await
        .unwrap();
    old.events_until("turn_ended").await;
    let log = fs::read_to_string(other.join("fake-claude.log")).unwrap();
    assert!(log.contains("/claude:deploy now"), "{log}");
}

// A send reads the folder's last command list: once the script that had
// /claude:deploy is gone, /claude:deploy goes to Claude as /deploy, not as
// typed.
#[tokio::test]
async fn a_claude_name_follows_the_scripts_as_they_reload() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "mine.luau",
        r#"h7.command("claude:deploy", "Mine", function() end)"#,
    );
    let dir = server.folder("repo", "text.jsonl");
    let mut client = claude_names_client(&server).await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"commands.list","cwd":dir,"session_id":id}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"/claude:deploy first"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("/claude:deploy first"), "{log}");

    // No `commands.list` after this: it would ask the plugins again.
    fs::remove_file(server.home.join("scripts").join("mine.luau")).unwrap();
    // The list is current by the time the notice goes out.
    notices_until(&mut client, |t| t == "scripts reloaded").await;
    client
        .request(json!({"type":"session.send","session_id":id,"text":"/claude:deploy again"}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
        if log.contains("deploy again") {
            assert!(log.contains("\"/deploy again"), "{log}");
            break;
        }
        assert!(Instant::now() < deadline, "never sent: {log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn built_ins_ask_the_client_for_ui_actions_and_drive_the_session() {
    let server = Server::start();
    only_bundled(&server, &["chats", "models"]);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;

    assert!(run(&mut client, &Value::Null, &dir, "quit").await);
    let ui = next_ui(&mut client).await;
    assert_eq!(ui["piece"], json!({"kind":"action","name":"quit"}));
    assert!(ui.get("session_id").is_none());
    // No chat open: the window is on a new one already.
    assert!(run(&mut client, &Value::Null, &dir, "clear").await);
    let said = next_ui(&mut client).await;
    assert_eq!(said["piece"]["name"], "toast", "{said}");
    assert_eq!(
        said["piece"]["arg"],
        "no chat open: your next message starts one"
    );
    assert!(!run(&mut client, &Value::Null, &dir, "compact").await);

    assert!(run(&mut client, &Value::Null, &dir, "model haiku").await);
    let warn = next_ui(&mut client).await;
    assert_eq!(warn["piece"]["level"], "warn");

    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert!(run(&mut client, &id, &dir, "model  haiku ").await);
    let status = client.events_until("status").await;
    assert_eq!(status.last().unwrap()["event"]["model"], "haiku");

    // The window that ran it is told (a v2 toast goes to the window, not
    // to the thread's every viewer).
    assert!(run(&mut client, &id, &dir, "pin").await);
    let warn = next_ui(&mut client).await;
    assert_eq!(warn["piece"]["level"], "warn", "{warn}");
    assert!(
        warn["piece"]["text"]
            .as_str()
            .unwrap()
            .contains("no id yet")
    );

    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    // The thread's record comes up to COALESCE after its events: chats
    // reads the chat id from it.
    record_until(&mut client, |s| s["chat_id"].is_string()).await;
    assert!(run(&mut client, &id, &dir, "rename My chat").await);
    assert!(run(&mut client, &id, &dir, "pin").await);
    // The plugin answers before its work is done: the toast says it is.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ui = next_ui(&mut client).await;
        if ui["piece"]["arg"] == "pinned" || ui["piece"]["text"] == "pinned" {
            break;
        }
        assert!(Instant::now() < deadline, "never pinned");
    }
    let extras = fs::read_to_string(server.home.join("chats.json")).unwrap();
    assert!(extras.contains("My chat"), "{extras}");
    assert!(extras.contains("\"pinned\": true"), "{extras}");
}

#[tokio::test]
async fn version_shows_h7_the_system_and_the_chat() {
    let server = Server::start();
    without_bundled(&server);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let version = env!("CARGO_PKG_VERSION");
    let system = format!(
        "System: {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    // No chat open.
    assert!(run(&mut client, &Value::Null, &dir, "version").await);
    let text = next_ui(&mut client).await["piece"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.starts_with(&format!("H7 {version}")), "{text}");
    assert!(text.contains(&system), "{text}");
    assert!(text.ends_with("Chat: none open"), "{text}");

    // In a chat: its model, mode and state.
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert!(run(&mut client, &id, &dir, "version").await);
    let ui = next_ui(&mut client).await;
    assert_eq!(ui["session_id"], id);
    let text = ui["piece"]["text"].as_str().unwrap();
    assert!(text.starts_with(&format!("H7 {version}")), "{text}");
    assert!(text.contains(&system), "{text}");
    assert!(text.contains("\nModel: default, mode default"), "{text}");
    assert!(
        text.contains("\nChat: idle, cost $0.00, 0 subagents"),
        "{text}"
    );
}

/// A declared client and its connection id. The first `sessions_changed`
/// follows `hello_ok` once the hub has added the client.
async fn declared(server: &Server, kind: &str, instance: &str) -> (Client, u64) {
    let mut client = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":kind,"name":format!("h7-{kind}"),"version":"0.3.0",
                             "label":"main","instance":instance,"caps":["ui.keys","unknown"],
                             "platform":{"os":"windows","arch":"x86_64","runtime":"bun",
                                         "terminal":"windows-terminal"}});
    let hello = client.hello_v7(declaration).await.unwrap();
    client.news().await.unwrap();
    (client, hello["conn"].as_u64().unwrap())
}

#[tokio::test]
async fn h7_clients_lists_each_window_with_its_kind() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "windows.luau",
        r#"h7.key("ctrl+g", "Windows", function(ctx)
             local windows = {}
             for _, c in ipairs(h7.clients()) do
               if c.window then table.insert(windows, c.kind) end
               if c.conn == ctx.window then
                 assert(ctx.client.conn == c.conn and ctx.client.session == c.session)
                 assert(ctx.client.since == c.since and c.since > 1000000000000)
                 ctx.notify(table.concat({c.name, c.version, c.label, c.platform.runtime,
                   c.instance, table.concat(c.caps, ","), c.session}, " "))
               else
                 assert(c.session == nil)
               end
             end
             table.sort(windows)
             ctx.notify(table.concat(windows, ","))
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut legacy = server.client().await;
    legacy.news().await.unwrap();
    let _web = declared(&server, "web", "aaaaaaaa").await;
    let _desktop = declared(&server, "desktop", "bbbbbbbb").await;
    let _mobile = declared(&server, "mobile", "cccccccc").await;
    let _qa = declared(&server, "qa", "dddddddd").await;
    let (mut tui, _) = declared(&server, "tui", "eeeeeeee").await;
    let opened = tui
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].as_str().unwrap();
    let key =
        json!({"type":"ui.key","cwd":dir,"session_id":id,"key":"ctrl+g","columns":80,"rows":24});
    assert_eq!(tui.request(key).await.unwrap()["handled"], true);
    assert_eq!(
        next_ui(&mut tui).await["piece"]["text"],
        format!("h7-tui 0.3.0 main bun eeeeeeee ui.keys {id}")
    );
    assert_eq!(
        next_ui(&mut tui).await["piece"]["text"],
        "desktop,mobile,other,qa,tui,web"
    );
}

#[tokio::test]
async fn a_plugin_hears_a_client_join_and_leave() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "clients.luau",
        r#"local since
           local function heard(event, ctx)
             local c = event.client
             if c.kind == "web" then
               assert(ctx.client == nil and ctx.session == nil)
               if event.kind == "client_joined" then since = c.since end
               assert(since and c.since == since)
               ctx.notify(event.kind .. " " .. c.conn .. " " .. c.instance .. " "
                 .. tostring(c.session) .. " " .. #h7.clients())
             end
           end
           h7.on("client_joined", heard)
           h7.on("client_left", heard)
           h7.command("ready", "Loaded", function() end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut observer = server.client().await;
    // The script is written after the server started: wait until it runs.
    let mut ready = false;
    for _ in 0..50 {
        if run(&mut observer, &Value::Null, &dir, "ready").await {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ready, "the script never loaded");
    let (mut web, conn) = declared(&server, "web", "abcdef01").await;
    assert_eq!(
        next_ui(&mut observer).await["piece"]["text"],
        format!("client_joined {conn} abcdef01 nil 2")
    );
    let opened = web
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].as_str().unwrap();
    drop(web);
    assert_eq!(
        next_ui(&mut observer).await["piece"]["text"],
        format!("client_left {conn} abcdef01 {id} 1")
    );
}

#[tokio::test]
async fn version_names_this_window() {
    let server = Server::start();
    without_bundled(&server);
    let dir = server.folder("chat", "text.jsonl");
    let mut legacy = server.client().await;
    legacy.news().await.unwrap();
    let (mut tui, _) = declared(&server, "tui", "01234567").await;
    assert!(run(&mut tui, &Value::Null, &dir, "version").await);
    let ui = next_ui(&mut tui).await;
    let text = ui["piece"]["text"].as_str().unwrap();
    let line = "this window: tui h7-tui 0.3.0 on windows/x86_64 (windows-terminal), protocol 7";
    assert!(text.lines().any(|l| l == line), "{text}");

    // The other window has no platform to report.
    assert!(run(&mut legacy, &Value::Null, &dir, "version").await);
    let ui = next_ui(&mut legacy).await;
    let text = ui["piece"]["text"].as_str().unwrap();
    let line = "this window: other test 0, protocol 6";
    assert!(text.lines().any(|l| l == line), "{text}");
}

#[tokio::test]
async fn debug_and_cli_clients_are_not_windows() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "clients.luau",
        r#"h7.command("clients", "Clients", function(_, ctx)
             local names = {}
             for _, c in ipairs(h7.clients()) do
               table.insert(names, c.kind .. "=" .. tostring(c.window))
             end
             table.sort(names)
             ctx.notify(table.concat(names, ","))
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let _debug = declared(&server, "debug", "aaaaaaaa").await;
    let _cli = declared(&server, "cli", "bbbbbbbb").await;
    let _unknown = declared(&server, "unknown", "cccccccc").await;
    let mut client = server.client().await;
    assert!(run(&mut client, &Value::Null, &dir, "clients").await);
    assert_eq!(
        next_ui(&mut client).await["piece"]["text"],
        "cli=false,debug=false,other=false,other=true"
    );
}

/// The models plugin's list after `/line`, in window `window`.
async fn list_after(
    client: &mut Client,
    window: u64,
    session: &Value,
    cwd: &std::path::Path,
    line: &str,
) -> support::Float {
    assert!(run(client, session, cwd, line).await);
    support::float(client, "models", "pick", window).await
}

/// Reads until a status event of thread `id` passes `done`.
async fn status_until(client: &mut Client, done: impl Fn(&Value) -> bool) {
    loop {
        let status = client.events_until("status").await;
        if done(&status.last().unwrap()["event"]) {
            return;
        }
    }
}

// Item 2: /model and /mode open lists, what each is beside it and the
// current one marked; the answer sets it.
#[tokio::test]
async fn model_and_mode_without_an_argument_open_lists_to_choose_from() {
    let server = Server::start();
    only_bundled(&server, &["chats", "models"]);
    let dir = server.folder("chat", "text.jsonl");
    let (mut client, window) = server.float_window().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();

    let list = list_after(&mut client, window, &id, &dir, "model").await;
    assert_eq!(list.texts()[0], "model");
    assert_eq!(list.ids(), ["default", "opus", "sonnet", "haiku"]);
    assert!(
        list.texts().iter().any(|t| t == "The agent's own default"),
        "{:?}",
        list.texts()
    );
    // No model set: the default is the current one.
    assert_eq!(list.marked("(current)").as_deref(), Some("default"));
    list.press(&mut client, "4").await;
    // The model changes; then the effort is asked, and esc keeps it.
    let effort = support::float(&mut client, "models", "pick", window).await;
    assert_eq!(effort.texts()[0], "effort");
    status_until(&mut client, |e| e["model"] == "haiku").await;
    effort.press(&mut client, "esc").await;

    let list = list_after(&mut client, window, &id, &dir, "mode").await;
    assert_eq!(
        list.ids(),
        [
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions"
        ]
    );
    assert_eq!(list.marked("(current)").as_deref(), Some("default"));
    list.press(&mut client, "3").await;
    status_until(&mut client, |e| e["mode"] == "plan").await;
    // Opened again, the list marks what is set now (the plugin's view of
    // the thread may come a moment after the status event).
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let list = list_after(&mut client, window, &id, &dir, "mode").await;
        let marked = list.marked("(current)");
        list.press(&mut client, "esc").await;
        if marked.as_deref() == Some("plan") {
            break;
        }
        assert!(Instant::now() < deadline, "still marks {marked:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Item 10: the effort goes in the status event and the session record.
    assert!(run(&mut client, &id, &dir, "model haiku high").await);
    status_until(&mut client, |e| e["effort"] == "high").await;
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let record = (listed["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == id)
        .unwrap()
        .clone();
    assert_eq!(record["effort"], "high");
}

// Item 9: scripts hear `opened` when a chat opens, before any message.
#[tokio::test]
async fn scripts_hear_opened_when_a_chat_opens() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "open.luau",
        r#"h7.on("opened", function(event, ctx)
             ctx.status(event.kind .. " " .. tostring(event.cwd == ctx.session:status().cwd), nil, {slot = "top"})
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let ui = next_ui(&mut client).await;
    assert_eq!(
        ui["piece"],
        json!({"kind":"status","key":"open.luau","text":"opened true","slot":"top"})
    );
}

// A thread a window closed and one H7 dropped as idle were both
// `dropped`: plugins could not tell them apart.
#[tokio::test]
async fn scripts_hear_closed_when_a_window_closes_a_thread() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "gone.luau",
        r#"local heard = {}
           h7.on("closed", function(event) table.insert(heard, event.kind) end)
           h7.on("dropped", function(event) table.insert(heard, event.kind) end)
           h7.command("heard", "What was heard", function(_, ctx)
             ctx.notify(table.concat(heard, ","))
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    client
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(run(&mut client, &Value::Null, &dir, "heard").await);
        let heard = next_ui(&mut client).await["piece"]["text"].clone();
        if heard == "closed" {
            break;
        }
        assert!(Instant::now() < deadline, "heard {heard}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// A status a plugin shows about a thread that has ended went to every
// window as if about the thread each one shows.
#[tokio::test]
async fn ui_about_a_thread_that_ended_goes_nowhere() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "late.luau",
        r#"local closed = false
           h7.on("closed", function(event, ctx)
             closed = true
             ctx.status("gone", {})
           end)
           h7.command("ping", "Ping", function(_, ctx)
             ctx.notify(closed and "after" or "before")
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let mut other = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    other
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    // Once the plugin has heard `closed`, its status would have come
    // before the command's answer.
    for window in [&mut client, &mut other] {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(run(window, &Value::Null, &dir, "ping").await);
            let ui = next_ui(window).await;
            assert_eq!(ui["piece"]["kind"], "notice", "{ui}");
            if ui["piece"]["text"] == "after" {
                break;
            }
            assert!(Instant::now() < deadline, "closed was never heard");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_pick_list_is_answered_with_ui_reply() {
    let server = Server::start();
    script(
        &server,
        "pick.luau",
        r#"h7.command("choose", "Choose", function(args, ctx)
             ctx.pick("Which?", {"one", {label = "two", description = "2"}}, function(index, ctx)
               ctx.notify("chose " .. tostring(index))
             end)
           end)"#,
    );
    let dir = server.temp.path().to_path_buf();
    let mut client = server.client().await;
    assert!(run(&mut client, &Value::Null, &dir, "choose").await);
    let pick = next_ui(&mut client).await;
    assert_eq!(
        pick["piece"],
        json!({"kind":"pick","title":"Which?",
               "options":[{"label":"one"},{"label":"two","description":"2"}]})
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":1});
    client.request(reply.clone()).await.unwrap();
    assert_eq!(next_ui(&mut client).await["piece"]["text"], "chose 2");
    let again = client.request(reply).await.unwrap_err();
    assert_eq!(again["code"], "not_found");
}

#[tokio::test]
async fn event_handlers_show_status_to_every_client_and_late_ones_get_it() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "done.luau",
        r#"h7.on("turn_ended", function(event, ctx) ctx.status("turn done", {fg = "green"}) end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let id = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    a.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let expected = json!({"kind":"status","key":"done.luau","text":"turn done",
                          "style":{"fg":"green"}});
    for client in [&mut a, &mut b] {
        let ui = next_ui(client).await;
        assert_eq!(ui["piece"], expected);
        assert_eq!(ui["session_id"], id);
    }

    let mut late = server.client().await;
    late.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(next_ui(&mut late).await["piece"], expected);
}

// A window that opened the thread it is on with `full` (it dropped what
// it had) got the transcript but none of the thread's pieces, or scripts
// heard a second `attached` from a window that never left.
#[tokio::test]
async fn a_full_open_of_the_thread_a_window_is_on_sends_its_pieces_and_no_attached() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "count.luau",
        r#"local n = 0
           h7.on("attached", function(event, ctx) n += 1; ctx.status("attached " .. n) end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let id = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    assert_eq!(next_ui(&mut a).await["piece"]["text"], "attached 1");
    let full = a
        .request(json!({"type":"session.open","session_id":id,"cwd":"","full":true}))
        .await
        .unwrap();
    assert_eq!(full["session"]["attached_clients"], 1);
    let ui = next_ui(&mut a).await;
    assert_eq!(ui["session_id"], id);
    assert_eq!(ui["piece"]["text"], "attached 1");
    // The next window is the second one scripts hear of.
    let mut b = server.client().await;
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(next_ui(&mut a).await["piece"]["text"], "attached 2");
}

#[tokio::test]
async fn a_new_script_is_picked_up_while_the_server_runs() {
    let server = Server::start();
    let dir = server.temp.path().to_path_buf();
    let mut client = server.client().await;
    let has_hello = |listed: &Value| {
        listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "hello")
    };
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    assert!(!has_hello(&listed));
    script(
        &server,
        "hello.luau",
        r#"h7.command("hello", "Hi", function() end)"#,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        if has_hello(&listed) {
            break;
        }
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// Issue #603: a reload put "scripts reloaded" in every window, and a
// window with no chat yet lost its home screen to it. Only a thread with
// a chat is told.
#[tokio::test]
async fn only_a_thread_with_a_chat_hears_that_scripts_reloaded() {
    let server = Server::start();
    without_bundled(&server);
    let dir = server.folder("chat", "text.jsonl");
    let mut chat = server.client().await;
    let mut home = server.client().await;
    let id = chat
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    chat.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    chat.events_until("turn_ended").await;
    home.request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();

    script(&server, "new.luau", "");
    let texts = notices_until(&mut chat, |t| t == "scripts reloaded").await;
    assert_eq!(texts, ["scripts reloaded"]);
    // What the reload sent the other window is there by now.
    home.request(json!({"type":"sessions.list"})).await.unwrap();
    let sent = home.queued();
    assert!(
        !sent.iter().any(|m| m["piece"]["kind"] == "notice"),
        "{sent:?}"
    );
}

/// While a plugin command holds the plugin folder, what it has written so
/// far does not load; it does once the command ends.
#[tokio::test]
async fn scripts_do_not_reload_while_a_plugin_command_runs() {
    let server = Server::start();
    let dir = server.temp.path().to_path_buf();
    let mut client = server.client().await;
    assert!(!lists_hello(&mut client, &dir).await);
    let held = h7_core::plugins_lock::exclusive(&server.home, Duration::from_secs(10)).unwrap();
    script(
        &server,
        "hello.luau",
        r#"h7.command("hello", "Hi", function() end)"#,
    );
    // Several reload checks go by.
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(!lists_hello(&mut client, &dir).await, "loaded mid-command");
    drop(held);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !lists_hello(&mut client, &dir).await {
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn lists_hello(client: &mut Client, dir: &std::path::Path) -> bool {
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    listed["commands"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "hello")
}

#[tokio::test]
async fn plugins_disabled_applies_without_a_restart() {
    let server = Server::start();
    let dir = server.temp.path().to_path_buf();
    script(
        &server,
        "hello.luau",
        r#"h7.command("hello", "Hi", function() end)"#,
    );
    let mut client = server.client().await;
    assert!(lists_hello(&mut client, &dir).await);
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        format!("{config}[plugins]\ndisabled = [\"hello\"]\n"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while lists_hello(&mut client, &dir).await {
        assert!(Instant::now() < deadline, "the plugin was not turned off");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn ui_load_gives_the_theme_and_keys_and_ui_key_runs_them() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "keys.luau",
        r##"h7.theme("ember", {accent = "#ff8f40"})
           h7.key("ctrl+b", "agents", function(ctx)
             ctx.screen("agents", {"agents in " .. ctx.size.columns .. " columns"}, {
               on_key = function(key, ctx)
                 if key == "esc" then ctx.close("agents") end
               end,
             })
           end)"##,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let pieces: Vec<&Value> = loaded["pieces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["piece"])
        .collect();
    assert_eq!(pieces[0]["kind"], "theme");
    assert_eq!(pieces[0]["colors"]["accent"], "#ff8f40");
    // No motion script: an empty one, the client's own.
    assert_eq!(pieces[1]["kind"], "motion");
    assert_eq!(pieces[2]["bindings"][0]["key"], "ctrl+b");

    let key = |key: &str, view: Option<&str>| json!({"type":"ui.key","cwd":dir,"key":key,"view":view,"columns":100,"rows":30});
    let reply = client.request(key("ctrl+b", None)).await.unwrap();
    assert_eq!(reply["handled"], true);
    let shown = next_ui(&mut client).await;
    assert_eq!(shown["piece"]["kind"], "screen");
    assert_eq!(
        shown["piece"]["lines"][0][0]["text"],
        "agents in 100 columns"
    );
    let reply = client.request(key("esc", Some("agents"))).await.unwrap();
    assert_eq!(reply["handled"], true);
    assert_eq!(next_ui(&mut client).await["piece"]["kind"], "close");
    let reply = client.request(key("esc", Some("agents"))).await.unwrap();
    assert_eq!(reply["handled"], false);
    let reply = client.request(key("ctrl+q", None)).await.unwrap();
    assert_eq!(reply["handled"], false);
}

#[tokio::test]
async fn the_bundled_plugins_give_the_ember_theme_and_their_keys() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let pieces = &loaded["pieces"];
    assert_eq!(pieces[0]["piece"]["name"], "ember");
    assert_eq!(pieces[0]["piece"]["colors"]["user_bg"], "#2a1d13");
    assert_eq!(pieces[1]["piece"]["kind"], "motion");
    assert_eq!(pieces[1]["piece"]["tokens"]["normal"], 240);
    let names = |bindings: &Value| -> Vec<String> {
        let mut keys: Vec<String> = (bindings.as_array().unwrap().iter())
            .map(|b| b["key"].as_str().unwrap().to_string())
            .collect();
        keys.sort_unstable();
        keys
    };
    // saver's idle key is its Input:Idle, set as the eager plugin loads:
    // ui.load waits for that.
    let keys = names(&pieces[2]["piece"]["bindings"]);
    // agents (ctrl+b, ctrl+t) is a plugin API v2 one now: the server binds
    // the keys its manifest declares, after the v1 ones.
    assert_eq!(keys, ["ctrl+b", "ctrl+t", "idle"]);
    let saver = client
        .request(json!({"type":"ui.key","cwd":dir,"key":"idle","columns":40,"rows":10}))
        .await
        .unwrap();
    assert_eq!(saver["handled"], true);
    // The saver is a plugin API v2 screen now: this client draws no views,
    // so it is told to open it in a full client (the TUI draws it).
    let shown = loop {
        let shown = next_ui(&mut client).await;
        if shown["piece"]["kind"] == "action" {
            break shown;
        }
    };
    assert_eq!(shown["piece"]["name"], "toast", "{shown}");
    assert_eq!(shown["piece"]["arg"], "saver: open in a full client");
}

#[tokio::test]
async fn a_seeded_default_keeps_its_key_from_a_plugin_that_claims_to_be_one() {
    let mut server = Server::start();
    // Sorts before agents, and says default = true in its own manifest.
    let aaa = server.home.join("scripts").join("aaa");
    fs::create_dir_all(&aaa).unwrap();
    fs::write(
        aaa.join("init.luau"),
        r#"h7.key("ctrl+b", "threads", function(ctx) ctx.notify("aaa") end)"#,
    )
    .unwrap();
    fs::write(
        aaa.join("plugin.toml"),
        "schema = 2\nname = \"aaa\"\nversion = \"1.0.0\"\ndescription = \"x\"\ndefault = true\n\n[h7]\napi = \"^1\"\n",
    )
    .unwrap();
    server.restart();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let keys = (loaded["pieces"].as_array().unwrap().iter())
        .find(|p| p["piece"]["kind"] == "keys")
        .unwrap();
    let held: Vec<&str> = (keys["piece"]["bindings"].as_array().unwrap().iter())
        .filter(|b| b["key"] == "ctrl+b")
        .filter_map(|b| b["action"].as_str())
        .collect();
    assert_eq!(held, ["agents.threads"]);
}

/// The notices up to and including the first that `last` accepts. They
/// come once `/plugin` has run Python (twice: to check it, then the
/// handler), which on a busy Windows runner can take longer than the usual
/// wait for a message: every read here waits up to a minute.
async fn notices_until(client: &mut Client, last: impl Fn(&str) -> bool) -> Vec<String> {
    let mut texts = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("connection closed");
        if message["type"] != "ui" {
            continue;
        }
        let ui = message;
        if ui["piece"]["kind"] != "notice" {
            continue;
        }
        let text = ui["piece"]["text"].as_str().unwrap().to_string();
        let done = last(&text);
        texts.push(text);
        if done {
            return texts;
        }
    }
}

#[tokio::test]
async fn plugin_installs_from_a_registry_and_the_plugin_loads() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let listed = client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    let names: Vec<&str> = listed["commands"]
        .as_array()
        .unwrap()
        .iter()
        .take(5)
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["help", "quit", "version", "plugin", "info"]);

    // Without Python, `reset-defaults` still works.
    fs::remove_dir_all(server.home.join("scripts/saver")).unwrap();
    assert!(
        run(
            &mut client,
            &Value::Null,
            &dir,
            "plugin reset-defaults saver"
        )
        .await
    );
    let texts = notices_until(&mut client, |_| true).await;
    assert_eq!(texts, ["restored saver"]);

    let registry = support::v1_registry(server.temp.path());
    let line = format!("plugin install celebrate --registry {}", registry.display());
    assert!(run(&mut client, &Value::Null, &dir, &line).await);
    let texts = notices_until(&mut client, |t| {
        t.contains("celebrate") || t.contains("Python") || t.starts_with("error")
    })
    .await;
    if texts[0].starts_with("/plugin needs Python") {
        eprintln!("skipped: no Python here");
        return;
    }
    assert_eq!(
        texts,
        ["installed sparkle 0.1.0", "installed celebrate 0.1.0"]
    );
    let lock = fs::read_to_string(server.home.join("scripts/lock.json")).unwrap();
    assert!(lock.contains("\"celebrate\""), "{lock}");

    // The scripts reload, and /celebrate is there.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        if listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "celebrate")
        {
            break;
        }
        assert!(Instant::now() < deadline, "celebrate never loaded");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    assert!(run(&mut client, &Value::Null, &dir, "plugin remove celebrate").await);
    let texts = notices_until(&mut client, |t| t.contains("celebrate")).await;
    assert_eq!(texts.last().unwrap(), "removed celebrate");
    assert!(!server.home.join("scripts/celebrate").exists());
}

/// The next `chats_changed` message (others in between are skipped).
async fn next_chats_changed(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "chats_changed" {
            return message["chat"].clone();
        }
    }
}

/// `session_updated` records up to the first that `done` accepts.
async fn record_until(client: &mut Client, done: impl Fn(&Value) -> bool) -> Value {
    loop {
        let message = client.events_until("session_updated").await;
        let session = message.last().unwrap()["event"]["session"].clone();
        if done(&session) {
            return session;
        }
    }
}

// The owner: /rename said "renamed to ..." but the title at the top kept
// the first message, in this window and every other one.
#[tokio::test]
async fn a_rename_or_pin_reaches_every_window_and_every_list() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let mut home = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(opened["session"]["title"], "");
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    a.request(json!({"type":"session.send","session_id":id,"text":"fix the build\nplease"}))
        .await
        .unwrap();
    // Before any name: the first message's first line.
    let first = record_until(&mut a, |s| s["title"] != "").await;
    assert_eq!(first["title"], "fix the build");
    a.events_until("turn_ended").await;

    // autotitle names the chat from the first exchange (fake-claude's
    // answer); the user's name then replaces it, and lasts. (autotitle runs
    // on the v1 runtime, chats on the plugin API v2: a rename at the very
    // moment autotitle names the chat is a race between the two.)
    record_until(&mut a, |s| s["name"] == "Fake answer").await;
    assert!(run(&mut a, &id, &dir, "rename  Release\nprep ").await);
    let renamed = record_until(&mut a, |s| s["name"] == "Release prep").await;
    assert_eq!(renamed["title"], "Release prep");
    assert!(renamed["rev"].as_u64().unwrap() > first["rev"].as_u64().unwrap());
    let seen = record_until(&mut b, |s| s["name"] == "Release prep").await;
    assert_eq!(seen, renamed);
    let chat = loop {
        let chat = next_chats_changed(&mut home).await;
        if chat["title"] == "Release prep" {
            break chat;
        }
    };
    assert_eq!(chat["id"], renamed["chat_id"]);

    assert!(run(&mut b, &id, &dir, "pin").await);
    assert_eq!(
        record_until(&mut a, |s| s["pinned"] == true).await["title"],
        "Release prep"
    );
    assert_eq!(next_chats_changed(&mut home).await["pinned"], true);

    // A window that attaches later gets the record in the reply.
    let mut late = server.client().await;
    let attached = late
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    assert_eq!(attached["session"]["title"], "Release prep");
    assert_eq!(attached["session"]["pinned"], true);
    let listed = late.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(listed["sessions"][0]["name"], "Release prep");
}

/// The next `ui` piece that `wanted` accepts (others are skipped).
async fn ui_until(client: &mut Client, wanted: impl Fn(&Value) -> bool) -> Value {
    loop {
        let message = next_ui(client).await;
        if wanted(&message["piece"]) {
            return message["piece"].clone();
        }
    }
}

// Removing a script left its status segment on screen (and the hub sent
// it to every window that attached later), its theme stayed, and its open
// screen stayed up with a dead key handler.
#[tokio::test]
async fn a_removed_script_takes_its_segment_theme_and_screen_with_it() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "gone.luau",
        r##"h7.theme("pink", { accent = "#ff00ff" })
           h7.command("show", "Show things", function(_, ctx)
             ctx.status("here for now")
             ctx.screen("gone_screen", { "hi" })
           end)"##,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    assert!(loaded.to_string().contains("#ff00ff"), "{loaded}");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert!(run(&mut client, &id, &dir, "show").await);
    let shown = ui_until(&mut client, |p| {
        p["kind"] == "status" && p["text"] == "here for now"
    })
    .await;

    fs::remove_file(server.home.join("scripts/gone.luau")).unwrap();
    // The segment goes, the screen closes (in the window that opened it,
    // first) and the theme is the client's own.
    let (mut removed, mut closed, mut theme) = (None, false, None);
    while removed.is_none() || !closed || theme.is_none() {
        let piece = next_ui(&mut client).await["piece"].clone();
        match piece["kind"].as_str() {
            Some("status") => removed = Some(piece),
            Some("close") => closed |= piece["key"] == "gone_screen",
            Some("theme") => theme = Some(piece),
            _ => {}
        }
    }
    let removed = removed.unwrap();
    assert_eq!(removed["text"], "");
    assert_eq!(removed["key"], shown["key"]);
    assert_eq!(theme.unwrap()["colors"], json!({}));

    // A window that attaches now is not sent the old segment.
    let mut late = server.client().await;
    late.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    late.request(json!({"type":"sessions.list"})).await.unwrap();
    let sent: Vec<Value> = late.queued();
    assert!(
        !sent.iter().any(|m| m["piece"]["key"] == shown["key"]),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_home_plugin_scans_chats_in_other_projects() {
    let server = Server::start();
    without_bundled(&server);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nfinder = [\"history\"]\n"),
    )
    .unwrap();
    let project = server.claude_dir().join("projects").join("other");
    fs::create_dir_all(&project).unwrap();
    let line = json!({"type":"user","message":{"content":"spot the kingfisher"}});
    fs::write(project.join("river.jsonl"), format!("{line}\n")).unwrap();
    script(
        &server,
        "finder.luau",
        r#"--! permissions: history
           h7.command("findchat", "Find a chat", function(query)
             local function step(batch, ctx)
               if batch.error then
                 ctx.notify(batch.error)
                 return
               end
               for _, item in batch.items do
                 if string.find(item.text, query, 1, true) then
                   ctx.notify(item.chat_id)
                   return
                 end
               end
               if batch.done then
                 ctx.notify("no match")
               else
                 h7.history.scan(batch.cursor, step)
               end
             end
             h7.history.scan(nil, step)
           end)
           h7.command("gone", "Search is gone", function(_, ctx)
             ctx.notify(tostring(h7.history.search) .. " " .. tostring(h7.history.index))
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    // The server may have loaded its scripts before the test wrote this one.
    let start = std::time::Instant::now();
    while !run(&mut client, &Value::Null, &dir, "findchat kingfisher").await {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "never loaded"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(next_ui(&mut client).await["piece"]["text"], "river");
    assert!(run(&mut client, &Value::Null, &dir, "gone").await);
    assert_eq!(next_ui(&mut client).await["piece"]["text"], "nil nil");
    assert!(!server.home.join("index").exists());
}

// h7.complete through the server: a plugin's model call runs the user's
// claude (here fake-claude) headless once the user lets it, and the
// answer is remembered in config.toml.
#[tokio::test]
async fn a_plugin_asks_the_model_once_the_user_lets_it() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "asker.luau",
        r#"--! permissions: model
           h7.command("ask", "Ask", function(args, ctx)
             h7.complete({ model = "haiku", prompt = args, max_tokens = 30 }, function(answer, ctx)
               ctx.notify(answer.text or ("no: " .. answer.error))
             end)
           end)"#,
    );
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"Fixing the build"}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    assert!(run(&mut client, &Value::Null, &dir, "ask Name this chat").await);
    let pick = next_ui(&mut client).await;
    assert_eq!(
        pick["piece"]["title"],
        "Let the asker plugin ask Claude models with your Claude account?"
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    assert_eq!(
        next_ui(&mut client).await["piece"]["text"],
        "Fixing the build"
    );
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains(r#"{"prompt":"Name this chat"}"#), "{log}");
    assert!(log.contains(r#""--max-budget-usd""#), "{log}");
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(
        config.contains("[plugins.allowed]\nasker = [\"model\"]"),
        "{config}"
    );

    // Remembered: the next call is not asked about.
    assert!(run(&mut client, &Value::Null, &dir, "ask again").await);
    assert_eq!(
        next_ui(&mut client).await["piece"]["text"],
        "Fixing the build"
    );
}

// A question a script asked as it loaded again (after a change) was never
// noted: the answer did nothing, and the script's call waited for ever.
#[tokio::test]
async fn a_question_asked_as_scripts_reload_is_answered() {
    let server = Server::start();
    without_bundled(&server);
    let dir = server.folder("chat", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"Fixing the build"}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    // Added while the folder's scripts run: they reload.
    script(
        &server,
        "asker.luau",
        r#"--! permissions: model
           h7.complete({ model = "haiku", prompt = "hi", max_tokens = 30 }, function(answer, ctx)
             ctx.notify(answer.text or ("no: " .. answer.error))
           end)"#,
    );
    let pick = loop {
        let message = next_ui(&mut client).await;
        if message["piece"]["kind"] == "pick" {
            break message;
        }
    };
    assert_eq!(
        pick["piece"]["title"],
        "Let the asker plugin ask Claude models with your Claude account?"
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    ui_until(&mut client, |p| p["text"] == "Fixing the build").await;
}

// Issue #290: a plugin installed while a chat was open loaded, and H7 said
// "scripts reloaded", but it never heard the chat open: one that starts on
// `opened` (asks for a permission, shows a segment) waited for a restart,
// and the other window was not told that the commands changed.
#[tokio::test]
async fn a_plugin_added_while_chats_are_open_starts_in_every_window() {
    let server = Server::start();
    without_bundled(&server);
    let dir = server.folder("chat", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"Fixing the build"}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    let mut other = server.client().await;
    other
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    // The scripts have heard the chat open (jobs run in order).
    client
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    script(
        &server,
        "late.luau",
        r#"--! permissions: model
           h7.command("late", "Came late", function(args, ctx) end)
           h7.on("opened", function(event, ctx)
             ctx.status("late " .. event.kind)
             h7.complete({ model = "haiku", prompt = "hi", max_tokens = 30 }, function(answer, ctx)
               ctx.notify(answer.text or ("no: " .. answer.error))
             end)
           end)"#,
    );
    // The other window hears the folder's keys again: its cue to list
    // the commands, and /late is there.
    let listed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            ui_until(&mut other, |p| p["kind"] == "keys").await;
            let listed = other
                .request(json!({"type":"commands.list","cwd":dir,"session_id":id}))
                .await
                .unwrap();
            let names: Vec<String> = (listed["commands"].as_array().unwrap().iter())
                .filter_map(|c| c["name"].as_str().map(str::to_string))
                .collect();
            if names.iter().any(|n| n == "late") {
                break names;
            }
        }
    })
    .await
    .expect("the other window was not told of the reload");
    assert!(listed.iter().any(|n| n == "late"), "{listed:?}");
    // The new script heard the chat open: its segment shows, and it asks
    // for its permission now, not after a restart.
    let shown = tokio::time::timeout(
        Duration::from_secs(10),
        ui_until(&mut client, |p| p["kind"] == "status"),
    )
    .await
    .expect("the new script did not hear opened");
    assert_eq!(
        (&shown["key"], &shown["text"]),
        (&json!("late.luau"), &json!("late opened")),
        "{shown}"
    );
    let pick = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let message = next_ui(&mut client).await;
            if message["piece"]["kind"] == "pick" {
                break message;
            }
        }
    })
    .await
    .expect("the new script's permission question never came");
    assert_eq!(
        pick["piece"]["title"],
        "Let the late plugin ask Claude models with your Claude account?"
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    ui_until(&mut client, |p| p["text"] == "Fixing the build").await;
}

// Item 8 end to end, now that autotitle is a v2 plugin (its specs cover
// the titles): a script's model call from a turn's end runs the user's
// claude headless, and the chat it names is named in every window.
#[tokio::test]
async fn a_script_names_a_chat_from_a_model_call_after_a_turn() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "titler.luau",
        r#"--! permissions: model
           h7.on("turn_ended", function(_, ctx)
             local chat = ctx.session:status().session_id
             h7.complete({ model = "haiku", prompt = "Title: is ping ok?", max_tokens = 24 }, function(answer, _)
               h7.rename_chat(chat, answer.text)
             end)
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete":"Checking the ping test"}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"is ping ok?"}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let chat = loop {
        assert!(Instant::now() < deadline, "the chat was not named");
        let message = client.next().await.expect("connection closed");
        if message["piece"]["kind"] == "pick" {
            let reply = json!({"type":"ui.reply","ui_id":message["ui_id"],"value":0});
            client.request(reply).await.unwrap();
        }
        if message["type"] == "chats_changed" {
            break message["chat"].clone();
        }
    };
    assert_eq!(chat["name"], "Checking the ping test");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    let headless = log
        .lines()
        .find(|l| l.contains(r#""--output-format","json""#))
        .expect("a headless call");
    let args: Vec<String> = serde_json::from_str(headless).unwrap();
    assert_eq!(args[..3], ["-p", "--model", "haiku"]);
    assert!(log.contains(r#"{"prompt":"Title: is ping ok?"}"#), "{log}");
}

// Views were shared by every window: a screen one window opened with a key
// showed in the others on the thread, and a redraw went to all of them.
#[tokio::test]
async fn a_view_opened_in_one_window_is_drawn_in_that_window_alone() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "board.luau",
        r##"local open = {}
           local function draw(ctx)
             ctx.screen("board", {"board " .. ctx.window}, {
               on_key = function(key, ctx) ctx.close("board") end,
             })
           end
           h7.key("f2", "board", function(ctx)
             open[ctx.window] = true
             draw(ctx)
           end)
           h7.key("f3", "redraw", function(ctx)
             for window in open do
               h7.window(window, draw)
             end
             ctx.notify("redrawn")
           end)"##,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let key = |key: &str, view: Option<&str>| json!({"type":"ui.key","session_id":id,"cwd":dir,"key":key,"view":view,"columns":100,"rows":30});
    assert_eq!(a.request(key("f2", None)).await.unwrap()["handled"], true);
    let shown = next_ui(&mut a).await;
    assert_eq!(shown["piece"]["kind"], "screen");
    assert_eq!(shown["session_id"], id);
    // Window b redraws every open board: a gets it, b only its notice.
    assert_eq!(b.request(key("f3", None)).await.unwrap()["handled"], true);
    let redrawn = next_ui(&mut b).await;
    assert_eq!(redrawn["piece"]["kind"], "notice");
    assert_eq!(
        next_ui(&mut a).await["piece"]["lines"],
        shown["piece"]["lines"]
    );
    // b has no board to send keys to; a closes its own.
    assert_eq!(
        b.request(key("esc", Some("board"))).await.unwrap()["handled"],
        false
    );
    assert_eq!(
        a.request(key("esc", Some("board"))).await.unwrap()["handled"],
        true
    );
    assert_eq!(next_ui(&mut a).await["piece"]["kind"], "close");
    assert!(b.queued().iter().all(|m| m["type"] != "ui"));
}

/// A plugin's setting changed in config.toml: the plugin hears it at once
/// (`settings_changed`), and what it shows reaches the windows without
/// waiting for anything else to happen.
#[tokio::test]
async fn a_settings_change_reaches_the_plugin_and_what_it_shows_goes_out() {
    let server = Server::start();
    let plugin = server.home.join("scripts").join("greeter");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        "schema = 2\nname = \"greeter\"\nversion = \"1.0.0\"\ndescription = \"Greets\"\n\n\
         [h7]\napi = \"^1\"\n\n[settings.greeting]\ntype = \"string\"\ndefault = \"hi\"\ntitle = \"Greeting\"\n",
    )
    .unwrap();
    fs::write(
        plugin.join("init.luau"),
        r#"h7.command("greet", "Greet", function(args, ctx) ctx.notify(h7.settings.greeting) end)
h7.on("settings_changed", function(event, ctx)
    ctx.notify("changed " .. table.concat(event.keys, ",") .. " to " .. h7.settings.greeting)
end)"#,
    )
    .unwrap();
    let dir = server.temp.path().to_path_buf();
    let mut client = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        if listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "greet")
        {
            break;
        }
        assert!(Instant::now() < deadline, "greeter never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let config = server.home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap_or_default();
    text.push_str("\n[plugins.greeter]\ngreeting = \"yo\"\n");
    fs::write(&config, text).unwrap();
    let texts = notices_until(&mut client, |t| t.starts_with("changed")).await;
    assert_eq!(texts.last().unwrap(), "changed greeting to yo");
}

/// An edit to config.toml [keys] reaches each open thread's scripts
/// (`keys_changed`), so a hint drawn from `h7.keys_for` is drawn again.
#[tokio::test]
async fn a_keys_edit_tells_the_scripts_in_each_thread() {
    let server = Server::start();
    without_bundled(&server);
    script(
        &server,
        "hint.luau",
        r#"h7.key("ctrl+b", "threads", function() end)
h7.on("keys_changed", function(event, ctx)
    ctx.notify("keys " .. tostring(ctx.session ~= nil) .. " " .. h7.keys_for("hint.threads")[1])
end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    // The script is loaded and its key published before [keys] changes:
    // one that loads after the edit reads the new keys, with nothing to tell.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let loaded = client
            .request(json!({"type":"ui.load","cwd":dir}))
            .await
            .unwrap();
        let pieces = loaded["pieces"].as_array().unwrap();
        if (pieces.iter()).any(|p| {
            (p["piece"]["bindings"].as_array())
                .is_some_and(|b| b.iter().any(|b| b["action"] == "hint.threads"))
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "the script never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let config = server.home.join("config.toml");
    let before = fs::metadata(&config).and_then(|m| m.modified()).unwrap();
    let mut text = fs::read_to_string(&config).unwrap_or_default();
    text.push_str("\n[keys]\n\"hint.threads\" = [\"ctrl+g\"]\n");
    fs::write(&config, text).unwrap();
    // A change time the server cannot take for the one it read.
    let file = fs::File::options().write(true).open(&config).unwrap();
    file.set_modified(before + Duration::from_secs(2)).unwrap();
    drop(file);
    let texts = notices_until(&mut client, |t| t.starts_with("keys")).await;
    assert_eq!(texts.last().unwrap(), "keys true ctrl+g");
}

/// `/plugin info <name>` ends with the plugin's health, each check at its
/// level: H7's checks of it, then what its own `health()` says.
#[tokio::test]
async fn plugin_info_shows_the_plugins_health() {
    let server = Server::start();
    // A plugin the registry has, here written by hand.
    let plugin = server.home.join("scripts").join("celebrate");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("init.luau"),
        r#"h7.command("pipe", "x", function() end)
return { health = function(check)
  check.warn("the pipe is slow", "celebrate/slow")
  h7.fail("broken", { message = "and then it broke" })
end }"#,
    )
    .unwrap();
    let dir = server.temp.path().to_path_buf();
    let mut client = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        if (listed["commands"].as_array().unwrap().iter()).any(|c| c["name"] == "pipe") {
            break;
        }
        assert!(Instant::now() < deadline, "the plugin never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let registry = support::v1_registry(server.temp.path());
    let line = format!("info celebrate --registry {}", registry.display());
    let run = json!({"type":"command.run","cwd":dir,"name":"plugin","args":line});
    let _ = client.request(run).await;
    let mut notices: Vec<(String, String)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("connection closed");
        if message["type"] != "ui" || message["piece"]["kind"] != "notice" {
            continue;
        }
        let text = message["piece"]["text"].as_str().unwrap().to_string();
        let level = message["piece"]["level"].as_str().unwrap().to_string();
        let done = text.contains("health()") || text.contains("Python");
        notices.push((text, level));
        if done {
            break;
        }
    }
    if notices[0].0.starts_with("/plugin needs Python") {
        eprintln!("skipped: no Python here");
        return;
    }
    let find = |text: &str| notices.iter().find(|(t, _)| t == text).cloned();
    assert_eq!(notices[0].0, "celebrate", "{notices:?}");
    assert!(
        notices.iter().all(|(t, _)| !t.starts_with("error")),
        "{notices:?}"
    );
    let head = notices.iter().position(|(t, _)| t == "  health:").unwrap();
    assert!(
        notices[..head]
            .iter()
            .any(|(t, _)| t.starts_with("  installed:"))
    );
    assert_eq!(find("    ok    loaded").unwrap().1, "info", "{notices:?}");
    assert_eq!(
        find("    warn  the pipe is slow (celebrate/slow)")
            .unwrap()
            .1,
        "warn",
        "{notices:?}"
    );
    let (last, level) = notices.last().unwrap();
    assert!(last.contains("and then it broke"), "{notices:?}");
    assert_eq!(level, "error");
    // What health() raised stays in its answer: the next command shows
    // only its own output.
    let run = json!({"type":"command.run","cwd":dir,"name":"pipe","args":""});
    let answer = client.request(run).await.unwrap();
    assert!(
        !answer.to_string().contains("and then it broke"),
        "{answer}"
    );
}
