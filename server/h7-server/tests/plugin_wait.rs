//! A command or key the plugins do not answer in time is an error the
//! window shows, never "not handled": a window sends a command nobody
//! handles to Claude as typed. A command still queued when its caller
//! gives up never runs.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use support::{Client, Server};

/// A server whose callers wait 1 s for the plugin thread, whose plugins
/// may run 3 s, with only the test's plugin.
fn server() -> Server {
    let server = Server::start_with(&[
        ("H7_PLUGIN_BUDGET_MS", "3000"),
        ("H7_PLUGIN_CALL_WAIT_MS", "1000"),
    ]);
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    let defaults = [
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
        "fork",
        "groups",
        "notifications",
        "backend",
    ];
    let off = serde_json::to_string(&defaults).unwrap();
    fs::write(&path, format!("{config}[plugins]\ndisabled = {off}\n")).unwrap();
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("slow.luau"), SLOW).unwrap();
    server
}

const SLOW: &str = r#"h7.command("slow", "Runs past the wait", function(args, ctx) while true do end end)
h7.command("mark", "Says it ran", function(args, ctx) ctx.notify("marked") end)
h7.key("ctrl+g", "slow", function(ctx) while true do end end)"#;

async fn command(client: &mut Client, cwd: &Path, name: &str) -> Result<Value, Value> {
    let request = json!({"type":"command.run","cwd":cwd,"name":name,"args":""});
    client.request(request).await
}

/// Waits until the plugins have loaded and answer `mark`.
async fn loaded(client: &mut Client, cwd: &Path) {
    for _ in 0..50 {
        if let Ok(reply) = command(client, cwd, "mark").await
            && reply["handled"] == true
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("the plugins never answered");
}

/// How many `marked` notices `client` has read.
fn marks(client: &Client) -> usize {
    (client.queued().iter())
        .filter(|m| m["type"] == "ui" && m["piece"]["text"] == "marked")
        .count()
}

#[tokio::test]
async fn a_timed_out_command_is_busy_and_not_handled_false() {
    let server = server();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    loaded(&mut client, &dir).await;
    let error = command(&mut client, &dir, "slow").await.unwrap_err();
    assert_eq!(error["type"], "error", "{error}");
    assert_eq!(error["code"], "busy", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("/slow"), "{message}");
    // A key is the same, once the plugin thread is free.
    tokio::time::sleep(Duration::from_millis(3000)).await;
    let key = json!({"type":"ui.key","cwd":dir,"key":"ctrl+g","columns":80,"rows":24});
    let error = client.request(key).await.unwrap_err();
    assert_eq!(error["code"], "busy", "{error}");
}

#[tokio::test]
async fn a_command_queued_past_call_wait_is_dropped_not_run() {
    let server = server();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    loaded(&mut b, &dir).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = marks(&b);
    // `slow` holds the plugin thread for 3 s; `mark` waits behind it and
    // its caller gives up first.
    let (slow, mark) = tokio::join!(command(&mut a, &dir, "slow"), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        command(&mut b, &dir, "mark").await
    });
    assert_eq!(slow.unwrap_err()["code"], "busy");
    assert_eq!(mark.unwrap_err()["code"], "busy");
    // Once the plugin thread is free, `mark` runs when asked again, and
    // only then: the one given up never ran.
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert_eq!(
        command(&mut b, &dir, "mark").await.unwrap()["handled"],
        true
    );
    assert_eq!(marks(&b), before + 1, "{:?}", b.queued());
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(log.contains("/mark was given up before it ran"), "{log}");
}

#[tokio::test]
async fn a_command_that_finishes_late_shows_nothing_anywhere() {
    let server = server();
    fs::write(
        server.home.join("scripts").join("late.luau"),
        r#"h7.command("late", "Ends after the wait", function(args, ctx)
            local t = os.clock()
            while os.clock() - t < 1.5 do end
            ctx.notify("late")
        end)"#,
    )
    .unwrap();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = server.client().await;
    loaded(&mut a, &dir).await;
    let error = command(&mut a, &dir, "late").await.unwrap_err();
    assert_eq!(error["code"], "busy", "{error}");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("may still finish"), "{message}");
    // Once it has ended, neither window got its notice.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    for client in [&mut a, &mut b] {
        let reply = command(client, &dir, "mark").await.unwrap();
        assert_eq!(reply["handled"], true);
        let late = (client.queued().iter())
            .filter(|m| m["type"] == "ui" && m["piece"]["text"] == "late")
            .count();
        assert_eq!(late, 0, "{:?}", client.queued());
    }
}

