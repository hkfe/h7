//! The debug tap: a client granted `debug` watches what the server does,
//! bounded and redacted; a `debug` client only watches.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn declaration(kind: &str, instance: &str, caps: &[&str]) -> Value {
    json!({"kind":kind,"name":format!("h7-{kind}"),"version":"0.3.0",
           "platform":{"os":"linux","arch":"x86_64","runtime":"rust"},
           "caps":caps,"instance":instance})
}

/// A protocol-7 client of `kind`, and its connection number.
async fn declared(server: &Server, kind: &str, instance: &str, caps: &[&str]) -> (Client, u64) {
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client
        .hello_v7(declaration(kind, instance, caps))
        .await
        .unwrap();
    let conn = hello["conn"].as_u64().unwrap();
    // The server lists its threads to a client once it has it: after
    // that, `debug.state` sees it too.
    client.news().await.unwrap();
    (client, conn)
}

/// A `debug` client tapping with `filter`.
async fn tapper(server: &Server, filter: Value) -> (Client, u64) {
    let (mut client, conn) = declared(server, "debug", "dddddddd", &["debug", "errors.v2"]).await;
    client
        .request(json!({"type":"debug.tap","filter":filter}))
        .await
        .unwrap();
    (client, conn)
}

/// The next tap record `pick` accepts; the ones before it.
async fn record(client: &mut Client, pick: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut before = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "no such record; saw {before:#?}");
        let message = client.next().await.expect("connection closed");
        if message["type"] != "tap" {
            continue;
        }
        let record = message["record"].clone();
        if pick(&record) {
            return (record, before);
        }
        before.push(record);
    }
}

fn is(record: &Value, kind: &str, conn: u64, kind_of_body: &str) -> bool {
    record["kind"] == kind && record["conn"] == conn && record["body"]["type"] == kind_of_body
}

#[tokio::test]
async fn a_tapper_sees_another_client_s_requests_and_replies() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({})).await;
    let (mut qa, conn) = declared(&server, "qa", "aaaaaaaa", &[]).await;
    qa.request(json!({"type":"sessions.list"})).await.unwrap();

    let (asked, _) = record(&mut tap, |r| is(r, "wire_in", conn, "sessions.list")).await;
    assert_eq!(asked["client_kind"], "qa");
    assert_eq!(asked["sensitive"], false);
    assert!(asked["bytes"].as_u64().unwrap() > 0);
    let id = asked["body"]["id"].clone();
    let (answered, _) = record(&mut tap, |r| {
        is(r, "wire_out", conn, "ok") && r["body"]["id"] == id
    })
    .await;
    assert!(
        answered["body"]["result"]["sessions"].is_array(),
        "{answered}"
    );
    assert_eq!(answered["sensitive"], true);
}

#[tokio::test]
async fn a_tapper_sees_clients_come_say_hello_and_go() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({"kinds":["life"]})).await;
    let (qa, conn) = declared(&server, "qa", "aaaaaaaa", &["ui.list"]).await;
    let (hello, before) = record(&mut tap, |r| {
        r["conn"] == conn && r["body"]["event"] == "hello"
    })
    .await;
    assert!(
        before
            .iter()
            .any(|r| r["conn"] == conn && r["body"]["event"] == "connected"),
        "{before:#?}"
    );
    assert_eq!(hello["kind"], "life");
    assert_eq!(hello["client_kind"], "qa");
    assert_eq!(hello["body"]["protocol"], 7);
    assert_eq!(hello["body"]["declaration"]["name"], "h7-qa");
    assert_eq!(hello["body"]["caps"], json!(["ui.list"]));
    drop(qa);
    record(&mut tap, |r| {
        r["conn"] == conn && r["body"]["event"] == "disconnected"
    })
    .await;
}

#[tokio::test]
async fn a_debug_client_is_read_only() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let (mut debug, _) = declared(&server, "debug", "dddddddd", &["debug", "errors.v2"]).await;
    let refused = debug
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "forbidden", "{refused}");
    let refused = debug
        .request(json!({"type":"commands.list","cwd":dir}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "forbidden", "{refused}");
    let listed = debug
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"], json!([]), "the open was not done");
    debug.request(json!({"type":"debug.state"})).await.unwrap();
}

