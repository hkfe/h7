//! Turning Claude's approvals off (`bypassPermissions`) from a plugin:
//! H7's own default plugins may (`/mode`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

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

/// The thread's mode once it is `want`, or what it is after 10 seconds:
/// `/mode` is the models plugin's (the plugin API v2), which sets it in its
/// VM after `command.run` answers.
async fn mode_becomes(client: &mut Client, id: &Value, want: &str) -> String {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let now = mode(client, id).await;
        if now == want || Instant::now() > until {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
    assert_eq!(
        mode_becomes(&mut client, &id, "bypassPermissions").await,
        "bypassPermissions"
    );
}

// Until Claude starts, a new thread's `mode` is `default` whatever Claude's
// own settings say: `may_bypass` tells a window that they turn approvals off.
#[tokio::test]
async fn a_thread_says_that_claude_s_own_settings_may_turn_approvals_off() {
    let server = Server::start();
    let dir = server.folder("work", "text.jsonl");
    let mut client = server.client().await;
    let settings = |mode: &str| {
        let text = json!({"permissions": {"defaultMode": mode}}).to_string();
        fs::write(server.claude_dir().join("settings.json"), text).unwrap();
    };
    fs::create_dir_all(server.claude_dir()).unwrap();
    let new = json!({"type":"session.open","cwd":dir});
    for (mode, may) in [("acceptEdits", false), ("bypassPermissions", true)] {
        settings(mode);
        let opened = client.request(new.clone()).await.unwrap();
        assert_eq!(opened["session"]["mode"], "default");
        assert_eq!(opened["session"]["may_bypass"], may, "{mode}");
    }
    // Read again when a window opens the thread, and settled by a mode.
    let opened = client.request(new).await.unwrap();
    let id = &opened["session"]["session_id"];
    settings("plan");
    let open = json!({"type":"session.open","cwd":dir,"session_id":id});
    let again = client.request(open.clone()).await.unwrap();
    assert_eq!(again["session"]["session_id"], *id);
    assert_eq!(again["session"]["may_bypass"], false);
    settings("bypassPermissions");
    let set = json!({"type":"session.set_mode","session_id":id,"mode":"default"});
    client.request(set).await.unwrap();
    let again = client.request(open).await.unwrap();
    assert_eq!(again["session"]["may_bypass"], false);
}
