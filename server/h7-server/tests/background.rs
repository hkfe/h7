//! h7.agents.start through a real server: a plugin starts a Claude
//! session (fake-claude) in another folder; it runs with no window
//! attached, and every session list shows it as a background session with
//! what it does.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;

const STARTER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #7", mode = "acceptEdits" },
    function(result, ctx)
      ctx.notify(result.session_id or ("no: " .. result.error))
    end)
end)"#;

#[tokio::test]
async fn a_plugin_starts_a_background_session_the_lists_show() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nstarter = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("starter.luau"), STARTER).unwrap();
    let work = server.folder("work", "tool.jsonl");
    let home = server.temp.path().join("here");
    fs::create_dir_all(&home).unwrap();
    let mut client = server.client().await;
    starter_loaded(&mut client, &home).await;

    // `work/.`: the session's folder is spelled `work`.
    let run = json!({"type":"command.run","cwd":home,"name":"bg","args":work.join(".")});
    assert_eq!(
        client.request(run).await.unwrap()["handled"],
        Value::Bool(true)
    );
    let id = loop {
        let message = client.next().await.unwrap();
        if message["piece"]["kind"] == "notice" {
            break message["piece"]["text"].as_str().unwrap().to_string();
        }
    };
    assert!(id.starts_with('s'), "{id}");

    // It runs: the first message went to claude, and its tool call shows.
    let deadline = Instant::now() + Duration::from_secs(10);
    let info = loop {
        let list = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        let info = list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["session_id"] == id.as_str())
            .cloned()
            .expect("the background session is listed");
        if info["background"]["tools"].as_u64() >= Some(1) && info["busy"] == false {
            break info;
        }
        assert!(Instant::now() < deadline, "{info}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let background = &info["background"];
    assert_eq!(background["by"], "starter");
    assert_eq!(background["name"], "dispatch #7");
    assert!(background["started_at"].as_u64().unwrap() > 0);
    assert!(background["action"].is_string(), "{background}");
    assert_eq!(info["attached_clients"], 0);
    assert_eq!(
        dunce(&info["cwd"]),
        dunce(&Value::String(work.to_string_lossy().into_owned()))
    );
    let log = fs::read_to_string(work.join("fake-claude.log")).unwrap();
    assert!(log.contains("fix it"), "{log}");
    // Launched in the mode the plugin asked for (the recorded chat then
    // reports its own).
    assert!(
        log.contains(r#""--permission-mode","acceptEdits""#),
        "{log}"
    );

    // A folder that does not exist: an error, no session.
    let run = json!({"type":"command.run","cwd":home,"name":"bg","args":"missing"});
    client.request(run).await.unwrap();
    let text = loop {
        let message = client.next().await.unwrap();
        if message["piece"]["kind"] == "notice" {
            break message["piece"]["text"].as_str().unwrap().to_string();
        }
    };
    assert!(text.starts_with("no: no folder"), "{text}");
}

#[tokio::test]
async fn a_background_session_runs_in_the_environment_of_the_thread_that_started_it() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nstarter = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("starter.luau"), STARTER).unwrap();
    let work = server.folder("work", "tool.jsonl");
    fs::write(work.join("fake-claude.log-env"), "VIRTUAL_ENV\n").unwrap();
    let home = server.temp.path().join("here");
    fs::create_dir_all(&home).unwrap();
    let mut client = server.client().await;
    let path = std::env::var("PATH").unwrap_or_default();
    let opened = client
        .request(json!({"type":"session.open","cwd":home,
                        "env":{"PATH":path,"VIRTUAL_ENV":"/venv-a"}}))
        .await
        .unwrap();
    let origin = opened["session"]["session_id"].clone();

    let run = json!({"type":"command.run","cwd":home,"name":"bg","args":work,
                     "session_id":origin});
    let deadline = Instant::now() + Duration::from_secs(10);
    // Once the server loaded the script.
    while client.request(run.clone()).await.unwrap()["handled"] != true {
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let want = json!({"env":{"VIRTUAL_ENV":"/venv-a"}}).to_string();
    loop {
        let log = fs::read_to_string(work.join("fake-claude.log")).unwrap_or_default();
        if log.lines().any(|l| l == want) {
            break;
        }
        assert!(Instant::now() < deadline, "{log}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// `../work` from the window's folder was kept as `here/../work`, so the
// chat's folder did not match the one Claude reports and the lists missed it.
#[tokio::test]
async fn a_folder_with_dot_dot_is_spelled_as_the_folder_itself() {
    let server = Server::start();
    let work = server.folder("work", "tool.jsonl");
    let (mut client, here) = with_starter(&server, STARTER).await;
    let run = json!({"type":"command.run","cwd":here,"name":"bg","args":"../work"});
    client.request(run).await.unwrap();
    let id = notice(&mut client).await;
    assert!(id.starts_with('s'), "{id}");
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let info = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id.as_str())
        .cloned()
        .expect("the background session is listed");
    assert_eq!(
        dunce(&info["cwd"]),
        dunce(&Value::String(work.to_string_lossy().into_owned()))
    );
}

const HERE_STARTER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ prompt = "fix it", name = "dispatch #9" },
    function(result, ctx)
      ctx.notify(result.session_id or ("no: " .. result.error))
    end)
