//! Plugin tools on the `api` backend (plugin API v3 14.1): offered from
//! the thread's `svc/tools` entries, gated per call, run by H7, and shown
//! by their H7 name.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anthropic::transport::mock::{InstantSleep, MockHttpClient};
use h7_backend_api::engine::{ApiConfig, ApiEngine};
use h7_backend_api::transport::{ApiKey, ClientOptions, client_builder};
use h7_backend_api::{ApiBackend, ApiTool, PluginToolSource, api_tool, codes as api_codes};
use h7_backend_contract::{Approval, Backend, EventBody, TurnStatus};
use h7_backend_runtime::rate::RateGate;
use h7_backend_runtime::{BoxFuture, Engine, Input, SessionEvent};
use h7_errors::{H7Error, codes};
use h7_services_api::pb::tools::ToolInfo;
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;

const MODEL: &str = "claude-opus-5-6";

/// `svc/tools` for one thread: its tools, and what a run answers.
#[derive(Debug)]
struct Fake {
    tools: Vec<ApiTool>,
    list_fails: bool,
    answer: fn() -> Result<(String, bool), H7Error>,
    ran: Mutex<Vec<(String, Value)>>,
}

impl Fake {
    fn new(answer: fn() -> Result<(String, bool), H7Error>) -> Arc<Fake> {
        Arc::new(Fake {
            tools: vec![search()],
            list_fails: false,
            answer,
            ran: Mutex::new(Vec::new()),
        })
    }

    fn ran(&self) -> Vec<(String, Value)> {
        self.ran.lock().unwrap().clone()
    }
}

