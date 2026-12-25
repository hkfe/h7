//! Session handles by id, `h7.with` and the `sessions` permission through
//! a real server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn home_script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

/// Runs a command; the UI pieces it showed, with their ids.
async fn run(client: &mut Client, id: &Value, dir: &Path, line: &str) -> Vec<Value> {
    let before = client.queued().len();
    let (name, args) = line.split_once(' ').unwrap_or((line, ""));
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":name,"args":args});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{line}: {result}");
    (client.queued().into_iter().skip(before))
        .filter(|m| m["type"] == "ui")
        .collect()
}

fn notices(shown: &[Value]) -> Vec<String> {
    (shown.iter())
        .filter(|m| m["piece"]["kind"] == "notice")
        .filter_map(|m| m["piece"]["text"].as_str().map(String::from))
        .collect()
}

async fn record(client: &mut Client, id: &Value) -> Value {
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    (list["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == *id)
        .cloned()
        .unwrap()
}

/// A new thread, before Claude gave it a chat id, knows its own id, and it
/// is the one `h7.sessions()` lists, with the handle's key.
#[tokio::test]
async fn a_new_threads_handle_has_the_id_the_list_has() {
    let server = Server::start();
    home_script(
        &server,
        "who.luau",
        r#"h7.command("who", "Who am I", function(_, ctx)
  local listed = false
  for _, s in h7.sessions() do
    if s.session_id == ctx.session:id() and s.key == ctx.session:key() then listed = true end
  end
  ctx.notify(ctx.session:id() .. " " .. tostring(listed))
end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let said = notices(&run(&mut client, &id, &dir, "who").await);
    assert_eq!(said, [format!("{} true", id.as_str().unwrap())]);
}

const POKER: &str = r#"--! permissions: sessions
h7.command("poke", "Set another thread's model", function(args, ctx)
  h7.session(args):set_model("haiku")
end)
h7.command("draw", "Draw in another thread", function(args, ctx)
  h7.with(h7.session(args), function(c) c.status("drawn from elsewhere") end)
end)"#;

#[tokio::test]
async fn a_plugin_drives_another_thread_once_the_user_lets_it() {
    let server = Server::start();
    home_script(&server, "poker.luau", POKER);
    let (a, b) = (
        server.folder("a", "text.jsonl"),
        server.folder("b", "text.jsonl"),
    );
    // Its own window keeps it.
    let mut there = server.client().await;
    let target = open(&mut there, &b).await;
    let mut client = server.client().await;
    let id = open(&mut client, &a).await;
    let line = format!("poke {}", target.as_str().unwrap());
    let shown = run(&mut client, &id, &a, &line).await;
    let pick = (shown.iter())
        .find(|m| m["piece"]["kind"] == "pick")
        .cloned()
        .unwrap_or_else(|| panic!("{shown:?}"));
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(
        title.contains("poker plugin drive your other threads"),
        "{title}"
    );
    assert!(record(&mut client, &target).await["model"].is_null());
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    assert_eq!(record(&mut client, &target).await["model"], "haiku");
    let config = fs::read_to_string(server.home.join("config.toml")).unwrap();
    assert!(config.contains("sessions"), "{config}");
}

#[tokio::test]
async fn with_draws_in_the_other_threads_windows() {
    let server = Server::start();
    home_script(&server, "poker.luau", POKER);
    let (a, b) = (
        server.folder("a", "text.jsonl"),
        server.folder("b", "text.jsonl"),
    );
    let mut there = server.client().await;
    let target = open(&mut there, &b).await;
    let mut client = server.client().await;
    let id = open(&mut client, &a).await;
    let line = format!("draw {}", target.as_str().unwrap());
    let shown = run(&mut client, &id, &a, &line).await;
    assert!(
        !shown.iter().any(|m| m["piece"]["kind"] == "status"),
        "{shown:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline);
        let message = there.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "status" {
            assert_eq!(message["session_id"], target);
            assert_eq!(message["piece"]["text"], "drawn from elsewhere");
            break;
        }
    }
}

/// What a command shows reaches its window before what the scripts show
/// after it. It went from the request's thread once the plugins' thread
/// had moved on, so a timer due at once (or the `background_ended` of a
/// session the command started) could come first.
#[tokio::test]
async fn a_commands_notice_comes_before_what_runs_after_it() {
    let server = Server::start();
    home_script(
        &server,
        "order.luau",
        r#"h7.command("order", "Order", function(args, ctx)
  ctx.notify("first " .. args)
  h7.after(0, function(c) c.notify("second " .. args) end)
end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let run = |n: u32| {
        json!({"type":"command.run","session_id":id,"cwd":dir,"name":"order",
               "args":n.to_string()})
    };
    // Once the server loaded the script.
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.request(run(0)).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for n in 0..50 {
        if n > 0 {
            client.request(run(n)).await.unwrap();
        }
        let mut seen = Vec::new();
        while seen.len() < 2 {
            let message = client.next().await.expect("connection closed");
            let text = message["piece"]["text"].as_str().unwrap_or_default();
            if message["piece"]["kind"] == "notice" && text.ends_with(&format!(" {n}")) {
                seen.push(text.to_string());
            }
        }
        assert_eq!(seen, [format!("first {n}"), format!("second {n}")]);
    }
}

/// A timer runs with no thread: what it shows reaches every window, and
/// what it shows inside `h7.with` reaches that thread.
#[tokio::test]
async fn a_timer_reaches_windows_and_with_reaches_its_thread() {
    let server = Server::start();
    home_script(
        &server,
        "later.luau",
        r#"h7.command("later", "Later", function(_, ctx)
  local id = ctx.session:id()
  h7.after(100, function(c)
    c.notify("later " .. tostring(c.session))
    h7.with(h7.session(id), function(w) w.status("timed") end)
  end)
end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    run(&mut client, &id, &dir, "later").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut notice, mut status) = (false, false);
    while !(notice && status) {
        assert!(Instant::now() < deadline);
        let message = client.next().await.expect("connection closed");
        if message["type"] != "ui" {
            continue;
        }
        match message["piece"]["kind"].as_str() {
            Some("notice") => {
                assert_eq!(message["piece"]["text"], "later nil");
                assert!(message["session_id"].is_null(), "{message}");
                notice = true;
            }
            Some("status") if message["piece"]["text"] == "timed" => {
                assert_eq!(message["session_id"], id);
                status = true;
            }
            _ => {}
        }
    }
}

/// The fields of the v1 `SessionSnapshot` (docs/plugins/api.md), and the
/// handle's `key`.
const SNAPSHOT_FIELDS: [&str; 20] = [
    "action",
    "aliases",
    "asks",
    "attached_clients",
    "background",
    "busy",
    "chat_id",
    "cwd",
    "dormant",
    "effort",
    "key",
    "mode",
    "model",
    "name",
    "pinned",
    "rev",
    "session_id",
    "since_ms",
    "title",
    "waiting",
];

// The queue (unsent prompts, new in protocol 7) went to plugins with the
// rest of the record, though the v1 API does not have it.
#[tokio::test]
async fn plugins_read_only_the_v1_snapshot_fields() {
    let server = Server::start();
    home_script(
        &server,
        "fields.luau",
        r#"h7.command("fields", "List the fields", function(_, ctx)
  local function keys(t)
    local out = {}
    for k in pairs(t) do table.insert(out, k) end
    table.sort(out)
    return table.concat(out, " ")
  end
  for _, s in h7.sessions() do ctx.notify("list " .. keys(s)) end
  ctx.notify("info " .. keys(ctx.session:info()))
end)"#,
    );
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let send = |text: &str| json!({"type":"session.send","session_id":id,"text":text});
    client.request(send("write it")).await.unwrap();
    client.events_until("approval_needed").await;
    // Queued behind the turn that waits for its approval.
    client.request(send("then the docs")).await.unwrap();
    let said = notices(&run(&mut client, &id, &dir, "fields").await);
    assert_eq!(said.len(), 2, "{said:?}");
    for line in &said {
        let fields: Vec<&str> = line.split(' ').skip(1).collect();
        assert!(fields.contains(&"session_id"), "{line}");
        for field in fields {
            assert!(
                SNAPSHOT_FIELDS.contains(&field),
                "{field} is not in the v1 snapshot: {line}"
            );
        }
    }
}
