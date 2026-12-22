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
            // The last list's slot is given back just after its reply.
            tokio::time::sleep(Duration::from_millis(200)).await;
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

// A `/claude:` send reads the folder's last command list: it and an
// interrupt behind it do not wait for a script that holds the plugins.
#[tokio::test]
async fn a_claude_name_and_an_interrupt_do_not_wait_for_a_slow_script() {
    let (_server, mut client, dir) = setup(&["lanes", "commands.claude"]).await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = &opened["session"]["session_id"];
    // A chat to pin: the slow command says so when it has started.
    client
        .request(json!({"type":"session.send","session_id":session,"text":"write it"}))
        .await
        .unwrap();
    client.events_until("approval_needed").await;
    client
        .request(json!({"type":"commands.list","cwd":dir,"session_id":session}))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut command = slow(100, &dir);
    command["session_id"] = session.clone();
    client.send_line(&encode(&command)).await;
    loop {
        let message = client.next().await.unwrap();
        if message["type"] == "chats_changed" && message["chat"]["pinned"] == true {
            break;
        }
        assert_ne!(message["id"], 100, "{message}");
    }
    let send = json!({"id":101,"type":"session.send","session_id":session,
                      "text":"/claude:compact now"});
    client.send_line(&encode(&send)).await;
    let interrupt = json!({"id":102,"type":"session.interrupt","session_id":session});
    client.send_line(&encode(&interrupt)).await;
    let started = Instant::now();
    for id in [101, 102] {
        let message = reply(&mut client).await;
        assert_eq!(message["id"], id, "{message}");
        assert_eq!(message["type"], "ok", "{message}");
        assert!(message.get("code").is_none(), "{message}");
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );

    fs::write(dir.join("release"), "").unwrap();
    let message = reply(&mut client).await;
    assert_eq!(message["id"], 100, "{message}");
}