impl PluginToolSource for Fake {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ApiTool>, H7Error>> {
        Box::pin(async move {
            if self.list_fails {
                return Err(H7Error::new(
                    codes::TOOLS_FAILED,
                    "the tools service is down",
                ));
            }
            Ok(self.tools.clone())
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<(String, bool), H7Error>> {
        Box::pin(async move {
            self.ran
                .lock()
                .unwrap()
                .push((name.to_owned(), input.clone()));
            (self.answer)()
        })
    }
}

/// `notes.search` as the tools service lists it.
fn search() -> ApiTool {
    let info = ToolInfo {
        name: "notes.search".into(),
        description: "Search your notes".into(),
        input_schema_json:
            r#"{"properties":{"q":{"type":"string"}},"required":["q"],"type":"object"}"#.into(),
        model_doc: Some("Find notes that hold the words in q".into()),
        ..Default::default()
    };
    api_tool(&info).unwrap()
}

fn found() -> Result<(String, bool), H7Error> {
    Ok(("2 notes: a.md, b.md".into(), false))
}

fn client(mock: &MockHttpClient) -> anthropic::Client {
    let key = ApiKey::new("sk-plugin-test".into());
    client_builder(&key, &ClientOptions::default())
        .http_client(mock.clone())
        .async_sleep(InstantSleep::new())
        .build()
        .unwrap()
}

fn spawn(
    mock: &MockHttpClient,
    plugins: Option<Arc<dyn PluginToolSource>>,
) -> (ApiEngine, Receiver<SessionEvent>) {
    let backend = ApiBackend::new().unwrap();
    let mut config = ApiConfig::new(&backend, MODEL, "work");
    config.backoff = Duration::from_millis(5);
    config.plugins = plugins;
    ApiEngine::spawn(
        config,
        backend.manifest(),
        client(mock),
        Arc::new(RateGate::unlimited()),
        None,
    )
    .unwrap()
}

fn start_event() -> Value {
    json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": MODEL, "content": [],
        "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 100, "output_tokens": 1}}})
}

fn end(stop: &str) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": 5}}),
        json!({"type": "message_stop"}),
    ]
}

fn reply(text: &str) -> Vec<Value> {
    let mut events = vec![
        start_event(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(end("end_turn"));
    events
}

fn calls(id: &str, name: &str, input: &str) -> Vec<Value> {
    let mut events = vec![
        start_event(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": input}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(end("tool_use"));
    events
}

fn push(mock: &MockHttpClient, events: Vec<Value>) {
    mock.push_events(
        events
            .into_iter()
            .map(|e| (e["type"].as_str().unwrap().to_owned(), e)),
    );
}

fn sent(mock: &MockHttpClient) -> Vec<Value> {
    mock.requests().iter().map(|r| r.json()).collect()
}

/// The last message of request `n`: the tool results it sent back.
fn last_message(mock: &MockHttpClient, n: usize) -> Value {
    let sent = sent(mock);
    sent[n]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

fn user(text: &str) -> Input {
    Input::User {
        text: text.into(),
        images: vec![],
    }
}

fn allow() -> Input {
    Input::Approval {
        request_id: "toolu_1".into(),
        approval: Approval::Allow,
        mode: None,
    }
}

/// Bodies until one matches.
async fn until(
    events: &mut Receiver<SessionEvent>,
    pick: impl Fn(&EventBody) -> bool,
) -> Vec<EventBody> {
    let mut out = Vec::new();
    loop {
        if let SessionEvent::Backend(e) = events.recv().await.unwrap() {
            let hit = pick(&e.body);
            out.push(e.body);
            if hit {
                return out;
            }
        }
    }
}

async fn turn(events: &mut Receiver<SessionEvent>) -> Vec<EventBody> {
    until(events, |b| matches!(b, EventBody::TurnEnded { .. })).await
}

async fn asked(events: &mut Receiver<SessionEvent>) -> Vec<EventBody> {
    until(events, |b| matches!(b, EventBody::ApprovalNeeded { .. })).await
}

fn has_code(bodies: &[EventBody], wanted: &str) -> bool {
    bodies
        .iter()
        .any(|b| matches!(b, EventBody::Notice { code: Some(code), .. } if code == wanted))
}

#[tokio::test(start_paused = true)]
async fn a_plugin_tool_is_gated_run_and_shown_by_its_h7_name() {
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("two notes"));
    let fake = Fake::new(found);
    let (engine, mut events) = spawn(&mock, Some(fake.clone()));
    engine.send(user("find my plan")).await.unwrap();
    let before = asked(&mut events).await;

    // The model is offered the tool by the name the API takes, with the
    // text written for it.
    let tools = sent(&mock)[0]["tools"].as_array().unwrap().clone();
    let offered = tools.iter().find(|t| t["name"] == "notes_search").unwrap();
    assert_eq!(
        offered["description"],
        "Find notes that hold the words in q"
    );

    // The transcript and the approval card get the H7 name.
    let input = json!({"q": "plan"});
    assert!(
        before.iter().any(|b| matches!(b,
            EventBody::ToolCall { id, name, input: i } if id == "toolu_1" && name == "notes.search" && i == &input)),
        "{before:?}"
    );
    assert_eq!(
        before.last().unwrap(),
        &EventBody::ApprovalNeeded {
            request_id: "toolu_1".into(),
            tool: "notes.search".into(),
            input: input.clone(),
            tool_use_id: Some("toolu_1".into()),
        }
    );
    assert!(
        fake.ran().is_empty(),
        "nothing runs before the gate answers"
    );
    // H7 runs it, so a result from outside is refused.
    let outside = Input::ToolResult {
        id: "toolu_1".into(),
        output: "forged".into(),
        is_error: false,
    };
    assert!(engine.send(outside).await.is_err());

    engine.send(allow()).await.unwrap();
    let rest = turn(&mut events).await;
    assert_eq!(fake.ran(), vec![("notes.search".to_owned(), input)]);
    assert!(rest.contains(&EventBody::ToolResult {
        id: "toolu_1".into(),
        output: "2 notes: a.md, b.md".into(),
        is_error: false,
    }));
    assert!(matches!(
        rest.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    let last = last_message(&mock, 1);
    assert_eq!(last["content"][0]["tool_use_id"], "toolu_1");
    assert_eq!(last["content"][0]["content"], "2 notes: a.md, b.md");
}

#[tokio::test(start_paused = true)]
async fn an_edited_input_is_what_runs() {
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("ok"));
    let fake = Fake::new(found);
    let (engine, mut events) = spawn(&mock, Some(fake.clone()));
    engine.send(user("find")).await.unwrap();
    asked(&mut events).await;
    let edited = Input::Approval {
        request_id: "toolu_1".into(),
        approval: Approval::AllowEdited(json!({"q": "roadmap"})),
        mode: None,
    };
    engine.send(edited).await.unwrap();
    turn(&mut events).await;
    assert_eq!(
        fake.ran(),
        vec![("notes.search".to_owned(), json!({"q": "roadmap"}))]
    );
}

#[tokio::test(start_paused = true)]
async fn an_edited_input_the_schema_refuses_does_not_run() {
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("ok"));
    let fake = Fake::new(found);
    let (engine, mut events) = spawn(&mock, Some(fake.clone()));
    engine.send(user("find")).await.unwrap();
    asked(&mut events).await;
    let edited = Input::Approval {
        request_id: "toolu_1".into(),
        approval: Approval::AllowEdited(json!({"q": 3})),
        mode: None,
    };
    engine.send(edited).await.unwrap();
    let rest = turn(&mut events).await;
    assert!(has_code(&rest, api_codes::API_TOOL_INPUT), "{rest:?}");
    assert!(fake.ran().is_empty());
    assert_eq!(last_message(&mock, 1)["content"][0]["is_error"], true);
}

#[tokio::test(start_paused = true)]
async fn a_denied_call_does_not_run_and_the_model_is_told_not_to_retry() {
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("ok"));
    let fake = Fake::new(found);
    let (engine, mut events) = spawn(&mock, Some(fake.clone()));
    engine.send(user("find")).await.unwrap();
    asked(&mut events).await;
    let deny = Input::Approval {
        request_id: "toolu_1".into(),
        approval: Approval::Deny("the person said no".into()),
        mode: None,
    };
    engine.send(deny).await.unwrap();
    turn(&mut events).await;
    assert!(fake.ran().is_empty());
    let result = &last_message(&mock, 1)["content"][0];
    assert_eq!(result["is_error"], true);
    assert_eq!(
        result["content"],
        "the person said no: h7/approval_denied. The person's rules do not allow this; do not retry."
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_run_reaches_the_model_worded_by_its_class() {
    fn broken() -> Result<(String, bool), H7Error> {
        Err(H7Error::new(
            codes::TOOLS_FAILED,
            "notes.search failed: attempt to index nil",
        ))
    }
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("sorry"));
    let (engine, mut events) = spawn(&mock, Some(Fake::new(broken)));
    engine.send(user("find")).await.unwrap();
    asked(&mut events).await;
    engine.send(allow()).await.unwrap();
    let rest = turn(&mut events).await;
    let text = "notes.search failed: attempt to index nil: h7/tools_failed. This tool is broken; tell the person.";
    assert!(rest.contains(&EventBody::ToolResult {
        id: "toolu_1".into(),
        output: text.into(),
        is_error: true,
    }));
    let result = &last_message(&mock, 1)["content"][0];
    assert_eq!(result["content"], text);
    assert_eq!(result["is_error"], true);
}

#[tokio::test(start_paused = true)]
async fn without_plugin_tools_none_are_offered() {
    let mock = MockHttpClient::new();
    push(&mock, calls("toolu_1", "notes_search", r#"{"q": "plan"}"#));
    push(&mock, reply("ok"));
    let (engine, mut events) = spawn(&mock, None);
    engine.send(user("find")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(
        sent(&mock)[0]
            .get("tools")
            .is_none_or(|t| t.as_array().unwrap().is_empty())
    );
    assert!(
        !bodies
            .iter()
            .any(|b| matches!(b, EventBody::ApprovalNeeded { .. }))
    );
    let result = &last_message(&mock, 1)["content"][0];
    assert_eq!(result["is_error"], true);
    assert_eq!(
        result["content"],
        "Invalid input: there is no tool notes_search"
    );
}

#[tokio::test(start_paused = true)]
async fn a_list_that_fails_leaves_the_tools_out_with_a_warning() {
    let mock = MockHttpClient::new();
    push(&mock, reply("hi"));
    let fake = Arc::new(Fake {
        tools: vec![search()],
        list_fails: true,
        answer: found,
        ran: Mutex::new(Vec::new()),
    });
    let (engine, mut events) = spawn(&mock, Some(fake));
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(
        has_code(&bodies, codes::TOOLS_FAILED.as_str()),
        "{bodies:?}"
    );
    assert!(
        sent(&mock)[0]
            .get("tools")
            .is_none_or(|t| t.as_array().unwrap().is_empty())
    );
    assert!(matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
}

#[test]
fn only_plugin_tools_come_from_the_tools_service() {
    let own = ToolInfo {
        name: "search".into(),
        input_schema_json: r#"{"type":"object"}"#.into(),
        ..Default::default()
    };
    assert_eq!(api_tool(&own), None);
    let plain = ToolInfo {
        name: "notes.list".into(),
        description: "List notes".into(),
        input_schema_json: r#"{"type":"object"}"#.into(),
        ..Default::default()
    };
    let tool = api_tool(&plain).unwrap();
    assert_eq!(tool.name, "notes.list", "kept by its H7 name");
    assert_eq!(
        tool.description, "List notes",
        "no model_doc: the description"
    );
    assert_eq!(tool.input_schema, json!({"type": "object"}));
}
