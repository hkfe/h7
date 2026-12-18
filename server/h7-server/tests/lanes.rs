//! A connection granted `lanes` can answer an approval while a plugin
//! runs. Its limits count queued and running requests across all lanes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use h7_protocol::framing::{MAX_LINE, encode};
use serde_json::{Value, json};
use support::{Client, Server};

async fn connect(server: &Server, caps: &[&str]) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    let declaration = json!({"kind":"qa","name":"h7-qa","version":"0.3.0",
                             "caps":caps,"instance":"0123456789abcdef"});
    let hello = client.hello_v7(declaration).await.unwrap();
    for cap in caps {
        assert!(
            hello["caps"].as_array().unwrap().contains(&json!(cap)),
            "{hello}"
        );
    }
    let limits = &hello["limits"];
    if caps.contains(&"lanes") {
        assert_eq!(limits["in_flight"], 64);
        assert_eq!(limits["in_flight_bytes"], 32 * 1024 * 1024);
    } else {
        assert!(limits.get("in_flight").is_none());
        assert!(limits.get("in_flight_bytes").is_none());
    }
    client
}

// Hold the plugin thread until the test releases it, even on a machine
// where writing 32 MiB to the server takes a while. With a session, the
// pin tells the client when the command has started.
const SLOW: &str = r#"
h7.command("slow", "Wait for a file", function(path, ctx)
    if ctx.session then h7.pin_chat(ctx.session:status().session_id, true) end
    while not h7.fs.exists(path) do end
end)
"#;

/// A client in a folder where the slow command has loaded.
async fn setup(caps: &[&str]) -> (Server, Client, PathBuf) {
    let server = Server::start_with(&[
        ("H7_PLUGIN_BUDGET_MS", "30000"),
        ("H7_PLUGIN_CALL_WAIT_MS", "35000"),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("slow.luau"), SLOW).unwrap();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = connect(&server, caps).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let list = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        if list["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "slow")
        {
            return (server, client, dir);
        }
        assert!(Instant::now() < deadline, "the slow command never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn slow(id: u64, dir: &Path) -> Value {
    json!({"id":id,"type":"command.run","cwd":dir,"name":"slow","args":dir.join("release")})
}

/// In wire order, skipping events. `Client::request` would wait for a
/// particular id and hide which reply came first.
async fn reply(client: &mut Client) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ok" || message["type"] == "error" {
            return message;
        }
    }
}

#[tokio::test]
async fn an_approval_is_answered_while_commands_list_is_stalled() {
    let (_server, mut client, dir) = setup(&["lanes"]).await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = &opened["session"]["session_id"];
    client
        .request(json!({"type":"session.send","session_id":session,"text":"write it"}))
        .await
        .unwrap();
    let asked = client.events_until("approval_needed").await;
    let request = &asked.last().unwrap()["event"]["request_id"];

    let mut command = slow(100, &dir);
    command["session_id"] = session.clone();
    client.send_line(&encode(&command)).await;
    // The plugin must already be running when commands.list reaches it.
    loop {
        let message = client.next().await.unwrap();
        if message["type"] == "chats_changed" && message["chat"]["pinned"] == true {
            break;
        }
        assert_ne!(message["id"], 100, "{message}");
    }
    for id in 101..=103 {
        let list = json!({"id":id,"type":"commands.list","cwd":dir});
        client.send_line(&encode(&list)).await;
    }
    let approve = json!({"id":104,"type":"session.approve","session_id":session,
                         "request_id":request,"decision":"allow"});
    client.send_line(&encode(&approve)).await;
    let first = reply(&mut client).await;
    assert_eq!(first["id"], 104, "{first}");
    assert_eq!(first["type"], "ok", "{first}");

    // The fourth read can finish while the first three wait for the plugin.
    client
        .send_line(&encode(&json!({"id":105,"type":"sessions.list"})))
        .await;
    let read = reply(&mut client).await;
    assert_eq!(read["id"], 105, "{read}");
    assert_eq!(read["type"], "ok", "{read}");

    fs::write(dir.join("release"), "").unwrap();
    let mut ids = Vec::new();
    for _ in 0..4 {
        let message = reply(&mut client).await;
        assert_eq!(message["type"], "ok", "{message}");
        ids.push(message["id"].as_u64().unwrap());
    }
    ids.sort_unstable();
    assert_eq!(ids, [100, 101, 102, 103]);
}

/// With the UI lane full, a read is refused at once. The UI requests
/// finish in order when released and the same read then succeeds.
async fn at_limit(client: &mut Client, dir: &Path, count: u64) {
    let read = encode(&json!({"id":200,"type":"sessions.list"}));
    client.send_line(&read).await;
    let error = reply(client).await;
    assert_eq!(error["id"], 200, "{error}");
    assert_eq!(error["code"], "overloaded", "{error}");
    assert_eq!(error["retry"], true, "{error}");
    assert_eq!(error["after_ms"], 200, "{error}");

    fs::write(dir.join("release"), "").unwrap();
    for id in 100..100 + count {
        let message = reply(client).await;
        assert_eq!(message["id"], id, "{message}");
        assert_eq!(message["result"]["handled"], true, "{message}");
    }
    client.send_line(&read).await;
    let retried = reply(client).await;
    assert_eq!(retried["id"], 200, "{retried}");
    assert_eq!(retried["type"], "ok", "{retried}");
}

#[tokio::test]
async fn over_64_in_flight_is_overloaded() {
    let (_server, mut client, dir) = setup(&["lanes", "errors.v2"]).await;
    for id in 100..164 {
        client.send_line(&encode(&slow(id, &dir))).await;
    }
    at_limit(&mut client, &dir, 64).await;
}

#[tokio::test]
async fn over_32_mib_in_flight_is_overloaded() {
    let (_server, mut client, dir) = setup(&["lanes", "errors.v2"]).await;
    for id in 100..102 {
        // Two legal lines of exactly 16 MiB. The original bytes count
        // even though the JSON parser discards the padding.
        let mut line = slow(id, &dir).to_string();
        line.push_str(&" ".repeat(MAX_LINE - line.len()));
        line.push('\n');
        client.send_line(&line).await;
    }
    at_limit(&mut client, &dir, 2).await;
}

#[tokio::test]
async fn a_client_without_lanes_is_served_one_at_a_time() {
    let (_server, mut client, dir) = setup(&["errors.v2"]).await;
    client.send_line(&encode(&slow(100, &dir))).await;
    client
        .send_line(&encode(&json!({"id":101,"type":"sessions.list"})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    fs::write(dir.join("release"), "").unwrap();
    let first = reply(&mut client).await;
    assert_eq!(first["id"], 100, "{first}");
    assert_eq!(first["result"]["handled"], true, "{first}");
    let second = reply(&mut client).await;
    assert_eq!(second["id"], 101, "{second}");
    assert_eq!(second["type"], "ok", "{second}");
}

#[tokio::test]
async fn server_stop_replies_and_stops_with_lanes() {
    let mut server = Server::start();
    let mut client = connect(&server, &["lanes"]).await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
}
