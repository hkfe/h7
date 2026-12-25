//! Sessions driven through a running server, the real hub behind it: the
//! test plugin `driver` (tests/fixtures/plugins-v2) sends to a thread as
//! itself, reads its queue, and says what `UserSent` and `TurnEnded`
//! carried. A window's stop marks the turn interrupted, and a plugin's
//! message leaves the user's context chips.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

const CONSENT: &str = "[plugins.driver]\nversion = \"0.5.0\"\n\
                       items = [\"sessions\", \"sessions:read\", \"sessions:drive\"]\n";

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

/// A server with `driver`, and `prepare` run on its home.
fn server(prepare: impl FnOnce(&Path)) -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        copy_dir(
            &fixtures.join("driver"),
            &home.join("scripts").join("driver"),
        );
        fs::write(home.join("consent.toml"), CONSENT).unwrap();
        prepare(home);
    })
}

/// A window that takes toasts.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef","caps":["view","ui.keys"],
           "view":{"components":["Text","Row"],"surfaces":["segment","float"]}})
}

/// Reads until a toast whose text passes `done`: that text.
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

async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) {
    let run = json!({"type":"command.run","session_id":session,"cwd":dir,
                     "name":name,"args":args});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
}

/// A folder whose fake `claude` answers two turns, `text.jsonl`'s reply
/// each time, and holds the second after its first line.
fn two_turns(server: &Server) -> PathBuf {
    let dir = server.folder("chat", "text.jsonl");
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let lines: Vec<&str> = script.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut twice: Vec<&str> = lines.clone();
    twice.extend(&lines[1..]);
    fs::write(dir.join("fake-claude.jsonl"), twice.join("\n") + "\n").unwrap();
    let held = lines.len() + 1;
    fs::write(
        dir.join("fake-claude.chaos.json"),
        json!({"pause_after_lines": held}).to_string(),
    )
    .unwrap();
    dir
}

/// The turn id an `ended` toast names.
fn turn_id(said: &str) -> String {
    let rest = said.strip_prefix("ended ").unwrap();
    rest.split(' ').next().unwrap().to_string()
}

#[tokio::test]
async fn a_plugin_drives_a_thread_and_turn_ended_says_what_the_turn_was() {
    let server = server(|_| {});
    let dir = two_turns(&server);
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();

    // The plugin's own message, sent at once: UserSent names it, and
    // TurnEnded has an id, the time it ended and the model.
    run(&mut client, &session, &dir, "say", "first").await;
    toast(&mut client, |t| t == "sent first from driver").await;
    let first = toast(&mut client, |t| t.starts_with("ended ")).await;
    assert!(
        first.ends_with(" at true model true interrupted false"),
        "{first}"
    );
    let first_id = turn_id(&first);
    assert!(first_id != "nil" && !first_id.is_empty(), "{first}");

    // While the user's turn runs, the plugin's message waits in the
    // queue, and Queued shows it.
    client
        .request(json!({"type":"session.send","session_id":session,"text":"second"}))
        .await
        .unwrap();
    let reached = dir.join("fake-claude.reached");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !reached.exists() {
        assert!(Instant::now() < deadline, "the second turn never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    run(&mut client, &session, &dir, "say", "later").await;
    toast(&mut client, |t| t == "said later").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        run(&mut client, &session, &dir, "peek", "").await;
        let queued = toast(&mut client, |t| t.starts_with("queued ")).await;
        if queued == "queued [later]" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Queued never showed it: {queued}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The window stops the turn: its TurnEnded says interrupted, with an
    // id of its own.
    client
        .request(json!({"type":"session.interrupt","session_id":session}))
        .await
        .unwrap();
    fs::write(dir.join("fake-claude.go"), "").unwrap();
    let second = toast(&mut client, |t| t.starts_with("ended ")).await;
    assert!(second.ends_with(" interrupted true"), "{second}");
    assert_ne!(turn_id(&second), first_id);
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}

/// The consent record of `prompter`, the test plugin that attaches a
/// chip through Prompt (`/chip`).
const PROMPTER: &str = "[plugins.prompter]\nversion = \"0.5.0\"\n\
                        items = [\"prompt\", \"sessions\", \"sessions:read\"]\n";

#[tokio::test]
async fn a_plugin_s_message_leaves_the_user_s_chips() {
    let server = server(|home| {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
        copy_dir(
            &fixtures.join("prompter"),
            &home.join("scripts").join("prompter"),
        );
        let consent = home.join("consent.toml");
        let text = fs::read_to_string(&consent).unwrap();
        fs::write(consent, format!("{text}{PROMPTER}")).unwrap();
    });
    let dir = server.folder("chips", "text.jsonl");
    let mut window = Client::connect(&server.endpoint).await;
    window.hello_v8(declaration()).await.unwrap();
    let mut chips = Client::connect(&server.endpoint).await;
    chips
        .hello_v8(json!({"kind":"tui","name":"h7-tui","version":"0.5.0",
                         "caps":["chips"],"instance":"fedcba9876543210"}))
        .await
        .unwrap();
    let opened = chips
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    run(&mut chips, &session, &dir, "chip", "").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (chips.next_within(left).await).expect("no chip in time");
        if message["type"] == "chips" && message["chips"].as_array().unwrap().len() == 1 {
            break;
        }
    }

    // The plugin's message goes without the chip; the user's own next
    // message takes it (fake-claude logs what it read).
    run(&mut window, &session, &dir, "say", "from the plugin").await;
    toast(&mut window, |t| t.starts_with("ended ")).await;
    chips
        .request(json!({"type":"session.send","session_id":session,"text":"my own words"}))
        .await
        .unwrap();
    let log = dir.join("fake-claude.log");
    let deadline = Instant::now() + Duration::from_secs(20);
    let read = loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains("my own words") {
            break text;
        }
        assert!(
            Instant::now() < deadline,
            "the user's message never came: {text}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let line = |want: &str| {
        (read.lines())
            .find(|l| l.contains(want))
            .unwrap_or_else(|| panic!("no {want:?} in {read}"))
            .to_string()
    };
    assert!(!line("from the plugin").contains("PR #212"), "{read}");
    assert!(line("my own words").contains("PR #212"), "{read}");
}
