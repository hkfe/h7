#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The agent pulls context (plugin API v3 23.3): a fake backend session
//! lists the sources, searches one and fetches an item through H7's
//! context tools, on the MCP endpoint and in the `api` engine's native
//! list, each call gated once. A fake port stands for `svc/context` with
//! two providers, and for the thread's per-turn cap.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anthropic::transport::mock::{InstantSleep, MockHttpClient};
use h7_backend_api::engine::{ApiConfig, ApiEngine};
use h7_backend_api::transport::{ApiKey, ClientOptions, client_builder};
use h7_backend_api::{ApiBackend, ApiTool, PluginToolSource, api_tool};
use h7_backend_contract::{Approval, Backend, EventBody, Reach, TurnStatus};
use h7_backend_runtime::rate::RateGate;
use h7_backend_runtime::{Engine, Input, SessionEvent};
use h7_errors::{H7Error, codes};
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_server::mcp::context_tools::{ContextPort, ContextTools, NAMES, WithContext};
use h7_server::mcp::{Endpoint, Gated, McpError, Session, ToolGate, ToolSource};
use h7_services_api::pb::context as c;
use h7_services_api::pb::intents::AskChoice;
use h7_services_api::pb::tools as t;
use h7_threads::context::{PullCap, PullContext, Pulled};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::Receiver;

const DIFF_DOC: &str = "The current diff, staged and unstaged.";
const TICKETS_DOC: &str = "Open tickets by title or id.";

/// `svc/context` with two providers, `git` and `jira`, and the thread's
/// cap: it keeps every item the thread was told of and counts the
/// provider's fetches.
struct Port {
    cap: PullCap,
    pulled: Mutex<Pulled>,
    told: Mutex<Vec<PullContext>>,
    fetches: AtomicUsize,
    sources_read: AtomicUsize,
}

impl Port {
    fn new(items: u32) -> Arc<Port> {
        Arc::new(Port {
            cap: PullCap::items(items),
            pulled: Mutex::new(Pulled::default()),
            told: Mutex::new(Vec::new()),
            fetches: AtomicUsize::new(0),
            sources_read: AtomicUsize::new(0),
        })
    }

    /// How many times a provider fetched.
    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }

    /// How many times the sources were read.
    fn sources_read(&self) -> usize {
        self.sources_read.load(Ordering::SeqCst)
    }

    fn told(&self) -> Vec<PullContext> {
        self.told.lock().unwrap().clone()
    }

    /// A new turn: the cap starts again.
    fn new_turn(&self) {
        *self.pulled.lock().unwrap() = Pulled::default();
    }
}

fn source(plugin: &str, name: &str, model_doc: &str) -> c::ContextSource {
    c::ContextSource {
        id: format!("{plugin}.{name}"),
        plugin: plugin.into(),
        name: name.into(),
        doc: format!("{name} for people"),
        model_doc: model_doc.into(),
        kinds: vec!["diff".into()],
    }
}

impl ContextPort for Port {
    fn sources<'a>(
        &'a self,
        _thread: &'a Address,
    ) -> BoxFuture<'a, Result<Vec<c::ContextSource>, McpError>> {
        Box::pin(async {
            self.sources_read.fetch_add(1, Ordering::SeqCst);
            Ok(vec![
                source("git", "diff", DIFF_DOC),
                source("jira", "tickets", TICKETS_DOC),
            ])
        })
    }

    fn search<'a>(
        &'a self,
        _thread: &'a Address,
        source: &'a str,
        query: &'a str,
        _limit: Option<u32>,
    ) -> BoxFuture<'a, Result<Vec<AskChoice>, McpError>> {
        Box::pin(async move {
            if source != "git.diff" {
                return Err(McpError::Tools {
                    code: codes::CONTEXT_UNKNOWN_SOURCE.as_str().into(),
                    message: format!("{source} is not a context source"),
                });
            }
            Ok(vec![AskChoice {
                id: "staged".into(),
                label: format!("Staged changes matching {query}"),
                detail: Some("2 files".into()),
                ..AskChoice::default()
            }])
        })
    }

    fn fetch<'a>(
        &'a self,
        _thread: &'a Address,
        source: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<c::ContextItem, McpError>> {
        Box::pin(async move {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            Ok(c::ContextItem {
                source: source.into(),
                id: id.into(),
                kind: "diff".into(),
                title: "Staged changes".into(),
                text: "+fn pulled() {}".into(),
                truncated: false,
            })
        })
    }

    fn room<'a>(&'a self, _thread: &'a Address) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async move {
            let room = self.pulled.lock().unwrap().room(self.cap);
            room.map_err(|message| McpError::Tools {
                code: codes::CONTEXT_TURN_CAP.as_str().into(),
                message,
            })
        })
    }

    fn pulled<'a>(
        &'a self,
        _thread: &'a Address,
        pull: PullContext,
    ) -> BoxFuture<'a, Result<(), McpError>> {
        Box::pin(async move {
            let admitted = self.pulled.lock().unwrap().admit(pull.text.len(), self.cap);
            admitted.map_err(|message| McpError::Tools {
                code: codes::CONTEXT_TURN_CAP.as_str().into(),
                message,
            })?;
            self.told.lock().unwrap().push(pull);
            Ok(())
        })
    }
}

