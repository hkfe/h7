//! One runtime for the user's plugins, heard by threads in every folder,
//! through a real server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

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

async fn send(client: &mut Client, id: &Value, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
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

const COUNTER: &str = r#"local n = 0
h7.on("user", function(_, ctx)
  n = n + 1
  ctx.status(tostring(n))
end)"#;

#[tokio::test]
async fn one_plugin_instance_hears_threads_in_every_folder() {
    let server = Server::start();
    home_script(&server, "counter.luau", COUNTER);
    let a = server.folder("a", "text.jsonl");
    let b = server.folder("b", "text.jsonl");
    let mut one = server.client().await;
    let id = open(&mut one, &a).await;
    send(&mut one, &id, "hi").await;
    status(&mut one, "counter.luau", "1").await;
    let mut two = server.client().await;
    let id = open(&mut two, &b).await;
    send(&mut two, &id, "hi").await;
    status(&mut two, "counter.luau", "2").await;
}
