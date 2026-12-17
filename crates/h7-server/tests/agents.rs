//! Subagents through the server: their state, their own events, and an
//! approval one of them asks for.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use serde_json::{Value, json};
use support::{Server, kinds};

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
        .request(json!({"type":"session.attach","session_id":id}))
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
