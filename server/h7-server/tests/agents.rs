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

    // A window that draws segments, as the TUI does.
    let mut client = support::Client::connect(&server.endpoint).await;
    client.hello_v8(window()).await.unwrap();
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
    // The status plugin (the plugin API v2) shows them, and the context,
    // before any new turn.
    let line = status_line(&mut client, |line| line.contains("1/2 tasks")).await;
    assert!(line.contains("45k context"), "{line}");
}

// Every subagent of a chat read from its file came after its last message,
// as if each had just ended: the app listed old failures as new ones.
#[tokio::test]
async fn a_reopened_chats_agents_are_where_they_ended() {
    let server = Server::start();
    let dir = server.temp.path().join("old");
    fs::create_dir_all(&dir).unwrap();
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let said = |minute: u32, text: &str| {
        json!({"type":"user","timestamp":format!("2026-01-01T10:{minute:02}:00.000Z"),
               "message":{"role":"user","content":text},"cwd":dir,"sessionId":"chat-1"})
    };
    let started = |minute: u32, id: &str| {
        json!({"type":"assistant","timestamp":format!("2026-01-01T10:{minute:02}:00.000Z"),
               "sessionId":"chat-1","message":{"role":"assistant","content":[
            {"type":"tool_use","id":id,"name":"Task",
             "input":{"description":id,"subagent_type":"general-purpose","prompt":"go"}}]}})
    };
    let failed = |minute: u32, id: &str| {
        json!({"type":"user","timestamp":format!("2026-01-01T10:{minute:02}:00.000Z"),
               "sessionId":"chat-1","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":"no","is_error":true}]}})
    };
    let lines = [
        said(0, "first"),
        started(1, "early"),
        started(2, "late"),
        failed(3, "early"),
        said(4, "second"),
        failed(5, "late"),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(project.join("chat-1.jsonl"), text.join("\n")).unwrap();

    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let order: Vec<&str> = (opened["transcript"].as_array().unwrap().iter())
        .filter_map(|e| match e["kind"].as_str() {
            Some("user") => e["text"].as_str(),
            Some("agent") => e["agent"]["id"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["first", "early", "second", "late"]);
}

// Reopened, a chat said its background subagents had failed, just now: it
// did not read Claude Code's notes of how they ended.
#[tokio::test]
async fn a_reopened_chats_background_agents_ended_as_the_chat_says() {
    let server = Server::start();
    let dir = server.temp.path().join("old");
    fs::create_dir_all(&dir).unwrap();
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let mut lines = vec![
        json!({"type":"user","message":{"role":"user","content":"look into it"},"cwd":dir,
               "sessionId":"chat-1","timestamp":"2026-12-03T10:00:00Z"}),
    ];
    for name in ["good", "bad", "open"] {
        let call = format!("toolu_{name}");
        lines.push(
            json!({"type":"assistant","sessionId":"chat-1","timestamp":"2026-12-03T10:00:01Z",
            "message":{"role":"assistant","content":[{"type":"tool_use","id":call,"name":"Agent",
                "input":{"description":name,"subagent_type":"Explore","prompt":"go"}}]}}),
        );
        lines.push(json!({"type":"user","sessionId":"chat-1","timestamp":"2026-12-03T10:00:02Z",
            "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":call,
                "content":[{"type":"text","text":format!("Async agent launched successfully.\nagentId: {name}1")}]}]}}));
    }
    for (name, status, at) in [
        ("good", "completed", "2026-12-03T10:01:00Z"),
        ("bad", "failed", "2026-12-03T10:02:00Z"),
    ] {
        let note = format!(
            "<task-notification>\n<task-id>{name}1</task-id>\n<tool-use-id>toolu_{name}</tool-use-id>\n\
             <status>{status}</status>\n<summary>Agent \"{name}\" {status}</summary>\n</task-notification>"
        );
        lines.push(
            json!({"type":"queue-operation","operation":"enqueue","content":note,"timestamp":at}),
        );
        lines.push(
            json!({"type":"user","sessionId":"chat-1","timestamp":"2026-12-03T10:03:00Z",
            "message":{"role":"user","content":note}}),
        );
    }
    lines.push(
        json!({"type":"assistant","sessionId":"chat-1","timestamp":"2026-12-03T10:04:00Z",
        "message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}),
    );
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(project.join("chat-1.jsonl"), text.join("\n")).unwrap();

    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","chat_id":"chat-1","cwd":dir}))
        .await
        .unwrap();
    let transcript = opened["transcript"].as_array().unwrap();
    // 2026-12-03T10:00:00Z
    let start = 1_796_292_000_000_u64;
    let agents: Vec<_> = (transcript.iter().filter(|e| e["kind"] == "agent"))
        .map(|e| &e["agent"])
        .map(|a| {
            (
                a["name"].as_str().unwrap(),
                a["state"].as_str().unwrap(),
                a["ended_at"].as_u64().unwrap() - start,
            )
        })
        .collect();
    assert_eq!(
        agents,
        [
            ("good", "done", 60_000),
            ("bad", "failed", 120_000),
            // Nothing says how it ended: stopped, at the chat's last time.
            ("open", "failed", 240_000),
        ]
    );
    // The notes themselves are no messages.
    let said: Vec<&Value> = (transcript.iter())
        .filter(|e| e["kind"] == "user")
        .map(|e| &e["text"])
        .collect();
    assert_eq!(said, ["look into it"]);
}

/// A window that draws the plugin API v2's segments and floats.
fn window() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column","List","Table"],
                   "surfaces":["segment","float","decoration"]}})
}

