//! The dispatch plugin (plugin-registry/dispatch) through a real server,
//! with fake `gh`, `git` and `claude`: /dispatch asks once, in one line,
//! then files a scrubbed, branded issue on Enter (Esc cancels), makes a git worktree on `dispatch/<n>`, starts a
//! background session there and says so with one toast; when that
//! session's turn ends, the pull request gets the agent's run in its Debug
//! section and the chat gets one more toast with the pull request.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, fake_tools};

const MODEL: &str = "TITLE: Crash when resuming a chat in C:\\Users\\alice\\proj\nKIND: fix\nSUMMARY: H7 crashes on resume. Mail alice@example.com.";
const PR_BODY: &str = "<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch\n\nFixes #12\n\n## Debug\n\n<!-- h7-dispatch-run -->\nfill me\n<!-- /h7-dispatch-run -->\n\n### Tests\n\n- Tests: `cargo test`: failed\n";

struct World {
    server: Server,
    here: PathBuf,
    clone: PathBuf,
    worktree: PathBuf,
    _tools: tempfile::TempDir,
}

fn world(gh: Value) -> World {
    world_with(gh, true)
}

/// A world whose config sets `dispatch.base` when `base` is true.
fn world_with(gh: Value, base: bool) -> World {
    let tools = tempfile::tempdir().unwrap();
    let bin = fake_tools(tools.path(), &["gh", "git"]);
    let path = bin.to_string_lossy().into_owned();
    let server = Server::start_with(&[("PATH", &path)]);
    let clone = server.temp.path().join("clone");
    fs::create_dir_all(&clone).unwrap();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    let clone_str = clone.to_string_lossy().replace('\\', "\\\\");
    let base = if base {
        "base = \"preview-iteration02\"\n"
    } else {
        ""
    };
    fs::write(
        &config,
        format!(
            "{text}[dispatch]\nclone = \"{clone_str}\"\n{base}\n\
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
    // The worktree the agent of issue 12 gets: its fake `claude` runs a
    // failing test command with a home path in it, then ends its turn;
    // its fake `gh` knows the pull request.
    let worktree = server.home.join("dispatch").join("worktrees").join("12");
    fs::create_dir_all(&worktree).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
    let script = fs::read_to_string(fixtures.join("tool.jsonl"))
        .unwrap()
        .replace("\"name\":\"Read\"", "\"name\":\"Bash\"")
        .replace(
            "{\"file_path\":\"REDACTED_PATH\"}",
            r#"{"command":"cargo test --manifest-path C:\\Users\\alice\\h7\\Cargo.toml"}"#,
        )
        .replace(
            "\"content\":\"1\\th7 fixture\"",
            "\"content\":\"error: 1 test failed in /home/alice/h7\",\"is_error\":true",
        );
    fs::write(worktree.join("fake-claude.jsonl"), script).unwrap();
    fs::write(
        worktree.join("fake-cli.json"),
        json!({
            "gh pr list": { "stdout": "40 preview-iteration02\n" },
            "gh pr view": { "stdout": PR_BODY },
            "git rev-parse": { "stdout": "abc1234\n" },
            "gh issue view": { "stdout": "## Debug details\n\n- H7: 0.2.0\n- Base: `preview-iteration02`, from dispatch.base\n- System: x\n" },
        })
        .to_string(),
    )
    .unwrap();
    World {
        server,
        here,
        clone,
        worktree,
        _tools: tools,
    }
}

/// The text of the next toast, and the session it is for; every UI piece
/// on the way goes to `seen`.
async fn next_toast(client: &mut Client, seen: &mut Vec<Value>) -> (String, Value) {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] != "ui" {
            continue;
        }
        seen.push(message["piece"].clone());
        let piece = &message["piece"];
        if piece["kind"] == "action" && piece["name"] == "toast" {
            let text = piece["arg"].as_str().unwrap().to_string();
            return (text, message["session_id"].clone());
        }
    }
}

