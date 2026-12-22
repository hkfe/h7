//! A plugin starts a thread on another coding agent
//! (`session:new_thread`) in the same folder, and lists the agents
//! (`h7.backends()`). The thread it starts from is left as it was.
//! The bundled `/backend` plugin (`plugin-registry/backend`), end to end:
//! `/backend <id>` changes the thread's agent in place, and with `--new`
//! it starts such a thread.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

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
