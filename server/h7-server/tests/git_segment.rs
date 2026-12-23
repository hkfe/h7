//! The shipped git plugin (the plugin API v2) through a running server:
//! the branch at the top right of each window.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// A window that draws segments.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column"],
                   "surfaces":["segment"]}})
}

fn texts(node: &Value, out: &mut String) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push_str(text);
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

// A repository with no commit yet (as h7-qa's and the snap worlds' are)
// still shows its branch.
#[tokio::test]
async fn the_git_segment_shows_a_new_repository_s_branch() {
    let server = Server::start();
    let dir = server.temp.path().join("alpha");
    for sub in ["objects", "refs/heads"] {
        fs::create_dir_all(dir.join(".git").join(sub)).unwrap();
    }
    fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(
        dir.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
    )
    .unwrap();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(window()).await.unwrap();
    client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.open","cwd":dir,
                        "env":{"PATH":std::env::var("PATH").unwrap()}}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = client.next_within(left).await else {
            panic!("closed; drew {seen:?}");
        };
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with("git/"));
        let node = match message["type"].as_str() {
            Some("view.mount") if ours => message["tree"].clone(),
            Some("view.patch") if ours => message["ops"][0]["node"].clone(),
            _ => continue,
        };
        let mut line = String::new();
        texts(&node, &mut line);
        if line.contains("main") {
            break;
        }
        seen.push(line);
    }
}