/// Toasts until one starts with `start`; none may say it failed.
async fn toast(client: &mut Client, start: &str, seen: &mut Vec<Value>) -> String {
    loop {
        let (text, _) = next_toast(client, seen).await;
        assert!(!text.contains("failed"), "{text}");
        if text.starts_with(start) {
            return text;
        }
    }
}

/// Waits for the one-line confirm popup, checks its line, and answers it
/// with `key` (`enter` or `esc`). The toasts that came before it; the
/// `gh` calls made by then must be `filed`.
async fn answer(
    client: &mut Client,
    cwd: &Path,
    session_id: Option<&Value>,
    line: &str,
    key: &str,
    filed: usize,
) -> Vec<String> {
    let mut toasts = Vec::new();
    let popup = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] != "ui" {
            continue;
        }
        let piece = &message["piece"];
        if piece["kind"] == "action" && piece["name"] == "toast" {
            toasts.push(piece["arg"].as_str().unwrap().to_string());
        }
        if piece["kind"] == "popup" {
            break piece.clone();
        }
    };
    let view = popup["key"].as_str().unwrap().to_string();
    assert!(view.starts_with("dispatch:"), "{popup}");
    let lines = popup["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "{popup}");
    let text: String = (lines[0].as_array().unwrap().iter())
        .map(|span| span["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, format!(" {line}  Enter file · Esc cancel "));
    let issues = (log(cwd).iter())
        .filter(|c| c["args"][0] == "issue" && c["args"][1] == "create")
        .count();
    assert_eq!(issues, filed, "filed before the answer");
    let mut request =
        json!({"type":"ui.key","cwd":cwd,"key":key,"view":view,"columns":120,"rows":30});
    if let Some(id) = session_id {
        request["session_id"] = id.clone();
    }
    assert_eq!(client.request(request).await.unwrap()["handled"], true);
    toasts
}

const FILE_12: &str = "File \"[Dispatch] Crash when resuming a chat in ~\\proj\" on hkfe/h7?";

/// The next notice's text.
async fn notice(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

fn log(dir: &Path) -> Vec<Value> {
    let text = fs::read_to_string(dir.join("fake-cli.log")).unwrap_or_default();
    // A line still being written (no newline yet) is left for the next read.
    let done = text.rfind('\n').map_or(0, |i| i + 1);
    text[..done]
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The clone's `git` calls but the `git worktree list` of the cleanup
/// that runs when the plugin loads.
fn clone_log(dir: &Path) -> Vec<Value> {
    (log(dir).into_iter())
        .filter(|c| !(c["args"][0] == "worktree" && c["args"][1] == "list"))
        .collect()
}

/// Waits until `found` gives something.
async fn eventually<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "no {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Nothing to watch: no box, panel or screen (but the one-line confirm),
/// and no dispatch lines in the chat.
fn toast_only(seen: &[Value]) {
    for piece in seen {
        let kind = piece["kind"].as_str().unwrap_or("");
        let confirm = piece["key"].as_str().unwrap_or("").starts_with("dispatch:");
        assert!(
            confirm || !["popup", "panel", "screen"].contains(&kind),
            "{piece}"
        );
        if kind == "notice" {
            let text = piece["text"].as_str().unwrap_or("").to_lowercase();
            assert!(!text.contains("dispatch"), "{piece}");
        }
    }
}

#[tokio::test]
async fn dispatch_files_a_branded_issue_starts_an_agent_and_toasts_twice() {
    let w = world(json!({
        "gh issue create": { "stdout": "Creating issue\nhttps://github.com/hkfe/h7/issues/12\n" },
        "gh pr list": { "stdout": "https://github.com/hkfe/h7/pull/40\n" }
    }));
    let mut client = w.server.client().await;
    let report =
        r"resume crashes in C:\Users\alice\proj, token ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":report});
    assert_eq!(client.request(run).await.unwrap()["handled"], true);

    // Nothing is filed before the one-line ask is answered.
    let early = answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    assert_eq!(early, Vec::<String>::new());
    let mut seen = Vec::new();
    assert_eq!(
        toast(&mut client, "Dispatched", &mut seen).await,
        "Dispatched #12"
    );

    // Filed at once, branded and scrubbed.
    let gh = &log(&w.here)[0];
    assert_eq!(
        gh["args"],
        json!([
            "issue",
            "create",
            "--repo",
            "hkfe/h7",
            "--title",
            "[Dispatch] Crash when resuming a chat in ~\\proj",
            "--body-file",
            "-",
            "--label",
            "dispatch"
        ])
    );
    let body = gh["input"].as_str().unwrap();
    assert!(
        body.starts_with(
            "<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch\n"
        ),
        "{body}"
    );
    assert!(
        body.contains(r"resume crashes in ~\proj, token <token>"),
        "{body}"
    );
    assert!(
        body.contains("H7 crashes on resume. Mail <email>."),
        "{body}"
    );
    assert!(!body.contains("alice") && !body.contains("ghp_"), "{body}");

    // dispatch/<n>, without a slug, in <h7-home>/dispatch/worktrees/<n>.
    let git = clone_log(&w.clone);
    assert_eq!(
        git[0]["args"],
        json!(["fetch", "origin", "preview-iteration02"])
    );
    let add = git[1]["args"].as_array().unwrap();
    assert_eq!(&add[..4], ["worktree", "add", "-b", "dispatch/12"]);
    assert_eq!(add[5], "origin/preview-iteration02");
    assert_eq!(PathBuf::from(add[4].as_str().unwrap()), w.worktree);

    // The agent's instructions: the branded title, tests, CI, no merge.
    let prompt = eventually("prompt", || {
        fs::read_to_string(w.worktree.join("fake-claude.log"))
            .ok()
            .filter(|log| log.contains("Never merge"))
    })
    .await;
    for part in [
        "[Dispatch #12] Fix: Crash when resuming a chat in ~",
        "gh pr checks <number> --repo hkfe/h7 --watch",
        "--log-failed",
        "run the project's tests",
        "dispatch/12",
    ] {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }

    // Its turn ends: one more toast, with the pull request.
    assert_eq!(
        toast(&mut client, "Dispatch #12 done", &mut seen).await,
        "Dispatch #12 done: https://github.com/hkfe/h7/pull/40"
    );
    toast_only(&seen);

    // And the pull request's Debug section gets the run, redacted.
    let edit = eventually("gh pr edit", || {
        log(&w.worktree)
            .into_iter()
            .find(|c| c["args"][0] == "pr" && c["args"][1] == "edit")
    })
    .await;
    assert_eq!(
        edit["args"],
        json!(["pr", "edit", "40", "--repo", "hkfe/h7", "--body-file", "-"])
    );
    let body = edit["input"].as_str().unwrap();
    for part in [
        "<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch",
        "## Debug\n\n<!-- h7-dispatch-run -->\n- H7: ",
        "- Folder: HEAD `abc1234` on `dispatch/12`, base `preview-iteration02`",
        "- Base: `preview-iteration02`, from dispatch.base\n",
        "- Agent: model ",
        "- Thread: s",
        "- Time: ",
        "- Cost: $0.40",
        "- Tools: 1 calls (Bash 1); 1 commands, 1 failed",
        r"- Tests: `cargo test --manifest-path ~\h7\Cargo.toml`: failed",
        "- Errors: 1",
        "<details><summary>Commands (1)</summary>",
        r"FAILED cargo test --manifest-path ~\h7\Cargo.toml",
        "Bash: error: 1 test failed in ~/h7",
        "<!-- /h7-dispatch-run -->\n\n### Tests",
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert!(!body.contains("fill me"), "{body}");
    assert!(!body.contains("alice"), "{body}");
    let home = w.server.home.to_string_lossy().to_lowercase();
    assert!(!body.to_lowercase().contains(&home), "{body}");
}

#[tokio::test]
async fn status_lists_dispatches_only_when_asked() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/12\n" },
        "gh pr list": { "stdout": "https://github.com/hkfe/h7/pull/40\n" }
    }));
    let mut client = w.server.client().await;
    let status = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"status"});
    client.request(status.clone()).await.unwrap();
    let text = notice(&mut client).await;
    assert!(text.starts_with("No dispatches"), "{text}");
    assert!(log(&w.here).is_empty());

    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    toast(&mut client, "Dispatch #12 done", &mut seen).await;
    client.request(status).await.unwrap();
    let text = notice(&mut client).await;
    assert!(
        text.contains(
            "#12 Crash when resuming a chat in ~\\proj: done: https://github.com/hkfe/h7/pull/40"
        ),
        "{text}"
    );
}