/// The thread's plugin tools: one, `notes.search`.
#[derive(Default)]
struct Tools {
    ran: Mutex<Vec<String>>,
}

impl ToolSource for Tools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async {
            Ok(vec![t::ToolInfo {
                name: "notes.search".into(),
                description: "Search notes.".into(),
                input_schema_json: r#"{"type":"object"}"#.into(),
                owner: "h7://you/laptop/plugin/notes".into(),
                model_doc: None,
                confirm: None,
            }])
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        _input_json: &'a str,
        _thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            self.ran.lock().unwrap().push(name.to_owned());
            Ok((String::from("ran"), false))
        })
    }
}

/// A gate that allows and records each tool it is asked about.
#[derive(Default)]
struct Gate {
    asked: Mutex<Vec<String>>,
}

impl ToolGate for Gate {
    fn check<'a>(
        &'a self,
        _thread: &'a Address,
        tool: &'a str,
        _input: &'a Value,
        _call: Option<&'a str>,
    ) -> BoxFuture<'a, Gated> {
        self.asked.lock().unwrap().push(tool.to_owned());
        Box::pin(async { Gated::Allow { input: None } })
    }
}

fn with_context(port: Arc<Port>, tools: Arc<Tools>) -> Arc<WithContext> {
    Arc::new(WithContext {
        context: ContextTools {
            port,
            owner: "h7://you/laptop/system/mcp".into(),
        },
        inner: tools,
    })
}

struct Rig {
    endpoint: Endpoint,
    port: Arc<Port>,
    tools: Arc<Tools>,
    gate: Arc<Gate>,
}

async fn rig(items: u32) -> Rig {
    let port = Port::new(items);
    let tools = Arc::new(Tools::default());
    let gate = Arc::new(Gate::default());
    let source = with_context(port.clone(), tools.clone());
    let endpoint = Endpoint::start(source, gate.clone()).await.unwrap();
    Rig {
        endpoint,
        port,
        tools,
        gate,
    }
}

fn thread() -> Address {
    "h7://you/laptop/thread/1".parse().unwrap()
}