fn texts(node: &Value, out: &mut String) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push_str(text);
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// Reads until the status line (the status plugin's segment) passes
/// `done`: that line. It comes as the segment's view, or as the status
/// piece.
async fn status_line(client: &mut support::Client, done: impl Fn(&str) -> bool) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let Some(message) = client.next_within(left).await else {
            panic!("the server closed; the status line drew {seen:?}");
        };
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with("status/status#"));
        let line = match message["type"].as_str() {
            Some("view.mount") if ours => {
                let mut line = String::new();
                texts(&message["tree"], &mut line);
                line
            }
            Some("view.patch") if ours && message["ops"][0]["op"] == "replace" => {
                let mut line = String::new();
                texts(&message["ops"][0]["node"], &mut line);
                line
            }
            Some("ui") if message["piece"]["kind"] == "status" => message["piece"]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            _ => continue,
        };
        if done(&line) {
            return line;
        }
        seen.push(line);
    }
}

// The status line names the model once the thread has one.
#[tokio::test]
async fn the_status_line_names_the_model() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = support::Client::connect(&server.endpoint).await;
    client.hello_v8(window()).await.unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    status_line(&mut client, |line| line.contains("fable 5.2")).await;
}

/// The status segment's tree as a window keeps it, from its mounts and
/// patches.
#[derive(Default)]
struct StatusView(Option<h7_protocol::view::Node>);

impl StatusView {
    fn feed(&mut self, message: &Value) {
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with("status/status#"));
        if !ours {
            return;
        }
        match message["type"].as_str() {
            Some("view.mount") => {
                self.0 = Some(serde_json::from_value(message["tree"].clone()).unwrap());
            }
            Some("view.patch") => {
                let tree = self.0.as_mut().expect("a patch before the mount");
                for op in message["ops"].as_array().unwrap() {
                    let op: h7_protocol::view::Op = serde_json::from_value(op.clone()).unwrap();
                    h7_protocol::view::apply(tree, &op).unwrap();
                }
            }
            Some("view.unmount") => self.0 = None,
            _ => {}
        }
    }

    /// Its Text nodes, in order.
    fn texts(&self) -> Vec<&h7_protocol::view::Node> {
        fn walk<'a>(node: &'a h7_protocol::view::Node, out: &mut Vec<&'a h7_protocol::view::Node>) {
            if node.t == "Text" {
                out.push(node);
            }
            for child in &node.c {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        if let Some(tree) = &self.0 {
            walk(tree, &mut out);
        }
        out
    }

    fn line(&self) -> String {
        (self.texts().iter())
            .filter_map(|n| n.p.get("text").and_then(Value::as_str))
            .collect()
    }
}

// parity: P-STATUS-02
// The batch's `✓ N done` stayed drawn only a moment: it wore fade_out from
// the start, and the TUI runs a fade from when the span first shows. Now
// it, and the bar before it, are plain until their last moment.
#[tokio::test]
async fn the_done_count_stays_drawn_until_its_time_is_up() {
    let server = Server::start_configured("[plugins.status]\ndone_seconds = 3600\n", &[]);
    let dir = server.folder("chat", "subagents.jsonl");
    let mut client = support::Client::connect(&server.endpoint).await;
    client.hello_v8(window()).await.unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"audit it"}))
        .await
        .unwrap();
    let mut view = StatusView::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !view.line().ends_with(" done") {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let Some(message) = client.next_within(left).await else {
            panic!("no `done` in the status line; it drew {:?}", view.line());
        };
        view.feed(&message);
        if message["type"] == "event" && message["event"]["kind"] == "approval_needed" {
            let rid = message["event"]["request_id"].clone();
            client
                .request(json!({"type":"session.approve","session_id":id,
                                "request_id":rid,"decision":"allow"}))
                .await
                .unwrap();
        }
    }
    let texts = view.texts();
    let anim = |text: &str| {
        let node = (texts.iter())
            .find(|n| n.p.get("text").and_then(Value::as_str) == Some(text))
            .unwrap_or_else(|| panic!("no {text:?} in {:?}", view.line()));
        node.p.get("anim").cloned()
    };
    let done = (texts.iter())
        .filter_map(|n| n.p.get("text").and_then(Value::as_str))
        .find(|t| t.ends_with(" done"))
        .unwrap();
    assert_eq!(anim(done), None, "{}", view.line());
    assert_eq!(anim("   │   "), None, "{}", view.line());
    assert_eq!(anim("✓"), Some(json!("twinkle")), "{}", view.line());
}