#[tokio::test]
async fn an_edited_issue_is_filed_as_written_and_a_refused_label_is_dropped() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/13\n" },
        "gh issue create --repo hkfe/h7 --title [Dispatch] Edited title --body-file - --label":
            { "stderr": "could not add label: 'dispatch' not found", "code": 1 }
    }));
    let mut client = w.server.client().await;
    let edited = "edit\nEdited title\n\nIt broke at bob@example.org.";
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":edited});
    client.request(run).await.unwrap();
    let line = "File \"[Dispatch] Edited title\" on hkfe/h7?";
    answer(&mut client, &w.here, None, line, "enter", 0).await;
    let mut seen = Vec::new();
    assert_eq!(
        toast(&mut client, "Dispatched", &mut seen).await,
        "Dispatched #13"
    );
    let gh = log(&w.here);
    assert_eq!(gh.len(), 2, "{gh:?}");
    assert_eq!(
        gh[0]["args"].as_array().unwrap().last().unwrap(),
        "dispatch"
    );
    assert_eq!(gh[1]["args"].as_array().unwrap().last().unwrap(), "-");
    assert_eq!(
        gh[1]["input"],
        "<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch\n\nIt broke at <email>."
    );
}

// The title has no home path, but the body's gives the name away.
#[tokio::test]
async fn an_edited_title_loses_the_name_its_body_shows() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/13\n" }
    }));
    let mut client = w.server.client().await;
    let edited = "edit\nFails for John Smith\n\nAt C:\\Users\\John Smith\\proj.";
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":edited});
    client.request(run).await.unwrap();
    let line = "File \"[Dispatch] Fails for <user>\" on hkfe/h7?";
    answer(&mut client, &w.here, None, line, "enter", 0).await;
    let mut seen = Vec::new();
    toast(&mut client, "Dispatched", &mut seen).await;
    let gh = &log(&w.here)[0];
    assert!(
        gh["input"].as_str().unwrap().ends_with("At ~\\proj."),
        "{gh}"
    );
}