/// A JSON-RPC request's answer in session `s`, POSTed as an MCP client
/// does.
async fn rpc(rig: &Rig, s: &Session, method: &str, params: Value) -> Value {
    let port = rig.endpoint.port();
    let path = (s.url)
        .strip_prefix(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n\
         authorization: Bearer {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        s.token,
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    serde_json::from_str(out.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// Calls tool `name` (its wire name) with `args`: the text it gave and
/// whether it is an error.
async fn call(rig: &Rig, s: &Session, name: &str, args: Value) -> (String, bool) {
    let params = json!({"name": name, "arguments": args});
    let answer = rpc(rig, s, "tools/call", params).await;
    let result = &answer["result"];
    let text = result["content"][0]["text"].as_str().unwrap().to_owned();
    (text, result["isError"].as_bool().unwrap())
}

/// The tools session `s` lists: name to description.
async fn listed(rig: &Rig, s: &Session) -> Vec<(String, String)> {
    let listed = rpc(rig, s, "tools/list", json!({})).await;
    (listed["result"]["tools"].as_array().unwrap().iter())
        .map(|t| {
            let name = t["name"].as_str().unwrap().to_owned();
            (name, t["description"].as_str().unwrap().to_owned())
        })
        .collect()
}

#[tokio::test]
async fn two_providers_are_described_in_each_context_tool() {
    let rig = rig(16).await;
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let tools = listed(&rig, &s).await;
    let names: Vec<&str> = tools.iter().map(|(n, _)| n.as_str()).collect();
    let mut want: Vec<String> = NAMES.iter().map(|n| n.replace('.', "_")).collect();
    want.push("notes_search".into());
    assert_eq!(names, want);
    for (name, doc) in &tools[..3] {
        assert!(
            doc.contains(&format!("- git.diff: {DIFF_DOC}")),
            "{name}: {doc}"
        );
        assert!(
            doc.contains(&format!("- jira.tickets: {TICKETS_DOC}")),
            "{name}: {doc}"
        );
    }
}

#[tokio::test]
async fn an_agent_searches_and_fetches_each_call_gated_once() {
    let rig = rig(16).await;
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();

    let (text, is_error) = call(&rig, &s, "h7_context_sources", json!({})).await;
    assert!(!is_error, "{text}");
    let sources: Value = serde_json::from_str(&text).unwrap();
    let ids: Vec<&str> = (sources["sources"].as_array().unwrap().iter())
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["git.diff", "jira.tickets"]);

    let args = json!({"source": "git.diff", "query": "lib"});
    let (text, is_error) = call(&rig, &s, "h7_context_search", args).await;
    assert!(!is_error, "{text}");
    let found: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(found["items"][0]["id"], "staged", "{text}");
    assert_eq!(found["items"][0]["detail"], "2 files", "{text}");

    let args = json!({"source": "git.diff", "id": "staged"});
    let (text, is_error) = call(&rig, &s, "h7_context_fetch", args).await;
    assert!(!is_error, "{text}");
    let item: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(item["text"], "+fn pulled() {}", "{text}");
    assert_eq!(item["truncated"], false, "{text}");

    // The thread was told of the fetch, with the plugin its taint names.
    let told = rig.port.told();
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0].plugin.as_str(), told[0].source.as_str()),
        ("git", "git.diff")
    );
    assert_eq!(told[0].text, "+fn pulled() {}");

    // Each call passed the gate once, by its H7 name.
    let asked = rig.gate.asked.lock().unwrap().clone();
    assert_eq!(asked, NAMES);
    assert!(rig.tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_bad_source_or_input_is_said_to_the_agent() {
    let rig = rig(16).await;
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let args = json!({"source": "nope", "query": ""});
    let (text, is_error) = call(&rig, &s, "h7_context_search", args).await;
    assert!(is_error, "{text}");
    assert!(text.contains("h7/context_unknown_source"), "{text}");
    let (text, is_error) = call(&rig, &s, "h7_context_fetch", json!({"source": "git.diff"})).await;
    assert!(is_error, "{text}");
    assert!(text.contains("give id"), "{text}");
    assert!(rig.port.told().is_empty());
}

#[tokio::test]
async fn a_turn_past_its_cap_is_refused_the_text() {
    let rig = rig(2).await;
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let args = json!({"source": "git.diff", "id": "staged"});
    for _ in 0..2 {
        let (text, is_error) = call(&rig, &s, "h7_context_fetch", args.clone()).await;
        assert!(!is_error, "{text}");
    }
    let (text, is_error) = call(&rig, &s, "h7_context_fetch", args.clone()).await;
    assert!(is_error, "{text}");
    assert!(text.contains("h7/context_turn_cap"), "{text}");
    assert!(!text.contains("pulled()"), "no text past the cap: {text}");
    assert_eq!(rig.port.told().len(), 2);
    assert_eq!(rig.port.fetches(), 2, "no provider fetches past the cap");
    // The next turn may fetch again.
    rig.port.new_turn();
    let (text, is_error) = call(&rig, &s, "h7_context_fetch", args).await;
    assert!(!is_error, "{text}");
    assert_eq!(rig.port.fetches(), 3);
}

#[tokio::test]
async fn a_tool_call_does_not_read_the_sources() {
    let rig = rig(16).await;
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let (text, is_error) = call(&rig, &s, "notes_search", json!({})).await;
    assert!(!is_error, "{text}");
    let args = json!({"source": "git.diff", "id": "staged"});
    let (text, is_error) = call(&rig, &s, "h7_context_fetch", args).await;
    assert!(!is_error, "{text}");
    assert_eq!(*rig.tools.ran.lock().unwrap(), ["notes.search"]);
    assert_eq!(rig.port.sources_read(), 0, "only tools/list reads them");
    listed(&rig, &s).await;
    assert_eq!(rig.port.sources_read(), 1);
}

#[tokio::test]
async fn a_thread_that_moves_to_another_backend_keeps_the_tools() {
    let rig = rig(16).await;
    // First on a backend whose own request reaches the gate (`all`).
    let first = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let before = listed(&rig, &first).await;
    let args = json!({"source": "git.diff", "id": "staged"});
    let (text, is_error) = call(&rig, &first, "h7_context_fetch", args.clone()).await;
    assert!(!is_error, "{text}");
    assert!(
        rig.gate.asked.lock().unwrap().is_empty(),
        "the backend's own request was the gate's one look"
    );
    assert!(rig.endpoint.close(&first.token));
    // Then on one that only asks about some calls (`asked`).
    let second = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    assert_eq!(listed(&rig, &second).await, before);
    let (text, is_error) = call(&rig, &second, "h7_context_fetch", args).await;
    assert!(!is_error, "{text}");
    assert_eq!(*rig.gate.asked.lock().unwrap(), ["h7.context_fetch"]);
}

// The `api` engine: the same tools in its native list.

const MODEL: &str = "claude-opus-5-6";

/// The `api` backend's native list for one thread, built on the same
/// source as the MCP endpoint.
struct ApiList {
    source: Arc<WithContext>,
    thread: Address,
}

impl std::fmt::Debug for ApiList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiList")
            .field("thread", &self.thread)
            .finish()
    }
}

