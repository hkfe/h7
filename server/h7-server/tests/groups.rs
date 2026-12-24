//! The groups and agents default plugins (plugin API v2) together, through
//! a running server: agents' threads list (ctrl+b) heads each repository's
//! threads with the group groups' own `Groups` export gives it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// A window that draws the plugin API v2's segments and floats.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column","List","Table"],
                   "surfaces":["segment","float","decoration"]}})
}

/// Chat `id`, as Claude stores it for `dir`.
fn stored_chat(server: &Server, dir: &Path, id: &str) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":dir,"sessionId":id});
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"earlier answer"}]}});
    fs::write(
        project.join(format!("{id}.jsonl")),
        format!("{user}\n{reply}\n"),
    )
    .unwrap();
}

/// A repository with no remote at `dir`: groups labels it with its folder.
fn git_init(dir: &Path) {
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .expect("git runs");
    assert!(status.success(), "git init in {}", dir.display());
}

/// Every string under `value` (a Text's text, a cell's), in order.
fn strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| strings(v, out)),
        _ => {}
    }
}

/// The threads list's headings, in order: each a heading row's id and the
/// strings it draws.
fn headings(tree: &Value) -> Vec<(String, Vec<String>)> {
    fn walk(value: &Value, out: &mut Vec<(String, Vec<String>)>) {
        match value {
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            Value::Object(map) => {
                let id = (map.get("id").or_else(|| map.get("Id"))).and_then(Value::as_str);
                if let Some(id) = id.filter(|id| id.starts_with("g:")) {
                    let mut drawn = Vec::new();
                    strings(value, &mut drawn);
                    out.push((id.to_string(), drawn));
                    return;
                }
                map.values().for_each(|v| walk(v, out));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

/// Reads until agents' threads float mounts with two headings or more: its
/// headings. A float patched to its headings counts too.
async fn threads_headings(client: &mut Client) -> Vec<(String, Vec<String>)> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = client.next_within(left).await else {
            panic!("the threads list drew no headings; it drew {seen:?}");
        };
        let ours = (message["view"].as_str()).is_some_and(|v| v.starts_with("agents/threads#"));
        let tree = match message["type"].as_str() {
            Some("view.mount") if ours => message["tree"].clone(),
            Some("view.patch") if ours && message["ops"][0]["op"] == "replace" => {
                message["ops"][0]["node"].clone()
            }
            _ => continue,
        };
        let found = headings(&tree);
        if found.len() >= 2 {
            return found;
        }
        seen.push(tree);
    }
}

// parity: P-GROUPS-04
#[tokio::test]
async fn the_threads_list_heads_each_repository_with_groups_own_groups() {
    let server = Server::start();
    let alpha = server.folder("alpha", "resume.jsonl");
    let beta = server.folder("beta", "resume.jsonl");
    git_init(&alpha);
    git_init(&beta);
    stored_chat(&server, &alpha, "00000000-0000-0000-0000-00000000000a");
    stored_chat(&server, &beta, "00000000-0000-0000-0000-00000000000b");

    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(window()).await.unwrap();
    let mut here = Value::Null;
    for (dir, chat) in [
        (&alpha, "00000000-0000-0000-0000-00000000000a"),
        (&beta, "00000000-0000-0000-0000-00000000000b"),
    ] {
        let opened = client
            .request(json!({"type":"session.open","chat_id":chat,"cwd":dir}))
            .await
            .unwrap();
        here = opened["session"]["session_id"].clone();
    }

    let press = json!({"type":"ui.key","cwd":beta,"session_id":here,"key":"ctrl+b",
                       "columns":120,"rows":30});
    assert_eq!(
        client.request(press).await.unwrap(),
        json!({"handled": true})
    );
    let found = threads_headings(&mut client).await;
    let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids.len(), 2, "{found:?}");
    assert!(ids.contains(&"g:alpha") && ids.contains(&"g:beta"), "{found:?}");
    for (id, drawn) in &found {
        let label = id.trim_start_matches("g:");
        assert!(drawn.iter().any(|s| s == label), "{found:?}");
        assert!(drawn.iter().any(|s| s == "1 thread"), "{found:?}");
    }
}