#[tokio::test]
async fn a_failure_is_one_toast_with_the_error() {
    let w = world(json!({
        "gh issue create": { "stderr": "HTTP 503", "code": 1 }
    }));
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    let (text, _) = next_toast(&mut client, &mut seen).await;
    assert_eq!(text, "Dispatch failed: gh issue create: exit 1: HTTP 503");
    toast_only(&seen);
}

// A `gh` that cannot look up the pull request is not "no pull request".
#[tokio::test]
async fn a_failed_pull_request_lookup_says_why_not_that_none_was_opened() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/12\n" },
        "gh pr list": { "stderr": "HTTP 503", "code": 1 }
    }));
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    toast(&mut client, "Dispatched", &mut seen).await;
    let text = loop {
        let (text, _) = next_toast(&mut client, &mut seen).await;
        if text.starts_with("Dispatch #12") {
            break text;
        }
    };
    assert_eq!(
        text,
        "Dispatch #12 failed: could not check its pull request: exit 1: HTTP 503"
    );
}

// Filed, then the agent could not start: the public issue says no fix is
// coming, not only the local toast.
#[tokio::test]
async fn a_failure_after_filing_says_so_on_the_issue() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/12\n" }
    }));
    fs::write(
        w.clone.join("fake-cli.json"),
        json!({ "git worktree add": { "stderr": "fatal: no space", "code": 128 } }).to_string(),
    )
    .unwrap();
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    let (text, _) = next_toast(&mut client, &mut seen).await;
    assert_eq!(
        text,
        "Dispatch #12 failed: git worktree add: exit 128: fatal: no space"
    );
    let comment = eventually("gh issue comment", || {
        log(&w.here)
            .into_iter()
            .find(|c| c["args"][0] == "issue" && c["args"][1] == "comment")
    })
    .await;
    assert_eq!(
        comment["args"],
        json!([
            "issue",
            "comment",
            "12",
            "--repo",
            "hkfe/h7",
            "--body-file",
            "-"
        ])
    );
    let note = comment["input"].as_str().unwrap();
    assert!(
        note.contains("could not start the local agent") && note.contains("fatal: no space"),
        "{note}"
    );
}

