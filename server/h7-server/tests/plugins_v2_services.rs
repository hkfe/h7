//! The M4 services v2 plugins use, through a running server: the test
//! plugin `wired` (tests/fixtures/plugins-v2) reads live threads
//! (Sessions), names a chat (Chat), reads a setting (Settings), a motion
//! token (Theme) and the thread's backend (Backends), opens floats with a
//! List and a TextField in the window that ran its command, runs git
//! through Exec, asks Git and Workspace, and narrows approvals. `asker`
//! declares Sessions with no consent recorded, so it does not get it.
//! `themer` holds `theme:define` and `sessions:bypass`: it registers and
//! uses a palette, sets the motion spec, and sets a bypass mode.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server, project_key};

/// The chat `resume.jsonl` reports.
const CHAT: &str = "00000000-0000-0000-0000-000000000000";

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

fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        let scripts = home.join("scripts");
        copy_dir(&fixtures.join("wired"), &scripts.join("wired"));
        copy_dir(&fixtures.join("asker"), &scripts.join("asker"));
        copy_dir(&fixtures.join("opener"), &scripts.join("opener"));
        copy_dir(&fixtures.join("themer"), &scripts.join("themer"));
        copy_dir(&fixtures.join("foldered"), &scripts.join("foldered"));
        // What the install prompt recorded for `wired`, `themer` and
        // `foldered`; nothing for `asker`.
        fs::write(
            home.join("consent.toml"),
            "[plugins.wired]\nversion = \"0.5.0\"\n\
             items = [\"sessions\", \"sessions:read\", \"chat\", \"chat:write\", \
             \"exec\", \"exec(programs=git)\", \"git\", \"git:read\", \"approvals\", \"approvals:narrow\", \
             \"backends\", \"workspace\", \"windows\", \"windows:drive\"]\n\
             [plugins.themer]\nversion = \"0.5.0\"\n\
             items = [\"theme\", \"theme:define\", \"sessions\", \"sessions:bypass\"]\n\
             [plugins.foldered]\nversion = \"0.5.0\"\n\
             items = [\"sessions\", \"sessions:read\"]\n",
        )
        .unwrap();
        let config = home.join("config.toml");
        let mut text = fs::read_to_string(&config).unwrap();
        // H7's themes and motion are v2 plugins too: off, so the palette
        // and motion a window gets are themer's (the last to set them
        // wins, and theirs follow their settings).
        text.push_str("\n[plugins]\ndisabled = [\"themes\", \"motion\"]\n");
        text.push_str("\n[plugins.wired]\ngreeting = \"hey\"\n");
        fs::write(config, text).unwrap();
    })
}

/// A server with only `lazytheme`, lazy, its `theme:define` consented.
fn lazy_theme_server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        copy_dir(
            &fixtures.join("lazytheme"),
            &home.join("scripts").join("lazytheme"),
        );
        fs::write(
            home.join("consent.toml"),
            "[plugins.lazytheme]\nversion = \"0.5.0\"\nitems = [\"theme\", \"theme:define\"]\n",
        )
        .unwrap();
    })
}

/// A window that draws segments and floats.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view","ui.keys"],
           "instance":"0123456789abcdef",
           "view":{"components":["Text","Row","List","TextField"],
                   "surfaces":["segment","float"]}})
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

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// Reads until a mount or patch of view `view` passes `done`: that
/// message.
async fn view_until(client: &mut Client, view: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not come in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if (kind == "view.mount" || kind == "view.patch")
            && message["view"] == view
            && done(&message)
        {
            return message;
        }
    }
}

/// Reads until a `ui` piece passes `done`: that piece.
async fn piece_until(client: &mut Client, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message =
            (client.next_within(left).await).unwrap_or_else(|| panic!("no {what} in time"));
        if message["type"] == "ui" && done(&message["piece"]) {
            return message["piece"].clone();
        }
    }
}

/// The tree a mount or a root patch draws.
fn tree(message: &Value) -> Value {
    match message["type"].as_str() {
        Some("view.mount") => message["tree"].clone(),
        _ => message["ops"][0]["node"].clone(),
    }
}

/// Reads until view `view` draws a text containing `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: &str) -> String {
    let message = view_until(client, view, |m| {
        let mut all = Vec::new();
        texts(&tree(m), &mut all);
        all.iter().any(|t| t.contains(want))
    })
    .await;
    let mut all = Vec::new();
    texts(&tree(&message), &mut all);
    all.into_iter().find(|t| t.contains(want)).unwrap()
}