end)"#;

// With no `cwd`, the folder was the chat's joined with "", which ends in a
// separator on Windows: its project key had a trailing `-`, so the folder's
// stored chats were not found from the background session.
#[tokio::test]
async fn a_background_session_with_no_cwd_finds_its_folders_chats() {
    let server = Server::start();
    let (mut client, _) = with_starter(&server, HERE_STARTER).await;
    let here = server.folder("here", "tool.jsonl");
    let project = server
        .claude_dir()
        .join("projects")
        .join(support::project_key(&here));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"earlier question"},
                      "cwd":here,"sessionId":"chat-1"});
    fs::write(project.join("chat-1.jsonl"), format!("{user}\n")).unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":here}))
        .await
        .unwrap();
    let chat = opened["session"]["session_id"].clone();
    let run = json!({"type":"command.run","session_id":chat,"cwd":here,"name":"bg","args":""});
    client.request(run).await.unwrap();
    let id = notice(&mut client).await;
    assert!(id.starts_with('s'), "{id}");
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let cwd = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id.as_str())
        .map(|s| s["cwd"].clone())
        .expect("the background session is listed");
    assert_eq!(
        cwd, opened["session"]["cwd"],
        "spelled as the chat's folder"
    );
    // The lists a window shows for that session look its folder up as given.
    let chats = client
        .request(json!({"type":"chats.list","cwd":cwd,"scope":"here"}))
        .await
        .unwrap();
    let ids: Vec<&Value> = chats["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["id"])
        .collect();
    assert!(ids.contains(&&json!("chat-1")), "{chats}");
}

/// A path without a trailing separator, for comparing.
fn dunce(value: &Value) -> String {
    value
        .as_str()
        .unwrap()
        .trim_end_matches(['\\', '/'])
        .to_lowercase()
}

const WATCHER: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #8", mode = "acceptEdits" },
    function(result, ctx)
      ctx.notify("started " .. (result.session_id or result.error))
    end)
end)
h7.on("background_ended", function(event, ctx)
  local from = if ctx.session then "chat" else "no chat"
  ctx.notify(string.format("ended %s %s %s by %s, %d tools, in %s, to %s",
    event.session_id, event.reason, event.name, event.by, event.tools,
    if event.duration_ms then "time" else "?", from))
end)"#;

