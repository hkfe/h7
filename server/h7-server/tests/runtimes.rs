//! One global runtime for the user's plugins, and one per trusted folder
//! for the folder's own, through a real server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn home_script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

/// A folder with the fake `claude`'s text chat and, if `scripts` has any,
/// its own `.h7/scripts`.
fn folder(server: &Server, name: &str, scripts: &[(&str, &str)]) -> PathBuf {
    let dir = server.folder(name, "text.jsonl");
    if !scripts.is_empty() {
        let own = dir.join(".h7").join("scripts");
        fs::create_dir_all(&own).unwrap();
        for (file, code) in scripts {
            fs::write(own.join(file), code).unwrap();
        }
    }
    dir
}

/// Says yes to trusting `dir`'s scripts.
async fn trust(client: &mut Client, dir: &Path) {
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let pick = (loaded["pieces"].as_array().unwrap().iter())
        .find(|p| p["piece"]["kind"] == "pick")
        .cloned()
        .expect("asked to trust the folder");
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

async fn send(client: &mut Client, id: &Value, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

/// Runs a command; the text of the notices it showed.
async fn run(client: &mut Client, id: &Value, dir: &Path, name: &str) -> Vec<String> {
    let before = client.queued().len();
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":name,"args":""});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{name}: {result}");
    (client.queued().into_iter().skip(before))
        .filter(|m| m["type"] == "ui" && m["piece"]["kind"] == "notice")
        .filter_map(|m| m["piece"]["text"].as_str().map(String::from))
        .collect()
}

/// The next status segment `key` shows with `text`.
async fn status(client: &mut Client, key: &str, text: &str) {
    loop {
        let message = client.next().await.expect("connection closed");
        let piece = &message["piece"];
        let kind = message["type"] == "ui" && piece["kind"] == "status";
        if kind && piece["key"] == key && piece["text"] == text {
            return;
        }
    }
}

fn log(server: &Server) -> String {
    fs::read_to_string(server.home.join("server.log")).unwrap_or_default()
}

const COUNTER: &str = r#"local n = 0
h7.on("user", function(_, ctx)
  n = n + 1
  ctx.status(tostring(n))
end)"#;

#[tokio::test]
async fn one_plugin_instance_hears_threads_in_every_folder() {
    let server = Server::start();
    home_script(&server, "counter.luau", COUNTER);
    let (a, b) = (folder(&server, "a", &[]), folder(&server, "b", &[]));
    let mut one = server.client().await;
    let id = open(&mut one, &a).await;
    send(&mut one, &id, "hi").await;
    status(&mut one, "counter.luau", "1").await;
    let mut two = server.client().await;
    let id = open(&mut two, &b).await;
    send(&mut two, &id, "hi").await;
    status(&mut two, "counter.luau", "2").await;
    // Plain folders make no runtime of their own.
    assert!(!log(&server).contains("a runtime for"), "{}", log(&server));
}

#[tokio::test]
async fn a_folder_plugin_hears_only_its_folder() {
    let server = Server::start();
    let echo = r#"local heard = {}
h7.on("user", function(event) table.insert(heard, event.session_id) end)
h7.command("heard", "Threads heard", function(_, ctx) ctx.notify(table.concat(heard, ",")) end)"#;
    let a = folder(&server, "a", &[("echo.luau", echo)]);
    let b = folder(&server, "b", &[]);
    let mut client = server.client().await;
    trust(&mut client, &a).await;
    let in_b = open(&mut client, &b).await;
    send(&mut client, &in_b, "hi").await;
    client.events_until("turn_ended").await;
    let in_a = open(&mut client, &a).await;
    send(&mut client, &in_a, "hi").await;
    client.events_until("turn_ended").await;
    let heard = run(&mut client, &in_a, &a, "heard").await;
    assert_eq!(heard, [in_a.as_str().unwrap()]);
}

#[tokio::test]
async fn the_bus_routes_folder_events_to_opted_in_home_handlers_and_home_events_to_all() {
    let server = Server::start();
    home_script(
        &server,
        "relay.luau",
        r#"local heard = {}
h7.on("beacon.ping", function() table.insert(heard, "uninvited") end)
h7.on("beacon.ping", function()
  table.insert(heard, "ping")
  h7.emit("reply", "first")
  h7.emit("reply", "second")
end, {from_folders = true})
h7.on("relay.reply", function(message) table.insert(heard, message) end)
h7.command("homeheard", "Home", function(_, ctx) ctx.notify(table.concat(heard, ",")) end)"#,
    );
    let beacon = r#"local heard = {}
h7.command("ping", "Ping", function() h7.emit("ping") end)
h7.on("beacon.ping", function() table.insert(heard, "ping") end, {from_folders = true})
h7.on("relay.reply", function(message) table.insert(heard, message) end)
h7.command("heard", "Folder", function(_, ctx) ctx.notify(table.concat(heard, ",")) end)"#;
    let a = folder(&server, "a", &[("beacon.luau", beacon)]);
    let b = folder(&server, "b", &[("beacon.luau", beacon)]);
    let mut one = server.client().await;
    let mut two = server.client().await;
    trust(&mut one, &a).await;
    trust(&mut two, &b).await;
    let in_a = open(&mut one, &a).await;
    let in_b = open(&mut two, &b).await;

    // The server may have scanned the home scripts before we wrote relay.luau.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = one
            .request(json!({"type":"commands.list","session_id":in_a,"cwd":a}))
            .await
            .unwrap();
        let commands = listed["commands"].as_array().unwrap();
        if commands.iter().any(|c| c["name"] == "homeheard") {
            break;
        }
        assert!(Instant::now() < deadline, "relay.luau was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    run(&mut one, &in_a, &a, "ping").await;
    assert_eq!(
        run(&mut one, &in_a, &a, "homeheard").await,
        ["ping,first,second"]
    );
    assert_eq!(
        run(&mut one, &in_a, &a, "heard").await,
        ["ping,first,second"]
    );
    // Even an opted-in handler in another folder misses the ping.
    assert_eq!(run(&mut two, &in_b, &b, "heard").await, ["first,second"]);
}

#[tokio::test]
async fn a_folder_command_or_key_replaces_a_global_one_only_there() {
    let server = Server::start();
    home_script(
        &server,
        "hi.luau",
        r#"h7.command("hi", "Home", function(_, ctx) ctx.notify("home") end)"#,
    );
    let mine = r#"h7.command("hi", "Mine", function(_, ctx) ctx.notify("folder") end)"#;
    let a = folder(&server, "a", &[("hi.luau", mine)]);
    let b = folder(&server, "b", &[]);
    let mut client = server.client().await;
    trust(&mut client, &a).await;
    let in_a = open(&mut client, &a).await;
    assert_eq!(run(&mut client, &in_a, &a, "hi").await, ["folder"]);
    let listed = client
        .request(json!({"type":"commands.list","session_id":in_a,"cwd":a}))
        .await
        .unwrap();
    let his: Vec<&Value> = (listed["commands"].as_array().unwrap().iter())
        .filter(|c| c["name"] == "hi")
        .collect();
    assert_eq!(his.len(), 1, "{his:?}");
    assert_eq!(his[0]["detail"], ".h7/scripts/hi.luau");
    let in_b = open(&mut client, &b).await;
    assert_eq!(run(&mut client, &in_b, &b, "hi").await, ["home"]);
}

#[tokio::test]
async fn a_home_library_serves_a_folder_plugin_and_registers_nothing_twice() {
    let server = Server::start();
    home_script(
        &server,
        "lib.luau",
        r#"h7.command("libcmd", "From the library", function(_, ctx) ctx.notify("global") end)
return { x = 41 }"#,
    );
    let user = r#"local lib = h7.require("lib")
h7.command("x", "Use the library", function(_, ctx) ctx.notify("x=" .. (lib.x + 1)) end)"#;
    let a = folder(&server, "a", &[("user.luau", user)]);
    let mut client = server.client().await;
    trust(&mut client, &a).await;
    let id = open(&mut client, &a).await;
    assert_eq!(run(&mut client, &id, &a, "x").await, ["x=42"]);
    assert_eq!(run(&mut client, &id, &a, "libcmd").await, ["global"]);
    let listed = client
        .request(json!({"type":"commands.list","session_id":id,"cwd":a}))
        .await
        .unwrap();
    let libs = (listed["commands"].as_array().unwrap().iter())
        .filter(|c| c["name"] == "libcmd")
        .count();
    assert_eq!(libs, 1, "{listed}");
}

#[tokio::test]
async fn trusting_a_folder_keeps_the_global_plugins_state() {
    let server = Server::start();
    home_script(&server, "counter.luau", COUNTER);
    let own = r#"h7.command("own", "Mine", function() end)"#;
    let a = folder(&server, "a", &[("own.luau", own)]);
    let b = folder(&server, "b", &[]);
    let mut client = server.client().await;
    let id = open(&mut client, &b).await;
    send(&mut client, &id, "hi").await;
    status(&mut client, "counter.luau", "1").await;
    trust(&mut client, &a).await;
    let id = open(&mut client, &a).await;
    send(&mut client, &id, "hi").await;
    status(&mut client, "counter.luau", "2").await;
}

#[tokio::test]
async fn a_folder_runtime_goes_when_unused() {
    let server = Server::start_with(&[("H7_FOLDER_IDLE_SECS", "1")]);
    let a = folder(&server, "a", &[("own.luau", "-- nothing")]);
    let mut client = server.client().await;
    trust(&mut client, &a).await;
    let id = open(&mut client, &a).await;
    // Made for the thread's events.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !log(&server).contains("a runtime for") {
        assert!(Instant::now() < deadline, "{}", log(&server));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !log(&server).contains("went, unused (0 folders)") {
        assert!(Instant::now() < deadline, "{}", log(&server));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_window_moving_to_another_folder_gets_its_keys() {
    let server = Server::start();
    let keyed = r#"h7.key("ctrl+g", "Go", function(ctx) ctx.notify("went") end)"#;
    let a = folder(&server, "a", &[("keyed.luau", keyed)]);
    let b = folder(&server, "b", &[]);
    let mut client = server.client().await;
    trust(&mut client, &a).await;
    client
        .request(json!({"type":"ui.load","cwd":b}))
        .await
        .unwrap();
    open(&mut client, &b).await;
    let id = open(&mut client, &a).await;
    let keys = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "keys" {
            break message["piece"]["bindings"].clone();
        }
    };
    let bound = (keys.as_array().unwrap().iter()).any(|b| b["key"] == "ctrl+g");
    assert!(bound, "{keys}");
    let key = json!({"type":"ui.key","session_id":id,"cwd":a,"key":"ctrl+g"});
    assert_eq!(client.request(key).await.unwrap()["handled"], true);
}