#[tokio::test]
async fn debug_requests_need_the_debug_capability() {
    let server = Server::start();
    let (mut qa, _) = declared(&server, "qa", "aaaaaaaa", &["errors.v2"]).await;
    let refused = qa.request(json!({"type":"debug.tap"})).await.unwrap_err();
    assert_eq!(refused["code"], "forbidden", "{refused}");
    // A protocol-6 client knows no `forbidden`.
    let mut legacy = server.client().await;
    let refused = legacy
        .request(json!({"type":"debug.state"}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request", "{refused}");
}

#[tokio::test]
async fn lock_records_need_the_debug_lock_capability() {
    let server = Server::start();
    let (mut without, _) = declared(&server, "debug", "dddddddd", &["debug", "errors.v2"]).await;
    let refused = without
        .request(json!({"type":"debug.tap","filter":{"kinds":["lock"]}}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "forbidden", "{refused}");
    let caps = ["debug", "debug.lock", "errors.v2"];
    let (mut with, _) = declared(&server, "debug", "eeeeeeee", &caps).await;
    with.request(json!({"type":"debug.tap","filter":{"kinds":["lock"]}}))
        .await
        .unwrap();
    // Any request takes the hub's lock: its hold comes to the tapper.
    let (mut qa, _) = declared(&server, "qa", "aaaaaaaa", &[]).await;
    qa.request(json!({"type":"sessions.list"})).await.unwrap();
    let (held, _) = record(&mut with, |r| r["kind"] == "lock").await;
    assert_eq!(held["body"]["type"], "lock.held", "{held}");
}

#[tokio::test]
async fn the_filter_picks_a_client_and_the_tap_never_shows_itself() {
    let server = Server::start();
    let (mut a, conn_a) = declared(&server, "qa", "aaaaaaaa", &[]).await;
    let (mut b, conn_b) = declared(&server, "qa", "bbbbbbbb", &[]).await;
    let (mut tap, me) = tapper(&server, json!({"conns":[conn_b], "kinds":["wire_in"]})).await;
    tap.request(json!({"type":"sessions.list"})).await.unwrap();
    a.request(json!({"type":"sessions.list"})).await.unwrap();
    b.request(json!({"type":"backends.list"})).await.unwrap();
    let (seen, before) = record(&mut tap, |r| is(r, "wire_in", conn_b, "backends.list")).await;
    assert_eq!(seen["client_kind"], "qa");
    for r in &before {
        assert_eq!(r["conn"], conn_b, "{r}");
        assert_ne!(r["conn"], conn_a, "{r}");
        assert_ne!(r["conn"], me, "{r}");
    }
}

#[tokio::test]
async fn a_tapper_asking_for_claude_sees_its_stdin_and_stdout() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({"kinds":["claude_in","claude_out"]})).await;
    let dir = server.folder("chat", "text.jsonl");
    let mut chat = server.client().await;
    let opened = chat
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    chat.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let (sent, _) = record(&mut tap, |r| {
        r["kind"] == "claude_in" && r["body"]["type"] == "user"
    })
    .await;
    assert_eq!(sent["sensitive"], true);
    assert!(sent["body"]["pid"].as_u64().is_some(), "{sent}");
    assert_eq!(sent["body"]["line"]["message"]["content"], "hi", "{sent}");
    // Past the answer to `initialize`, which is hidden (below).
    let (printed, before) = record(&mut tap, |r| {
        r["kind"] == "claude_out" && r["body"]["type"] == "system"
    })
    .await;
    assert!(printed["body"]["line"].is_object(), "{printed}");
    // The filter asked for Claude's lines only.
    assert!(
        before
            .iter()
            .all(|r| r["kind"] == "claude_in" || r["kind"] == "claude_out"),
        "{before:#?}"
    );
}

// Claude's answer to `initialize` can hold the user's account details: a
// trace, which people share, shows only that it came.
#[tokio::test]
async fn a_tapper_never_sees_the_answer_to_initialize() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({"kinds":["claude_in","claude_out"]})).await;
    let dir = server.folder("chat", "text.jsonl");
    let control = json!({"initialize":{"account":{"email":"PRIVATE_SENTINEL"}}});
    std::fs::write(dir.join("fake-claude.control.json"), control.to_string()).unwrap();
    let mut chat = server.client().await;
    let opened = chat
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    chat.request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    let (_, before) = record(&mut tap, |r| {
        r["kind"] == "claude_out" && r["body"]["type"] == "system"
    })
    .await;
    let answers: Vec<&Value> = (before.iter())
        .filter(|r| r["kind"] == "claude_out")
        .collect();
    assert_eq!(answers.len(), 1, "{before:#?}");
    let line = answers[0]["body"]["line"].as_str().unwrap();
    assert!(line.starts_with("(hidden by H7"), "{line}");
    assert!(!json!(before).to_string().contains("PRIVATE_SENTINEL"));
}

