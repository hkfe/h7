//! Protocols 7 and 8: the hello negotiates 6 to 8, and a client says who it is.
//! A protocol-6 hello (every v0.2.x window) is served as before.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn declaration(kind: &str, instance: &str, caps: &[&str]) -> Value {
    json!({"kind":kind,"name":format!("h7-{kind}"),"version":"0.3.0",
           "platform":{"os":"linux","arch":"x86_64","runtime":"rust"},
           "caps":caps,"instance":instance})
}

async fn connect(server: &Server) -> Client {
    Client::connect(&server.endpoint).await
}

/// Waits for `server.log` to hold `text`.
fn log_has(server: &Server, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        if log.contains(text) {
            return log;
        }
        assert!(Instant::now() < deadline, "no {text:?} in the log:\n{log}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn a_v6_hello_is_served_as_today() {
    let server = Server::start();
    let mut client = connect(&server).await;
    let hello = client.hello().await;
    assert_eq!(hello["protocol"], 6);
    for field in ["conn", "caps", "limits"] {
        assert!(hello.get(field).is_none(), "{field}: {hello}");
    }
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(listed["sessions"].is_array());
    log_has(&server, "hello: other test 0 inst v6-");
}

#[tokio::test]
async fn a_v6_hello_whose_declaration_does_not_parse_is_refused() {
    // Protocol 6 ignores a declaration's limits, but the hello is read
    // whole first: a `view.components` of `null` is no list, so the hello
    // cannot be read, and the connection closes.
    let server = Server::start();
    let mut client = connect(&server).await;
    let mut decl = declaration("qa", "0123456789abcdef", &["view", "BadCap"]);
    decl["view"] = json!({"components": null});
    let hello =
        json!({"type":"hello","id":1,"protocol":6,"client":"t","version":"0","declaration":decl});
    client.send_line(&format!("{hello}\n")).await;
    let refused = client.next().await.expect("an error");
    assert_eq!(refused["type"], "error", "{refused}");
    assert_eq!(refused["code"], "bad_request", "{refused}");
    assert!(client.next().await.is_none(), "the connection is closed");

    // Its limits alone are not checked at protocol 6: `BadCap` is served.
    let mut fine = connect(&server).await;
    let decl = declaration("qa", "0123456789abcdef", &["view", "BadCap"]);
    let hello = fine
        .request(json!({"type":"hello","protocol":6,"client":"t","version":"0","declaration":decl}))
        .await
        .unwrap();
    assert_eq!(hello["protocol"], 6);
}

#[tokio::test]
async fn a_v7_hello_gets_conn_caps_and_limits() {
    let server = Server::start();
    let mut client = connect(&server).await;
    let decl = declaration("qa", "0123456789abcdef", &["ui.list", "teleport"]);
    let hello = client.hello_v7(decl).await.unwrap();
    assert_eq!(hello["protocol"], 7);
    assert!(hello["conn"].as_u64().is_some(), "{hello}");
    assert_eq!(
        hello["caps"],
        json!(["ui.list"]),
        "unknown caps are not granted"
    );
    assert_eq!(hello["limits"]["max_line"], 16 * 1024 * 1024);
    assert!(hello["limits"]["backlog"].as_u64().unwrap() > 0);
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    assert!(listed["sessions"].is_array());
}

#[tokio::test]
async fn a_v7_hello_without_a_declaration_is_refused() {
    let server = Server::start();
    let mut client = connect(&server).await;
    let refused = client
        .request(json!({"type":"hello","protocol":7,"min_protocol":6,"client":"t","version":"0"}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request", "{refused}");
    assert!(client.next().await.is_none(), "the connection is closed");

    // A declaration out of its limits is refused too.
    let mut bad = connect(&server).await;
    let refused = bad
        .hello_v7(declaration("qa", "short", &[]))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request");
    assert!(refused["message"].as_str().unwrap().contains("instance"));
}

#[tokio::test]
async fn a_client_newer_than_the_server_is_told_what_it_speaks() {
    let server = Server::start();
    let mut client = connect(&server).await;
    let refused = client
        .request(json!({"type":"hello","protocol":10,"min_protocol":9,"client":"t","version":"0"}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "protocol_mismatch");
    let message = refused["message"].as_str().unwrap();
    // `h7 stop` of any version reads the first number and says hello again
    // with it: protocol 6 needs no declaration.
    assert!(message.contains("speaks protocol 6 to 8"), "{message}");
}

#[tokio::test]
async fn a_second_hello_is_refused() {
    let server = Server::start();
    let mut client = server.client().await;
    let again = client
        .request(json!({"type":"hello","protocol":6,"client":"t","version":"0"}))
        .await
        .unwrap_err();
    assert_eq!(again["code"], "bad_request");
    assert!(again["message"].as_str().unwrap().contains("already"));
    // The connection goes on as it was.
    client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_log_names_each_client_and_its_reconnects() {
    let server = Server::start();
    let instance = "7f3a9c1e7f3a9c1e";
    let mut first = connect(&server).await;
    let hello = first
        .hello_v7(declaration("tui", instance, &["ui.keys"]))
        .await
        .unwrap();
    let conn = hello["conn"].as_u64().unwrap();
    log_has(
        &server,
        &format!(
            "client {conn} hello: tui h7-tui 0.3.0 linux/x86_64 rust inst 7f3a9c1e protocol 7 caps ui.keys"
        ),
    );
    drop(first);
    let mut again = connect(&server).await;
    let hello = again
        .hello_v7(declaration("tui", instance, &["ui.keys"]))
        .await
        .unwrap();
    let next = hello["conn"].as_u64().unwrap();
    log_has(
        &server,
        &format!(
            "client {next} hello: tui h7-tui 0.3.0 linux/x86_64 rust inst 7f3a9c1e protocol 7 caps ui.keys (instance 7f3a9c1e was client {conn})"
        ),
    );
}

#[tokio::test]
async fn a_qa_client_does_not_take_startup_warnings() {
    let mut server = Server::start();
    let work = server.folder("work", "resume.jsonl");
    let project = server
        .claude_dir()
        .join("projects")
        .join(support::project_key(&work));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"fix it"},"cwd":work,"sessionId":"c-bad"});
    fs::write(project.join("c-bad.jsonl"), format!("{user}\n")).unwrap();
    server.kill();
    fs::write(
        server.home.join("threads.json"),
        json!({"threads":[{"id":"s1-1","chat_id":"c-bad","cwd":work,"effort":"warp","title":"fix the loader"}]})
            .to_string(),
    )
    .unwrap();
    server.restart();
    let mut qa = connect(&server).await;
    qa.hello_v7(declaration("qa", "aaaaaaaaaaaaaaaa", &[]))
        .await
        .unwrap();
    log_has(&server, "cannot reopen chat c-bad");
    // Nothing comes to the QA client: the warning waits for a window.
    tokio::time::sleep(Duration::from_millis(500)).await;
    qa.request(json!({"type":"sessions.list"})).await.unwrap();
    let is_notice = |m: &Option<Value>| {
        m.as_ref()
            .is_some_and(|m| m["type"] == "ui" && m["piece"]["kind"] == "notice")
    };
    let queued = qa.queued();
    assert!(
        !queued.iter().any(|m| is_notice(&Some(m.clone()))),
        "{queued:?}"
    );
    let mut window = connect(&server).await;
    window
        .hello_v7(declaration("tui", "bbbbbbbbbbbbbbbb", &[]))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let message = window.next().await;
        if is_notice(&message) {
            let text = message.unwrap()["piece"]["text"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                text.starts_with("could not reopen fix the loader"),
                "{text}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "the window got no warning");
    }
}

const KEYS: &str = r#"h7.key("ctrl+g", "go", function(ctx) ctx.notify("went") end)"#;

/// What `ui.load` gives `client` for `dir`, by piece kind.
async fn loaded_kinds(client: &mut Client, dir: &std::path::Path) -> Vec<String> {
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    (loaded["pieces"].as_array().unwrap().iter())
        .map(|p| p["piece"]["kind"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn a_v7_client_gets_only_the_pieces_it_declared() {
    pieces_go_by_caps(7).await;
}

#[tokio::test]
async fn a_v8_client_gets_only_the_pieces_it_declared() {
    pieces_go_by_caps(8).await;
}

/// A client speaking `protocol` gets the UI pieces it asked for, and no
/// others.
async fn pieces_go_by_caps(protocol: u32) {
    let server = Server::start();
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("keys.luau"), KEYS).unwrap();
    let work = server.folder("work", "text.jsonl");

    let mut legacy = server.client().await;
    assert!(
        loaded_kinds(&mut legacy, &work)
            .await
            .contains(&"keys".to_string())
    );

    let mut with = connect(&server).await;
    let hello = with
        .hello_at(
            protocol,
            declaration("qa", "cccccccccccccccc", &["ui.keys"]),
        )
        .await
        .unwrap();
    assert_eq!(hello["protocol"], protocol);
    assert!(
        loaded_kinds(&mut with, &work)
            .await
            .contains(&"keys".to_string())
    );

    let mut without = connect(&server).await;
    without
        .hello_at(protocol, declaration("qa", "dddddddddddddddd", &[]))
        .await
        .unwrap();
    assert!(
        !loaded_kinds(&mut without, &work)
            .await
            .contains(&"keys".to_string())
    );
    // What needs no capability still comes.
    let ran = without
        .request(json!({"type":"ui.key","cwd":work,"key":"ctrl+g","columns":80,"rows":24}))
        .await
        .unwrap();
    assert_eq!(ran["handled"], true);
    let notice = without
        .queued()
        .into_iter()
        .any(|m| m["type"] == "ui" && m["piece"]["text"] == "went");
    assert!(notice, "{:?}", without.queued());
}

#[tokio::test]
async fn a_qa_client_watching_a_thread_is_not_a_window_on_it() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut qa = connect(&server).await;
    qa.hello_v7(declaration("qa", "0123456789abcdef", &[]))
        .await
        .unwrap();
    let opened = qa
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let attached = |listed: &Value| {
        (listed["sessions"].as_array().unwrap().iter())
            .find(|s| s["session_id"] == id)
            .map(|s| s["attached_clients"].clone())
    };
    let listed = qa.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(attached(&listed), Some(json!(0)), "{listed}");
    // A protocol-6 window on it counts.
    let mut window = connect(&server).await;
    window.hello().await;
    window
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let listed = qa.request(json!({"type":"sessions.list"})).await.unwrap();
    assert_eq!(attached(&listed), Some(json!(1)), "{listed}");
}

#[tokio::test]
async fn clipboard_is_granted_to_windows_and_replies_need_a_request() {
    let server = Server::start();
    let mut window = connect(&server).await;
    let decl = declaration("tui", "0123456789abcdef", &["clipboard"]);
    let hello = window.hello_v7(decl).await.unwrap();
    assert_eq!(hello["caps"], json!(["clipboard"]));
    // No plugin asked this window for anything.
    let stray = window
        .request(json!({"type":"clipboard.reply","req":1,"ok":true}))
        .await
        .unwrap_err();
    assert_eq!(stray["code"], "not_found", "{stray}");

    let mut without = connect(&server).await;
    let decl = declaration("tui", "0123456789abcdef", &[]);
    without.hello_v7(decl).await.unwrap();
    let refused = without
        .request(json!({"type":"clipboard.reply","req":1,"ok":true}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request", "{refused}");

    // Read-only, a debug client could never answer one.
    let mut debug = connect(&server).await;
    let decl = declaration("debug", "0123456789abcdef", &["clipboard", "debug"]);
    let hello = debug.hello_v7(decl).await.unwrap();
    assert_eq!(hello["caps"], json!(["debug"]));
}
