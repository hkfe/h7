//! Subagents through the server: their state, their own events, and an
//! approval one of them asks for.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use serde_json::{Value, json};
use std::fs;

use support::{Server, kinds, project_key};

fn of_kind<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .map(|m| &m["event"])
        .filter(|e| e["kind"] == kind)
        .collect()
}

#[tokio::test]
async fn subagents_are_followed_and_their_events_kept_apart() {
    let server = Server::start();
    let dir = server.folder("chat", "subagents.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"audit it"}))
        .await
        .unwrap();
    let before = client.events_until("approval_needed").await;
    let todos = of_kind(&before, "todos");
    assert_eq!(todos[0]["todos"].as_array().unwrap().len(), 2);
    let agents = of_kind(&before, "agent");
    assert_eq!(agents[0]["agent"]["n"], 1);
    assert_eq!(agents[0]["agent"]["name"], "audit the auth module");
    assert_eq!(agents.last().unwrap()["agent"]["state"], "running");
    let own = of_kind(&before, "agent_event");
    assert!(own.iter().all(|e| e["agent_id"] == "toolu_task1"));
    assert_eq!(own[0]["index"], 0);
    assert_eq!(own[0]["event"]["name"], "TodoWrite");
    let approval = &before.last().unwrap()["event"];
    assert_eq!(approval["agent_id"], "toolu_task1");
    assert_eq!(approval["always"], "cargo test");

    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    let after = client.events_until("turn_ended").await;
    let states: Vec<&Value> = of_kind(&after, "agent")
        .iter()
        .map(|a| &a["agent"]["state"])
        .collect();
    assert_eq!(states.first().unwrap().as_str(), Some("waiting"));
    assert!(states.contains(&&json!("running")));
    let last = &of_kind(&after, "agent").last().unwrap()["agent"];
    assert_eq!(last["state"], "done");
    assert_eq!(last["result"], "The auth module is fine: 4 tests pass.");
    assert_eq!(last["tools"], 2);
    // The subagent's text never shows as the main chat's.
    let main_texts: Vec<&Value> = of_kind(&after, "text").iter().map(|e| &e["text"]).collect();
    assert_eq!(main_texts, [&json!("Done.")]);

    // Its events, in full, on request; the main transcript has only its latest state.
    let agent = client
        .request(json!({"type":"session.agent","session_id":id,"agent_id":"toolu_task1"}))
        .await
        .unwrap();
    assert_eq!(agent["agent"]["state"], "done");
    // Live events go on after those in the reply.
    assert!(agent["next"].as_u64().unwrap() >= 5, "{agent}");
    let events: Vec<String> = agent["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        events,
        [
            "tool_call",
            "tool_result",
            "tool_call",
            "tool_result",
            "text"
        ]
    );
    let mut other = server.client().await;
    let attached = other
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    let transcript: Vec<Value> = attached["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json!({"event": e}))
        .collect();
    assert!(!kinds(&transcript).contains(&"agent_event".to_string()));
    assert_eq!(of_kind(&transcript, "agent").len(), 1);
    let missing = client
        .request(json!({"type":"session.agent","session_id":id,"agent_id":"nope"}))
        .await
        .unwrap_err();
    assert_eq!(missing["code"], "not_found");
}

// "Yes, and don't ask again" left the subagent waiting until it ended.
#[tokio::test]
async fn dont_ask_again_lets_the_subagent_run_on() {
    let server = Server::start();
    let dir = server.folder("chat", "subagents.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"audit it"}))
        .await
        .unwrap();
    let before = client.events_until("approval_needed").await;
    let approval = &before.last().unwrap()["event"];
    assert_eq!(approval["agent_id"], "toolu_task1");
    assert_eq!(approval["tool_use_id"], "toolu_n2");
    client
        .request(json!({"type":"session.approve","session_id":id,
                        "request_id":approval["request_id"],"decision":"always"}))
        .await
        .unwrap();
    let after = client.events_until("approval_resolved").await;
    let states: Vec<&Value> = of_kind(&after, "agent")
        .iter()
        .map(|a| &a["agent"]["state"])
        .collect();
    assert_eq!(
        states.last().unwrap().as_str(),
        Some("running"),
        "{states:?}"
    );
}

// Reopening a chat from history lost its subagents (Ctrl+B was empty and
// their rows could not be opened), its todos and how full its context was.
#[tokio::test]
async fn a_chat_reopened_from_history_has_its_agents_todos_and_context() {
    let server = Server::start();
    let dir = server.temp.path().join("old");
    fs::create_dir_all(&dir).unwrap();
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let assistant = |content: Value, usage: Value| {
        json!({"type":"assistant","sessionId":"chat-1",
               "message":{"role":"assistant","content":content,"usage":usage}})
    };
    let lines = [
        json!({"type":"user","message":{"role":"user","content":"audit it"},"cwd":dir,"sessionId":"chat-1"}),
        assistant(
            json!([{"type":"tool_use","id":"toolu_todo","name":"TodoWrite","input":{"todos":[
                {"content":"read","status":"completed","activeForm":"reading"},
                {"content":"report","status":"pending","activeForm":"reporting"}]}}]),
            json!({"input_tokens":10,"output_tokens":5}),
        ),
        assistant(
            json!([{"type":"tool_use","id":"toolu_task1","name":"Task",
                    "input":{"description":"audit the auth module","subagent_type":"general-purpose","prompt":"go"}}]),
            json!({"input_tokens":100,"output_tokens":5}),
        ),
        json!({"type":"user","sessionId":"chat-1","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"toolu_task1","content":"all good"}]}}),
        assistant(
            json!([{"type":"text","text":"done"}]),
            json!({"input_tokens":2000,"cache_read_input_tokens":40000,"cache_creation_input_tokens":3000,"output_tokens":9}),
        ),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(project.join("chat-1.jsonl"), text.join("\n")).unwrap();

    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let transcript = opened["transcript"].as_array().unwrap();
    let agent = transcript
        .iter()
        .find(|e| e["kind"] == "agent")
        .expect("the subagent");
    assert_eq!(agent["agent"]["id"], "toolu_task1");
    assert_eq!(agent["agent"]["name"], "audit the auth module");
    assert_eq!(agent["agent"]["state"], "done");
    let todos = transcript
        .iter()
        .find(|e| e["kind"] == "todos")
        .expect("the todos");
    assert_eq!(todos["todos"].as_array().unwrap().len(), 2);
    // The status segment shows them, and the context, before any new turn.
    let segment = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "status" {
            break message["piece"]["text"].as_str().unwrap().to_string();
        }
    };
    assert!(segment.contains("45k context"), "{segment}");
    assert!(segment.contains("1/2 tasks"), "{segment}");
}
