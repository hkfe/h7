//! What plugins hear of threads, and what their calls send, through a
//! real server.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

fn script(server: &Server, name: &str, code: &str) {
    let dir = server.home.join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), code).unwrap();
}

/// Runs a command; the text of the notices it showed.
async fn notices(client: &mut Client, id: &Value, dir: &Path, name: &str) -> Vec<String> {
    let before = client.queued().len();
    let run = json!({"type":"command.run","session_id":id,"cwd":dir,"name":name,"args":""});
    let result = client.request(run).await.unwrap();
    assert_eq!(result["handled"], true, "{name}: {result}");
    (client.queued().into_iter().skip(before))
        .filter(|m| m["type"] == "ui" && m["piece"]["kind"] == "notice")
        .filter_map(|m| m["piece"]["text"].as_str().map(String::from))
        .collect()
}

async fn open(client: &mut Client, dir: &Path) -> Value {
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    opened["session"]["session_id"].clone()
}

async fn send(client: &mut Client, id: &Value, text: &str) {
    client
        .request(json!({"type":"session.send","session_id":id,"text":text}))
        .await
        .unwrap();
}

/// A subagent's own events reach plugins as `agent_event`, but only a
/// handler for that kind: a `*` handler hears the main agent's alone.
#[tokio::test]
async fn subagent_events_reach_only_agent_event_handlers() {
    let server = Server::start();
    script(
        &server,
        "nested.luau",
        r#"local nested, star = {}, 0
           h7.on("agent_event", function(event)
             table.insert(nested, event.agent_id .. ":" .. event.event.kind)
           end)
           h7.on("*", function(event)
             if event.kind == "agent_event" then star = star + 1 end
           end)
           h7.command("heard", "What was heard", function(_, ctx)
             ctx.notify(table.concat(nested, ",") .. " star " .. star)
           end)"#,
    );
    let dir = server.folder("chat", "subagents.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "audit auth").await;
    // The subagent asks before it runs its Bash call.
    client.events_until("approval_needed").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let heard = notices(&mut client, &id, &dir, "heard").await.join("");
        if heard.contains(":tool_call") && heard.contains(":tool_result") {
            assert!(heard.ends_with(" star 0"), "{heard}");
            break;
        }
        assert!(Instant::now() < deadline, "heard {heard}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A thread's `action` is the tool call its turn runs now: once the call
/// has its result it is gone, mid-turn (D2).
#[tokio::test]
async fn a_tool_result_clears_the_action() {
    let server = Server::start();
    let dir = server.folder("chat", "tool.jsonl");
    // The recorded turn's tool call and result, then an approval that
    // holds the turn open.
    let lines: Vec<String> = fs::read_to_string(dir.join("fake-claude.jsonl"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    let ask = json!({"type":"control_request","request_id":"req-1","request":{
        "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
        "input":{"command":"ls"},"tool_use_id":"toolu_other"}});
    let script = [
        lines[0].clone(),
        lines[1].clone(),
        lines[3].clone(),
        ask.to_string(),
    ];
    fs::write(dir.join("fake-claude.jsonl"), script.join("\n")).unwrap();
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "read it").await;
    let seen = client.events_until("approval_needed").await;
    let actions: Vec<Value> = (seen.iter())
        .filter(|m| m["event"]["kind"] == "session_updated")
        .map(|m| m["event"]["session"]["action"].clone())
        .collect();
    assert!(actions.iter().any(Value::is_string), "{actions:?}");
    // The thread list is published coalesced (up to 50 ms), so the tool
    // result's update can land just after the approval event: wait for it.
    let mut record = Value::Null;
    for _ in 0..40 {
        let listed = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        record = (listed["sessions"].as_array().unwrap().iter())
            .find(|s| s["session_id"] == id)
            .unwrap()
            .clone();
        if record["action"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(record["busy"], true, "{record}");
    assert!(record["action"].is_null(), "{record}");
}

/// `h7.sessions()` reads the records as clients last heard them: calling
/// it, however often, sends no client anything (D3).
#[tokio::test]
async fn h7_sessions_sends_nothing() {
    let server = Server::start();
    script(
        &server,
        "lister.luau",
        r#"h7.command("list", "List often", function(_, ctx)
             local n = 0
             for _ = 1, 50 do n = #h7.sessions() end
             ctx.notify("listed " .. n)
           end)"#,
    );
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    let before = rev(&mut client, &id).await;
    assert_eq!(notices(&mut client, &id, &dir, "list").await, ["listed 1"]);
    // Each record sent raises `rev`: none was.
    assert_eq!(rev(&mut client, &id).await, before);
}

async fn rev(client: &mut Client, id: &Value) -> u64 {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    let record = (listed["sessions"].as_array().unwrap().iter())
        .find(|s| s["session_id"] == *id)
        .unwrap()
        .clone();
    record["rev"].as_u64().unwrap()
}

/// A chat folder replaying `text.jsonl` with a `PreToolUse` hook call
/// after its `init` line.
fn hook_folder(server: &Server, name: &str) -> std::path::PathBuf {
    let dir = server.folder(name, "text.jsonl");
    let script = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let mut lines: Vec<String> = script.lines().map(String::from).collect();
    let hook = json!({"type":"control_request","request_id":"cli-hook-1","request":{
        "subtype":"hook_callback","callback_id":"h7-PreToolUse","tool_use_id":"toolu_1",
        "input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}}});
    lines.insert(1, hook.to_string());
    fs::write(dir.join("fake-claude.jsonl"), lines.join("\n") + "\n").unwrap();
    dir
}

fn stdin_lines(dir: &Path) -> Vec<Value> {
    let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap();
    // The first line is the arguments.
    (log.lines().skip(1))
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// With `[hooks] enabled`, `claude` starts with every hook registered; a
/// hook call is answered at once with no change, and reaches the plugins
/// that name its `claude.*` kind (not `*` handlers).
#[tokio::test]
async fn hook_calls_are_answered_and_reach_claude_handlers() {
    let server = Server::start_with(&[("H7_CLAUDE_INITIALIZE", "0")]);
    // Replaced whole, never seen half written: the server reads it live.
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    let next = server.home.join("config.toml.next");
    fs::write(&next, text + "\n[hooks]\nenabled = true\n").unwrap();
    fs::rename(&next, &config).unwrap();
    script(
        &server,
        "hooks.luau",
        r#"local heard, star = {}, 0
           h7.on("claude.pre_tool_use", function(event)
             table.insert(heard, event.input.tool_name .. ":" .. tostring(event.tool_use_id))
           end)
           h7.on("*", function(event)
             if string.sub(event.kind or "", 1, 7) == "claude." then star = star + 1 end
           end)
           h7.command("heard", "What was heard", function(_, ctx)
             ctx.notify(table.concat(heard, ",") .. " star " .. star)
           end)"#,
    );
    let dir = hook_folder(&server, "chat");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "ping").await;
    client.events_until("turn_ended").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let heard = notices(&mut client, &id, &dir, "heard").await.join("");
        if heard.contains("Bash:toolu_1") {
            assert_eq!(heard, "Bash:toolu_1 star 0");
            break;
        }
        assert!(Instant::now() < deadline, "heard {heard}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let lines = stdin_lines(&dir);
    assert_eq!(lines[0]["request"]["subtype"], "initialize", "{lines:?}");
    let hooks = &lines[0]["request"]["hooks"];
    assert_eq!(
        hooks["PreToolUse"],
        json!([{"matcher": null, "hookCallbackIds": ["h7-PreToolUse"]}])
    );
    assert_eq!(hooks.as_object().unwrap().len(), 8);
    let answer = (lines.iter())
        .find(|l| l["response"]["request_id"] == "cli-hook-1")
        .expect("the hook was answered");
    assert_eq!(
        answer["response"],
        json!({"subtype":"success","request_id":"cli-hook-1","response":{}})
    );
}

/// Hooks are off by default: `initialize` registers none.
#[tokio::test]
async fn hooks_are_off_by_default() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "ping").await;
    client.events_until("turn_ended").await;
    let lines = stdin_lines(&dir);
    assert_eq!(
        lines[0]["request"],
        json!({"subtype":"initialize","hooks":null}),
        "{lines:?}"
    );
    assert_eq!(lines[1]["type"], "user", "{lines:?}");
}

/// `H7_CLAUDE_INITIALIZE=0`: with hooks off, `claude` starts with no
/// `initialize`.
#[tokio::test]
async fn initialize_can_be_turned_off() {
    let server = Server::start_with(&[("H7_CLAUDE_INITIALIZE", "0")]);
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let id = open(&mut client, &dir).await;
    send(&mut client, &id, "ping").await;
    client.events_until("turn_ended").await;
    let lines = stdin_lines(&dir);
    assert_eq!(lines[0]["type"], "user", "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|l| l["request"]["subtype"] == "initialize"),
        "{lines:?}"
    );
}
