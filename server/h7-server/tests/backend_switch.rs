//! A plugin starts a thread on another coding agent
//! (`session:new_thread`) in the same folder, and lists the agents
//! (`h7.backends()`). The thread it starts from is left as it was.
//! The bundled `/backend` plugin (`plugin-registry/backend`), end to end:
//! `/backend <id>` changes the thread's agent in place, and with `--new`
//! it starts such a thread.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

const SWITCHER: &str = r#"
h7.command("switch", "Switch backend", function(args, ctx)
  local result = ctx.session:new_thread({ backend = args, name = "app · " .. args })
  if result.error then
    ctx.notify("error: " .. result.error)
  else
    local made = h7.session(result.session_id)
    ctx.notify(result.session_id .. " " .. made:status().backend .. " " .. made:status().cwd)
  end
end)
h7.command("agents", "List backends", function(_, ctx)
  local ids = {}
  for _, b in h7.backends() do
    table.insert(ids, b.id .. "=" .. tostring(b.enabled))
  end
  ctx.notify(ctx.session:status().backend .. ": " .. table.concat(ids, " "))
end)
"#;

/// Claude Code by default; Codex, run by fake-claude, turned on or off.
fn configure_codex(server: &Server, enabled: bool) {
    let path = server.home.join("config.toml");
    let existing = fs::read_to_string(&path).unwrap();
    let claude = (existing.lines())
        .find(|line| line.starts_with("claude ="))
        .unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    fs::write(
        path,
        format!("{claude}\n[backends.codex]\nenabled = {enabled}\nprogram = {program}\n"),
    )
    .unwrap();
}

/// Runs `/name args` about `session`; the notice it shows.
async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handled = client
            .request(
                json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                            "session_id":session}),
            )
            .await
            .unwrap();
        if handled["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

fn has_text(events: &Value, text: &str) -> bool {
    (events.as_array().into_iter().flatten()).any(|e| e["kind"] == "text" && e["text"] == text)
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_plugin_starts_a_thread_on_another_backend_in_the_same_folder() {
    let server = Server::start();
    configure_codex(&server, true);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let source = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":source,"mode":"plan"}))
        .await
        .unwrap();

    let listed = run(&mut client, &source, &dir, "agents", "").await;
    assert!(
        listed.starts_with("claude: claude=true") && listed.contains("codex=true"),
        "{listed}"
    );

    let made = run(&mut client, &source, &dir, "switch", "codex").await;
    let parts: Vec<&str> = made.splitn(3, ' ').collect();
    assert_eq!(parts.len(), 3, "{made}");
    let (id, backend, cwd) = (parts[0], parts[1], parts[2]);
    assert_eq!(backend, "codex");
    assert_eq!(Path::new(cwd), dir.as_path());
    assert_ne!(json!(id), source);

    // Both threads are held; the new one is named and keeps plan mode.
    let all = sessions(&mut client).await;
    let new = (all.iter()).find(|s| s["session_id"] == id).unwrap();
    assert_eq!(new["name"], "app · codex");
    assert_eq!(new["mode"], "plan");
    assert!(all.iter().any(|s| s["session_id"] == source), "{all:?}");

    // Unknown and turned-off backends come back as an error, and no thread.
    let unknown = run(&mut client, &source, &dir, "switch", "nope").await;
    assert_eq!(unknown, "error: Unknown backend 'nope'");
    let off = run(&mut client, &source, &dir, "switch", "gemini").await;
    assert!(
        off.starts_with("error: ") && off.contains("disabled"),
        "{off}"
    );
    assert_eq!(sessions(&mut client).await.len(), all.len());
}

/// A mode that should carry but cannot fails the switch: never a new
/// thread in its backend's default (which may write) while the user
/// thinks it is in plan mode.
#[cfg(feature = "testkit")]
#[tokio::test]
async fn testkit_a_switch_whose_plan_mode_does_not_carry_fails_and_adds_no_thread() {
    let server = Server::start_with(&[("H7_CHAOS", "hub.carry_mode=epipe:1")]);
    configure_codex(&server, true);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let source = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":source,"mode":"plan"}))
        .await
        .unwrap();
    let before = sessions(&mut client).await;

    let failed = run(&mut client, &source, &dir, "switch", "codex").await;
    assert!(
        failed.starts_with("error: cannot start the codex thread in plan mode"),
        "{failed}"
    );
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    let still = (after.iter()).find(|s| s["session_id"] == source).unwrap();
    assert_eq!(still["mode"], "plan");

    // The fault fired once: the next switch carries plan mode.
    let made = run(&mut client, &source, &dir, "switch", "codex").await;
    let id = made.split(' ').next().unwrap();
    let all = sessions(&mut client).await;
    let new = (all.iter()).find(|s| s["session_id"] == id).unwrap();
    assert_eq!(new["mode"], "plan", "{made}");
}

/// What `/name args` showed about `session`: the notice (its text and
/// level) and the thread an `open_session` action before it asks the
/// window to show, if any.
async fn run_seen(
    client: &mut Client,
    session: &Value,
    dir: &Path,
    name: &str,
    args: &str,
) -> (String, String, Option<String>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handled = client
            .request(
                json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                            "session_id":session}),
            )
            .await
            .unwrap();
        if handled["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "/{name} was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut opened = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] != "ui" {
            continue;
        }
        let piece = &message["piece"];
        if piece["kind"] == "action" && piece["name"] == "open_session" {
            opened = Some(piece["arg"].as_str().unwrap().to_string());
        }
        if piece["kind"] == "notice" {
            let text = piece["text"].as_str().unwrap().to_string();
            let level = piece["level"].as_str().unwrap_or("info").to_string();
            return (text, level, opened);
        }
    }
}

/// The listed thread `id`.
fn listed<'a>(all: &'a [Value], id: &str) -> &'a Value {
    (all.iter())
        .find(|s| s["session_id"] == id)
        .unwrap_or_else(|| panic!("no thread {id} in {all:?}"))
}

/// A backend's display name, as `backends.list` gives it.
async fn backend_name(client: &mut Client, id: &str) -> String {
    let listed = client
        .request(json!({"type":"backends.list"}))
        .await
        .unwrap();
    let backends = listed["backends"].as_array().unwrap();
    let entry = (backends.iter()).find(|b| b["id"] == id).unwrap();
    entry["name"].as_str().unwrap().to_string()
}

/// A Claude thread in `dir` with one message sent; its id.
async fn claude_thread(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hello"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    id
}

