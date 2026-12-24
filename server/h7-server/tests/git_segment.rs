//! The shipped git plugin (the plugin API v2) through a running server:
//! the branch at the top right of each window.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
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

/// Whether `message` is a git plugin view drawn (mounted or patched), and
/// the text it draws.
fn drawn(message: &Value) -> Option<String> {
    let ours = message["view"]
        .as_str()
        .is_some_and(|v| v.starts_with("git/"));
    let node = match message["type"].as_str() {
        Some("view.mount") if ours => message["tree"].clone(),
        Some("view.patch") if ours => message["ops"][0]["node"].clone(),
        _ => return None,
    };
    let mut line = String::new();
    texts(&node, &mut line);
    Some(line)
}

/// A window on a thread in `dir`.
async fn window_on(server: &Server, dir: &Path) -> Client {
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
    client
}

/// Reads until the git segment draws a line with `want` in it; panics
/// after 20 seconds with what it drew.
async fn until_drawn(client: &mut Client, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = client.next_within(left).await else {
            panic!("closed or timed out; drew {seen:?}");
        };
        if let Some(line) = drawn(&message) {
            if line.contains(want) {
                return line;
            }
            seen.push(line);
        }
    }
}

/// Runs git in `dir`, with a throwaway identity.
fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=h7",
            "-c",
            "user.email=h7@invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository on `main` with one commit.
fn repository(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "start"]);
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
    let mut client = window_on(&server, &dir).await;
    until_drawn(&mut client, "main").await;
}

// parity: P-GIT-02. A linked worktree (its `.git` is a file) shows its own
// branch, not the main repository's.
#[tokio::test]
async fn the_git_segment_shows_a_linked_worktree_s_own_branch() {
    let server = Server::start();
    let main = server.temp.path().join("main");
    repository(&main);
    let linked = server.temp.path().join("linked");
    let target = linked.to_string_lossy().into_owned();
    git(
        &main,
        &["worktree", "add", "-q", "-b", "feature/x", &target],
    );
    assert!(linked.join(".git").is_file());
    let mut client = window_on(&server, &linked).await;
    let line = until_drawn(&mut client, "feature/x").await;
    assert!(!line.contains("main"), "{line}");
}

// parity: P-GIT-03. A window on a folder in no repository gets no git
// segment, while one on a repository does.
#[tokio::test]
async fn the_git_segment_is_not_drawn_outside_a_repository() {
    let server = Server::start();
    let loose = server.temp.path().join("loose");
    fs::create_dir_all(&loose).unwrap();
    let repo = server.temp.path().join("repo");
    repository(&repo);
    let mut outside = window_on(&server, &loose).await;
    let mut inside = window_on(&server, &repo).await;
    // The plugin draws the repository's window...
    until_drawn(&mut inside, "main").await;
    // ...and nothing in the other one, drawn by the same plugin at the
    // same time: a second past the first is plenty.
    let quiet = tokio::time::timeout(Duration::from_secs(1), async {
        while let Some(message) = outside.next().await {
            assert_eq!(drawn(&message), None, "{message}");
        }
    })
    .await;
    assert!(quiet.is_err(), "the outside window's connection closed");
}
