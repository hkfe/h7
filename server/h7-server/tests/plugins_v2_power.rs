//! The services M3.1d wires to v2 plugins, through a running server, one
//! test plugin each (tests/fixtures/plugins-v2): `agentic` (Agents),
//! `provider` and `consumer` (Plugins).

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

/// A server with the test plugins `names`, `consent` as `consent.toml`
/// and `prepare` run on its home.
fn server(names: &[&str], consent: &str, prepare: impl FnOnce(&Path)) -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        let scripts = home.join("scripts");
        for name in names {
            copy_dir(&fixtures.join(name), &scripts.join(name));
        }
        fs::write(home.join("consent.toml"), consent).unwrap();
        prepare(home);
    })
}

/// A window that draws segments and floats.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row","Column","List","TextField","Table"],
                   "surfaces":["segment","float"]}})
}

/// How H7 keys a folder in `trusted.json`.
fn folder_key(dir: &Path) -> String {
    let resolved = fs::canonicalize(dir).unwrap();
    let text = resolved.to_string_lossy().into_owned();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

fn tree(message: &Value) -> Value {
    match message["type"].as_str() {
        Some("view.mount") => message["tree"].clone(),
        _ => message["ops"][0]["node"].clone(),
    }
}

/// Reads until view `view` draws a text containing `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw {want:?} in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if (kind == "view.mount" || kind == "view.patch") && message["view"] == view {
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            if let Some(found) = all.into_iter().find(|t| t.contains(want)) {
                return found;
            }
        }
    }
}

/// Reads until a toast action whose text passes `done`: that text.
async fn toast(client: &mut Client, done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message =
            (client.next_within(left).await).unwrap_or_else(|| panic!("no toast in time"));
        let piece = &message["piece"];
        if message["type"] == "ui" && piece["kind"] == "action" && piece["name"] == "toast" {
            let text = piece["arg"].as_str().unwrap_or_default();
            if done(text) {
                return text.to_string();
            }
        }
    }
}

#[tokio::test]
async fn a_v2_plugin_follows_subagents_and_starts_a_thread_only_where_trusted() {
    let trusted = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
    for dir in [trusted.path(), elsewhere.path()] {
        fs::copy(fixtures.join("text.jsonl"), dir.join("fake-claude.jsonl")).unwrap();
    }
    let key = folder_key(trusted.path());
    let server = server(
        &["agentic"],
        "[plugins.agentic]\nversion = \"0.5.0\"\n\
         items = [\"sessions\", \"sessions:read\", \"agents\", \"agents:start\"]\n",
        |home| {
            let text = json!({"version": 1, "folders": [key]}).to_string();
            fs::write(home.join("trusted.json"), text).unwrap();
        },
    );
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("agentic/agents#w{window}");
    drawn(&mut client, &view, "subagent none").await;

    // A thread whose turn starts a subagent: SubagentStarted fires, and
    // For, Get and Watch know it.
    let dir = server.folder("chat", "subagents.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"audit it"}))
        .await
        .unwrap();
    drawn(&mut client, &view, "subagent audit the auth module in true").await;
    let run = json!({"type":"command.run","cwd":dir,"name":"subs","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = toast(&mut client, |t| t.starts_with("subs ")).await;
    // It runs, or waits for the approval it asks for.
    let state = said
        .strip_prefix("subs 1 audit the auth module ")
        .and_then(|rest| rest.strip_suffix(" get true watch true"));
    assert!(matches!(state, Some("running" | "waiting")), "{said}");

    // Start: refused in a folder the user does not trust, a background
    // thread in one they do.
    let run = json!({"type":"command.run","cwd":dir,"name":"start",
                     "args":elsewhere.path().to_string_lossy()});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "started refused h7/untrusted_folder").await;
    let run = json!({"type":"command.run","cwd":dir,"name":"start",
                     "args":trusted.path().to_string_lossy()});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "started ok agentic").await;
}

#[tokio::test]
async fn a_v2_plugin_gets_a_lazy_dependency_s_exports_and_nil_for_a_missing_optional_one() {
    let server = server(&["provider", "consumer"], "", |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("consumer/uses#w{window}");
    drawn(&mut client, &view, "count 1 absent nil added none").await;

    // A call runs in provider's VM; the mirrored Count follows it.
    let dir = server.folder("chat", "text.jsonl");
    let run = json!({"type":"command.run","cwd":dir,"name":"bump","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "count 2 absent nil added 2").await;
}