// Without the plugins' commands, /claude:help cannot be told from a name
// to send on: it is busy, not sent to Claude as /help.
#[tokio::test]
async fn a_claude_name_is_busy_while_the_plugins_do_not_answer() {
    let server = server();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
        "platform":{"os":"linux","arch":"x86_64","runtime":"bun"},
        "caps":["commands.claude"],"instance":"0123456789abcdef"});
    b.hello_v7(declaration).await.unwrap();
    loaded(&mut a, &dir).await;
    let opened = b
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    // `slow` holds the plugin thread past the wait.
    let (slow, sent) = tokio::join!(command(&mut a, &dir, "slow"), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let send = json!({"type":"session.send","session_id":id,"text":"/claude:help"});
        b.request(send).await
    });
    assert_eq!(slow.unwrap_err()["code"], "busy");
    let error = sent.unwrap_err();
    assert_eq!(error["code"], "busy", "{error}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
    assert!(!log.contains("/help"), "{log}");
}

// Without the plugins' commands, a list with claude: names could not mark
// the Claude rows a script shadows: busy, not a list that looks complete.
#[tokio::test]
async fn the_command_list_is_busy_while_the_plugins_do_not_answer() {
    let server = server();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
        "platform":{"os":"linux","arch":"x86_64","runtime":"bun"},
        "caps":["commands.claude"],"instance":"0123456789abcdef"});
    b.hello_v7(declaration).await.unwrap();
    loaded(&mut a, &dir).await;
    let mut c = server.client().await;
    // `slow` holds the plugin thread past the wait.
    let (slow, named, older) = tokio::join!(
        command(&mut a, &dir, "slow"),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            b.request(json!({"type":"commands.list","cwd":dir})).await
        },
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c.request(json!({"type":"commands.list","cwd":dir})).await
        }
    );
    assert_eq!(slow.unwrap_err()["code"], "busy");
    let error = named.unwrap_err();
    assert_eq!(error["code"], "busy", "{error}");
    // A client without `commands.claude` gets the list without them.
    let list = older.unwrap();
    let names: Vec<&str> = (list["commands"].as_array().unwrap().iter())
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(names.contains(&"plugin"), "{names:?}");
    assert!(!names.contains(&"mark"), "{names:?}");
}

// A folder listed before: while the plugins do not answer, its last list
// comes back, not busy, so the window's / menu is not left empty.
#[tokio::test]
async fn the_command_list_is_the_last_one_while_the_plugins_do_not_answer() {
    let server = server();
    let dir = server.folder("chat", "text.jsonl");
    let mut a = server.client().await;
    let mut b = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
        "platform":{"os":"linux","arch":"x86_64","runtime":"bun"},
        "caps":["commands.claude"],"instance":"0123456789abcdef"});
    b.hello_v7(declaration).await.unwrap();
    loaded(&mut a, &dir).await;
    let first = b
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap();
    // `slow` holds the plugin thread past the wait.
    let (slow, again) = tokio::join!(command(&mut a, &dir, "slow"), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        b.request(json!({"type":"commands.list","cwd":dir})).await
    });
    assert_eq!(slow.unwrap_err()["code"], "busy");
    let again = again.unwrap();
    assert_eq!(again["commands"], first["commands"]);
    let names: Vec<&str> = (again["commands"].as_array().unwrap().iter())
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert!(names.contains(&"mark"), "{names:?}");
}

/// The `.h7/scripts` notices in a `ui.load` reply.
fn scripts_notices(loaded: &Value) -> usize {
    (loaded["pieces"].as_array().unwrap().iter())
        .filter(|p| p["piece"]["kind"] == "notice")
        .filter(|p| p["piece"]["text"].as_str().unwrap_or("").contains(".h7"))
        .count()
}

#[tokio::test]
async fn a_scripts_notice_whose_load_timed_out_is_shown_next_time() {
    let server = server();
    let dir = server.temp.path().join("cloned");
    let scripts = dir.join(".h7").join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("hello.luau"), "-- never loads").unwrap();
    let mut a = server.client().await;
    let mut b = server.client().await;
    loaded(&mut b, &dir).await;
    // `slow` holds the plugin thread for 3 s; the load waits behind it and
    // its caller gives up first.
    let load = json!({"type":"ui.load","cwd":dir});
    let (slow, first) = tokio::join!(command(&mut a, &dir, "slow"), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        b.request(load.clone()).await
    });
    assert_eq!(slow.unwrap_err()["code"], "busy");
    assert_eq!(scripts_notices(&first.unwrap()), 0);
    // The notice never reached a window, so the next load has it.
    tokio::time::sleep(Duration::from_millis(3000)).await;
    let again = b.request(load).await.unwrap();
    assert_eq!(scripts_notices(&again), 1, "{again}");
}