// A folder runtime that loads as the command lists are brought up to
// date: a `/claude:` send in another folder does not wait for it.
#[tokio::test]
async fn a_claude_name_does_not_wait_for_a_folder_runtime_to_load() {
    let server = Server::start_with(&[
        ("H7_PLUGIN_BUDGET_MS", "30000"),
        ("H7_PLUGIN_CALL_WAIT_MS", "200"),
    ]);
    let mut client = connect(&server, &["lanes", "commands.claude"]).await;
    let other = server.folder("other", "text.jsonl");
    let own = other.join(".h7").join("scripts");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("quick.luau"), QUICK).unwrap();
    let loaded = client
        .request(json!({"type":"ui.load","cwd":other}))
        .await
        .unwrap();
    let pick = (loaded["pieces"].as_array().unwrap().iter())
        .find(|p| p["piece"]["kind"] == "pick")
        .cloned()
        .expect("asked to trust the folder");
    let trust = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(trust).await.unwrap();
    // A window each: a thread keeps its folder's list, and a window's
    // empty thread closes when it opens another.
    let dir = server.folder("chat", "text.jsonl");
    let mut chat = connect(&server, &["lanes", "commands.claude"]).await;
    let mut sessions = Vec::new();
    for (window, cwd) in [(&mut client, &other), (&mut chat, &dir)] {
        let opened = window
            .request(json!({"type":"session.open","cwd":cwd}))
            .await
            .unwrap();
        let session = opened["session"]["session_id"].clone();
        window
            .request(json!({"type":"commands.list","cwd":cwd,"session_id":session}))
            .await
            .unwrap();
        sessions.push(session);
    }
    assert!(has_command(&mut client, &other, "quick").await);
    // The folder's runtime goes with its scripts; a slow one comes back,
    // loaded once the lists are brought up to date.
    fs::remove_dir_all(&own).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while has_command(&mut client, &other, "quick").await {
        assert!(Instant::now() < deadline, "the runtime never went");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    fs::create_dir_all(&own).unwrap();
    // Loading holds the plugin thread until the test releases it, or for
    // 0.9 s at most (a load has 1 s). Which ended it names its command.
    let release = other.join("release");
    let slow = format!(
        "local t = os.clock()\n\
         while not h7.fs.exists([[{0}]]) and os.clock() - t < 0.9 do end\n\
         h7.command(h7.fs.exists([[{0}]]) and \"released\" or \"timed_out\", \"\", function() end)\n",
        release.display()
    );
    fs::write(own.join("slow.luau"), slow).unwrap();
    // The plugin thread is loading it once a folder with no list yet gets
    // no answer in time.
    let deadline = Instant::now() + Duration::from_secs(10);
    for n in 0.. {
        let fresh = server.folder(&format!("fresh{n}"), "text.jsonl");
        let list = json!({"type":"commands.list","cwd":fresh});
        if client.request(list).await.is_err() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the slow runtime never started:\n{}",
            log_of(&server)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Answered while the runtime still loads: it ends only once released.
    chat.request(json!({"type":"session.send","session_id":sessions[1],
                        "text":"/claude:compact now"}))
        .await
        .unwrap();
    fs::write(&release, "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if has_command(&mut client, &other, "released").await {
            break;
        }
        assert!(
            !has_command(&mut client, &other, "timed_out").await,
            "the send waited for the runtime to load:\n{}",
            log_of(&server)
        );
        assert!(
            Instant::now() < deadline,
            "the slow runtime never loaded:\n{}",
            log_of(&server)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The server's log, for a failure.
fn log_of(server: &Server) -> String {
    fs::read_to_string(server.home.join("server.log")).unwrap_or_default()
}

const QUICK: &str = "h7.command(\"quick\", \"Loaded quickly\", function() end)\n";

/// Whether `cwd`'s command list has `name`; false when it is busy.
async fn has_command(client: &mut Client, cwd: &Path, name: &str) -> bool {
    let list = json!({"type":"commands.list","cwd":cwd});
    let Ok(list) = client.request(list).await else {
        return false;
    };
    (list["commands"].as_array().unwrap().iter()).any(|c| c["name"] == name)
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

// Without lanes a full queue refuses, so the reader goes on reading
// (a clipboard reply must still reach a script that waits on it).
#[tokio::test]
async fn a_full_queue_without_lanes_is_overloaded() {
    let (_server, mut client, dir) = setup(&["errors.v2"]).await;
    client.send_line(&encode(&slow(100, &dir))).await;
    // 100 runs; the next 64 wait in the queue.
    tokio::time::sleep(Duration::from_millis(300)).await;
    for id in 101..165 {
        client.send_line(&encode(&slow(id, &dir))).await;
    }
    client
        .send_line(&encode(&json!({"id":200,"type":"sessions.list"})))
        .await;
    let error = reply(&mut client).await;
    assert_eq!(error["id"], 200, "{error}");
    assert_eq!(error["code"], "overloaded", "{error}");
    assert_eq!(error["retry"], true, "{error}");
    assert_eq!(error["after_ms"], 200, "{error}");
    fs::write(dir.join("release"), "").unwrap();
    for id in 100..165 {
        let message = reply(&mut client).await;
        assert_eq!(message["id"], id, "{message}");
    }
}

#[tokio::test]
async fn server_stop_replies_and_stops_with_lanes() {
    let mut server = Server::start();
    let mut client = connect(&server, &["lanes"]).await;
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
}

/// Opens a thread in `dir` and starts the slow command on it: once this
/// returns, the command holds the plugin thread (and the UI lane). The
/// thread has a turn waiting for an approval, so it has a chat to pin.
async fn running_slow(client: &mut Client, dir: &Path, id: u64) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"write it"}))
        .await
        .unwrap();
    client.events_until("approval_needed").await;
    let mut command = slow(id, dir);
    command["session_id"] = session.clone();
    client.send_line(&encode(&command)).await;
    loop {
        let message = client.next().await.unwrap();
        if message["type"] == "chats_changed" && message["chat"]["pinned"] == true {
            return session;
        }
        assert_ne!(message["id"], id, "{message}");
    }
}

/// Replies to `count` requests, sorted by id.
async fn replies(client: &mut Client, count: usize) -> Vec<Value> {
    let mut all = Vec::new();
    for _ in 0..count {
        all.push(reply(client).await);
    }
    all.sort_by_key(|m| m["id"].as_u64());
    all
}