impl PluginToolSource for ApiList {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ApiTool>, H7Error>> {
        Box::pin(async move {
            let tools = self.source.list_for(&self.thread).await?;
            Ok(tools.iter().filter_map(api_tool).collect())
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input: &'a Value,
    ) -> BoxFuture<'a, Result<(String, bool), H7Error>> {
        Box::pin(async move {
            let text = input.to_string();
            Ok(self.source.invoke(name, &text, &self.thread).await?)
        })
    }
}

fn client(mock: &MockHttpClient) -> anthropic::Client {
    let key = ApiKey::new("sk-context-test".into());
    client_builder(&key, &ClientOptions::default())
        .http_client(mock.clone())
        .async_sleep(InstantSleep::new())
        .build()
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

#[tokio::test(start_paused = true)]
async fn the_api_engine_pulls_through_the_same_tools() {
    let port = Port::new(16);
    let tools = Arc::new(Tools::default());
    let list: Arc<dyn PluginToolSource> = Arc::new(ApiList {
        source: with_context(port.clone(), tools),
        thread: thread(),
    });
    let mock = MockHttpClient::new();
    let input = r#"{"source": "git.diff", "id": "staged"}"#;
    push(&mock, calls("toolu_1", "h7_context_fetch", input));
    push(&mock, reply("I read the diff"));
    let backend = ApiBackend::new().unwrap();
    let mut config = ApiConfig::new(&backend, MODEL, "work");
    config.backoff = Duration::from_millis(5);
    config.plugins = Some(list);
    let (engine, mut events) = ApiEngine::spawn(
        config,
        backend.manifest(),
        client(&mock),
        Arc::new(RateGate::unlimited()),
        None,
    )
    .unwrap();
    engine
        .send(Input::User {
            text: "what changed?".into(),
            images: vec![],
        })
        .await
        .unwrap();
    let before = until(&mut events, |b| {
        matches!(b, EventBody::ApprovalNeeded { .. })
    })
    .await;

    // The model is offered the tool with the sources' docs.
    let sent: Vec<Value> = mock.requests().iter().map(|r| r.json()).collect();
    let offered = (sent[0]["tools"].as_array().unwrap().iter())
        .find(|t| t["name"] == "h7_context_fetch")
        .unwrap();
    let doc = offered["description"].as_str().unwrap();
    assert!(doc.contains(&format!("- git.diff: {DIFF_DOC}")), "{doc}");

    // The gate is asked once, by the H7 name, before anything runs.
    let asks: Vec<&EventBody> = (before.iter())
        .filter(|b| matches!(b, EventBody::ApprovalNeeded { .. }))
        .collect();
    assert_eq!(asks.len(), 1);
    assert!(
        matches!(asks[0], EventBody::ApprovalNeeded { tool, .. } if tool == "h7.context_fetch"),
        "{asks:?}"
    );
    assert!(
        port.told().is_empty(),
        "nothing runs before the gate answers"
    );

    engine
        .send(Input::Approval {
            request_id: "toolu_1".into(),
            approval: Approval::Allow,
            mode: None,
        })
        .await
        .unwrap();
    let rest = until(&mut events, |b| matches!(b, EventBody::TurnEnded { .. })).await;
    let result = rest.iter().find_map(|b| match b {
        EventBody::ToolResult {
            output, is_error, ..
        } => Some((output.clone(), *is_error)),
        _ => None,
    });
    let (output, is_error) = result.unwrap();
    assert!(!is_error, "{output}");
    assert!(output.contains("+fn pulled() {}"), "{output}");
    assert!(matches!(
        rest.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    let told = port.told();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].plugin, "git");
    assert!(
        !rest
            .iter()
            .any(|b| matches!(b, EventBody::ApprovalNeeded { .. })),
        "asked once: {rest:?}"
    );
}
