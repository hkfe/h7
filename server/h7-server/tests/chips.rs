//! Context chips end to end (design spec 10.4): a v2 plugin attaches one
//! through `h7:GetService("Prompt")`, it shows in every window on the
//! thread, the next message takes it as a `<context>` block, and then it
//! goes. The plugin hears what became of it: `Sent`, or `Dismissed` when a
//! window removed it, and `Prompt:Chips` follows the thread's chips.
//!
//! The test plugins are `prompter` and `unprompted`
//! (tests/fixtures/plugins-v2).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// A server with `prompter` (Prompt and Sessions consented) and
/// `unprompted`.
fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("prompter"), &scripts.join("prompter"));
        copy_dir(&fixtures.join("unprompted"), &scripts.join("unprompted"));
        fs::write(
            home.join("consent.toml"),
            "[plugins.prompter]\nversion = \"0.5.0\"\n\
             items = [\"prompt\", \"sessions\", \"sessions:read\"]\n",
        )
        .unwrap();
    })
}

/// A window that shows chips.
async fn window(server: &Server, instance: &str) -> Client {
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client
        .hello_v8(json!({"kind":"tui","name":"h7-tui","version":"0.5.0",
                         "caps":["chips"],"instance":instance}))
        .await
        .unwrap();
    assert_eq!(hello["caps"], json!(["chips"]), "{hello}");
    client
}

/// A window that draws the plugins' status segments, on no thread: it
/// shows what `prompter` heard. Returns once the plugins have loaded.
async fn watcher(server: &Server) -> (Client, String) {
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client
        .hello_v8(json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
                         "caps":["view","ui.keys"],"instance":"00ff00ff00ff00ff",
                         "view":{"components":["Text","Row"],"surfaces":["segment"]}}))
        .await
        .unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("prompter/chips#w{window}");
    drawn(&mut client, &view, "prompter none").await;
    (client, view)
}

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// Reads until view `view` draws a text containing `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw {want:?} in time"));
        let tree = match message["type"].as_str() {
            Some("view.mount") => message["tree"].clone(),
            Some("view.patch") => message["ops"][0]["node"].clone(),
            _ => continue,
        };
        if message["view"] != view {
            continue;
        }
        let mut all = Vec::new();
        texts(&tree, &mut all);
        if let Some(text) = all.into_iter().find(|t| t.contains(want)) {
            return text;
        }
    }
}

/// The next `chips` message's chips.
async fn chips(client: &mut Client) -> Vec<Value> {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "chips" {
            return message["chips"].as_array().unwrap().clone();
        }
    }
}

async fn attach(client: &mut Client, id: &Value, dir: &Path, args: &str) {
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":"chip","args":args});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{result}");
}

#[tokio::test]
async fn a_chip_shows_in_two_windows_goes_with_the_message_and_then_goes() {
    let server = server();
    let (mut watch, view) = watcher(&server).await;
    let dir = server.folder("chips", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let mut b = window(&server, "fedcba9876543210").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    b.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    // Each window hears the thread has none yet.
    for window in [&mut a, &mut b] {
        assert_eq!(chips(window).await, Vec::<Value>::new());
    }

    attach(&mut a, &id, &dir, "").await;
    let mut chip = Value::Null;
    for window in [&mut a, &mut b] {
        let shown = chips(window).await;
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0]["plugin"], "prompter");
        assert_eq!(shown[0]["title"], "PR #212 · 2 failing checks");
        assert_eq!(shown[0]["body"], "error: tail");
        assert_eq!(shown[0]["sticky"], false);
        chip = shown[0]["id"].clone();
    }
    drawn(&mut watch, &view, "prompter attached | chips 1").await;

    a.request(json!({"type":"session.send","session_id":id,"text":"fix them"}))
        .await
        .unwrap();
    // Every message up to the turn's end: the user's message, and the
    // chips that are left (none).
    let mut seen = Vec::new();
    loop {
        let message = a.next().await.expect("connection closed");
        let done = message["event"]["kind"] == "turn_ended";
        seen.push(message);
        if done {
            break;
        }
    }
    let left = (seen.iter()).find(|m| m["type"] == "chips").unwrap();
    assert_eq!(left["chips"], json!([]));
    assert_eq!(chips(&mut b).await, Vec::<Value>::new());
    let user = (seen.iter())
        .find(|m| m["event"]["kind"] == "user")
        .unwrap();
    assert_eq!(
        user["event"]["context"],
        json!(["prompter: PR #212 · 2 failing checks"])
    );
    let text = user["event"]["text"].as_str().unwrap();
    assert!(text.ends_with("\n</context>\n\nfix them"), "{text}");
    // Claude got it.
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(log.contains("error: tail"), "{log}");
    // The plugin heard `Sent`, and its `Chips` value is empty.
    drawn(&mut watch, &view, "prompter sent | chips 0").await;

    // Gone: the other window cannot remove it any more.
    let gone = b
        .request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap_err();
    assert_eq!(gone["code"], "not_found", "{gone}");
}