// The chat that started a background session hears when its turn ends.
#[tokio::test]
async fn the_chat_that_started_a_background_session_hears_it_end() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nwatcher = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("watcher.luau"), WATCHER).unwrap();
    let work = server.folder("work", "tool.jsonl");
    let home = server.temp.path().join("here");
    fs::create_dir_all(&home).unwrap();
    let mut client = server.client().await;
    starter_loaded(&mut client, &home).await;
    let opened = client
        .request(json!({"type":"session.open","cwd":home}))
        .await
        .unwrap();
    let chat = opened["session"]["session_id"].clone();

    let run = json!({"type":"command.run","session_id":chat,"cwd":home,"name":"bg","args":work});
    client.request(run).await.unwrap();
    let mut started = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    let ended = loop {
        let message = tokio::time::timeout(Duration::from_secs(15), client.next())
            .await
            .expect("no background_ended")
            .unwrap();
        assert!(Instant::now() < deadline);
        if message["piece"]["kind"] != "notice" {
            continue;
        }
        let text = message["piece"]["text"].as_str().unwrap().to_string();
        if let Some(id) = text.strip_prefix("started ") {
            started = Some(id.to_string());
        } else if text.starts_with("ended ") {
            assert_eq!(message["session_id"], chat, "{message}");
            break text;
        }
    };
    let id = started.expect("started first");
    assert_eq!(
        ended,
        format!("ended {id} turn_ended dispatch #8 by watcher, 1 tools, in time, to chat")
    );
}

