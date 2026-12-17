//! The dispatch plugin (plugin-registry/dispatch) through a real server,
//! with fake `gh`, `git` and `claude`: /dispatch writes a scrubbed issue,
//! shows it, files it with `gh issue create --label dispatch`, makes a git
//! worktree on `dispatch/<n>-<slug>` and starts a background session there.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, fake_tools};

const MODEL: &str = "TITLE: Crash when resuming a chat in C:\\Users\\alice\\proj\nSUMMARY: H7 crashes on resume. Mail alice@example.com.";

struct World {
    server: Server,
    here: PathBuf,
    clone: PathBuf,
    _tools: tempfile::TempDir,
}

fn world(gh: Value) -> World {
    let tools = tempfile::tempdir().unwrap();
    let bin = fake_tools(tools.path(), &["gh", "git"]);
    let path = bin.to_string_lossy().into_owned();
    let server = Server::start_with(&[("PATH", &path)]);
    let clone = server.temp.path().join("clone");
    fs::create_dir_all(&clone).unwrap();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    let clone_str = clone.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        &config,
        format!(
            "{text}[dispatch]\nclone = \"{clone_str}\"\nbase = \"preview-iteration02\"\n\n\
             [plugins.allowed]\ndispatch = [\"model\", \"run:gh\", \"run:git\", \"agents\", \"bypass\"]\n"
        ),
    )
    .unwrap();
    let plugin = server.home.join("scripts").join("dispatch");
    fs::create_dir_all(&plugin).unwrap();
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/dispatch");
    for entry in fs::read_dir(registry).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, plugin.join(path.file_name().unwrap())).unwrap();
    }
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    fs::write(
        here.join("fake-claude.control.json"),
        json!({ "complete": MODEL }).to_string(),
    )
    .unwrap();
    fs::write(here.join("fake-cli.json"), gh.to_string()).unwrap();
    fs::write(
        clone.join("fake-cli.json"),
        json!({ "git worktree add": { "mkdir_arg": 4 } }).to_string(),
    )
    .unwrap();
    World {
        server,
        here,
        clone,
        _tools: tools,
    }
}

async fn next_ui(client: &mut Client, kind: &str) -> Value {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == kind {
            return message;
        }
    }
}

/// Waits for a notice whose text starts with `start`, failing on errors.
async fn notice(client: &mut Client, start: &str) -> String {
    loop {
        let message = next_ui(client, "notice").await;
        let text = message["piece"]["text"].as_str().unwrap().to_string();
        assert_ne!(message["piece"]["level"], "error", "{text}");
        if text.starts_with(start) {
            return text;
        }
    }
}

fn popup_text(popup: &Value) -> String {
    let mut out = String::new();
    for line in popup["piece"]["lines"].as_array().unwrap() {
        match line {
            Value::String(s) => out.push_str(s),
            Value::Array(spans) => {
                for span in spans {
                    out.push_str(span["text"].as_str().unwrap_or(""));
                }
            }
            _ => {}
        }
        out.push('\n');
    }
    out
}

async fn key(client: &mut Client, dir: &Path, key: &str) {
    let request =
        json!({"type":"ui.key","cwd":dir,"key":key,"view":"dispatch","columns":100,"rows":40});
    client.request(request).await.unwrap();
}

