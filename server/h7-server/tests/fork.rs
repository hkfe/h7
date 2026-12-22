//! Forking a thread (`session:fork`): a new thread with the chat's
//! transcript that becomes a new chat (`--fork-session`) once its first
//! message goes. The thread forked keeps its chat, aliases and meta; the
//! fork gets only the meta marked to be inherited. A fork kept across a
//! restart before it started comes back, still to start.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, fake_claude, project_key};

/// The chat id `resume.jsonl` reports; fake-claude forks it as `-fork`.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";
const FORK: &str = "00000000-0000-0000-0000-000000000000-fork";

const FORKER: &str = r#"
h7.command("forkit", "Fork this thread", function(args, ctx)
  local opts = {}
  if args == "at" then opts.at_entry = "m1" elseif args ~= "" then opts.name = args end
  local result = ctx.session:fork(opts)
  ctx.notify(result.session_id or ("error: " .. result.error))
end)
h7.command("tag", "Tag this thread", function(args, ctx)
  ctx.session:set_meta("group", "work", { inherit = true })
  ctx.session:set_meta("seen", 3)
  ctx.notify("tagged")
end)
"#;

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

async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
    let handled = client
        .request(
            json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                        "session_id":session}),
        )
        .await
        .unwrap();
    assert_eq!(handled["handled"], true, "{handled}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"].as_array().unwrap().clone()
}

async fn session(client: &mut Client, id: &str) -> Value {
    (sessions(client).await.into_iter())
        .find(|s| s["session_id"] == id)
        .unwrap_or_else(|| panic!("no session {id}"))
}

fn threads(server: &Server) -> String {
    fs::read_to_string(server.home.join("threads.json")).unwrap_or_default()
}