/// The bundled `/backend` plugin: `/backend codex --new` opens a Codex thread
/// in the same folder and shows it, the Claude thread stays listed, and both
/// are still there after a restart.
#[tokio::test]
async fn slash_backend_switches_the_window_to_a_new_thread_on_that_backend() {
    let mut server = Server::start();
    configure_codex(&server, true);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let source_id = source.as_str().unwrap().to_string();
    let before = sessions(&mut client).await;
    let title = listed(&before, &source_id)["title"]
        .as_str()
        .unwrap()
        .to_string();
    let codex = backend_name(&mut client, "codex").await;

    let (text, level, opened) =
        run_seen(&mut client, &source, &dir, "backend", "codex --new").await;
    assert_ne!(level, "warn", "{text}");
    let id = opened.unwrap_or_else(|| panic!("no open_session before {text:?}"));
    assert_ne!(id, source_id);
    assert!(text.contains("thread list"), "{text}");

    // The window does what the TUI does with `open_session`.
    let shown = client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    assert_eq!(shown["session"]["session_id"], id);
    let all = sessions(&mut client).await;
    assert_eq!(all.len(), before.len() + 1, "{all:?}");
    let new = listed(&all, &id);
    assert_eq!(Path::new(new["cwd"].as_str().unwrap()), dir.as_path());
    assert_eq!(new["attached_clients"], 1, "{new}");
    let expected = if title.is_empty() {
        "app".to_string()
    } else {
        title.clone()
    };
    assert_eq!(new["name"], format!("{expected} · {codex}"));
    let old = listed(&all, &source_id);
    assert_eq!(old["cwd"], new["cwd"]);
    assert_eq!(old["attached_clients"], 0, "{old}");

    // It runs on Codex: fake-claude answers as Codex, and nothing of the
    // Claude chat came along.
    assert!(
        !has_text(&shown["transcript"], "hello"),
        "{}",
        shown["transcript"]
    );
    client
        .request(json!({"type":"session.send","session_id":id,"text":"on codex"}))
        .await
        .unwrap();
    let events: Vec<Value> = (client.events_until("turn_ended").await.into_iter())
        .map(|m| m["event"].clone())
        .collect();
    assert!(
        has_text(&json!(events), "Codex echo: on codex"),
        "{events:?}"
    );

    // Both threads are kept across a restart.
    client.request(json!({"type":"server.stop"})).await.unwrap();
    drop(client);
    assert!(server.wait_exit().success());
    server.restart();
    let mut client = server.client().await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let all = sessions(&mut client).await;
        let has = |want: &str| all.iter().any(|s| s["session_id"] == want);
        if has(&source_id) && has(&id) {
            assert_eq!(listed(&all, &id)["cwd"], listed(&all, &source_id)["cwd"]);
            break;
        }
        assert!(Instant::now() < deadline, "{all:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let reopened = client
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    assert!(has_text(&reopened["transcript"], "Codex echo: on codex"));
}

/// `/backend claude` on a Claude thread, with `--new` or without, says so
/// and starts nothing.
#[tokio::test]
async fn slash_backend_to_the_same_backend_does_nothing() {
    let server = Server::start();
    configure_codex(&server, true);
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await;

    for args in ["claude --new", "claude"] {
        let (text, level, opened) = run_seen(&mut client, &source, &dir, "backend", args).await;
        assert_eq!(opened, None, "{text}");
        assert_ne!(level, "warn", "{text}");
        assert!(text.contains("already"), "{text}");
    }
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    assert_eq!(
        listed(&after, source.as_str().unwrap())["attached_clients"],
        1
    );
}

/// `/backend codex` with Codex turned off, with `--new` or without, warns and
/// starts nothing.
#[tokio::test]
async fn slash_backend_to_a_disabled_backend_warns_and_starts_nothing() {
    let server = Server::start();
    configure_codex(&server, false);
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let source = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await;

    for args in ["codex --new", "codex"] {
        let (text, level, opened) = run_seen(&mut client, &source, &dir, "backend", args).await;
        assert_eq!(opened, None, "{text}");
        assert_eq!(level, "warn", "{text}");
        assert!(text.contains("off"), "{text}");
    }
    assert_eq!(sessions(&mut client).await.len(), before.len());
    assert!(!dir.join("fake-codex.log").exists());
}

/// Adds an enabled ACP agent named Stub, whose program does not exist.
fn configure_stub(server: &Server) {
    let path = server.home.join("config.toml");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(
        "[backends.stub]\nkind = 'acp'\nname = 'Stub'\ncommand = ['stub-agent']\nenabled = true\n",
    );
    fs::write(path, text).unwrap();
}

/// The backend thread `id` runs on, as a plugin sees it (needs [`SWITCHER`]).
async fn runs_on(client: &mut Client, id: &Value, dir: &Path) -> String {
    let agents = run(client, id, dir, "agents", "").await;
    agents.split(':').next().unwrap().to_string()
}

fn add_switcher(server: &Server) {
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
}

/// Runs `/backend args` once the plugin is loaded.
async fn backend(client: &mut Client, id: &Value, dir: &Path, args: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let run = json!({"type":"command.run","cwd":dir,"name":"backend","args":args,"session_id":id});
    while client.request(run.clone()).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "/backend was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The list `/backend args` opens.
async fn pick(client: &mut Client, id: &Value, dir: &Path, args: &str) -> Value {
    backend(client, id, dir, args).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a list in time");
        if message["type"] == "ui" && message["piece"]["kind"] == "pick" {
            return message;
        }
    }
}

/// Chooses the option of `list` labelled `label`.
async fn choose(client: &mut Client, list: &Value, label: &str) {
    let options = list["piece"]["options"].as_array().unwrap();
    let index = (options.iter()).position(|o| o["label"] == label).unwrap();
    client
        .request(json!({"type":"ui.reply","ui_id":list["ui_id"],"value":index}))
        .await
        .unwrap();
}

fn description(list: &Value, label: &str) -> String {
    let options = list["piece"]["options"].as_array().unwrap();
    let option = (options.iter()).find(|o| o["label"] == label).unwrap();
    option["description"].as_str().unwrap_or("").to_string()
}

/// Waits for the thread's own notice that starts with `start`. The plugin
/// must not have said or opened anything before it.
async fn told_once(client: &mut Client, start: &str) {
    for message in client.events_until("notice").await {
        let piece = &message["piece"];
        assert!(
            piece["kind"] != "notice" && piece["name"] != "open_session",
            "{message}"
        );
        if message["event"]["kind"] == "notice" {
            let text = message["event"]["text"].as_str().unwrap();
            assert!(text.starts_with(start), "{text}");
        }
    }
}

/// `/backend codex` changes the agent under the thread: the same thread and
/// history, no other one, and Codex gets the conversation. H7's notice in
/// the thread is all that is said about it. `/backend claude` goes back.
#[tokio::test]
async fn slash_backend_changes_the_agent_in_place_and_back() {
    let server = Server::start();
    configure_codex(&server, true);
    add_switcher(&server);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await;
    let codex = backend_name(&mut client, "codex").await;
    let claude = backend_name(&mut client, "claude").await;

    backend(&mut client, &id, &dir, "codex").await;
    told_once(&mut client, &format!("This thread is on {codex} now.")).await;
    assert_eq!(runs_on(&mut client, &id, &dir).await, "codex");
    let after = sessions(&mut client).await;
    assert_eq!(after.len(), before.len(), "{after:?}");
    let (old, new) = (
        listed(&before, id.as_str().unwrap()),
        listed(&after, id.as_str().unwrap()),
    );
    assert_eq!(new["title"], old["title"]);
    assert_eq!(new["attached_clients"], 1);

    client
        .request(json!({"type":"session.send","session_id":id,"text":"on codex"}))
        .await
        .unwrap();
    // The message waited for the swap to be over: /backend said nothing then
    // either.
    for message in client.events_until("turn_ended").await {
        assert_ne!(message["piece"]["kind"], "notice", "{message}");
    }
    let sent = fs::read_to_string(dir.join("fake-codex.log")).unwrap();
    assert!(sent.contains("<h7-handoff>") && sent.contains("hello"));
    // What another window that comes to the thread is shown.
    let mut other = server.client().await;
    let shown = other
        .request(json!({"type":"session.open","session_id":id,"cwd":dir}))
        .await
        .unwrap();
    drop(other);
    let transcript = shown["transcript"].as_array().unwrap();
    let said: Vec<&Value> = (transcript.iter())
        .filter(|e| e["kind"] == "user")
        .map(|e| &e["text"])
        .collect();
    assert_eq!(said, ["hello", "on codex"]);

    backend(&mut client, &id, &dir, "claude").await;
    told_once(&mut client, &format!("This thread is on {claude} now.")).await;
    assert_eq!(runs_on(&mut client, &id, &dir).await, "claude");
    assert_eq!(sessions(&mut client).await.len(), before.len());
}

/// `--new` may come first, and a flag there is none of is not taken for an
/// agent or left out silently.
#[tokio::test]
async fn slash_backend_takes_new_in_either_order_and_names_an_unknown_flag() {
    let server = Server::start();
    configure_codex(&server, true);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await.len();

    for args in ["codex --fresh", "--fresh codex", "codex --new -x"] {
        let (text, level, opened) = run_seen(&mut client, &id, &dir, "backend", args).await;
        assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
        assert!(
            text.contains("unknown flag") && text.contains("--new"),
            "{text}"
        );
    }
    assert_eq!(sessions(&mut client).await.len(), before);

    let (text, _, opened) = run_seen(&mut client, &id, &dir, "backend", "--new codex").await;
    assert_ne!(opened.expect(&text), id.as_str().unwrap());
    assert_eq!(sessions(&mut client).await.len(), before + 1);
}

/// What cannot be done in place is refused in words, and changes nothing:
/// another agent than Claude and Codex (which points to `--new`), and a
/// thread that works.
#[tokio::test]
async fn slash_backend_says_why_it_cannot_change_the_agent() {
    let server = Server::start();
    configure_codex(&server, true);
    configure_stub(&server);
    add_switcher(&server);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await.len();

    let (text, level, opened) = run_seen(&mut client, &id, &dir, "backend", "stub").await;
    assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
    assert!(text.contains("/backend stub --new"), "{text}");

    // Another thread, whose Claude stops in the middle of its first turn.
    let busy = server.trusted_folder("busy", "text.jsonl");
    let pause = json!({"pause_after_lines":2}).to_string();
    fs::write(busy.join("fake-claude.chaos.json"), pause).unwrap();
    let working = client
        .request(json!({"type":"session.open","cwd":busy}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    client
        .request(json!({"type":"session.send","session_id":working,"text":"hello"}))
        .await
        .unwrap();
    let (text, level, opened) = run_seen(&mut client, &working, &busy, "backend", "codex").await;
    assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
    assert!(text.contains("a turn is running"), "{text}");
    assert_eq!(runs_on(&mut client, &working, &busy).await, "claude");
    fs::write(busy.join("fake-claude.go"), "").unwrap();
    client.events_until("turn_ended").await;

    assert_eq!(runs_on(&mut client, &id, &dir).await, "claude");
    assert_eq!(sessions(&mut client).await.len(), before + 1);
}

/// A thread on another agent than Claude and Codex cannot change it: the
/// command points to `--new`, and the list offers new threads only.
#[tokio::test]
async fn slash_backend_on_a_thread_of_another_agent_points_to_new() {
    let server = Server::start();
    configure_codex(&server, true);
    configure_stub(&server);
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("default_backend = 'stub'\n{config}")).unwrap();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();

    let (text, level, opened) = run_seen(&mut client, &id, &dir, "backend", "codex").await;
    assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
    assert!(
        text.contains("a thread on Stub") && text.contains("/backend codex --new"),
        "{text}"
    );
    let list = pick(&mut client, &id, &dir, "").await;
    let codex = backend_name(&mut client, "codex").await;
    assert!(description(&list, &codex).contains("new, empty thread"));
}

/// The list says what each choice does, and does that: Codex takes over the
/// thread, an ACP agent opens a new one. `/backend --new` offers new ones
/// only.
#[tokio::test]
async fn the_backend_list_does_what_it_says() {
    let server = Server::start();
    configure_codex(&server, true);
    configure_stub(&server);
    add_switcher(&server);
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let before = sessions(&mut client).await.len();
    let codex = backend_name(&mut client, "codex").await;

    let list = pick(&mut client, &id, &dir, "--new").await;
    assert!(description(&list, &codex).contains("new, empty thread"));
    let list = pick(&mut client, &id, &dir, "").await;
    assert!(description(&list, &codex).contains("takes over this thread"));
    assert!(description(&list, "Stub").contains("new, empty thread"));

    choose(&mut client, &list, &codex).await;
    told_once(&mut client, &format!("This thread is on {codex} now.")).await;
    assert_eq!(runs_on(&mut client, &id, &dir).await, "codex");
    assert_eq!(sessions(&mut client).await.len(), before);

    let list = pick(&mut client, &id, &dir, "").await;
    choose(&mut client, &list, "Stub").await;
    loop {
        let message = client.next().await.expect("a notice");
        if message["piece"]["kind"] == "notice" {
            let text = message["piece"]["text"].as_str().unwrap();
            assert!(text.starts_with("now on Stub"), "{text}");
            break;
        }
    }
    assert_eq!(sessions(&mut client).await.len(), before + 1);
    assert_eq!(runs_on(&mut client, &id, &dir).await, "codex");
}

/// On an H7 without `session:swap` the command says so and points to
/// `--new`, and the list offers new threads.
#[tokio::test]
async fn slash_backend_on_an_older_h7_points_to_new() {
    let mut server = Server::start();
    configure_codex(&server, true);
    let script = server.home.join("scripts/backend/init.luau");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !script.exists() {
        assert!(Instant::now() < deadline, "/backend was not installed");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The plugin asks for a feature this H7 does not have either.
    let text = fs::read_to_string(&script).unwrap();
    let older = text.replace("\"session.swap\"", "\"not.there\"");
    assert_ne!(older, text);
    fs::write(&script, older).unwrap();
    server.restart();
    let dir = server.trusted_folder("app", "text.jsonl");
    let mut client = server.client().await;
    let id = claude_thread(&mut client, &dir).await;
    let codex = backend_name(&mut client, "codex").await;

    let (text, level, opened) = run_seen(&mut client, &id, &dir, "backend", "codex").await;
    assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
    assert!(
        text.contains("update it") && text.contains("/backend codex --new"),
        "{text}"
    );
    let list = pick(&mut client, &id, &dir, "").await;
    assert!(description(&list, &codex).contains("new, empty thread"));
    let (text, _, opened) = run_seen(&mut client, &id, &dir, "backend", "codex --new").await;
    assert!(opened.is_some(), "{text}");
}

/// The first chat each agent has in a folder.
const CLAUDE_CHAT: &str = "fake-claude-chat";
const CODEX_CHAT: &str = "fake-codex-thread";

const HELD: &str = "backend-threads.json";

/// The user's own plugin beside `/backend`: it reaches another thread, and
/// changes its own from an event.
const SWAPPER: &str = r#"--! permissions: sessions, swap
local at, to = nil, nil
h7.command("agent", "Which agent this thread is on", function(_, ctx)
  ctx.notify("on " .. ctx.session:status().backend)
end)
h7.command("other", "<thread> <backend>", function(args, ctx)
  local id, backend = string.match(args, "^(%S+) (%S+)$")
  local ok, why = pcall(function()
    h7.session(id):swap({ backend = backend }, function(result, ctx)
      ctx.notify(result.backend or ("error: " .. result.error))
    end)
  end)
  if not ok then
    ctx.notify("raised: " .. tostring(why))
  end
end)
h7.command("at", "<event> <backend>: change to it at that event", function(args, ctx)
  at, to = string.match(args, "^(%S+) (%S+)$")
  ctx.notify("armed")
end)
h7.on("*", function(event, ctx)
  if event.kind ~= at then
    return
  end
  at = nil
  ctx.session:swap({ backend = to }, function(result, ctx)
    ctx.notify(event.kind .. ": " .. (result.backend or result.error))
  end)
end)
h7.command("spin", "Swaps, then holds every plugin up", function(args, ctx)
  ctx.session:swap({ backend = args }, function(result, ctx)
    ctx.notify("spun " .. (result.backend or result.error))
  end)
  while true do end
end)
"#;

/// A thread whose agent `/backend` changes, with a window on it. Both
/// agents answer any number of turns, and only the test's own plugins and
/// the default ones but the title plugin, which has moments of its own, are
/// there.
struct Talk {
    server: Server,
    dir: PathBuf,
    client: Client,
    id: Value,
}

impl Talk {
    /// Claude has answered "one" with "pong".
    async fn start() -> Talk {
        let mut talk = Talk::on(Server::start(), &["swap"]).await;
        talk.turn("one").await;
        talk.on_chat(CLAUDE_CHAT).await;
        talk
    }

    /// A new thread, nothing said in it. [`SWAPPER`] is allowed `may`.
    async fn on(server: Server, may: &[&str]) -> Talk {
        configure_talk(&server, true, may);
        let dir = server.trusted_folder("app", "text.jsonl");
        many_turns(&dir);
        // Claude's own file of its chat, which the fake does not write: it
        // cannot go on in a chat without one.
        claude_file(&server, &dir);
        Talk::in_folder(server, dir).await
    }

    async fn in_folder(server: Server, dir: PathBuf) -> Talk {
        let mut client = server.client().await;
        let id = open_thread(&mut client, &dir).await;
        Talk {
            server,
            dir,
            client,
            id,
        }
    }

    async fn send(&mut self, text: &str) {
        self.client
            .request(json!({"type":"session.send","session_id":self.id,"text":text}))
            .await
            .unwrap();
    }

    async fn turn(&mut self, text: &str) {
        self.send(text).await;
        self.client.events_until("turn_ended").await;
    }

    /// `/backend args`, which must change the agent; H7's notice of it. A
    /// change right after another waits until that one is over.
    async fn swap(&mut self, args: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "/backend {args} stays refused");
            backend(&mut self.client, &self.id, &self.dir, args).await;
            loop {
                let message = self.client.next().await.expect("connection closed");
                if message["event"]["kind"] == "notice" {
                    let text = message["event"]["text"].as_str().unwrap();
                    assert!(text.starts_with("This thread is on "), "{text}");
                    return text.into();
                }
                if message["piece"]["kind"] == "notice" {
                    let text = message["piece"]["text"].as_str().unwrap();
                    assert!(text.contains("already changing"), "{args}: {text}");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// `/backend args` is refused with exactly `words`, opens nothing and
    /// changes nothing about the thread.
    async fn refused(&mut self, args: &str, words: &str) {
        let before = self.state().await;
        let (text, level, opened) =
            run_seen(&mut self.client, &self.id, &self.dir, "backend", args).await;
        assert_eq!(text, words, "/backend {args}");
        assert_eq!((level.as_str(), opened), ("warn", None), "{text}");
        assert_eq!(self.state().await, before, "/backend {args}");
    }

    /// The thread's record, without what counts its changes, and how many
    /// threads there are.
    async fn state(&mut self) -> (Value, usize) {
        let all = sessions(&mut self.client).await;
        let mut now = listed(&all, self.id.as_str().unwrap()).clone();
        now["rev"] = Value::Null;
        now["since_ms"] = Value::Null;
        (now, all.len())
    }

    /// The thread's record once `done` holds for it.
    async fn when(&mut self, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let now = self.state().await.0;
            if done(&now) {
                return now;
            }
            assert!(Instant::now() < deadline, "never {what}: {now}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn on_chat(&mut self, chat: &str) -> Value {
        self.when(chat, |s| s["chat_id"] == chat && s["busy"] == false)
            .await
    }

    /// The agent as the list of `/backend` marks it: exactly one.
    async fn current(&mut self) -> String {
        let list = pick(&mut self.client, &self.id, &self.dir, "").await;
        let options = list["piece"]["options"].as_array().unwrap();
        let current: Vec<&Value> = options.iter().filter(|o| o["current"] == true).collect();
        assert_eq!(current.len(), 1, "{list}");
        current[0]["label"].as_str().unwrap().into()
    }

    /// What a window that comes to the thread now is shown as said in it.
    async fn history(&mut self) -> Vec<String> {
        let mut other = self.server.client().await;
        let shown = other
            .request(json!({"type":"session.open","session_id":self.id,"cwd":""}))
            .await
            .unwrap();
        assert!(!shown.to_string().contains("h7-handoff"), "{shown}");
        (shown["transcript"].as_array().unwrap().iter())
            .filter(|e| e["kind"] == "user" || e["kind"] == "text")
            .map(|e| e["text"].as_str().unwrap().into())
            .collect()
    }

    /// The server is stopped as `h7 stop` does it and started again, and
    /// the window comes back to the thread.
    async fn restart(&mut self) {
        self.client
            .request(json!({"type":"server.stop"}))
            .await
            .unwrap();
        assert!(self.server.wait_exit().success());
        self.server.restart();
        self.client = self.server.client().await;
        let opened = self
            .client
            .request(json!({"type":"session.open","session_id":self.id,"cwd":""}))
            .await
            .unwrap();
        assert_eq!(opened["session"]["session_id"], self.id);
    }

    /// The thread's kept record once `done` holds for it.
    async fn kept(&self, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let text = fs::read_to_string(self.server.home.join(HELD)).unwrap_or_default();
            let list: Value = serde_json::from_str(&text).unwrap_or_default();
            let found = (list["threads"].as_array().into_iter().flatten())
                .find(|t| t["id"] == self.id && done(t));
            if let Some(found) = found {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "{HELD}: {text}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Where the thread changed agent, as kept once no change is pending
    /// and its chat is `chat`: from, to and position.
    async fn points(&self, chat: &str) -> Vec<(String, String, u64)> {
        let settled = |t: &Value| t["chat_id"] == chat && t["swap"].get("pending").is_none();
        let kept = self.kept(settled).await;
        points(&kept)
    }

    /// The whole texts Codex was sent.
    fn to_codex(&self) -> Vec<String> {
        (log(&self.dir, "codex").iter())
            .filter(|l| l["method"] == "turn/start")
            .map(|l| l["params"]["input"][0]["text"].as_str().unwrap().into())
            .collect()
    }

    /// The whole texts Claude was sent, each with the chat its process
    /// resumed.
    fn to_claude(&self) -> Vec<(String, Option<String>)> {
        let mut sent = Vec::new();
        let mut resumed = None;
        for line in log(&self.dir, "claude") {
            if let Some(args) = line.as_array() {
                resumed = (args.windows(2))
                    .find(|w| w[0] == "--resume")
                    .map(|w| w[1].as_str().unwrap().to_string());
            } else if line["type"] == "user" {
                let content = &line["message"]["content"];
                let text = content.as_str().or_else(|| content[0]["text"].as_str());
                sent.push((text.unwrap().into(), resumed.clone()));
            }
        }
        sent
    }
}

/// config.toml of a [`Talk`]: Codex on or off, Gemini off, an ACP agent
/// named Stub on; and [`SWAPPER`], which the user let have `may`.
fn configure_talk(server: &Server, codex: bool, may: &[&str]) {
    configure_codex(server, codex);
    configure_stub(server);
    let path = server.home.join("config.toml");
    let text = fs::read_to_string(&path).unwrap();
    let plugins = "[plugins]\ndisabled = [\"autotitle\"]\n[plugins.allowed]\n";
    fs::write(&path, format!("{text}{plugins}swapper = {may:?}\n")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("swapper.luau"), SWAPPER).unwrap();
}

/// The fake Claude in `dir` plays its script 20 times over, and gives each
/// chat an id of its own.
fn many_turns(dir: &Path) {
    let script = dir.join("fake-claude.jsonl");
    let turn = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{}\n", turn.trim_end()).repeat(20)).unwrap();
    let control = json!({"chat_ids":true}).to_string();
    fs::write(dir.join("fake-claude.control.json"), control).unwrap();
}

fn claude_file(server: &Server, dir: &Path) {
    let project = server.claude_dir().join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let line = json!({"type":"user","cwd":dir,"sessionId":CLAUDE_CHAT,
                      "message":{"role":"user","content":"one"}});
    let file = project.join(format!("{CLAUDE_CHAT}.jsonl"));
    fs::write(file, format!("{line}\n")).unwrap();
}

async fn open_thread(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

fn log(dir: &Path, agent: &str) -> Vec<Value> {
    (fs::read_to_string(dir.join(format!("fake-{agent}.log"))).unwrap_or_default())
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The swap points of a kept record.
fn points(kept: &Value) -> Vec<(String, String, u64)> {
    let points = kept["swap"]["points"].as_array();
    (points.into_iter().flatten())
        .map(|p| {
            assert!(p["time_ms"].as_u64().unwrap() > 1_600_000_000_000, "{p}");
            let text = |key: &str| p[key].as_str().unwrap().to_string();
            (text("from"), text("to"), p["at"].as_u64().unwrap())
        })
        .collect()
}

fn point(from: &str, to: &str, at: u64) -> (String, String, u64) {
    (from.into(), to.into(), at)
}

/// The conversation handed over in `sent`, and the user's message after it.
fn handed(sent: &str) -> (&str, &str) {
    assert!(sent.starts_with("<h7-handoff>\n"), "no handoff: {sent}");
    sent.split_once("</h7-handoff>\n\n").unwrap()
}

/// Which of `texts` the conversation `record` quotes.
fn quoted<'a>(record: &str, texts: &[&'a str]) -> Vec<&'a str> {
    let said = |text: &str| record.lines().any(|l| l == format!("> {text}"));
    texts.iter().copied().filter(|t| said(t)).collect()
}

/// The next notice of a plugin that `client` is shown: its text.
async fn plugin_says(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().into();
        }
    }
}

/// The names of the agents work as well as their ids, in any case.
#[tokio::test]
async fn slash_backend_takes_names_and_any_case() {
    let mut talk = Talk::start().await;
    for (args, name) in [
        ("Codex CLI", "Codex CLI"),
        ("  claude   CODE ", "Claude Code"),
        ("CODEX", "Codex CLI"),
        ("Claude", "Claude Code"),
    ] {
        let told = talk.swap(args).await;
        assert!(told.starts_with(&format!("This thread is on {name} now.")));
        assert_eq!(talk.current().await, name);
    }
    assert_eq!(sessions(&mut talk.client).await.len(), 1);
    assert!(
        !talk.dir.join("fake-codex.log").exists(),
        "nothing was said"
    );
}

/// The words of every refusal the user can meet, on either agent. Nothing
/// changes, and the thread goes on where it was.
#[tokio::test]
async fn slash_backend_refuses_in_these_words() {
    let mut talk = Talk::start().await;
    talk.refused(
        "nope",
        "backend: unknown 'nope'; one of claude, codex, gemini, opencode, stub",
    )
    .await;
    talk.refused(
        "gemini",
        "Gemini CLI is off: experimental: set enabled = true under [backends.gemini] in config.toml",
    )
    .await;
    let stub = "backend: Stub cannot take over a thread, only Claude Code and Codex can. \
                /backend stub --new opens a new, empty thread";
    talk.refused("stub", stub).await;
    let (text, level, _) =
        run_seen(&mut talk.client, &talk.id, &talk.dir, "backend", "claude").await;
    assert_eq!(
        (text.as_str(), level.as_str()),
        ("already on Claude Code", "info")
    );

    talk.swap("codex").await;
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    talk.refused("stub", stub).await;
    let (text, level, _) =
        run_seen(&mut talk.client, &talk.id, &talk.dir, "backend", "codex").await;
    assert_eq!(
        (text.as_str(), level.as_str()),
        ("already on Codex CLI", "info")
    );

    // An approval of Codex: open, then answered.
    talk.send("approve").await;
    let asked = talk.client.events_until("approval_needed").await;
    talk.when("waiting", |s| s["waiting"] == true).await;
    let open = "backend: an approval or question is open: answer it first";
    talk.refused("claude", open).await;
    let request = asked.last().unwrap()["event"]["request_id"].clone();
    talk.client
        .request(json!({"type":"session.approve","session_id":talk.id,
                        "request_id":request,"decision":"allow"}))
        .await
        .unwrap();
    talk.client.events_until("turn_ended").await;
    talk.on_chat(CODEX_CHAT).await;

    // A thread that changed agent has no fork, and says so.
    talk.swap("claude").await;
    let (text, level, opened) = run_seen(&mut talk.client, &talk.id, &talk.dir, "fork", "").await;
    assert_eq!(text, "fork: a thread that changed agent cannot be forked");
    assert_eq!((level.as_str(), opened), ("warn", None));
}

/// The same for what Claude is in the middle of: a question, and a subagent
/// that works on after its turn.
#[tokio::test]
async fn slash_backend_refuses_while_claude_is_in_the_middle_of_something() {
    let server = Server::start();
    configure_talk(&server, true, &["swap"]);
    let dir = server.trusted_folder("ask", "ask_user_question.jsonl");
    let mut talk = Talk::in_folder(server, dir).await;
    talk.send("ask me").await;
    talk.client.events_until("question").await;
    talk.when("waiting", |s| s["waiting"] == true).await;
    let open = "backend: an approval or question is open: answer it first";
    talk.refused("codex", open).await;

    // The recording stops with the subagent: end its turn.
    let dir = (talk.server).trusted_folder("audit", "subagents_background.jsonl");
    let script = dir.join("fake-claude.jsonl");
    let lines = fs::read_to_string(&script).unwrap();
    let result = (lines.lines())
        .find(|l| l.contains(r#""type":"result""#))
        .unwrap();
    fs::write(&script, format!("{}\n{result}\n", lines.trim_end())).unwrap();
    let mut talk = Talk::in_folder(talk.server, dir).await;
    talk.turn("audit it").await;
    talk.when("idle", |s| s["busy"] == false && s["chat_id"].is_string())
        .await;
    talk.refused("codex", "backend: a subagent is still working")
        .await;
}

/// A folder the user has not trusted: Codex does not get in by a swap.
#[tokio::test]
async fn slash_backend_refuses_codex_in_a_folder_that_is_not_trusted() {
    let server = Server::start();
    configure_talk(&server, true, &["swap"]);
    let dir = server.folder("app", "text.jsonl");
    many_turns(&dir);
    let mut talk = Talk::in_folder(server, dir).await;
    let trust = "backend: to use Codex CLI here, trust the folder first";
    talk.refused("codex", trust).await;
    talk.turn("one").await;
    talk.on_chat(CLAUDE_CHAT).await;
    talk.refused("codex", trust).await;
    talk.turn("two").await;
    assert_eq!(talk.to_claude().len(), 2);
}

/// A fork says that it has to be started first, and changes its agent once
/// it is. The thread it came from is not touched.
#[tokio::test]
async fn slash_backend_in_a_fork_waits_for_its_first_message() {
    let mut talk = Talk::start().await;
    let source = talk.id.clone();
    backend_command(&mut talk, "fork", "try it").await;
    let fork = loop {
        let message = talk.client.next().await.expect("connection closed");
        if message["piece"]["name"] == "open_session" {
            break message["piece"]["arg"].clone();
        }
    };
    talk.client
        .request(json!({"type":"session.open","session_id":fork,"cwd":""}))
        .await
        .unwrap();
    talk.id = fork.clone();
    let words = "backend: this fork has not started: send its first message";
    talk.refused("codex", words).await;
    talk.turn("in the fork").await;
    talk.when("started", |s| {
        s["chat_id"].is_string() && s["busy"] == false
    })
    .await;
    talk.swap("codex").await;
    talk.turn("and on").await;
    let sent = talk.to_codex();
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "and on");
    assert!(quoted(record, &["in the fork"]).len() == 1, "{record}");

    let agent = run(&mut talk.client, &source, &talk.dir, "agent", "").await;
    assert_eq!(agent, "on claude");
}

/// Runs `/name args` about the thread of `talk`.
async fn backend_command(talk: &mut Talk, name: &str, args: &str) {
    let run = json!({"type":"command.run","cwd":talk.dir,"session_id":talk.id,
                     "name":name,"args":args});
    let ran = talk.client.request(run).await.unwrap();
    assert_eq!(ran["handled"], true, "/{name}");
}

/// Claude's file of the chat is gone and the thread slept: there is nothing
/// to hand over, and it says that instead of starting Codex with nothing.
#[tokio::test]
async fn slash_backend_refuses_when_the_conversation_is_gone() {
    let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]);
    configure_talk(&server, true, &["swap"]);
    let dir = server.trusted_folder("app", "text.jsonl");
    many_turns(&dir);
    let mut talk = Talk::in_folder(server, dir).await;
    talk.turn("one").await;
    talk.client
        .request(json!({"type":"session.detach","session_id":talk.id}))
        .await
        .unwrap();
    talk.when("asleep", |s| s["dormant"] == true).await;
    // The window comes back, which wakes the thread.
    talk.client
        .request(json!({"type":"session.open","session_id":talk.id,"cwd":""}))
        .await
        .unwrap();
    let gone = "backend: the thread's conversation cannot be read: nothing of it was found";
    for _ in 0..2 {
        let (text, level, _) =
            run_seen(&mut talk.client, &talk.id, &talk.dir, "backend", "codex").await;
        assert_eq!((text.as_str(), level.as_str()), (gone, "warn"));
    }
    assert!(!talk.dir.join("fake-codex.log").exists());
}

/// While the old agent is still being stopped, a second `/backend` is
/// refused, whatever it asks for, and `--new` works. Nothing is queued: the
/// thread ends on the agent asked for first.
#[tokio::test]
async fn slash_backend_during_a_change_is_refused() {
    let mut talk = Talk::start().await;
    fs::write(talk.dir.join("fake-claude.linger"), "1500").unwrap();
    talk.swap("codex").await;
    let words = "backend: busy: this thread is already changing its agent";
    for args in ["claude", "Claude Code"] {
        let (text, level, _) =
            run_seen(&mut talk.client, &talk.id, &talk.dir, "backend", args).await;
        assert_eq!((text.as_str(), level.as_str()), (words, "warn"));
    }
    let (text, _, opened) = run_seen(
        &mut talk.client,
        &talk.id,
        &talk.dir,
        "backend",
        "claude --new",
    )
    .await;
    assert!(opened.is_some(), "{text}");
    talk.turn("two").await;
    assert_eq!(talk.current().await, "Codex CLI");
    assert_eq!(handed(&talk.to_codex()[0]).1, "two");
}

/// Back and forth by command, with a message on each agent. Each gets only
/// what it does not know, in its own chat; nothing is lost or said twice;
/// and the record says where each part begins.
#[tokio::test]
async fn slash_backend_back_and_forth_hands_over_only_what_was_missed() {
    let mut talk = Talk::start().await;
    let told = talk.swap("codex").await;
    assert!(told.contains("sends the conversation so far"), "{told}");
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    let told = talk.swap("claude").await;
    assert!(told.contains("goes on in its earlier chat"), "{told}");
    talk.turn("three").await;
    talk.on_chat(CLAUDE_CHAT).await;
    talk.swap("codex").await;
    talk.turn("four").await;
    talk.turn("five").await;
    talk.on_chat(CODEX_CHAT).await;
    talk.swap("claude").await;
    talk.turn("six").await;
    talk.on_chat(CLAUDE_CHAT).await;

    let all = ["one", "two", "three", "four", "five", "six"];
    let codex = talk.to_codex();
    assert_eq!(codex.len(), 3, "{codex:?}");
    let (record, message) = handed(&codex[0]);
    assert_eq!((quoted(record, &all), message), (vec!["one"], "two"));
    let (record, message) = handed(&codex[1]);
    assert_eq!((quoted(record, &all), message), (vec!["three"], "four"));
    assert_eq!(codex[2], "five", "the same chat goes on without a handoff");

    let claude = talk.to_claude();
    assert_eq!(claude.len(), 3, "{claude:?}");
    assert_eq!(claude[0], ("one".into(), None));
    let (record, message) = handed(&claude[1].0);
    assert_eq!((quoted(record, &all), message), (vec!["two"], "three"));
    let (record, message) = handed(&claude[2].0);
    let missed = vec!["four", "five"];
    assert_eq!((quoted(record, &all), message), (missed, "six"));
    let own = Some(CLAUDE_CHAT.to_string());
    assert!(claude[1].1 == own && claude[2].1 == own, "{claude:?}");

    let history = [
        "one",
        "pong",
        "two",
        "Codex echo: two",
        "three",
        "pong",
        "four",
        "Codex echo: four",
        "five",
        "Codex echo: five",
        "six",
        "pong",
    ];
    assert_eq!(talk.history().await, history);
    let changed = [
        point("claude", "codex", 2),
        point("codex", "claude", 4),
        point("claude", "codex", 6),
        point("codex", "claude", 10),
    ];
    assert_eq!(talk.points(CLAUDE_CHAT).await, changed);
    // One thread and one chat all along, for the user.
    assert_eq!(sessions(&mut talk.client).await.len(), 1);
}

/// Only a change the new agent answered after counts: not one taken back
/// before a message, and one whose first turn failed not until it answers,
/// from where the user made it.
#[tokio::test]
async fn slash_backend_keeps_on_record_only_the_changes_that_worked() {
    let mut talk = Talk::start().await;
    // There and back, nothing said.
    talk.swap("codex").await;
    let waiting = talk.kept(|t| t["swap"]["pending"].is_object()).await;
    assert_eq!(waiting["chat_id"], CLAUDE_CHAT, "still the chat that works");
    assert_eq!(points(&waiting), []);
    talk.swap("claude").await;
    // At once, not only after the next turn: there is nothing to wait for.
    talk.kept(|t| t["swap"]["pending"].is_null()).await;
    talk.turn("two").await;
    let last = talk.to_claude().pop().unwrap();
    assert_eq!(last, ("two".into(), Some(CLAUDE_CHAT.into())));

    // Codex fails twice, then answers.
    talk.swap("codex").await;
    talk.turn("fail").await;
    talk.turn("fail").await;
    let from_here = |t: &Value| t["swap"]["pending"]["start"]["at"] == 4;
    assert_eq!(points(&talk.kept(from_here).await), []);
    talk.turn("three").await;
    let first = [point("claude", "codex", 4)];
    assert_eq!(talk.points(CODEX_CHAT).await, first);
    // The failed messages went along, and the agent has all of it.
    let sent = talk.to_codex();
    let (record, message) = handed(sent.last().unwrap());
    assert_eq!(message, "three");
    assert_eq!(quoted(record, &["one", "two", "fail"]).len(), 3, "{record}");

    // Closed and opened again, the record still says it.
    talk.client
        .request(json!({"type":"session.close","session_id":talk.id}))
        .await
        .unwrap();
    let opened = talk
        .client
        .request(json!({"type":"session.open","chat_id":CODEX_CHAT,"cwd":talk.dir}))
        .await
        .unwrap();
    talk.id = opened["session"]["session_id"].clone();
    assert_eq!(talk.points(CODEX_CHAT).await, first);
    assert_eq!(talk.current().await, "Codex CLI");
}

/// The server restarts right after `/backend`, before any message, and
/// again after the way back. The thread stays on the agent chosen last, and
/// that agent gets what it lacks.
#[tokio::test]
async fn slash_backend_holds_over_a_restart() {
    let mut talk = Talk::start().await;
    talk.swap("codex").await;
    talk.kept(|t| t["swap"]["pending"].is_object()).await;
    talk.restart().await;
    assert_eq!(talk.current().await, "Codex CLI");
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    let sent = talk.to_codex();
    let (record, message) = handed(&sent[0]);
    assert_eq!((quoted(record, &["one"]).len(), message), (1, "two"));

    // Settled, restarted, and changed by command after it.
    talk.points(CODEX_CHAT).await;
    talk.restart().await;
    let codex = run(&mut talk.client, &talk.id, &talk.dir, "backend", "codex").await;
    assert_eq!(codex, "already on Codex CLI");
    talk.swap("claude").await;
    talk.restart().await;
    assert_eq!(talk.current().await, "Claude Code");
    talk.turn("three").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let (sent, resumed) = talk.to_claude().pop().unwrap();
    assert_eq!(resumed.as_deref(), Some(CLAUDE_CHAT));
    let (record, message) = handed(&sent);
    assert_eq!(message, "three");
    assert_eq!(quoted(record, &["one", "two"]), ["two"]);
    let changed = [point("claude", "codex", 2), point("codex", "claude", 4)];
    assert_eq!(talk.points(CLAUDE_CHAT).await, changed);
    assert_eq!(
        talk.history().await,
        ["one", "pong", "two", "Codex echo: two", "three", "pong"]
    );
}

/// Before anything is said the thread just becomes one on the other agent:
/// the first message goes as it is, and nothing is on record as a change.
#[tokio::test]
async fn slash_backend_in_an_empty_thread_starts_plainly() {
    let mut talk = Talk::on(Server::start(), &["swap"]).await;
    let told = talk.swap("codex").await;
    assert_eq!(told, "This thread is on Codex CLI now.");
    talk.turn("first").await;
    talk.on_chat(CODEX_CHAT).await;
    assert_eq!(talk.to_codex(), ["first"]);
    assert!(talk.to_claude().is_empty());
    assert_eq!(talk.points(CODEX_CHAT).await, []);
}

/// A thread that began on Codex (`default_backend`) goes to Claude, which
/// has no chat of it: it gets the whole conversation in a new one.
#[tokio::test]
async fn slash_backend_takes_a_codex_thread_to_claude() {
    let server = Server::start();
    configure_talk(&server, true, &["swap"]);
    let path = server.home.join("config.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("default_backend = 'codex'\n{config}")).unwrap();
    let dir = server.trusted_folder("app", "text.jsonl");
    many_turns(&dir);
    let mut talk = Talk::in_folder(server, dir).await;
    talk.turn("one").await;
    talk.on_chat(CODEX_CHAT).await;
    let told = talk.swap("claude").await;
    assert!(told.contains("sends the conversation so far"), "{told}");
    talk.turn("two").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let sent = talk.to_claude();
    let (record, message) = handed(&sent[0].0);
    assert_eq!(message, "two");
    assert_eq!(quoted(record, &["one", "Codex echo: one"]).len(), 2);
    let changed = [point("codex", "claude", 2)];
    assert_eq!(talk.points(CLAUDE_CHAT).await, changed);
}

/// Codex is turned off in config.toml while a thread is on it: `/backend
/// claude` is the way out, and `/backend codex` is not the way back.
#[tokio::test]
async fn slash_backend_leaves_an_agent_that_was_turned_off() {
    let mut talk = Talk::start().await;
    talk.swap("codex").await;
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    // Only that changes, at once: a script written again would be loaded
    // again, and the notice of that taken for an answer.
    let path = talk.server.home.join("config.toml");
    let on = fs::read_to_string(&path).unwrap();
    let off = on.replace(
        "[backends.codex]\nenabled = true",
        "[backends.codex]\nenabled = false",
    );
    assert_ne!(on, off);
    let new = path.with_extension("new");
    fs::write(&new, off).unwrap();
    fs::rename(new, path).unwrap();
    talk.swap("claude").await;
    talk.turn("three").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let (sent, _) = talk.to_claude().pop().unwrap();
    assert_eq!(quoted(handed(&sent).0, &["two"]), ["two"]);
    talk.refused(
        "codex",
        "Codex CLI is off: experimental: set enabled = true under [backends.codex] in config.toml",
    )
    .await;
}

/// `--new` is what it was, also in a thread that changed its agent: a new,
/// empty thread in the same folder and mode. The thread it is asked in
/// stays on its agent, with its conversation, and a turn in it runs on.
#[tokio::test]
async fn slash_backend_new_leaves_a_changed_thread_as_it_is() {
    let mut talk = Talk::start().await;
    talk.client
        .request(json!({"type":"session.set_mode","session_id":talk.id,"mode":"plan"}))
        .await
        .unwrap();
    talk.when("plan", |s| s["mode"] == "plan").await;
    talk.swap("codex").await;
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    let before = talk.state().await;
    let kept = talk.points(CODEX_CHAT).await;

    // To Claude, from the list.
    let list = pick(&mut talk.client, &talk.id, &talk.dir, "--new").await;
    assert_eq!(list["piece"]["title"], "coding agent for a new thread");
    choose(&mut talk.client, &list, "Claude Code").await;
    let said = plugin_says(&mut talk.client).await;
    let stays = "now on Claude Code; the Codex CLI chat stays in the thread list";
    assert_eq!(said, stays);
    let all = sessions(&mut talk.client).await;
    assert_eq!(all.len(), 2);
    let new = (all.iter()).find(|s| s["session_id"] != talk.id).unwrap();
    assert_eq!(
        (&new["mode"], &new["cwd"]),
        (&json!("plan"), &before.0["cwd"])
    );
    assert_eq!(new["name"], "one · Claude Code");
    let new = new["session_id"].clone();
    let mut other = talk.server.client().await;
    let shown = other
        .request(json!({"type":"session.open","session_id":new,"cwd":""}))
        .await
        .unwrap();
    assert!(!has_text(&shown["transcript"], "pong"), "{shown}");
    other
        .request(json!({"type":"session.send","session_id":new,"text":"fresh"}))
        .await
        .unwrap();
    other.events_until("turn_ended").await;
    // Its first message is sent bare, to a chat of its own.
    assert_eq!(talk.to_claude().pop().unwrap(), ("fresh".into(), None));
    assert_eq!(talk.state().await.0, before.0);
    assert_eq!(talk.points(CODEX_CHAT).await, kept);

    // While a turn runs in place is refused, and `--new` is not.
    talk.send("approve").await;
    talk.client.events_until("approval_needed").await;
    let (text, _, opened) = run_seen(
        &mut talk.client,
        &talk.id,
        &talk.dir,
        "backend",
        "--new claude",
    )
    .await;
    assert!(opened.is_some(), "{text}");
    assert_eq!(
        text,
        "Codex CLI keeps working in the background; that chat stays in the thread list"
    );
    talk.when("still waiting", |s| s["waiting"] == true).await;
}

/// Every line of the list, for a thread on either agent, and what choosing
/// a line that cannot be done, or none, does.
#[tokio::test]
async fn the_backend_list_line_by_line() {
    let mut talk = Talk::start().await;
    let lines = |list: &Value| -> Vec<(String, String, bool)> {
        (list["piece"]["options"].as_array().unwrap().iter())
            .map(|o| {
                let text = |key: &str| o[key].as_str().unwrap_or("").to_string();
                (text("label"), text("description"), o["current"] == true)
            })
            .collect()
    };
    let off = |id: &str| {
        format!(
            "off: experimental: set enabled = true under [backends.{id}] in config.toml; experimental"
        )
    };
    let takes = "takes over this thread, conversation and all";
    let opens = "opens a new, empty thread; experimental";
    let line = |label: &str, text: &str, now: bool| (label.to_string(), text.to_string(), now);

    let list = pick(&mut talk.client, &talk.id, &talk.dir, "").await;
    assert_eq!(list["piece"]["title"], "coding agent");
    let on_claude = [
        line("Claude Code", "", true),
        line("Codex CLI", &format!("{takes}; experimental"), false),
        line("Gemini CLI", &off("gemini"), false),
        line("OpenCode", &off("opencode"), false),
        line("Stub", opens, false),
    ];
    assert_eq!(lines(&list), on_claude);

    // None of these does anything.
    let before = talk.state().await;
    talk.client
        .request(json!({"type":"ui.reply","ui_id":list["ui_id"],"value":null}))
        .await
        .unwrap();
    for (label, words) in [
        ("Claude Code", "already on Claude Code".to_string()),
        (
            "Gemini CLI",
            "Gemini CLI is off: experimental: set enabled = true under [backends.gemini] in config.toml"
                .to_string(),
        ),
    ] {
        let list = pick(&mut talk.client, &talk.id, &talk.dir, "").await;
        choose(&mut talk.client, &list, label).await;
        assert_eq!(plugin_says(&mut talk.client).await, words);
    }
    assert_eq!(talk.state().await, before);

    // Chosen when the thread is no longer free: refused as the command is.
    talk.swap("codex").await;
    let list = pick(&mut talk.client, &talk.id, &talk.dir, "").await;
    let on_codex = [
        line("Claude Code", takes, false),
        line("Codex CLI", "experimental", true),
        line("Gemini CLI", &off("gemini"), false),
        line("OpenCode", &off("opencode"), false),
        line("Stub", opens, false),
    ];
    assert_eq!(lines(&list), on_codex);
    talk.send("approve").await;
    talk.client.events_until("approval_needed").await;
    choose(&mut talk.client, &list, "Claude Code").await;
    assert_eq!(
        plugin_says(&mut talk.client).await,
        "backend: an approval or question is open: answer it first"
    );
}

/// Two windows on the thread. Both see the change that one asked for, once;
/// what the plugin does not understand is told to the window that asked; and
/// a list opened before the other window changed the agent does no harm.
#[tokio::test]
async fn slash_backend_with_two_windows() {
    let mut talk = Talk::start().await;
    let mut other = talk.server.client().await;
    other
        .request(json!({"type":"session.open","session_id":talk.id,"cwd":""}))
        .await
        .unwrap();
    let list = pick(&mut other, &talk.id, &talk.dir, "").await;

    talk.refused(
        "nope",
        "backend: unknown 'nope'; one of claude, codex, gemini, opencode, stub",
    )
    .await;
    talk.swap("codex").await;
    told_once(&mut other, "This thread is on Codex CLI now.").await;
    assert_eq!(talk.state().await.0["attached_clients"], 2);
    // The list says that Codex takes over; it has already.
    choose(&mut other, &list, "Codex CLI").await;
    assert_eq!(plugin_says(&mut other).await, "already on Codex CLI");

    // The other window sends, and changes back.
    other
        .request(json!({"type":"session.send","session_id":talk.id,"text":"two"}))
        .await
        .unwrap();
    for client in [&mut talk.client, &mut other] {
        let events: Vec<Value> = (client.events_until("turn_ended").await.into_iter())
            .map(|m| m["event"].clone())
            .collect();
        assert!(has_text(&json!(events), "Codex echo: two"), "{events:?}");
    }
    talk.on_chat(CODEX_CHAT).await;
    backend(&mut other, &talk.id, &talk.dir, "claude").await;
    for client in [&mut talk.client, &mut other] {
        told_once(client, "This thread is on Claude Code now.").await;
    }
    talk.turn("three").await;
    other.events_until("turn_ended").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let changed = [point("claude", "codex", 2), point("codex", "claude", 4)];
    assert_eq!(talk.points(CLAUDE_CHAT).await, changed);

    // What H7 refuses is told to the window that asked, and to no other.
    talk.swap("codex").await;
    talk.send("approve").await;
    talk.when("waiting", |s| s["waiting"] == true).await;
    let open = "backend: an approval or question is open: answer it first";
    talk.refused("claude", open).await;
    backend(&mut other, &talk.id, &talk.dir, "nope").await;
    let told = plugin_says(&mut other).await;
    assert!(told.starts_with("backend: unknown 'nope'"), "{told}");
}

/// Both windows type `/backend codex` at once: the agent changes once, and
/// it is said why the other one did nothing.
#[tokio::test]
async fn slash_backend_from_two_windows_at_once() {
    let mut talk = Talk::start().await;
    let mut other = talk.server.client().await;
    other
        .request(json!({"type":"session.open","session_id":talk.id,"cwd":""}))
        .await
        .unwrap();
    // The plugin is loaded.
    run(&mut talk.client, &talk.id, &talk.dir, "agent", "").await;
    tokio::join!(
        backend(&mut talk.client, &talk.id, &talk.dir, "codex"),
        backend(&mut other, &talk.id, &talk.dir, "codex"),
    );
    // The message waits for the change, and so for all that is said of it.
    talk.send("two").await;
    let mut refusals = Vec::new();
    for client in [&mut talk.client, &mut other] {
        let mut changes = 0;
        loop {
            let message = client.next().await.expect("connection closed");
            let (event, piece) = (&message["event"], &message["piece"]);
            if piece["kind"] == "notice" {
                refusals.push(piece["text"].as_str().unwrap().to_string());
            }
            if event["kind"] == "notice" {
                let text = event["text"].as_str().unwrap();
                assert!(text.starts_with("This thread is on Codex CLI"), "{text}");
                changes += 1;
            }
            if event["kind"] == "turn_ended" {
                break;
            }
        }
        assert_eq!(changes, 1);
    }
    // Which one it is depends on how far the first was.
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    let known = [
        "backend: busy: this thread is already changing its agent",
        "already on Codex CLI",
    ];
    assert!(known.contains(&refusals[0].as_str()), "{refusals:?}");

    let sent = talk.to_codex();
    assert_eq!(sent.len(), 1);
    assert_eq!(handed(&sent[0]).1, "two");
    talk.on_chat(CODEX_CHAT).await;
    let once = [point("claude", "codex", 2)];
    assert_eq!(talk.points(CODEX_CHAT).await, once);
}

/// The user's plugin may change the agent of a thread it is not about only
/// if the user lets it drive other threads: asking for the permission in
/// its file is not enough.
#[tokio::test]
async fn a_plugin_changes_another_thread_only_with_the_permission() {
    let refused = "session:swap: the swapper plugin may change the agent of only the thread its event or command is about, until you let it drive other threads";
    for allowed in [false, true] {
        let may: &[&str] = match allowed {
            true => &["swap", "sessions"],
            false => &["swap"],
        };
        let mut talk = Talk::on(Server::start(), may).await;
        talk.turn("one").await;
        talk.on_chat(CLAUDE_CHAT).await;
        let mut other = talk.server.client().await;
        let from = open_thread(&mut other, &talk.dir).await;
        let args = format!("{} codex", talk.id.as_str().unwrap());
        let said = run(&mut other, &from, &talk.dir, "other", &args).await;
        if allowed {
            assert_eq!(said, "codex");
            told_once(&mut talk.client, "This thread is on Codex CLI now.").await;
            assert_eq!(talk.current().await, "Codex CLI");
        } else {
            assert!(said.contains(refused), "{said}");
            assert_eq!(talk.current().await, "Claude Code");
        }
        // The thread the command was about stays as it is either way.
        let from = run(&mut other, &from, &talk.dir, "agent", "").await;
        assert_eq!(from, "on claude");
    }
}

/// A plugin changes its own thread's agent from an event. In the middle of
/// a turn it is refused like the user is; at the turn's end it works, and
/// the next message brings the conversation along, that turn included.
#[tokio::test]
async fn a_plugin_changes_its_own_thread_from_an_event() {
    let mut talk = Talk::start().await;
    let id = talk.id.clone();
    let dir = talk.dir.clone();
    run(&mut talk.client, &id, &dir, "at", "turn_ended codex").await;
    talk.turn("two").await;
    let events = talk.client.events_until("notice").await;
    let text = events.last().unwrap()["event"]["text"].as_str().unwrap();
    assert!(text.starts_with("This thread is on Codex CLI"), "{text}");
    assert_eq!(plugin_says(&mut talk.client).await, "turn_ended: codex");

    // On Codex, in its first turn.
    run(&mut talk.client, &id, &dir, "at", "approval_needed claude").await;
    talk.send("approve").await;
    let asked = talk.client.events_until("approval_needed").await;
    assert_eq!(
        plugin_says(&mut talk.client).await,
        "approval_needed: an approval or question is open: answer it first"
    );
    let sent = talk.to_codex();
    let (record, message) = handed(&sent[0]);
    assert_eq!(message, "approve");
    assert_eq!(quoted(record, &["one", "two"]), ["one", "two"]);

    // At the end of that turn it goes back.
    run(&mut talk.client, &id, &dir, "at", "turn_ended claude").await;
    let request = asked.last().unwrap()["event"]["request_id"].clone();
    talk.client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":request,"decision":"allow"}))
        .await
        .unwrap();
    assert_eq!(plugin_says(&mut talk.client).await, "turn_ended: claude");
    assert_eq!(talk.current().await, "Claude Code");
    talk.turn("three").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let (sent, resumed) = talk.to_claude().pop().unwrap();
    assert_eq!(resumed.as_deref(), Some(CLAUDE_CHAT));
    assert_eq!(
        quoted(handed(&sent).0, &["one", "two", "approve"]),
        ["approve"]
    );
}

/// A plugin that never comes back holds up all plugins until H7 stops it.
/// The change does not wait for them: the window has the new agent while
/// they are held up, and the answer comes once they go on.
#[tokio::test]
async fn a_change_does_not_wait_for_busy_plugins() {
    let server = Server::start_with(&[("H7_PLUGIN_BUDGET_MS", "2000")]);
    let mut talk = Talk::on(server, &["swap"]).await;
    talk.turn("one").await;
    talk.on_chat(CLAUDE_CHAT).await;
    run(&mut talk.client, &talk.id, &talk.dir, "agent", "").await;
    let asked = Instant::now();
    // Answered once the plugin was stopped. What came before is queued.
    let _ = (talk.client)
        .request(
            json!({"type":"command.run","cwd":talk.dir,"name":"spin","args":"codex",
                        "session_id":talk.id}),
        )
        .await;
    let held = asked.elapsed();
    assert!(held >= Duration::from_millis(1500), "held up {held:?} only");
    let changed = (talk.client.queued().iter()).any(|m| {
        let text = m["event"]["text"].as_str().unwrap_or("");
        m["event"]["kind"] == "notice" && text.starts_with("This thread is on Codex CLI")
    });
    assert!(changed, "the change waited for the plugins");
    loop {
        // H7 says that it stopped the plugin, too.
        if plugin_says(&mut talk.client).await == "spun codex" {
            break;
        }
    }
    talk.turn("two").await;
    assert_eq!(handed(&talk.to_codex()[0]).1, "two");
}

/// The plugins are loaded again while one of them changes the agent: the
/// change goes on, and the thread is not left as one that is changing. The
/// edited copy is not H7's own any more: it is asked before the next one.
#[tokio::test]
async fn a_change_survives_a_reload_of_the_plugin_that_asked() {
    let mut talk = Talk::start().await;
    fs::write(talk.dir.join("fake-claude.linger"), "2000").unwrap();
    talk.swap("codex").await;
    let script = talk.server.home.join("scripts/backend/init.luau");
    let text = fs::read_to_string(&script).unwrap();
    let newer = format!(
        "{text}\nh7.command(\"newer\", \"New code\", function(_, ctx) ctx.notify(\"new\") end)\n"
    );
    fs::write(&script, newer).unwrap();
    while plugin_says(&mut talk.client).await != "scripts reloaded" {}
    let new = run(&mut talk.client, &talk.id, &talk.dir, "newer", "").await;
    assert_eq!(new, "new");
    // The new code knows nothing of the change that runs; H7 does.
    let (text, _, _) = run_seen(&mut talk.client, &talk.id, &talk.dir, "backend", "codex").await;
    assert_eq!(text, "already on Codex CLI");
    talk.turn("two").await;
    assert_eq!(handed(&talk.to_codex()[0]).1, "two");
    talk.on_chat(CODEX_CHAT).await;
    let question = pick(&mut talk.client, &talk.id, &talk.dir, "claude").await;
    assert_eq!(
        question["piece"]["title"],
        "Let the backend plugin change which agent your threads use?"
    );
    choose(&mut talk.client, &question, "Allow").await;
    told_once(&mut talk.client, "This thread is on Claude Code").await;
    talk.turn("three").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let changed = [point("claude", "codex", 2), point("codex", "claude", 4)];
    assert_eq!(talk.points(CLAUDE_CHAT).await, changed);
}

/// A folder's plugin may never change the agent, even in a trusted folder
/// and with an answer kept for it: a repository does not choose which
/// provider gets the conversation. The user's `/backend` works beside it.
#[tokio::test]
async fn a_folders_plugin_never_changes_the_agent() {
    let server = Server::start();
    configure_talk(&server, true, &["swap"]);
    let dir = server.trusted_folder("app", "text.jsonl");
    many_turns(&dir);
    claude_file(&server, &dir);
    let own = dir.join(".h7").join("scripts");
    fs::create_dir_all(&own).unwrap();
    let code = r#"--! permissions: swap
h7.command("folder-swap", "Swap", function(args, ctx)
  local ok, why = pcall(function()
    ctx.session:swap({ backend = args }, function(result, ctx)
      ctx.notify("folder: " .. (result.backend or result.error))
    end)
  end)
  if not ok then
    ctx.notify("raised: " .. tostring(why))
  end
end)"#;
    fs::write(own.join("mine.luau"), code).unwrap();
    let mut talk = Talk::in_folder(server, dir).await;
    // H7 asks whether the folder's plugins may run.
    let loaded = talk
        .client
        .request(json!({"type":"ui.load","cwd":talk.dir}))
        .await
        .unwrap();
    let asked = (loaded["pieces"].as_array().unwrap().iter())
        .find(|p| p["piece"]["kind"] == "pick")
        .cloned();
    if let Some(asked) = asked {
        talk.client
            .request(json!({"type":"ui.reply","ui_id":asked["ui_id"],"value":0}))
            .await
            .unwrap();
    }
    talk.turn("one").await;
    talk.on_chat(CLAUDE_CHAT).await;
    let said = run(
        &mut talk.client,
        &talk.id,
        &talk.dir,
        "folder-swap",
        "codex",
    )
    .await;
    let why = "a folder's plugins may not change a thread's agent; install it in H7's home";
    assert!(said.starts_with("raised: ") && said.contains(why), "{said}");
    assert_eq!(talk.current().await, "Claude Code");

    talk.swap("codex").await;
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    assert_eq!(talk.to_codex().len(), 1);
    let once = [point("claude", "codex", 2)];
    assert_eq!(talk.points(CODEX_CHAT).await, once);
}

/// The thread is closed while `/backend` still stops the old agent: it is
/// opened again on the new one, with its conversation.
#[tokio::test]
async fn a_thread_closed_during_a_change_opens_on_the_new_agent() {
    let mut talk = Talk::start().await;
    fs::write(talk.dir.join("fake-claude.linger"), "1000").unwrap();
    talk.swap("codex").await;
    talk.client
        .request(json!({"type":"session.close","session_id":talk.id}))
        .await
        .unwrap();
    let opened = talk
        .client
        .request(json!({"type":"session.open","chat_id":CLAUDE_CHAT,"cwd":talk.dir}))
        .await
        .unwrap();
    talk.id = opened["session"]["session_id"].clone();
    assert_eq!(talk.current().await, "Codex CLI");
    talk.turn("two").await;
    talk.on_chat(CODEX_CHAT).await;
    let sent = talk.to_codex();
    let (record, message) = handed(&sent[0]);
    assert_eq!((quoted(record, &["one"]).len(), message), (1, "two"));
    let once = [point("claude", "codex", 2)];
    assert_eq!(talk.points(CODEX_CHAT).await, once);
}