#[tokio::test]
async fn a_v2_plugin_uses_sessions_chat_settings_theme_and_a_float_through_the_server() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let state = format!("wired/state#w{window}");

    // No consent for `asker`: Sessions is not in its grant.
    let asked = drawn(&mut client, &format!("asker/asked#w{window}"), "asker:").await;
    assert!(asked.contains("h7/service_undeclared"), "{asked}");

    // No thread yet; opening one draws the segment again (Sessions.All).
    drawn(&mut client, &state, "threads 0").await;
    let dir = server.folder("chat", "resume.jsonl");
    stored_chat(&server, &dir, CHAT);
    let opened = client
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    drawn(&mut client, &state, "threads 1").await;

    // `/wired` in that thread: Chat names it, Settings and Theme answer.
    let run = json!({"type":"command.run","cwd":dir,"name":"wired","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    piece_until(&mut client, "toast", |p| {
        p["kind"] == "action" && p["name"] == "toast" && p["arg"] == "wired ran"
    })
    .await;
    let said = drawn(&mut client, &state, "named by wired").await;
    assert!(said.contains("hey ms "), "{said}");
    assert!(said.contains("named by wired on Claude Code"), "{said}");

    // `/pick` opens the float in this window, its List drawn on the wire.
    let run = json!({"type":"command.run","cwd":dir,"name":"pick","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let float = format!("wired/picker#w{window}#float");
    let mounted = view_until(&mut client, &float, |m| m["type"] == "view.mount").await;
    assert_eq!(mounted["surface"]["kind"], "float", "{mounted}");
    assert_eq!(mounted["surface"]["title"], "Pick one", "{mounted}");
    let list = &mounted["tree"];
    assert_eq!(list["t"], "List");
    let ids: Vec<&Value> = (list["p"]["items"].as_array().unwrap().iter())
        .map(|i| &i["id"])
        .collect();
    assert_eq!(ids, [&json!("a"), &json!("b")]);
    let mut shown = Vec::new();
    texts(list, &mut shown);
    assert_eq!(shown, ["Apple", "Banana"]);
    let rev = mounted["rev"].as_u64().unwrap();

    // The client moves the selection: the plugin's Value follows, and the
    // float draws it.
    let select = json!({"type":"view.event","view":float,"node":[],"event":"select",
                        "value":"b","rev":rev});
    client.request(select).await.unwrap();
    let patched = view_until(&mut client, &float, |m| tree(m)["p"]["selected"] == "b").await;
    let rev = patched["rev"].as_u64().unwrap();

    // Enter on a row: OnActivate.
    let activate = json!({"type":"view.event","view":float,"node":[],"event":"activate",
                          "value":"b","rev":rev});
    client.request(activate).await.unwrap();
    drawn(&mut client, &state, "picked b").await;

    // Esc closed it in the window: Closed fires.
    let esc = json!({"type":"view.event","view":float,"node":[],"event":"key",
                     "value":"esc","rev":rev});
    client.request(esc).await.unwrap();
    drawn(&mut client, &state, "| closed |").await;

    // `/name`: a float with a TextField; typing changes its Value, enter
    // runs the float's key (a key no node takes comes to the float with
    // no node, as the TUI sends it).
    let run = json!({"type":"command.run","cwd":dir,"name":"name","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let float = format!("wired/namer#w{window}#float");
    let mounted = view_until(&mut client, &float, |m| m["type"] == "view.mount").await;
    assert_eq!(mounted["tree"]["t"], "TextField", "{mounted}");
    let rev = mounted["rev"].as_u64().unwrap();
    let change = json!({"type":"view.event","view":float,"node":[],"event":"change",
                        "value":"Ada","rev":rev});
    client.request(change).await.unwrap();
    let patched = view_until(&mut client, &float, |m| tree(m)["p"]["value"] == "Ada").await;
    let rev = patched["rev"].as_u64().unwrap();
    let enter = json!({"type":"view.event","view":float,"node":[],"event":"key",
                       "value":"enter","rev":rev});
    client.request(enter).await.unwrap();
    drawn(&mut client, &state, "typed Ada").await;

    // `/tools`: Exec runs git off the plugin's thread, in the invoking
    // thread's folder when the spec names none; Git finds no repository
    // in the thread's folder, Workspace counts its thread.
    let run = json!({"type":"command.run","cwd":dir,"name":"tools","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = drawn(&mut client, &state, "folder threads").await;
    assert!(
        said.contains("git version | in thread | no repo | folder threads 1"),
        "{said}"
    );

    // `/fresh`: Window:NewChat opens a new thread in the folder of the one
    // the window shows, and the window is told to open it.
    let run = json!({"type":"command.run","cwd":dir,"name":"fresh","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let open = piece_until(&mut client, "open_session", |p| {
        p["kind"] == "action" && p["name"] == "open_session"
    })
    .await;
    assert_ne!(open["arg"], session, "{open}");
    assert!(open["arg"].is_string(), "{open}");
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}

/// `foldered` reads its `folder = true` setting through
/// `Settings:For(session)` for a thread in a subfolder of a repository:
/// the repository's `.h7/config.toml` applies, and an edit to it reaches
/// the view and fires `Changed` with no restart.
#[tokio::test]
async fn a_repo_folder_file_edit_reaches_settings_for_and_changed() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let state = format!("foldered/state#w{window}");
    drawn(&mut client, &state, "foldered unread").await;

    let dir = server.folder("repo/sub", "resume.jsonl");
    let repo = dir.parent().unwrap().to_path_buf();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(init.success());
    fs::create_dir_all(repo.join(".h7")).unwrap();
    let file = repo.join(".h7").join("config.toml");
    fs::write(&file, "[plugins.foldered]\nmode = \"first\"\n").unwrap();
    stored_chat(&server, &dir, CHAT);
    let opened = client
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();

    let run = json!({"type":"command.run","cwd":dir,"name":"foldered","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &state, "foldered first | changed none").await;

    fs::write(&file, "[plugins.foldered]\nmode = \"second\"\n").unwrap();
    drawn(&mut client, &state, "foldered second | changed mode").await;
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}

/// A window without the float surface gets a toast for a float. A float
/// whose window goes is closed in the plugin: Closed fires, and the
/// plugin goes on.
#[tokio::test]
async fn a_float_falls_back_to_a_toast_and_closes_with_its_window() {
    let server = server();
    let mut watcher = Client::connect(&server.endpoint).await;
    let mut segments_only = declaration();
    segments_only["view"]["surfaces"] = json!(["segment"]);
    let hello = watcher.hello_v8(segments_only).await.unwrap();
    let state = format!("wired/state#w{}", hello["conn"].as_u64().unwrap());
    drawn(&mut watcher, &state, "threads 0").await;
    let dir = server.folder("chat", "resume.jsonl");

    let run = json!({"type":"command.run","cwd":dir,"name":"pick","args":""});
    assert_eq!(
        watcher.request(run).await.unwrap(),
        json!({"handled": true})
    );
    piece_until(&mut watcher, "toast", |p| {
        p["kind"] == "action"
            && p["name"] == "toast"
            && p["arg"] == "Pick one: open in a full client"
    })
    .await;

    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let run = json!({"type":"command.run","cwd":dir,"name":"pick","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let float = format!("wired/picker#w{window}#float");
    view_until(&mut client, &float, |m| m["type"] == "view.mount").await;
    drop(client);
    drawn(&mut watcher, &state, "| closed |").await;
}

/// `themer`, with `theme:define`: its palette and motion reach the window
/// as Theme pieces, and `Theme:Ms` reads the token it set. With
/// `sessions:bypass`, setting a bypass mode passes the scope check.
#[tokio::test]
async fn a_v2_plugin_defines_the_theme_and_sets_a_bypass_mode_through_the_server() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let state = format!("themer/state#w{window}");

    // The motion token it set reads back through Theme:Ms.
    drawn(&mut client, &state, "themer: ms 77").await;
    // A window that loads gets its Theme pieces, after v1's, so they win.
    let dir = server.folder("chat", "resume.jsonl");
    let loaded = client
        .request(json!({"type":"ui.load","cwd":dir}))
        .await
        .unwrap();
    let last = |kind: &str| {
        (loaded["pieces"].as_array().unwrap().iter())
            .rev()
            .map(|p| &p["piece"])
            .find(|p| p["kind"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no {kind} piece in {loaded}"))
    };
    let theme = last("theme");
    assert_eq!(theme["name"], "ocean", "{theme}");
    assert_eq!(theme["colors"]["bg"], "#0c0c0c", "{theme}");
    assert_eq!(last("motion")["tokens"]["fast"], 77);

    stored_chat(&server, &dir, CHAT);
    let opened = client
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    let run = json!({"type":"command.run","cwd":dir,"name":"bypass","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = drawn(&mut client, &state, "themer: bypass").await;
    assert_eq!(said, "themer: bypass ok");
}

/// Spec 7.3: a lazy plugin, even with `theme:define`, may not register,
/// use or set the motion spec as it loads; each throws `h7/lazy_lasting`.
#[tokio::test]
async fn a_lazy_plugin_may_not_set_the_theme_as_it_loads() {
    let server = lazy_theme_server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let here = server.folder("lazy", "resume.jsonl");
    let run = json!({"type":"command.run","cwd":here,"name":"lazytheme","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = drawn(
        &mut client,
        &format!("lazytheme/said#w{window}"),
        "lazytheme:",
    )
    .await;
    assert_eq!(
        said,
        "lazytheme: register h7/lazy_lasting, use h7/lazy_lasting, motion h7/lazy_lasting"
    );
}

/// An approval goes through the v2 narrower: it sees the request's
/// subjects, Approvals.Pending lists it while it waits, and Resolved says
/// how it ended.
#[tokio::test]
async fn a_v2_narrower_sees_approvals_and_their_outcome() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let state = format!("wired/state#w{window}");
    drawn(&mut client, &state, "pending 0").await;

    let dir = server.folder("ask", "tool.jsonl");
    let init = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let init = init.lines().next().unwrap().to_string();
    let ask = json!({"type":"control_request","request_id":"req-1","request":{
        "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
        "input":{"command":"rm -rf build"},"tool_use_id":"toolu_1"}});
    fs::write(dir.join("fake-claude.jsonl"), format!("{init}\n{ask}")).unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"clean"}))
        .await
        .unwrap();
    let asked = drawn(&mut client, &state, "pending 1").await;
    assert!(asked.contains("narrowed rm -rf build"), "{asked}");

    let deny = json!({"type":"session.approve","session_id":session,"request_id":"req-1",
                      "decision":"deny"});
    client.request(deny).await.unwrap();
    let ended = drawn(&mut client, &state, "resolved denied").await;
    assert!(ended.contains("pending 0"), "{ended}");
}

/// A v2 narrower's deny reaches Claude: the request is never shown, and
/// Claude is told why.
#[tokio::test]
async fn a_v2_narrower_deny_reaches_claude() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let state = format!("wired/state#w{window}");
    drawn(&mut client, &state, "pending 0").await;

    let dir = server.folder("push", "tool.jsonl");
    let init = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let init = init.lines().next().unwrap().to_string();
    let ask = json!({"type":"control_request","request_id":"req-1","request":{
        "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
        "input":{"command":"git push origin main"},"tool_use_id":"toolu_1"}});
    fs::write(dir.join("fake-claude.jsonl"), format!("{init}\n{ask}")).unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"push"}))
        .await
        .unwrap();
    let said = drawn(&mut client, &state, "narrowed git push").await;
    assert!(said.contains("pending 0"), "{said}");
    let deadline = Instant::now() + Duration::from_secs(10);
    let reply = loop {
        let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
        let reply = (log.lines())
            .filter(|l| l.starts_with('{'))
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["type"] == "control_response");
        if let Some(reply) = reply {
            break reply;
        }
        assert!(Instant::now() < deadline, "{log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let answer = &reply["response"]["response"];
    assert_eq!(answer["behavior"], "deny", "{reply}");
    let message = answer["message"].as_str().unwrap_or_default();
    assert!(message.contains("no pushes"), "{reply}");
}

/// A lazy plugin with `folder:` and `file:` triggers loads when a thread
/// opens in a folder that matches, and not before.
#[tokio::test]
async fn a_folder_trigger_loads_a_plugin_when_a_thread_opens_there() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    drawn(&mut client, &format!("wired/state#w{window}"), "threads 0").await;
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(!log.contains("opener loaded"), "{log}");

    let dir = server.folder("opener-here", "resume.jsonl");
    client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap();
        if log.contains("plugins v2: opener loaded (folder:**/opener*)") {
            break;
        }
        assert!(Instant::now() < deadline, "{log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The shipped `notifications` plugin (a default, `[load] eager`) loads
/// at start in a seeded home: Notify, Sessions, Approvals, Windows,
/// Settings and Tasks all reach it without a consent record.
#[tokio::test]
async fn the_shipped_notifications_plugin_loads_at_start() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        assert!(!log.contains("notifications did not load"), "{log}");
        if log.contains("plugins v2: notifications loaded (start (eager))") {
            break;
        }
        assert!(Instant::now() < deadline, "{log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn an_installed_discord_plugin_loads_at_start_with_presence() {
    // Installed from the registry, with what its install prompt records.
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/discord");
    // A record holds for the version it was made for: the shipped one.
    let manifest: toml::Table =
        toml::from_str(&fs::read_to_string(registry.join("plugin.toml")).unwrap()).unwrap();
    let version = manifest["version"].as_str().unwrap().to_string();
    let server = Server::start_prepared(&[], |home| {
        copy_dir(&registry, &home.join("scripts").join("discord"));
        fs::write(
            home.join("consent.toml"),
            format!(
                "[plugins.discord]\nversion = \"{version}\"\n\
                 items = [\"presence\", \"presence(providers=discord)\", \"sessions\", \"sessions:read\", \
                 \"windows\", \"settings\", \"log\"]\n"
            ),
        )
        .unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        assert!(!log.contains("discord did not load"), "{log}");
        if log.contains("plugins v2: discord loaded (start (eager))") {
            break;
        }
        assert!(Instant::now() < deadline, "{log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