// A chat of the user's own in a dispatch worktree is not the agent: its
// turn leaves the pull request alone.
#[tokio::test]
async fn another_chat_in_a_dispatch_worktree_does_not_touch_the_pull_request() {
    let w = world(json!({}));
    let mut client = w.server.client().await;
    let id = open(&mut client, &w.worktree).await;
    client
        .request(json!({"type":"session.send","session_id":id,"text":"look around"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let calls = log(&w.worktree);
    assert!(
        !calls
            .iter()
            .any(|c| c["cmd"] == "gh" && c["args"][0] == "pr"),
        "{calls:?}"
    );
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

// #298: each chat files its own issue and hears about it, one at a time.
#[tokio::test]
async fn each_chat_files_its_own_issue_and_hears_about_it() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/14\n", "sleep_ms": 300 }
    }));
    let mut a = w.server.client().await;
    let mut b = w.server.client().await;
    let id_a = open(&mut a, &w.here).await;
    let id_b = open(&mut b, &w.here).await;
    let run = |id: &Value, what: &str| json!({"type":"command.run","session_id":id,"cwd":w.here,"name":"dispatch","args":what});
    a.request(run(&id_a, "alpha broke")).await.unwrap();
    // A second one from the same chat while the first is being filed.
    a.request(run(&id_a, "alpha again")).await.unwrap();
    let early = answer(&mut a, &w.here, Some(&id_a), FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    if early.is_empty() {
        let (text, to) = next_toast(&mut a, &mut seen).await;
        assert_eq!(text, "A dispatch from this chat is still being filed");
        assert_eq!(to, id_a);
    } else {
        assert_eq!(early, ["A dispatch from this chat is still being filed"]);
    }
    let (text, to) = next_toast(&mut a, &mut seen).await;
    assert_eq!(text, "Dispatched #14");
    assert_eq!(to, id_a);

    let gh = log(&w.here);
    assert_eq!(gh.len(), 1, "{gh:?}");
    let body = gh[0]["input"].as_str().unwrap();
    assert!(
        body.contains("alpha broke") && !body.contains("alpha again"),
        "{body}"
    );
    // B heard nothing of A's, and files its own.
    let mut other = Vec::new();
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_toast(&mut b, &mut other))
            .await
            .is_err()
    );
    b.request(run(&id_b, "beta broke")).await.unwrap();
    answer(&mut b, &w.here, Some(&id_b), FILE_12, "enter", 1).await;
    let (text, to) = next_toast(&mut b, &mut other).await;
    assert_eq!(text, "Dispatched #14");
    assert_eq!(to, id_b);
    let body = log(&w.here)[1]["input"].as_str().unwrap().to_string();
    assert!(
        body.contains("beta broke") && !body.contains("alpha"),
        "{body}"
    );
}

// Esc files nothing: one short toast, the command back in the input, and
// the chat may dispatch again.
#[tokio::test]
async fn esc_cancels_without_filing_and_keeps_the_text() {
    let w = world(json!({
        "gh issue create": { "stdout": "https://github.com/hkfe/h7/issues/12\n" }
    }));
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"  it broke  "});
    client.request(run.clone()).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "esc", 0).await;
    let mut pieces = Vec::new();
    let (text, _) = next_toast(&mut client, &mut pieces).await;
    assert_eq!(text, "Dispatch cancelled");
    let composed = loop {
        let message = client.next().await.expect("connection closed");
        let piece = &message["piece"];
        if message["type"] == "ui" && piece["kind"] == "action" && piece["name"] == "compose" {
            break piece["arg"].as_str().unwrap().to_string();
        }
    };
    assert_eq!(composed, "/dispatch it broke");
    assert!(pieces.iter().any(|p| p["kind"] == "close"), "{pieces:?}");
    assert!(log(&w.here).is_empty(), "{:?}", log(&w.here));
    assert!(clone_log(&w.clone).is_empty());

    // Not kept as a dispatch, and the chat is free to send it again.
    let status = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"status"});
    client.request(status).await.unwrap();
    assert!(notice(&mut client).await.starts_with("No dispatches"));
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    assert_eq!(
        toast(&mut client, "Dispatched", &mut seen).await,
        "Dispatched #12"
    );
    assert_eq!(log(&w.here).len(), 1);
}

