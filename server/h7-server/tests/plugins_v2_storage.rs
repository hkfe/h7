//! Storage through a running server, with the test plugin `storer`
//! (tests/fixtures/plugins-v2): a thread store follows its chat when
//! Claude resumes it under a new id, an old id still finds it, a fork
//! copies only the stores that say `inherit = true`, a thread with no chat
//! yet reads as empty and refuses writes, and what a plugin wrote is on
//! disk after a clean stop.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The id `resume.jsonl` reports; fake-claude forks it as `-fork`.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";
const FORK: &str = "00000000-0000-0000-0000-000000000000-fork";
/// The id the thread is opened with: Claude resumes it as [`CHAT`].
const OLD: &str = "11111111-1111-1111-1111-111111111111";

/// A v1 script that forks the thread it runs in.
const FORKER: &str = r#"
h7.command("forkit", "Fork this thread", function(_, ctx)
  local result = ctx.session:fork({})
  ctx.notify(result.session_id or ("error: " .. result.error))
end)
"#;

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

/// The server's log, to show why a step failed.
fn log(server: &Server) -> String {
    fs::read_to_string(server.home.join("server.log")).unwrap_or_default()
}

/// A window that shows toasts.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column","List"],
                   "surfaces":["segment","float"]}})
}

/// Runs command `name` in thread `session`: the toast or notice it gives.
async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
    let handled = client
        .request(
            json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                        "session_id":session}),
        )
        .await
        .unwrap();
    assert_eq!(handled["handled"], true, "{name}: {handled}");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("/{name} said nothing in time"));
        let piece = &message["piece"];
        if message["type"] != "ui" {
            continue;
        }
        if piece["kind"] == "notice" {
            return piece["text"].as_str().unwrap().to_string();
        }
        if piece["kind"] == "action" && piece["name"] == "toast" {
            return piece["arg"].as_str().unwrap_or_default().to_string();
        }
    }
}

/// Runs `/show` until it says `want`.
async fn shows(client: &mut Client, session: &Value, dir: &Path, args: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let said = run(client, session, dir, "show", args).await;
        if said == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "/show {args}: {said:?}, not {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Waits until the v1 script and the v2 plugin have loaded.
async fn until_loaded(client: &mut Client, dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        let names: Vec<&Value> = (listed["commands"].as_array().into_iter().flatten())
            .map(|c| &c["name"])
            .collect();
        if names.contains(&&json!("forkit")) && names.contains(&&json!("show")) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the plugins did not load: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn thread_stores_follow_their_chat_and_forks_and_a_clean_stop_keeps_them() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    let mut server = Server::start_prepared(&[], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("storer"), &scripts.join("storer"));
        fs::write(scripts.join("forker.luau"), FORKER).unwrap();
        let consent =
            "[plugins.storer]\nversion = \"0.5.0\"\nitems = [\"sessions\", \"sessions:read\"]\n";
        fs::write(home.join("consent.toml"), consent).unwrap();
    });
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, OLD);
    stored_chat(&server, &dir, CHAT);
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    until_loaded(&mut client, &dir).await;

    let opened = client
        .request(json!({"type":"session.open","chat_id":OLD,"cwd":dir}))
        .await
        .unwrap();
    let thread = opened["session"]["session_id"].clone();
    let marked = run(&mut client, &thread, &dir, "mark", "one").await;
    assert_eq!(marked, "marked true -", "{}", log(&server));
    shows(&mut client, &thread, &dir, "", "show one one nil").await;

    // Claude resumes the chat under a new id: the marks move with it, and
    // the old id still finds them.
    client
        .request(json!({"type":"session.send","session_id":thread,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    shows(&mut client, &thread, &dir, CHAT, "show one one nil").await;
    shows(&mut client, &thread, &dir, OLD, "show one one nil").await;
    shows(&mut client, &thread, &dir, "", "show one one nil").await;

    // A fork has no chat until it starts: its stores read as empty and
    // refuse writes.
    let fork = run(&mut client, &thread, &dir, "forkit", "").await;
    assert!(fork.starts_with('s'), "{fork}");
    let fork = json!(fork);
    shows(&mut client, &fork, &dir, "", "show nil nil nil").await;
    assert_eq!(
        run(&mut client, &fork, &dir, "mark", "two").await,
        "marked false h7/store_no_chat"
    );
    // Started, it gets the marks of the store that says inherit = true.
    client
        .request(json!({"type":"session.open","session_id":fork,"cwd":""}))
        .await
        .unwrap();
    client
        .request(json!({"type":"session.send","session_id":fork,"text":"try another way"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    shows(&mut client, &fork, &dir, "", "show one nil nil").await;
    shows(&mut client, &fork, &dir, FORK, "show one nil nil").await;
    stored_chat(&server, &dir, FORK);

    // A write just before a clean stop is on disk after it.
    assert_eq!(
        run(&mut client, &thread, &dir, "note", "kept").await,
        "noted true"
    );
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success(), "the stop kept everything");
    let file = fs::read_to_string(server.home.join("plugin-data/storer/storage.json")).unwrap();
    assert!(file.contains("kept"), "{file}");

    server.restart();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    until_loaded(&mut client, &dir).await;
    shows(&mut client, &thread, &dir, CHAT, "show one one kept").await;
    shows(&mut client, &thread, &dir, FORK, "show one nil kept").await;
}