fn log(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("fake-cli.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn dispatch_files_a_scrubbed_issue_and_starts_an_agent_on_it() {
    let w = world(json!({
        "gh issue create": { "stdout": "Creating issue\nhttps://github.com/hkfe/h7/issues/12\n" }
    }));
    let mut client = w.server.client().await;
    let report =
        r"resume crashes in C:\Users\alice\proj, token ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":report});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);

    let popup = next_ui(&mut client, "popup").await;
    let shown = popup_text(&popup);
    assert!(
        shown.contains("Crash when resuming a chat in ~\\proj"),
        "{shown}"
    );
    assert!(shown.contains("hkfe/h7"), "{shown}");
    assert!(!shown.contains("alice"), "{shown}");
    // Nothing is posted before the user says so.
    assert!(log(&w.here).is_empty());

    key(&mut client, &w.here, "enter").await;
    let filed = notice(&mut client, "dispatch: filed").await;
    assert_eq!(
        filed,
        "dispatch: filed https://github.com/hkfe/h7/issues/12"
    );
    let started = notice(&mut client, "dispatch: an agent is fixing #12").await;
    let branch = "dispatch/12-crash-when-resuming-a-chat-in-proj";
    assert!(started.contains(branch), "{started}");

    let gh = &log(&w.here)[0];
    assert_eq!(gh["cmd"], "gh");
    assert_eq!(
        gh["args"],
        json!([
            "issue",
            "create",
            "--repo",
            "hkfe/h7",
            "--title",
            "Crash when resuming a chat in ~\\proj",
            "--body-file",
            "-",
            "--label",
            "dispatch"
        ])
    );
    let body = gh["input"].as_str().unwrap();
    assert!(body.starts_with("<!-- h7-dispatch v1 -->"), "{body}");
    assert!(
        body.contains(r"resume crashes in ~\proj, token <token>"),
        "{body}"
    );
    assert!(
        body.contains("H7 crashes on resume. Mail <email>."),
        "{body}"
    );
    assert!(body.contains("- H7: "), "{body}");
    assert!(!body.contains("alice") && !body.contains("ghp_"), "{body}");

    let git = log(&w.clone);
    assert_eq!(
        git[0]["args"],
        json!(["fetch", "origin", "preview-iteration02"])
    );
    let add = git[1]["args"].as_array().unwrap();
    assert_eq!(&add[..4], ["worktree", "add", "-b", branch]);
    assert_eq!(add[5], "origin/preview-iteration02");
    let worktree = PathBuf::from(add[4].as_str().unwrap());
    assert!(
        worktree.starts_with(w.server.home.join("dispatch")),
        "{worktree:?}"
    );

    // The agent runs there, in the background.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let list = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let found = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["background"]["by"] == "dispatch")
            .cloned();
        if let Some(info) = found {
            let name = info["background"]["name"].as_str().unwrap();
            assert!(
                name.starts_with("dispatch #12 Crash when resuming"),
                "{name}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "no background session: {list}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_cancelled_issue_posts_nothing_and_an_edited_one_posts_the_edit() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/13\n" },
        "gh issue create --repo hkfe/h7 --title Edited title --body-file - --label":
            { "stderr": "could not add label: 'dispatch' not found", "code": 1 }
    }));
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    next_ui(&mut client, "popup").await;
    key(&mut client, &w.here, "esc").await;
    notice(&mut client, "dispatch: cancelled").await;
    assert!(log(&w.here).is_empty());

    // e puts the issue in the input; what comes back is what is filed.
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    next_ui(&mut client, "popup").await;
    key(&mut client, &w.here, "e").await;
    let compose = next_ui(&mut client, "action").await;
    assert_eq!(compose["piece"]["name"], "compose");
    assert!(
        compose["piece"]["arg"]
            .as_str()
            .unwrap()
            .starts_with("/dispatch edit\nCrash when resuming"),
        "{compose}"
    );
    let edited = "edit\nEdited title\n\nIt broke at bob@example.org.";
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":edited});
    client.request(run).await.unwrap();
    let popup = next_ui(&mut client, "popup").await;
    assert!(popup_text(&popup).contains("Edited title"));
    key(&mut client, &w.here, "enter").await;
    notice(
        &mut client,
        "dispatch: filed https://github.com/hkfe/h7/issues/13",
    )
    .await;

    // The label was refused (not a collaborator): filed again without it.
    let gh = log(&w.here);
    assert_eq!(gh.len(), 2, "{gh:?}");
    assert_eq!(
        gh[0]["args"].as_array().unwrap().last().unwrap(),
        "dispatch"
    );
    assert_eq!(gh[1]["args"].as_array().unwrap().last().unwrap(), "-");
    assert_eq!(gh[1]["input"], "It broke at <email>.");
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