// ---------------------------------------------------------------- the base

/// Dispatches "it broke" with no `dispatch.base`, `here` answering as
/// `here`; the issue's body, the git calls in the clone and the agent's
/// instructions, and the calls made in `here`.
async fn dispatch_without_base(mut here: Value) -> (String, Vec<Value>, String, Vec<Value>) {
    here["gh issue create"] = json!({ "stdout": "https://github.com/hkfe/h7/issues/12\n" });
    let w = world_with(here, false);
    let mut client = w.server.client().await;
    let run = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"it broke"});
    client.request(run).await.unwrap();
    answer(&mut client, &w.here, None, FILE_12, "enter", 0).await;
    let mut seen = Vec::new();
    assert_eq!(
        toast(&mut client, "Dispatched", &mut seen).await,
        "Dispatched #12"
    );
    let calls = log(&w.here);
    let body = (calls.iter()).find(|c| c["args"][0] == "issue").unwrap()["input"]
        .as_str()
        .unwrap()
        .to_string();
    let prompt = eventually("prompt", || {
        fs::read_to_string(w.worktree.join("fake-claude.log"))
            .ok()
            .filter(|log| log.contains("Never merge"))
    })
    .await;
    (body, clone_log(&w.clone), prompt, calls)
}

fn based_on(git: &[Value], base: &str) {
    assert_eq!(git[0]["args"], json!(["fetch", "origin", base]));
    assert_eq!(git[1]["args"][5], format!("origin/{base}"));
}

fn called(calls: &[Value], args: Value) -> bool {
    calls.iter().any(|c| c["args"] == args)
}

