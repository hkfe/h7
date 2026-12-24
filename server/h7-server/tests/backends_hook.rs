//! Backends through a running server: `Backends.Hook` (scope `hooks`)
//! gets the agent CLI's hook calls, a plugin without the scope is
//! refused, and `Backends.All` follows `[backends]` in config.toml. The
//! test plugins are `hooker` and `deaf` (tests/fixtures/plugins-v2).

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

/// A server with `hooker` and `deaf`, and Claude's hooks on.
fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[("H7_CLAUDE_INITIALIZE", "0")], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("hooker"), &scripts.join("hooker"));
        copy_dir(&fixtures.join("deaf"), &scripts.join("deaf"));
        fs::write(
            home.join("consent.toml"),
            "[plugins.hooker]\nversion = \"0.5.0\"\nitems = [\"backends\", \"backends:hooks\"]\n\
             [plugins.deaf]\nversion = \"0.5.0\"\nitems = [\"backends\"]\n",
        )
        .unwrap();
        let config = home.join("config.toml");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str("\n[hooks]\nenabled = true\n");
        fs::write(config, text).unwrap();
    })
}

/// A window that draws segments.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row"],"surfaces":["segment"]}})
}

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// The tree a mount or a root patch draws.
fn tree(message: &Value) -> Value {
    match message["type"].as_str() {
        Some("view.mount") => message["tree"].clone(),
        _ => message["ops"][0]["node"].clone(),
    }
}

/// Reads until view `view` draws a text containing `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw {want:?} in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if (kind == "view.mount" || kind == "view.patch") && message["view"] == view {
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            if let Some(text) = all.iter().find(|t| t.contains(want)) {
                return text.clone();
            }
        }
    }
}

/// Claude's `PreToolUse` hook reaches the plugin that holds `hooks`, with
/// its thread; the plugin without it was refused the signal.
#[tokio::test]
async fn a_hook_reaches_the_plugin_with_the_hooks_scope_only() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let refused = drawn(&mut client, &format!("deaf/refused#w{window}"), "deaf:").await;
    assert!(refused.contains("h7/scope_denied"), "{refused}");
    assert!(
        refused.contains("add hooks to [services] backends"),
        "{refused}"
    );
    let hooks = format!("hooker/hooks#w{window}");
    drawn(&mut client, &hooks, "hooker: none").await;

    let dir = server.folder("chat", "text.jsonl");
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let mut lines: Vec<String> = script.lines().map(String::from).collect();
    let hook = json!({"type":"control_request","request_id":"cli-hook-1","request":{
        "subtype":"hook_callback","callback_id":"h7-PreToolUse","tool_use_id":"toolu_1",
        "input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}}});
    lines.insert(1, hook.to_string());
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n") + "\n").unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"ping"}))
        .await
        .unwrap();
    drawn(&mut client, &hooks, "hooker: PreToolUse Bash thread").await;
}

/// `Backends.All` follows `[backends]`: enabling codex in config.toml
/// shows it enabled, with no restart.
#[tokio::test]
async fn backends_all_follows_the_backends_config() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let hooks = format!("hooker/hooks#w{window}");
    drawn(&mut client, &hooks, "codex off").await;

    // Replaced whole, never seen half written: the server reads it live.
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    let next = server.home.join("config.toml.next");
    fs::write(&next, text + "\n[backends.codex]\nenabled = true\n").unwrap();
    fs::rename(&next, &config).unwrap();
    drawn(&mut client, &hooks, "codex on").await;
}