fn chats(server: &Server) -> Value {
    let text = fs::read_to_string(server.home.join("chats.json")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// The chat launches fake-claude logged in `dir`.
fn launches(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("fake-claude.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('[') && l.contains("stream-json"))
        .map(str::to_string)
        .collect()
}

/// Waits until the server loaded the test's script.
async fn until_loaded(client: &mut Client, dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = client
            .request(json!({"type":"commands.list","cwd":dir}))
            .await
            .unwrap();
        let names: Vec<&Value> = (listed["commands"].as_array().into_iter().flatten())
            .map(|c| &c["name"])
            .collect();
        if names.contains(&&json!("forkit")) && names.contains(&&json!("tag")) {
            return;
        }
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_fork_is_a_new_chat_and_leaves_the_thread_it_forks() {
    // This claude cannot fork at a message.
    let mut server = Server::start_with(&[("FAKE_CLAUDE_FORK_AT", "0")]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("forker.luau"), FORKER).unwrap();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    until_loaded(&mut a, &dir).await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let parent = opened["session"]["session_id"].clone();
    a.request(json!({"type":"session.set_mode","session_id":parent,"mode":"plan"}))
        .await
        .unwrap();
    assert_eq!(run(&mut a, &parent, &dir, "tag", "").await, "tagged");
    until("the parent is kept", || threads(&server).contains(CHAT)).await;

    // At a message: this claude cannot (once the server found out).
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let refused = run(&mut a, &parent, &dir, "forkit", "at").await;
        if refused.contains("cannot fork at a message") {
            break;
        }
        assert!(refused.contains("try again"), "{refused}");
        assert!(Instant::now() < deadline, "{refused}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let fork = run(&mut a, &parent, &dir, "forkit", "").await;
    assert!(fork.starts_with('s'), "{fork}");
    let listed = session(&mut a, &fork).await;
    assert_eq!(listed["name"], "fork: earlier question");
    assert_eq!(listed["mode"], "plan");
    // Not started: no chat of its own, so not the parent's either.
    assert!(listed.get("chat_id").is_none_or(Value::is_null), "{listed}");

    a.request(json!({"type":"session.open","session_id":fork,"cwd":""}))
        .await
        .unwrap();
    a.request(json!({"type":"session.send","session_id":fork,"text":"try another way"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let launched = launches(&dir);
    let last = launched.last().unwrap();
    assert!(last.contains("--fork-session"), "{launched:?}");
    assert!(last.contains(CHAT), "{launched:?}");

    // The fork has its own chat, name and inherited meta.
    until("the fork has its chat", || {
        chats(&server)[FORK]["name"] == "fork: earlier question"
    })
    .await;
    let forked = session(&mut a, &fork).await;
    assert_eq!(forked["chat_id"], FORK);
    assert!(forked.get("aliases").is_none(), "{forked}");
    let extras = chats(&server);
    assert_eq!(extras[FORK]["plugins"]["forker"]["group"], "work");
    assert!(extras[FORK]["plugins"]["forker"].get("seen").is_none());
    // The thread forked is as it was.
    let was = session(&mut a, parent.as_str().unwrap()).await;
    assert_eq!(was["chat_id"], CHAT);
    assert!(was.get("aliases").is_none(), "{was}");
    assert_eq!(extras[CHAT]["plugins"]["forker"]["seen"], 3);
    until("the fork is kept", || threads(&server).contains(FORK)).await;
    // As Claude writes it.
    stored_chat(&server, &dir, FORK);

    // A fork that never ran was dropped by a restart: it comes back, by
    // its id and name, still to start.
    let unstarted = run(&mut a, &parent, &dir, "forkit", "later").await;
    assert_eq!(session(&mut a, &unstarted).await["name"], "later");
    // Kept before the reply: a crash right after it does not lose it.
    let kept = threads(&server);
    assert!(kept.contains("later"), "{kept}");
    server.kill();
    server.restart();
    let mut b = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let all = sessions(&mut b).await;
        let chats: Vec<&Value> = all.iter().map(|s| &s["chat_id"]).collect();
        if chats.contains(&&json!(CHAT)) && chats.contains(&&json!(FORK)) && all.len() == 3 {
            break;
        }
        assert!(Instant::now() < deadline, "{all:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let back = session(&mut b, &unstarted).await;
    assert_eq!(back["name"], "later", "{back}");
    assert!(back.get("chat_id").is_none_or(Value::is_null), "{back}");
    b.request(json!({"type":"session.open","session_id":unstarted,"cwd":""}))
        .await
        .unwrap();
    b.request(json!({"type":"session.send","session_id":unstarted,"text":"go"}))
        .await
        .unwrap();
    b.events_until("turn_ended").await;
    let launched = launches(&dir);
    let last = launched.last().unwrap();
    assert!(last.contains("--fork-session"), "{launched:?}");
    assert!(last.contains(CHAT), "{launched:?}");
}

#[tokio::test]
async fn a_claude_set_in_backends_claude_is_asked_again_before_a_fork_at_a_message() {
    // The `claude` the server started with can fork at a message.
    let asked = tempfile::tempdir().unwrap();
    let help_log = asked.path().join("help.log");
    let server = Server::start_with(&[
        ("FAKE_CLAUDE_FORK_AT", "1"),
        ("FAKE_CLAUDE_HELP_LOG", &help_log.to_string_lossy()),
    ]);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("forker.luau"), FORKER).unwrap();
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let mut a = server.client().await;
    until_loaded(&mut a, &dir).await;
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let parent = opened["session"]["session_id"].clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    let fork = loop {
        let reply = run(&mut a, &parent, &dir, "forkit", "at").await;
        if reply.starts_with('s') {
            break reply;
        }
        assert!(reply.contains("try again"), "{reply}");
        assert!(Instant::now() < deadline, "{reply}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    // Switched to an older `claude` that cannot: asked before it is used.
    let old = server
        .temp
        .path()
        .join(format!("old-claude{}", std::env::consts::EXE_SUFFIX));
    fs::copy(fake_claude(), &old).unwrap();
    let toml_path = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
    let config = format!(
        "claude = \"{}\"\n[backends.claude]\nprogram = \"{}\"\n",
        toml_path(&fake_claude()),
        toml_path(&old)
    );
    fs::write(server.home.join("config.toml"), config).unwrap();
    let first = run(&mut a, &parent, &dir, "forkit", "at").await;
    assert!(first.contains("try again"), "{first}");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let refused = run(&mut a, &parent, &dir, "forkit", "at").await;
        if refused.contains("cannot fork at a message") {
            break;
        }
        assert!(refused.contains("try again"), "{refused}");
        assert!(Instant::now() < deadline, "{refused}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Refused because the copy said so, not because it did not start.
    let helped = fs::read_to_string(&help_log).unwrap();
    assert!(helped.lines().any(|l| l == "old-claude"), "{helped}");

    // The fork made before still runs the `claude` it was checked with.
    a.request(json!({"type":"session.open","session_id":fork,"cwd":""}))
        .await
        .unwrap();
    a.request(json!({"type":"session.send","session_id":fork,"text":"from m1"}))
        .await
        .unwrap();
    a.events_until("turn_ended").await;
    let launched = launches(&dir);
    let last = launched.last().unwrap();
    assert!(
        last.contains(r#""--resume-session-at","m1""#),
        "{launched:?}"
    );
    // The old copy refuses that flag before its first line: only the
    // original makes the fork a chat.
    until("the fork has its chat", || {
        chats(&server).get(FORK).is_some()
    })
    .await;
    assert_eq!(session(&mut a, &fork).await["chat_id"], FORK);
}
