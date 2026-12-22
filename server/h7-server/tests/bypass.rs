//! Turning Claude's approvals off (`bypassPermissions`) from a plugin:
//! H7's own default plugins may (`/mode`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use support::{Client, Server};

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

async fn mode(client: &mut Client, id: &Value) -> String {
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    let session = sessions.iter().find(|s| s["session_id"] == *id).unwrap();
    session["mode"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_default_mode_command_turns_approvals_off_without_asking() {
    let server = Server::start();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"mode","args":"bypassPermissions"});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);
    assert_eq!(mode(&mut client, &id).await, "bypassPermissions");
}