#[tokio::test]
async fn a_tapper_asking_for_plugin_sees_a_command_run_and_fail() {
    let server = Server::start();
    let dir = server.temp.path().to_path_buf();
    let scripts = server.home.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(
        scripts.join("tapme.luau"),
        r#"h7.command("tapme", "", function() end)
h7.command("tapfail", "", function() error("nope") end)"#,
    )
    .unwrap();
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
            .any(|c| c["name"] == "tapme")
        {
            break;
        }
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (mut tap, _) = tapper(&server, json!({"kinds":["plugin"]})).await;
    client
        .request(json!({"type":"command.run","cwd":dir,"name":"tapme","args":""}))
        .await
        .unwrap();
    let (ran, before) = record(&mut tap, |r| r["body"]["plugin"] == "tapme").await;
    assert_eq!(ran["kind"], "plugin");
    assert_eq!(ran["body"]["type"], "plugin.call", "{ran}");
    assert!(ran["body"]["ms"].as_f64().is_some(), "{ran}");
    assert_eq!(ran["sensitive"], false);
    // Only what the filter named.
    assert!(before.iter().all(|r| r["kind"] == "plugin"), "{before:#?}");
    let _ = client
        .request(json!({"type":"command.run","cwd":dir,"name":"tapfail","args":""}))
        .await;
    let (failed, _) = record(&mut tap, |r| {
        r["body"]["plugin"] == "tapme" && r["body"]["type"] == "plugin.error"
    })
    .await;
    // The error's text is not in the tap.
    assert!(!failed.to_string().contains("nope"), "{failed}");
}

#[tokio::test]
async fn secrets_never_reach_the_tap() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({"types":["hello*"]})).await;
    let mut legacy = Client::connect(&server.endpoint).await;
    let hello = legacy
        .request(
            json!({"type":"hello","protocol":6,"client":"test","version":"0",
                        "nonce":"00112233445566778899aabbccddeeff"}),
        )
        .await
        .unwrap();
    assert_eq!(hello["type"], "hello_ok");
    assert!(hello["proof"].as_str().is_some_and(|p| !p.is_empty()));
    let (asked, _) = record(&mut tap, |r| r["body"]["type"] == "hello").await;
    assert_eq!(asked["body"]["nonce"], "…", "{asked}");
    let (answered, _) = record(&mut tap, |r| r["body"]["type"] == "hello_ok").await;
    assert_eq!(answered["body"]["proof"], "…", "{answered}");
}

#[tokio::test]
async fn debug_state_lists_the_clients() {
    let server = Server::start();
    let (_qa, conn) = declared(&server, "qa", "aaaaaaaa", &["ui.list"]).await;
    let (mut debug, me) = declared(&server, "debug", "dddddddd", &["debug"]).await;
    let state = debug.request(json!({"type":"debug.state"})).await.unwrap();
    assert_eq!(state["server"]["protocol"], json!([6, 8]));
    assert!(state["server"]["pid"].as_u64().unwrap() > 0);
    let clients = state["clients"].as_array().unwrap();
    let qa = clients.iter().find(|c| c["conn"] == conn).unwrap();
    assert_eq!(qa["kind"], "qa");
    assert_eq!(qa["name"], "h7-qa");
    assert_eq!(qa["caps"], json!(["ui.list"]));
    assert!(
        clients
            .iter()
            .any(|c| c["conn"] == me && c["kind"] == "debug")
    );
}

#[tokio::test]
async fn untap_stops_the_records() {
    let server = Server::start();
    let (mut tap, _) = tapper(&server, json!({})).await;
    let untapped = tap.request(json!({"type":"debug.untap"})).await.unwrap();
    assert_eq!(untapped["tapping"], true);
    // Records from before the untap may still be queued.
    let earlier = tap.queued().len();
    let (mut qa, _) = declared(&server, "qa", "aaaaaaaa", &[]).await;
    qa.request(json!({"type":"sessions.list"})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    tap.request(json!({"type":"sessions.list"})).await.unwrap();
    let later: Vec<Value> = tap.queued().into_iter().skip(earlier).collect();
    assert!(later.iter().all(|m| m["type"] != "tap"), "{later:#?}");
    let again = tap.request(json!({"type":"debug.untap"})).await.unwrap();
    assert_eq!(again["tapping"], false);
}