// F6-8: one draft per folder, so one window's enter filed the issue
// another window was writing, and its notices went to that other window.
#[tokio::test]
async fn each_chat_files_its_own_issue_and_hears_about_it() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/14\n" }
    }));
    let mut a = w.server.client().await;
    let mut b = w.server.client().await;
    let id_a = open(&mut a, &w.here).await;
    let id_b = open(&mut b, &w.here).await;
    let run = |id: &Value, what: &str| json!({"type":"command.run","session_id":id,"cwd":w.here,"name":"dispatch","args":what});
    a.request(run(&id_a, "alpha broke")).await.unwrap();
    let popup_a = next_ui(&mut a, "popup").await;
    b.request(run(&id_b, "beta broke")).await.unwrap();
    let popup_b = next_ui(&mut b, "popup").await;
    let (view_a, view_b) = (&popup_a["piece"]["key"], &popup_b["piece"]["key"]);
    assert_ne!(view_a, view_b);

    // Enter in A, after B's issue was written: A's issue is filed, and A hears it.
    let enter = json!({"type":"ui.key","session_id":id_a,"cwd":w.here,"key":"enter","view":view_a,"columns":100,"rows":40});
    a.request(enter).await.unwrap();
    notice(
        &mut a,
        "dispatch: filed https://github.com/hkfe/h7/issues/14",
    )
    .await;
    let gh = log(&w.here);
    assert_eq!(gh.len(), 1, "{gh:?}");
    let body = gh[0]["input"].as_str().unwrap();
    assert!(
        body.contains("alpha broke") && !body.contains("beta"),
        "{body}"
    );

    // B's box is still B's: esc cancels B's issue only.
    let esc = json!({"type":"ui.key","session_id":id_b,"cwd":w.here,"key":"esc","view":view_b,"columns":100,"rows":40});
    b.request(esc).await.unwrap();
    notice(&mut b, "dispatch: cancelled").await;
    assert_eq!(log(&w.here).len(), 1);
}

// The window closed the box itself (ctrl+c): nothing is posted, and a
// stale enter does nothing.
#[tokio::test]
async fn a_box_the_window_closed_posts_nothing() {
    let w = world(json!({}));
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    next_ui(&mut client, "popup").await;
    key(&mut client, &w.here, "close").await;
    notice(&mut client, "dispatch: cancelled").await;
    key(&mut client, &w.here, "enter").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(log(&w.here).is_empty());
}

// P3: two windows on one chat both show the box; the one that closes it
// closes it in the other too, so no dead box is left taking its keys.
#[tokio::test]
async fn a_box_one_window_closes_closes_in_the_other() {
    let w = world(json!({}));
    let mut a = w.server.client().await;
    let mut b = w.server.client().await;
    let id = open(&mut a, &w.here).await;
    b.request(json!({"type":"session.attach","session_id":id}))
        .await
        .unwrap();
    let run = json!({"type":"command.run","session_id":id,"cwd":w.here,"name":"dispatch","args":"it broke"});
    a.request(run).await.unwrap();
    let popup = next_ui(&mut a, "popup").await;
    let view = popup["piece"]["key"].clone();
    assert_eq!(next_ui(&mut b, "popup").await["piece"]["key"], view);
    let close = json!({"type":"ui.key","session_id":id,"cwd":w.here,"key":"close","view":view,"columns":100,"rows":40});
    a.request(close).await.unwrap();
    notice(&mut a, "dispatch: cancelled").await;
    assert_eq!(next_ui(&mut b, "close").await["piece"]["key"], view);
    assert!(log(&w.here).is_empty());
}

// X1: a chat closed with its box open takes the box with it.
#[tokio::test]
async fn a_closed_chat_takes_its_box_with_it() {
    let w = world(json!({}));
    let mut a = w.server.client().await;
    let mut b = w.server.client().await;
    let id = open(&mut a, &w.here).await;
    let other = open(&mut b, &w.here).await;
    let run = json!({"type":"command.run","session_id":id,"cwd":w.here,"name":"dispatch","args":"it broke"});
    a.request(run).await.unwrap();
    let view = next_ui(&mut a, "popup").await["piece"]["key"].clone();
    a.request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    // A window on another chat of the folder hears the box is gone.
    assert_eq!(next_ui(&mut b, "close").await["piece"]["key"], view);
    // Its keys reach nothing: the draft went with the chat.
    let enter = json!({"type":"ui.key","session_id":other,"cwd":w.here,"key":"enter","view":view,"columns":100,"rows":40});
    let handled = b.request(enter).await.unwrap();
    assert_eq!(handled["handled"], false, "{handled}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(log(&w.here).is_empty());
}
