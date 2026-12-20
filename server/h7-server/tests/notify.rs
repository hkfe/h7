//! The `notify` permission through a real server. The harness sends notes
//! to a file (`H7_NOTIFY_SINK`): a test never shows a real notification.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;

/// Only the test's plugin.
const QUIET: &str = "[plugins]\ndisabled = [\"motion\", \"themes\", \"status\", \"agents\", \"thinking\", \"git\", \"chats\", \"models\", \"working\", \"saver\", \"autotitle\", \"approvals\", \"fork\", \"notifications\", \"discord\"]\n";

const NOTER: &str = r#"--! permissions: notify
h7.command("note", "Note", function(args, ctx)
  local ok, err = h7.os.notify({ title = args, body = "the body", tag = "h7-test" })
  ctx.notify(if ok then "ok" else ("error: " .. err.message))
end)"#;

fn notes(path: &Path) -> Vec<Value> {
    (fs::read_to_string(path).unwrap_or_default().lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Runs `/note <title>` until the server has loaded the script (it may
/// have looked before the test wrote it).
async fn note(client: &mut support::Client, dir: &Path, title: &str) {
    let start = Instant::now();
    loop {
        let run = json!({"type":"command.run","cwd":dir,"name":"note","args":title});
        if client.request(run).await.unwrap()["handled"] == true {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the script never loaded"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowed_plugin_notifies_and_the_note_goes_to_the_sink() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}{QUIET}\n[plugins.allowed]\nnoter = [\"notify\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("noter.luau"), NOTER).unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    note(&mut client, &dir, "Needs you").await;
    let sink = server.temp.path().join("notes.jsonl");
    until("the note", || notes(&sink).len() == 1).await;
    let note = &notes(&sink)[0];
    assert_eq!(note["title"], "Needs you");
    assert_eq!(note["body"], "the body");
    assert_eq!(note["tag"], "h7-test");
    assert_eq!(note["urgency"], "normal");
    assert_eq!(note["plugin"], "noter");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_is_asked_for_first_and_shows_nothing_meanwhile() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}{QUIET}")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("noter.luau"), NOTER).unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    note(&mut client, &dir, "first").await;
    let pick = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "pick" {
            break message;
        }
    };
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(
        title.starts_with("Let the noter plugin show notifications on this computer?"),
        "{title}"
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let config = server.home.join("config.toml");
    until("the grant", || {
        fs::read_to_string(&config)
            .unwrap()
            .contains("noter = [\"notify\"]")
    })
    .await;
    let sink = server.temp.path().join("notes.jsonl");
    assert!(notes(&sink).is_empty(), "the note that asked is dropped");
    note(&mut client, &dir, "second").await;
    until("the note", || notes(&sink).len() == 1).await;
    assert_eq!(notes(&sink)[0]["title"], "second");
}
