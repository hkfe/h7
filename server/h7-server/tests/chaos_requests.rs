//! Requests and the connection's reader, with a request held by a chaos
//! pause. Needs the `testkit` feature (`H7_CHAOS=request.panic=pause`).

#![cfg(feature = "testkit")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::json;
use support::{Client, Server};

// A window without lanes runs its requests one at a time. A clipboard
// reply must not wait behind the request before it: that one may be a
// key whose script waits on this very reply.
#[tokio::test]
async fn a_clipboard_reply_does_not_wait_behind_a_request_without_lanes() {
    let server = Server::start_with(&[("H7_CHAOS", "request.panic=pause:1-1")]);
    let mut window = Client::connect(&server.endpoint).await;
    let decl = json!({"kind":"tui","name":"h7-tui","version":"0.3.0",
        "platform":{"os":"linux","arch":"x86_64","runtime":"rust"},
        "caps":["clipboard"],"instance":"0123456789abcdef"});
    let hello = window.hello_v7(decl).await.unwrap();
    assert_eq!(hello["caps"], json!(["clipboard"]));
    // The first request is held where it is handled.
    window
        .send_line("{\"type\":\"sessions.list\",\"id\":900}\n")
        .await;
    let reached = server.home.join("chaos.request.panic.reached");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !reached.exists() {
        assert!(Instant::now() < deadline, "the request never paused");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Answered while it is held. No request is out, so: not_found.
    let stray = window
        .request(json!({"type":"clipboard.reply","req":1,"ok":true}))
        .await
        .unwrap_err();
    assert_eq!(stray["code"], "not_found", "{stray}");
    fs::write(server.home.join("chaos.request.panic.go"), b"").unwrap();
    loop {
        let message = window.next().await.expect("connection closed");
        if message["id"] == 900 {
            assert_eq!(message["type"], "ok", "{message}");
            break;
        }
    }
}
