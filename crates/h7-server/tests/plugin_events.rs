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