// (b): this folder tracks origin/feature-x, which GitHub has; its HEAD is
// ahead and dirty, which the issue and the agent hear, but the work
// starts from origin/feature-x.
#[tokio::test]
async fn the_base_is_the_checkouts_upstream_cross_checked() {
    let (body, git, prompt, calls) = dispatch_without_base(json!({
        "git remote get-url origin": { "stdout": "https://github.com/hkfe/h7.git\n" },
        "git rev-parse --abbrev-ref": { "stdout": "origin/feature-x\n" },
        "gh api repos/hkfe/h7/branches/feature-x": { "stdout": "feature-x\n" },
        "git rev-parse --short": { "stdout": "abc1234\n" },
        "git rev-list": { "stdout": "0\t2\n" },
        "git status": { "stdout": " M src/lib.rs\n" }
    }))
    .await;
    based_on(&git, "feature-x");
    let line = "`feature-x` from your checkout; HEAD `abc1234` is 2 commits ahead of \
                origin/feature-x (unpushed), with uncommitted changes; the fix starts from \
                origin/feature-x";
    assert!(body.contains(&format!("- Base: {line}\n")), "{body}");
    assert!(
        prompt.contains(&format!("Base check of the reporter's checkout: {line}.")),
        "{prompt}"
    );
    assert!(called(
        &calls,
        json!(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
    ));
    assert!(called(
        &calls,
        json!([
            "rev-list",
            "--left-right",
            "--count",
            "origin/feature-x...HEAD"
        ])
    ));
    assert!(!called(
        &calls,
        json!(["api", "repos/hkfe/h7", "--jq", ".default_branch"])
    ));
}

// (b) falls through to (c): a branch without an upstream gets the repo's
// default branch.
#[tokio::test]
async fn a_branch_without_upstream_gets_the_default_branch() {
    let (body, git, _, calls) = dispatch_without_base(json!({
        "git remote get-url origin": { "stdout": "git@github.com:hkfe/h7.git\n" },
        "git rev-parse --abbrev-ref": {
            "stderr": "fatal: no upstream configured for branch 'local'\n", "code": 128
        },
        "gh api repos/hkfe/h7": { "stdout": "staging\n" }
    }))
    .await;
    based_on(&git, "staging");
    assert!(
        body.contains("- Base: `staging`, the repo's default branch\n"),
        "{body}"
    );
    assert!(!calls.iter().any(|c| c["args"][0] == "api"
        && c["args"][1].as_str().unwrap().contains("/branches/")));
}

// (b) falls through to (c): a checkout of the frozen preview-iteration02
// (or master) is fixed against the repo's default branch, staging.
#[tokio::test]
async fn a_frozen_branch_gets_the_default_branch() {
    let (body, git, _, calls) = dispatch_without_base(json!({
        "git remote get-url origin": { "stdout": "https://github.com/hkfe/h7.git\n" },
        "git rev-parse --abbrev-ref": { "stdout": "origin/preview-iteration02\n" },
        "gh api repos/hkfe/h7": { "stdout": "staging\n" }
    }))
    .await;
    based_on(&git, "staging");
    assert!(
        body.contains("- Base: `staging`, the repo's default branch\n"),
        "{body}"
    );
    assert!(!calls.iter().any(|c| c["args"][0] == "api"
        && c["args"][1].as_str().unwrap().contains("/branches/")));
}

// (b) falls through to (c), which fails: a branch GitHub does not have,
// and no default branch to read, gives master.
#[tokio::test]
async fn a_branch_missing_on_the_remote_falls_back_to_master() {
    let (body, git, _, calls) = dispatch_without_base(json!({
        "git remote get-url origin": { "stdout": "https://github.com/hkfe/h7\n" },
        "git rev-parse --abbrev-ref": { "stdout": "origin/gone\n" },
        "gh api repos/hkfe/h7/branches/gone": { "stderr": "HTTP 404: Branch not found", "code": 1 },
        "gh api repos/hkfe/h7": { "stderr": "HTTP 503", "code": 1 }
    }))
    .await;
    based_on(&git, "master");
    assert!(
        body.contains("- Base: `master` (the repo's default branch could not be read)\n"),
        "{body}"
    );
    assert!(called(
        &calls,
        json!(["api", "repos/hkfe/h7", "--jq", ".default_branch"])
    ));
    assert!(!called(
        &calls,
        json!(["rev-list", "--left-right", "--count", "origin/gone...HEAD"])
    ));
}

// A remote whose URL only contains owner/name (hkfe/h7-ui-lab) is not a
// clone of hkfe/h7: its upstream is not the base.
#[tokio::test]
async fn a_lookalike_remote_is_not_a_clone_of_the_repo() {
    let (body, git, _, calls) = dispatch_without_base(json!({
        "git remote get-url origin": { "stdout": "https://github.com/hkfe/h7-ui-lab.git\n" },
        "git rev-parse --abbrev-ref": { "stdout": "origin/feature-x\n" },
        "gh api repos/hkfe/h7": { "stdout": "staging\n" }
    }))
    .await;
    based_on(&git, "staging");
    assert!(
        body.contains("- Base: `staging`, the repo's default branch\n"),
        "{body}"
    );
    assert!(!called(
        &calls,
        json!(["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
    ));
}

// ---------------------------------------------------------------- cleanup

/// Worktrees 21 (merged), 22 (open), 23 (merged, with uncommitted
/// changes) and 24 (merged, with two commits its pull request does not
/// have) of the clone, each answering for itself.
fn finished_worktrees(w: &World) -> Vec<PathBuf> {
    let root = w.server.home.join("dispatch").join("worktrees");
    let mut list = format!(
        "worktree {}\nHEAD 0000000\nbranch refs/heads/master\n",
        w.clone.display()
    );
    let mut paths = Vec::new();
    for (n, state, status, unpushed) in [
        (21, "MERGED", "", "0"),
        (22, "OPEN", "", "0"),
        (23, "MERGED", " M src/lib.rs\n", "0"),
        (24, "MERGED", "", "2"),
    ] {
        let path = root.join(n.to_string());
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("fake-cli.json"),
            json!({
                "gh pr list": {
                    "stdout": format!("[{{\"headRefOid\":\"abc{n}\",\"state\":\"{state}\"}}]\n")
                },
                "git status": { "stdout": status },
                "git rev-list": { "stdout": format!("{unpushed}\n") },
                "git rev-parse --git-common-dir": {
                    "stdout": format!("{}\n", w.clone.join(".git").display())
                },
            })
            .to_string(),
        )
        .unwrap();
        list.push_str(&format!(
            "\nworktree {}\nHEAD 1111111\nbranch refs/heads/dispatch/{n}\n",
            path.display()
        ));
        paths.push(path);
    }
    fs::write(
        w.clone.join("fake-cli.json"),
        json!({
            "git worktree add": { "mkdir_arg": 4 },
            "git worktree list": { "stdout": list },
        })
        .to_string(),
    )
    .unwrap();
    paths
}

#[tokio::test]
async fn clean_removes_finished_worktrees_and_keeps_the_rest() {
    let w = world(json!({}));
    let paths = finished_worktrees(&w);
    let mut client = w.server.client().await;
    let clean = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"clean"});
    client.request(clean).await.unwrap();
    let mut seen = Vec::new();
    let (text, _) = next_toast(&mut client, &mut seen).await;
    assert_eq!(
        text,
        "Dispatch cleanup: removed #21; kept #22 (pull request open), #23 (uncommitted changes), #24 (2 commits not in its pull request)"
    );

    // Each pull request is looked up by its branch, among those from the
    // repo's own branch (the App's) or the user's own (`--head` alone
    // matches a fork's branch of that name too).
    let lookup = json!([
        "pr",
        "list",
        "--repo",
        "hkfe/h7",
        "--head",
        "dispatch/21",
        "--state",
        "all",
        "--json",
        "state,headRefOid,isCrossRepository,author",
        "--jq",
        "[.[] | select((.isCrossRepository | not))]"
    ]);
    assert!(called(&log(&paths[0]), lookup), "{:?}", log(&paths[0]));
    // Its commits are checked against the pull request's head.
    assert!(called(
        &log(&paths[0]),
        json!([
            "rev-list",
            "--count",
            "HEAD",
            "refs/heads/dispatch/21",
            "--not",
            "abc21"
        ])
    ));
    // 21 goes, from the clone that owns it, with its branch.
    let git = log(&w.clone);
    let removed = |n: usize| {
        git.iter().any(|c| {
            c["args"][0] == "worktree"
                && c["args"][1] == "remove"
                && Path::new(c["args"][2].as_str().unwrap()) == paths[n]
        })
    };
    assert!(removed(0), "{git:?}");
    assert!(
        called(&git, json!(["branch", "-D", "dispatch/21"])),
        "{git:?}"
    );
    assert!(called(&git, json!(["worktree", "prune"])), "{git:?}");
    // The open one, the dirty one and the unpushed one stay, branches too.
    assert!(!removed(1) && !removed(2) && !removed(3), "{git:?}");
    for n in [22, 23, 24] {
        assert!(
            !called(&git, json!(["branch", "-D", format!("dispatch/{n}")])),
            "{git:?}"
        );
    }
    // The open one is never even checked for changes.
    assert!(!called(&log(&paths[1]), json!(["status", "--porcelain"])));
}

#[tokio::test]
async fn status_cleans_up_and_reports_a_dirty_worktree() {
    let w = world(json!({}));
    finished_worktrees(&w);
    let mut client = w.server.client().await;
    let status = json!({"type":"command.run","cwd":w.here,"name":"dispatch","args":"status"});
    client.request(status).await.unwrap();
    let text = notice(&mut client).await;
    assert!(text.starts_with("No dispatches"), "{text}");
    assert!(
        text.contains("\nCleanup: removed #21; kept #23 (uncommitted changes)"),
        "{text}"
    );
    assert!(!text.contains("#22"), "{text}");
}