/// Starts `starter` with the `agents` permission, and a window in `here`.
async fn with_starter(server: &Server, code: &str) -> (support::Client, std::path::PathBuf) {
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nstarter = [\"agents\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("starter.luau"), code).unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let mut client = server.client().await;
    starter_loaded(&mut client, &here).await;
    (client, here)
}

/// Waits until `/bg` is there: a server that read its plugins before the
/// test wrote the starter finds it only at its next look for changes, and
/// until then nothing answers the command.
async fn starter_loaded(client: &mut support::Client, cwd: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let list = json!({"type":"commands.list","cwd":cwd});
        let list = client.request(list).await.unwrap();
        let commands = list["commands"].as_array().unwrap();
        if commands.iter().any(|c| c["name"] == "bg") {
            return;
        }
        assert!(Instant::now() < deadline, "/bg was not loaded");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The next notice the test's plugin gave (`ctx.notify`, at `info`): not
/// a warning the server gives every window meanwhile, such as a default
/// plugin that did not load in time on a slow machine.
async fn notice(client: &mut support::Client) -> String {
    loop {
        let message = client.next().await.unwrap();
        if message["piece"]["kind"] == "notice" && message["piece"]["level"] == "info" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

// A background session whose first message could not go out was left as
// a row nobody could use.
#[tokio::test]
async fn a_background_thread_that_could_not_start_leaves_no_row() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let missing = server.temp.path().join("no-such-claude.exe");
    fs::write(
        &config,
        format!("claude = '{}'\n", missing.display()).replace('\\', "/"),
    )
    .unwrap();
    let (mut client, here) = with_starter(&server, STARTER).await;
    let work = server.temp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let run = json!({"type":"command.run","cwd":here,"name":"bg","args":work});
    client.request(run).await.unwrap();
    // Its launch runs off the plugins' thread: the plugin gets its id,
    // and the row goes once the launch fails.
    let text = notice(&mut client).await;
    assert!(text.starts_with('s'), "{text}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let list = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        if list["sessions"] == json!([]) {
            break;
        }
        assert!(Instant::now() < deadline, "{list}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Runs only in a build with the chaos hooks (`ci-testkit` picks tests
/// by this module's name).
#[cfg(feature = "testkit")]
mod testkit {
    use super::*;

    const PINGER: &str = r#"--! permissions: agents
    h7.command("bg", "Start", function(args, ctx)
      h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #10" },
        function(result, ctx)
          ctx.notify("started " .. (result.session_id or result.error))
        end)
    end)
    h7.command("ping", "Ping", function(args, ctx) ctx.notify("pong") end)"#;

    // A background session's launch looked for claude on the plugins' thread:
    // a PATH folder on a drive that does not answer held every plugin.
    #[tokio::test]
    async fn a_slow_background_launch_never_holds_the_other_plugins() {
        let server = Server::start_with(&[("H7_CHAOS", "launch.lookup=pause:1")]);
        let (mut client, here) = with_starter(&server, PINGER).await;
        let work = server.folder("work", "tool.jsonl");
        let run = json!({"type":"command.run","cwd":here,"name":"bg","args":work});
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.request(run.clone()).await.unwrap()["handled"] != true {
            assert!(Instant::now() < deadline, "the script was not loaded");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let reached = server.home.join("chaos.launch.lookup.reached");
        while !reached.exists() {
            assert!(Instant::now() < deadline, "the launch never looked");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // While the lookup waits, the plugin hears it started, and another
        // command runs.
        let started = tokio::time::timeout(Duration::from_secs(5), notice(&mut client))
            .await
            .expect("answered while the lookup waits");
        assert!(started.starts_with("started s"), "{started}");
        let ping = json!({"type":"command.run","cwd":here,"name":"ping","args":""});
        client.request(ping).await.unwrap();
        let pong = tokio::time::timeout(Duration::from_secs(5), notice(&mut client))
            .await
            .expect("another command runs while the lookup waits");
        assert_eq!(pong, "pong");
        fs::write(server.home.join("chaos.launch.lookup.go"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = fs::read_to_string(work.join("fake-claude.log")).unwrap_or_default();
            if log.contains("fix it") {
                break;
            }
            assert!(Instant::now() < deadline, "{log}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    const DRIVER: &str = r#"--! permissions: agents, sessions
    h7.command("bg", "Start", function(args, ctx)
      local what, cwd = args:match("^(%a+) (.*)$")
      h7.agents.start({ cwd = cwd, prompt = "fix it", name = "dispatch #11" },
        function(result, ctx)
          local session = h7.session(result.session_id)
          if what == "send" then session:send("second") else session:interrupt() end
          ctx.notify("started " .. result.session_id)
        end)
    end)
    h7.command("ping", "Ping", function(args, ctx) ctx.notify("pong") end)"#;

    /// Starts `DRIVER` (allowed to start and drive sessions), runs
    /// `bg <what>` and lets the paused `agents.start` go once it is
    /// reached: the work folder, and the notice the run ends with.
    async fn drive_a_paused_start(
        server: &Server,
        what: &str,
    ) -> (std::path::PathBuf, tokio::task::JoinHandle<String>) {
        let config = server.home.join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        let allowed = "[plugins.allowed]\nstarter = [\"agents\", \"sessions\"]\n";
        fs::write(&config, format!("{text}{allowed}")).unwrap();
        let scripts = server.home.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("starter.luau"), DRIVER).unwrap();
        let here = server.temp.path().join("here");
        fs::create_dir_all(&here).unwrap();
        let mut client = server.client().await;
        let ping = json!({"type":"command.run","cwd":here,"name":"ping","args":""});
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.request(ping.clone()).await.unwrap()["handled"] != true {
            assert!(Instant::now() < deadline, "the script was not loaded");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let work = server.folder("work", "tool.jsonl");
        let args = format!("{what} {}", work.display());
        let run = json!({"type":"command.run","cwd":here,"name":"bg","args":args});
        // The start waits for its launch thread: so does the run.
        let started = tokio::spawn(async move {
            client.request(run).await.unwrap();
            loop {
                let text = notice(&mut client).await;
                if text != "pong" {
                    return text;
                }
            }
        });
        reach(server, "agents.start").await;
        fs::write(server.home.join("chaos.agents.start.go"), "").unwrap();
        (work, started)
    }

    /// Waits until the paused chaos `point` is reached.
    async fn reach(server: &Server, point: &str) {
        let reached = server.home.join(format!("chaos.{point}.reached"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !reached.exists() {
            assert!(Instant::now() < deadline, "{point} was never reached");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The notice the run ended with.
    async fn heard(started: tokio::task::JoinHandle<String>) -> String {
        let text = tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .expect("the plugin heard it started")
            .unwrap();
        assert!(text.starts_with("started s"), "{text}");
        text
    }

    // The id went back before the launch held the session: a message the
    // plugin sent at once could go first, and an interrupt did nothing.
    #[tokio::test]
    async fn a_message_sent_as_a_background_session_starts_comes_after_its_prompt() {
        let server = Server::start_with(&[("H7_CHAOS", "agents.start=pause:1")]);
        let (work, started) = drive_a_paused_start(&server, "send").await;
        heard(started).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = fs::read_to_string(work.join("fake-claude.log")).unwrap_or_default();
            if let (Some(first), Some(second)) = (log.find("fix it"), log.find("second")) {
                assert!(first < second, "{log}");
                break;
            }
            assert!(Instant::now() < deadline, "{log}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn an_interrupt_as_a_background_session_starts_stops_its_launch() {
        let chaos = "agents.start=pause:1,launch.lookup=pause:1";
        let server = Server::start_with(&[("H7_CHAOS", chaos)]);
        let (work, started) = drive_a_paused_start(&server, "stop").await;
        reach(&server, "launch.lookup").await;
        // The plugin interrupted while the launch looks for claude.
        heard(started).await;
        fs::write(server.home.join("chaos.launch.lookup.go"), "").unwrap();
        let mut client = server.client().await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let list = client
                .request(json!({"type":"sessions.list"}))
                .await
                .unwrap();
            if list["sessions"] == json!([]) {
                break;
            }
            assert!(Instant::now() < deadline, "{list}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let log = fs::read_to_string(work.join("fake-claude.log")).unwrap_or_default();
        assert!(!log.contains("fix it"), "{log}");
    }
}

const DROPPED: &str = r#"--! permissions: agents
h7.command("bg", "Start", function(args, ctx)
  h7.agents.start({ cwd = args, prompt = "fix it", name = "dispatch #9" },
    function(result, ctx)
      ctx.notify("started " .. (result.session_id or result.error))
    end)
end)
h7.on("background_ended", function(event, ctx)
  ctx.notify("ended " .. event.session_id .. " " .. event.reason)
end)"#;

// A background session whose claude ended before it had a chat went away
// after a while with no word to the chat that started it.
#[tokio::test]
async fn a_dropped_background_thread_tells_the_thread_that_started_it() {
    let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "300")]);
    let (mut client, here) = with_starter(&server, DROPPED).await;
    // Its claude reads the message, then ends with no chat. With nothing to
    // replay it could end before the message went out: a thread that could
    // not start, which is closed and never dropped.
    let work = server.temp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let line = json!({"type":"keep_alive"});
    fs::write(work.join("fake-claude.jsonl"), format!("{line}\n")).unwrap();
    fs::write(work.join("fake-claude.exit"), "1").unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":here}))
        .await
        .unwrap();
    let chat = opened["session"]["session_id"].clone();
    let run = json!({"type":"command.run","session_id":chat,"cwd":here,"name":"bg","args":work});
    client.request(run).await.unwrap();
    let started = notice(&mut client).await;
    let id = started.strip_prefix("started ").unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut reasons = Vec::new();
    while !reasons.iter().any(|r: &String| r.ends_with("dropped")) {
        assert!(Instant::now() < deadline, "{reasons:?}");
        // Under the client's own 10 s, so a missing end says what came.
        let text = tokio::time::timeout(Duration::from_secs(9), notice(&mut client))
            .await
            .unwrap_or_else(|_| panic!("not told it was dropped; told {reasons:?}"));
        if text.starts_with("ended ") {
            reasons.push(text);
        }
    }
    assert!(
        reasons
            .iter()
            .all(|r| r.starts_with(&format!("ended {id} "))),
        "{reasons:?}"
    );
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let ids: Vec<&Value> = (list["sessions"].as_array().unwrap().iter())
        .map(|s| &s["session_id"])
        .collect();
    assert!(!ids.contains(&&Value::String(id)), "{list}");
}

// The background flag must survive dormancy, a window opening the thread,
// and a restart: the threads list names the thread after its plugin.
#[tokio::test]
async fn a_background_thread_keeps_its_flag_when_dormant_and_after_a_restart() {
    let mut server = Server::start();
    let work = server.folder("work", "resume.jsonl");
    let project = server
        .claude_dir()
        .join("projects")
        .join(support::project_key(&work));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"fix it"},"cwd":work,"sessionId":"c-bg"});
    fs::write(project.join("c-bg.jsonl"), format!("{user}\n")).unwrap();
    server.kill();
    let background = json!({"by":"dispatch","name":"dispatch #7","started_at":5,"ended":true});
    fs::write(
        server.home.join("threads.json"),
        json!({"threads":[{"id":"s1-1","chat_id":"c-bg","cwd":work,"background":background}]})
            .to_string(),
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let held = &list["sessions"][0];
    assert_eq!(held["dormant"], true, "{held}");
    assert_eq!(held["background"]["name"], "dispatch #7");
    // A window opens it (it wakes): still a background thread.
    let opened = client
        .request(json!({"type":"session.open","session_id":"s1-1","cwd":""}))
        .await
        .unwrap();
    assert_eq!(
        opened["session"]["background"]["by"], "dispatch",
        "{opened}"
    );
}

// A thread kept before folders were tidied could keep `work/` (`C:\repo\`
// on Windows): after a restart its folder's stored chats were looked up
// under a project key with a trailing `-`, and its history was missing.
#[tokio::test]
async fn a_thread_kept_with_a_trailing_separator_finds_its_folders_chats() {
    kept_thread_finds_its_folders_chats(|work| work.join("")).await;
}

// Kept as `work/../work`, its folder was looked up under a project key
// with the `..` in it.
#[tokio::test]
async fn a_thread_kept_with_dot_dot_finds_its_folders_chats() {
    kept_thread_finds_its_folders_chats(|work| work.join("..").join("work")).await;
}

/// A thread kept before folders were tidied, its folder spelled by `spell`:
/// after a restart the window finds that folder's stored chats.
async fn kept_thread_finds_its_folders_chats(spell: fn(&Path) -> PathBuf) {
    let mut server = Server::start();
    let work = server.folder("work", "resume.jsonl");
    let project = server
        .claude_dir()
        .join("projects")
        .join(support::project_key(&work));
    fs::create_dir_all(&project).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"fix it"},"cwd":work,"sessionId":"c-old"});
    fs::write(project.join("c-old.jsonl"), format!("{user}\n")).unwrap();
    server.kill();
    let kept = spell(&work);
    fs::write(
        server.home.join("threads.json"),
        json!({"threads":[{"id":"s1-1","chat_id":"c-old","cwd":kept}]}).to_string(),
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    let list = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let cwd = list["sessions"][0]["cwd"].clone();
    // The window looks the session's folder up as the server gave it.
    let chats = client
        .request(json!({"type":"chats.list","cwd":cwd,"scope":"here"}))
        .await
        .unwrap();
    let ids: Vec<&Value> = (chats["chats"].as_array().unwrap().iter())
        .map(|c| &c["id"])
        .collect();
    assert!(ids.contains(&&json!("c-old")), "{chats}");
}

// A kept thread that could not be held again was only logged: its window
// came back to nothing, with no word why.
#[tokio::test]
async fn a_kept_thread_that_cannot_reopen_is_told_to_the_windows() {
    let mut server = Server::start();
    let work = server.folder("work", "resume.jsonl");
    server.kill();
    // Kept by a newer H7, on a backend this one does not know.
    fs::write(
        server.home.join("backend-threads.json"),
        json!({"epoch":1,"threads":[{"id":"s1-1","backend":"future","chat_id":"c-bad","cwd":work,"title":"fix the loader"}]})
            .to_string(),
    )
    .unwrap();
    server.restart();
    let mut client = server.client().await;
    // The server's own warning: not the next notice, which may be another
    // (a default plugin that did not load in time on a slow machine).
    let text = loop {
        let message = client.next().await.expect("told why");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.starts_with("could not reopen") {
            break text.to_string();
        }
    };
    assert!(
        text.starts_with("could not reopen fix the loader: "),
        "{text}"
    );
}