#[tokio::test]
async fn a_fifth_read_waits_behind_four() {
    let (_server, mut client, dir) = setup(&["lanes"]).await;
    let session = running_slow(&mut client, &dir, 100).await;
    // Four reads that need the plugin thread take the four read slots.
    for id in 101..=104 {
        let list = json!({"id":id,"type":"commands.list","cwd":dir});
        client.send_line(&encode(&list)).await;
    }
    client
        .send_line(&encode(&json!({"id":105,"type":"sessions.list"})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The control lane is free: its reply comes first, the fifth read's
    // does not, since it has no slot until the plugin lets go.
    let interrupt = json!({"id":106,"type":"session.interrupt","session_id":session});
    client.send_line(&encode(&interrupt)).await;
    let first = reply(&mut client).await;
    assert_eq!(first["id"], 106, "{first}");

    fs::write(dir.join("release"), "").unwrap();
    let ids: Vec<_> = replies(&mut client, 6)
        .await
        .iter()
        .map(|m| {
            assert_eq!(m["type"], "ok", "{m}");
            m["id"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(ids, [100, 101, 102, 103, 104, 105]);
}

#[tokio::test]
async fn overload_without_errors_v2_is_busy() {
    let (_server, mut client, dir) = setup(&["lanes"]).await;
    for id in 100..164 {
        client.send_line(&encode(&slow(id, &dir))).await;
    }
    client
        .send_line(&encode(&json!({"id":200,"type":"sessions.list"})))
        .await;
    let error = reply(&mut client).await;
    assert_eq!(error["id"], 200, "{error}");
    assert_eq!(error["code"], "busy", "{error}");
    assert!(error.get("retry").is_none(), "{error}");
    assert!(error.get("after_ms").is_none(), "{error}");
    fs::write(dir.join("release"), "").unwrap();
    for id in 100..164 {
        let message = reply(&mut client).await;
        assert_eq!(message["id"], id, "{message}");
    }
}

#[tokio::test]
async fn an_approval_is_admitted_with_the_lanes_full() {
    let (_server, mut client, dir) = setup(&["lanes", "errors.v2"]).await;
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
    // The send's slot is given back just after its reply.
    tokio::time::sleep(Duration::from_millis(200)).await;
    for id in 100..164 {
        client.send_line(&encode(&slow(id, &dir))).await;
    }
    client
        .send_line(&encode(&json!({"id":200,"type":"sessions.list"})))
        .await;
    let error = reply(&mut client).await;
    assert_eq!(error["id"], 200, "{error}");
    assert_eq!(error["code"], "overloaded", "{error}");
    // A turn waits on this one: it is not refused.
    let approve = json!({"id":201,"type":"session.approve","session_id":session,
                         "request_id":request,"decision":"allow"});
    client.send_line(&encode(&approve)).await;
    let approved = reply(&mut client).await;
    assert_eq!(approved["id"], 201, "{approved}");
    assert_eq!(approved["type"], "ok", "{approved}");
    fs::write(dir.join("release"), "").unwrap();
    for id in 100..164 {
        let message = reply(&mut client).await;
        assert_eq!(message["id"], id, "{message}");
    }
}

#[tokio::test]
async fn an_id_may_be_reused_while_its_first_request_runs() {
    let (_server, mut client, dir) = setup(&["lanes", "errors.v2"]).await;
    running_slow(&mut client, &dir, 100).await;
    client
        .send_line(&encode(&json!({"id":100,"type":"sessions.list"})))
        .await;
    let read = reply(&mut client).await;
    assert_eq!(read["id"], 100, "{read}");
    assert_eq!(read["type"], "ok", "{read}");
    assert!(read["result"].get("sessions").is_some(), "{read}");
    fs::write(dir.join("release"), "").unwrap();
    let command = reply(&mut client).await;
    assert_eq!(command["id"], 100, "{command}");
    assert_eq!(command["result"]["handled"], true, "{command}");
}

#[tokio::test]
async fn server_stop_answers_every_admitted_request() {
    let (mut server, mut client, dir) = setup(&["lanes", "errors.v2"]).await;
    running_slow(&mut client, &dir, 100).await;
    // Queued behind the running command, and a read that waits on it
    // (or, if the stop comes first, is refused).
    client.send_line(&encode(&slow(101, &dir))).await;
    let list = json!({"id":102,"type":"commands.list","cwd":dir});
    client.send_line(&encode(&list)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    client
        .send_line(&encode(&json!({"id":103,"type":"server.stop"})))
        .await;
    // The stop and the refusal of what had not started come while the
    // command still runs.
    let mut seen = Vec::new();
    while !(seen.iter().any(|m: &Value| m["id"] == 101) && seen.iter().any(|m| m["id"] == 103)) {
        seen.push(reply(&mut client).await);
    }
    fs::write(dir.join("release"), "").unwrap();
    while seen.len() < 4 {
        seen.push(reply(&mut client).await);
    }
    seen.sort_by_key(|m| m["id"].as_u64());
    assert_eq!(seen[0]["id"], 100, "{seen:?}");
    assert_eq!(seen[0]["result"]["handled"], true, "{seen:?}");
    assert_eq!(seen[1]["id"], 101, "{seen:?}");
    assert_eq!(seen[1]["code"], "unavailable", "{seen:?}");
    assert_eq!(seen[2]["id"], 102, "{seen:?}");
    assert!(
        seen[2]["type"] == "ok" || seen[2]["code"] == "unavailable",
        "{seen:?}"
    );
    assert_eq!(seen[3]["id"], 103, "{seen:?}");
    assert_eq!(seen[3]["type"], "ok", "{seen:?}");
    assert!(server.wait_exit().success());
}

/// Many long descriptions: one `commands.list` reply is megabytes, far
/// more than a pipe holds for a client that does not read.
const BIG: &str = r#"
local text = string.rep("x", 10000)
for i = 1, 600 do
    h7.command("big" .. i, text, function() end)
end
"#;

#[tokio::test]
async fn a_stop_does_not_wait_for_a_client_that_stopped_reading() {
    let mut server = Server::start_with(&[
        ("H7_PLUGIN_BUDGET_MS", "4000"),
        ("H7_PLUGIN_CALL_WAIT_MS", "35000"),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("slow.luau"), SLOW).unwrap();
    fs::write(scripts.join("big.luau"), BIG).unwrap();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let mut client = connect(&server, &["lanes"]).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let list = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        let names: Vec<_> = list["commands"].as_array().unwrap().iter().collect();
        if names.iter().any(|c| c["name"] == "slow") && names.iter().any(|c| c["name"] == "big600")
        {
            break;
        }
        assert!(Instant::now() < deadline, "the commands never loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The command holds the plugin until its budget ends it; the list
    // waits for the plugin, then queues its big reply after the stop.
    client.send_line(&encode(&slow(100, &dir))).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let list = json!({"id":101,"type":"commands.list","cwd":dir});
    client.send_line(&encode(&list)).await;
    client
        .send_line(&encode(&json!({"id":102,"type":"server.stop"})))
        .await;
    // The client reads nothing more.
    let deadline = Instant::now() + Duration::from_secs(45);
    while !server.exited() {
        assert!(Instant::now() < deadline, "the server did not stop");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(client);
}

#[cfg(unix)]
#[tokio::test]
async fn a_half_closed_client_gets_every_reply() {
    let (_server, mut client, dir) = setup(&["lanes"]).await;
    running_slow(&mut client, &dir, 100).await;
    let list = json!({"id":101,"type":"commands.list","cwd":dir});
    client.send_line(&encode(&list)).await;
    client.send_line(&encode(&slow(102, &dir))).await;
    client
        .send_line(&encode(&json!({"id":103,"type":"sessions.list"})))
        .await;
    client.close_write().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    fs::write(dir.join("release"), "").unwrap();
    let ids: Vec<_> = replies(&mut client, 4)
        .await
        .iter()
        .map(|m| {
            assert_eq!(m["type"], "ok", "{m}");
            m["id"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(ids, [100, 101, 102, 103]);
}