#[tokio::test]
async fn a_window_that_comes_later_sees_the_chips_and_can_remove_one() {
    let server = server();
    let (mut watch, view) = watcher(&server).await;
    let dir = server.folder("late", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(chips(&mut a).await, Vec::<Value>::new());
    attach(&mut a, &id, &dir, "sticky").await;
    let shown = chips(&mut a).await;
    assert_eq!(shown[0]["sticky"], true);

    let mut late = window(&server, "00112233445566aa").await;
    late.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let seen = chips(&mut late).await;
    assert_eq!(seen, shown);

    let chip = seen[0]["id"].clone();
    late.request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap();
    for window in [&mut a, &mut late] {
        assert_eq!(chips(window).await, Vec::<Value>::new());
    }
    // The plugin heard the window remove it.
    drawn(&mut watch, &view, "prompter dismissed | chips 0").await;
}

#[tokio::test]
async fn a_window_without_chips_cannot_remove_one() {
    let server = Server::start();
    let dir = server.folder("old", "text.jsonl");
    let mut old = server.client().await;
    let opened = old
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    let refused = old
        .request(json!({"type":"session.chip_remove","session_id":id,"chip":1}))
        .await
        .unwrap_err();
    assert_eq!(refused["code"], "bad_request", "{refused}");
}

#[tokio::test]
async fn a_window_without_chips_sends_without_them() {
    let server = server();
    let _watch = watcher(&server).await;
    let dir = server.folder("unseen", "text.jsonl");
    let mut a = window(&server, "0123456789abcdef").await;
    let opened = a
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert_eq!(chips(&mut a).await, Vec::<Value>::new());
    attach(&mut a, &id, &dir, "").await;
    let chip = chips(&mut a).await[0]["id"].clone();

    let mut old = server.client().await;
    old.request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    old.request(json!({"type":"session.send","session_id":id,"text":"fix them"}))
        .await
        .unwrap();
    let events = old.events_until("turn_ended").await;
    let user = (events.iter())
        .find(|m| m["event"]["kind"] == "user")
        .unwrap();
    assert_eq!(user["event"]["text"], "fix them", "{user}");
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    assert!(!log.contains("error: tail"), "{log}");
    // The chip waits for a message from a window that showed it.
    a.request(json!({"type":"session.chip_remove","session_id":id,"chip":chip}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_plugin_that_does_not_declare_prompt_does_not_get_it() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client
        .hello_v8(json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
                         "caps":["view","ui.keys"],"instance":"00ff00ff00ff00ff",
                         "view":{"components":["Text","Row"],"surfaces":["segment"]}}))
        .await
        .unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let asked = format!("unprompted/asked#w{window}");
    let said = drawn(&mut client, &asked, "unprompted:").await;
    assert!(said.contains("h7/service_undeclared"), "{said}");
}
