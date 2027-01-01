#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use anthropic::ErrorType;
use anthropic::transport::mock::{InstantSleep, MockHttpClient};
use anthropic::transport::{Body, Bytes, TransportError, http};
use futures_util::StreamExt;
use h7_backend_api::engine::{
    ApiConfig, ApiEngine, ApiError, HISTORY_BUDGET, history_from_json, history_to_json,
    trim_history,
};
use h7_backend_api::transport::{ApiKey, ClientOptions, client_builder};
use h7_backend_api::{
    ApiBackend, ApiMessage, ApiTool, AssistantBlock, UserBlock, codes as api_codes,
};
use h7_backend_contract::{Backend, EventBody, TurnStatus, codes};
use h7_backend_runtime::rate::{Bucket, RateGate, RateKey};
use h7_backend_runtime::{Engine, Input, SessionEvent};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;

const MODEL: &str = "claude-opus-5-6";

/// A client on the mock that never sleeps (retries and timeouts are instant).
fn instant(mock: &MockHttpClient) -> anthropic::Client {
    let key = ApiKey::new("sk-engine-test".into());
    client_builder(&key, &ClientOptions::default())
        .http_client(mock.clone())
        .async_sleep(InstantSleep::new())
        .build()
        .unwrap()
}

/// A client on the mock with tokio's timer: a stalled answer waits (on the
/// paused clock, until the runtime has nothing else to do).
fn timed(mock: &MockHttpClient) -> anthropic::Client {
    let key = ApiKey::new("sk-engine-test".into());
    client_builder(&key, &ClientOptions::default())
        .http_client(mock.clone())
        .build()
        .unwrap()
}

fn start_event() -> Value {
    json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": MODEL, "content": [],
        "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 100, "output_tokens": 1}}})
}

fn end(stop: &str, output_tokens: u64) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": null}, "usage": {"output_tokens": output_tokens}}),
        json!({"type": "message_stop"}),
    ]
}

fn reply(text: &str, stop: &str) -> Vec<Value> {
    let mut events = vec![
        start_event(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(end(stop, 20));
    events
}

fn tool_call(id: &str, input: &str) -> Vec<Value> {
    let mut events = vec![
        start_event(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": id, "name": "read", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": input}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    events.extend(end("tool_use", 5));
    events
}

fn push(mock: &MockHttpClient, events: Vec<Value>) {
    mock.push_events(
        events
            .into_iter()
            .map(|e| (e["type"].as_str().unwrap().to_owned(), e)),
    );
}

/// An event stream that sends `events`, then nothing, never closing.
fn push_then_silence(mock: &MockHttpClient, events: Vec<Value>) {
    let text: String = events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect();
    let body = futures_util::stream::iter([Ok::<Bytes, TransportError>(Bytes::from(text))])
        .chain(futures_util::stream::pending());
    let response = http::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(body))
        .unwrap();
    mock.push_response(response);
}

fn sent_bodies(mock: &MockHttpClient) -> Vec<Value> {
    mock.requests().iter().map(|r| r.json()).collect()
}

fn config() -> ApiConfig {
    let backend = ApiBackend::new().unwrap();
    let mut c = ApiConfig::new(&backend, MODEL, "work");
    c.backoff = Duration::from_millis(5);
    c.tools = vec![ApiTool {
        name: "read".into(),
        description: "Read a file".into(),
        input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    }];
    c
}

fn spawn(
    client: anthropic::Client,
    history: Option<&Value>,
) -> (ApiEngine, Receiver<SessionEvent>) {
    let backend = ApiBackend::new().unwrap();
    ApiEngine::spawn(
        config(),
        backend.manifest(),
        client,
        Arc::new(RateGate::unlimited()),
        history,
    )
    .unwrap()
}

fn user(text: &str) -> Input {
    Input::User {
        text: text.into(),
        images: vec![],
    }
}

/// Bodies until the turn ends.
async fn turn(events: &mut Receiver<SessionEvent>) -> Vec<EventBody> {
    until(events, |b| matches!(b, EventBody::TurnEnded { .. })).await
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

/// Lets every other task run until it waits. On the paused clock the runtime
/// jumps to the earliest pending timer only when it is idle, and no real time
/// passes. An engine timer shorter than 60 s fires first, so callers check the
/// outcome after this call, not that every task is parked.
async fn until_idle() {
    tokio::time::sleep(Duration::from_secs(60)).await;
}

fn has_code(bodies: &[EventBody], wanted: &str) -> bool {
    bodies
        .iter()
        .any(|b| matches!(b, EventBody::Notice { code: Some(code), .. } if code == wanted))
}

#[tokio::test(start_paused = true)]
async fn a_turn_streams_text_and_ends_with_usage_and_cost() {
    let mock = MockHttpClient::new();
    push(&mock, reply("Hello", "end_turn"));
    push(&mock, reply("Again", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert_eq!(bodies[0], EventBody::TurnStarted);
    assert!(bodies.contains(&EventBody::TextDelta {
        text: "Hello".into()
    }));
    assert!(bodies.contains(&EventBody::Text {
        text: "Hello".into()
    }));
    match bodies.last().unwrap() {
        EventBody::TurnEnded {
            status,
            usage,
            cost_usd,
            context_window,
            context_tokens,
            ..
        } => {
            assert_eq!(*status, TurnStatus::Completed);
            assert_eq!((usage.input_tokens, usage.output_tokens), (100, 20));
            assert!(cost_usd.is_some());
            assert!(*context_window > 0);
            assert_eq!(*context_tokens, 100);
        }
        other => panic!("{other:?}"),
    }
    engine.send(user("more")).await.unwrap();
    turn(&mut events).await;
    let sent = sent_bodies(&mock);
    assert_eq!(sent[0]["model"], MODEL);
    let second = sent[1]["messages"].as_array().unwrap();
    assert_eq!(second.len(), 3, "user, assistant, user");
    assert_eq!(second[1]["role"], "assistant");
}

#[tokio::test(start_paused = true)]
async fn an_overloaded_api_is_retried_with_a_notice() {
    let mock = MockHttpClient::new();
    mock.push_api_error(529, ErrorType::Overloaded, "Overloaded");
    push(&mock, reply("ok", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(
        bodies.iter().any(
            |b| matches!(b, EventBody::Notice { code: None, text, .. } if text.contains("retrying"))
        ),
        "{bodies:?}"
    );
    assert!(matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_bad_request_fails_the_turn_with_a_code() {
    let mock = MockHttpClient::new();
    mock.push_api_error(400, ErrorType::InvalidRequest, "bad");
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(has_code(&bodies, api_codes::API_HTTP), "{bodies:?}");
    assert!(matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Failed,
            ..
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_stream_that_goes_silent_fails_the_turn_with_a_stall_notice() {
    let mock = MockHttpClient::new();
    let mut half = reply("Hal", "end_turn");
    half.truncate(3); // message_start, block start, one text delta; then silence
    push_then_silence(&mock, half);
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(
        has_code(&bodies, h7_backend_runtime::codes::STALLED),
        "{bodies:?}"
    );
    assert!(matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Failed,
            ..
        })
    ));
    assert_eq!(
        mock.requests().len(),
        1,
        "text was already shown: not retried"
    );
}

#[tokio::test(start_paused = true)]
async fn silence_before_anything_was_shown_is_retried() {
    let mock = MockHttpClient::new();
    push_then_silence(&mock, vec![start_event()]);
    push(&mock, reply("ok", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(
        matches!(
            bodies.last(),
            Some(EventBody::TurnEnded {
                status: TurnStatus::Completed,
                ..
            })
        ),
        "{bodies:?}"
    );
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_tool_call_waits_for_its_result_and_sends_it_back() {
    let mock = MockHttpClient::new();
    push(&mock, tool_call("toolu_1", "{\"path\": \"a.rs\"}"));
    push(&mock, reply("done", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("read a.rs")).await.unwrap();
    let before = until(&mut events, |b| matches!(b, EventBody::ToolCall { .. })).await;
    assert!(before.iter().any(|b| matches!(b, EventBody::ToolCall { id, input, .. } if id == "toolu_1" && input == &json!({"path": "a.rs"}))));
    until_idle().await;
    assert_eq!(mock.requests().len(), 1, "waits for the result");
    let wrong = engine
        .send(Input::ToolResult {
            id: "toolu_9".into(),
            output: String::new(),
            is_error: false,
        })
        .await;
    assert!(wrong.is_err());
    engine
        .send(Input::ToolResult {
            id: "toolu_1".into(),
            output: "fn main() {}".into(),
            is_error: false,
        })
        .await
        .unwrap();
    let rest = turn(&mut events).await;
    assert!(matches!(
        rest.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    let sent = sent_bodies(&mock);
    let last = sent[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"][0]["type"], "tool_result");
    assert_eq!(last["content"][0]["tool_use_id"], "toolu_1");
}

#[tokio::test(start_paused = true)]
async fn an_invalid_tool_input_is_answered_with_an_error_at_once() {
    let mock = MockHttpClient::new();
    push(&mock, tool_call("toolu_1", "{\"file\": 3}"));
    push(&mock, reply("sorry", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("read")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(has_code(&bodies, api_codes::API_TOOL_INPUT), "{bodies:?}");
    let sent = sent_bodies(&mock);
    let last = sent[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["content"][0]["is_error"], true);
}

#[tokio::test(start_paused = true)]
async fn a_paused_turn_is_continued_with_its_server_tool_blocks() {
    let mock = MockHttpClient::new();
    let mut paused = vec![
        start_event(),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"rust\"}"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    paused.extend(end("pause_turn", 3));
    push(&mock, paused);
    push(&mock, reply("found", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("search")).await.unwrap();
    turn(&mut events).await;
    let sent = sent_bodies(&mock);
    assert_eq!(sent.len(), 2, "pause_turn sends the conversation again");
    let kept = &sent[1]["messages"][1]["content"][0];
    assert_eq!(kept["type"], "server_tool_use");
    assert_eq!(kept["id"], "srvtoolu_1");
}

#[tokio::test(start_paused = true)]
async fn a_refusal_stops_the_turn_with_a_warning() {
    let mock = MockHttpClient::new();
    push(&mock, reply("", "refusal"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(has_code(&bodies, codes::TURN_STOPPED));
}

#[tokio::test(start_paused = true)]
async fn interrupt_ends_a_waiting_turn() {
    let mock = MockHttpClient::new();
    mock.push_stall();
    // The idle timeout is a paused-clock timer: it fires only when the
    // runtime is idle, and the interrupt wakes the engine before that.
    let (engine, mut events) = spawn(timed(&mock), None);
    engine.send(user("long")).await.unwrap();
    until(&mut events, |b| matches!(b, EventBody::TurnStarted)).await;
    engine.send(Input::Interrupt).await.unwrap();
    let bodies = turn(&mut events).await;
    assert!(matches!(
        bodies.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Interrupted,
            ..
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn stop_returns_the_conversation_and_a_new_engine_continues_it() {
    let mock = MockHttpClient::new();
    push(&mock, reply("first", "end_turn"));
    let (engine, mut events) = spawn(instant(&mock), None);
    engine.send(user("hi")).await.unwrap();
    turn(&mut events).await;
    let end = Box::new(engine).stop(Duration::from_secs(1)).await;
    let history = end.engine_state.expect("the conversation");
    assert_eq!(history_from_json(&history).unwrap().len(), 2);
    let again = MockHttpClient::new();
    push(&again, reply("second", "end_turn"));
    let (engine, mut events) = spawn(instant(&again), Some(&history));
    engine.send(user("again")).await.unwrap();
    turn(&mut events).await;
    assert_eq!(
        sent_bodies(&again)[0]["messages"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn history_round_trips_every_kept_block() {
    let messages = vec![
        ApiMessage::User(vec![
            UserBlock::Text("hi".into()),
            UserBlock::Image {
                media_type: "image/png".into(),
                data: "AA==".into(),
            },
        ]),
        ApiMessage::Assistant(vec![
            AssistantBlock::Thinking {
                thinking: "t".into(),
                signature: "s".into(),
            },
            AssistantBlock::RedactedThinking { data: "enc".into() },
            AssistantBlock::Raw(
                json!({"type": "server_tool_use", "id": "srv_1", "name": "web_search", "input": {}}),
            ),
            AssistantBlock::ToolUse {
                id: "t1".into(),
                name: "read".into(),
                input: json!({"path": "a"}),
            },
        ]),
        ApiMessage::User(vec![UserBlock::ToolResult {
            tool_use_id: "t1".into(),
            content: "x".into(),
            is_error: false,
        }]),
    ];
    assert_eq!(
        history_from_json(&history_to_json(&messages)).unwrap(),
        messages
    );
}

#[test]
fn a_long_conversation_is_trimmed_to_its_budget_by_whole_exchanges() {
    let big = "y".repeat(200_000);
    let mut messages = Vec::new();
    for n in 0..10 {
        messages.push(ApiMessage::User(vec![UserBlock::Text(format!("q{n}"))]));
        messages.push(ApiMessage::Assistant(vec![AssistantBlock::ToolUse {
            id: format!("t{n}"),
            name: "read".into(),
            input: json!({}),
        }]));
        messages.push(ApiMessage::User(vec![UserBlock::ToolResult {
            tool_use_id: format!("t{n}"),
            content: big.clone(),
            is_error: false,
        }]));
        messages.push(ApiMessage::Assistant(vec![AssistantBlock::Text(format!(
            "a{n}"
        ))]));
    }
    let (kept, trimmed) = trim_history(&messages, HISTORY_BUDGET);
    assert!(trimmed);
    assert!(serde_json::to_vec(&history_to_json(&kept)).unwrap().len() <= HISTORY_BUDGET);
    assert!(
        matches!(&kept[0], ApiMessage::User(blocks) if matches!(&blocks[0], UserBlock::Text(t) if t.starts_with('q'))),
        "starts at a plain user message"
    );
    assert_eq!(kept.last(), messages.last(), "the latest exchange stays");
    let (same, untouched) = trim_history(&messages[..4], HISTORY_BUDGET);
    assert!(!untouched);
    assert_eq!(same, messages[..4]);
}

#[test]
fn images_go_before_any_exchange_does() {
    let image = UserBlock::Image {
        media_type: "image/png".into(),
        data: "A".repeat(900_000),
    };
    let messages = vec![
        ApiMessage::User(vec![image, UserBlock::Text("what is this".into())]),
        ApiMessage::Assistant(vec![AssistantBlock::Text("a cat".into())]),
    ];
    let (kept, trimmed) = trim_history(&messages, HISTORY_BUDGET);
    assert!(trimmed);
    assert_eq!(kept.len(), 2, "the exchange stays, the image is replaced");
    assert!(
        matches!(&kept[0], ApiMessage::User(blocks) if blocks.iter().all(|b| !matches!(b, UserBlock::Image { .. })))
    );
}

#[tokio::test(start_paused = true)]
async fn an_unknown_model_refuses_to_start() {
    let backend = ApiBackend::new().unwrap();
    let mut c = config();
    c.model = "no-such-model".into();
    let err = ApiEngine::spawn(
        c,
        backend.manifest(),
        instant(&MockHttpClient::new()),
        Arc::new(RateGate::unlimited()),
        None,
    )
    .err()
    .unwrap();
    assert!(matches!(err, ApiError::UnknownModel(_)));
    assert_eq!(err.code(), codes::MANIFEST);
}

// The gate waits on governor's own timer (real time, see
// `h7_backend_runtime::rate`), which the paused clock cannot advance. So this
// test uses a bucket that refills once a minute and checks the outcome
// instead of the time: the second request waits in the gate and is not sent,
// and an interrupt ends the waiting turn. The gate's own rules are in
// `runtime/tests/rate.rs`.
#[tokio::test(start_paused = true)]
async fn an_interrupt_ends_a_turn_that_waits_in_the_rate_gate() {
    let key = RateKey::new("work", MODEL);
    let gate = Arc::new(
        RateGate::new([(
            key.clone(),
            Bucket {
                per_minute: 1,
                burst: 1,
            },
        )])
        .unwrap(),
    );
    let backend = ApiBackend::new().unwrap();
    let mock = MockHttpClient::new();
    push(&mock, reply("a", "end_turn"));
    push(&mock, reply("b", "end_turn"));
    let (engine, mut events) = ApiEngine::spawn(
        config(),
        backend.manifest(),
        instant(&mock),
        Arc::clone(&gate),
        None,
    )
    .unwrap();
    engine.send(user("one")).await.unwrap();
    let first = turn(&mut events).await;
    assert!(matches!(
        first.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Completed,
            ..
        })
    ));
    engine.send(user("two")).await.unwrap();
    until(&mut events, |b| matches!(b, EventBody::TurnStarted)).await;
    until_idle().await;
    assert_eq!(
        gate.waiting(&key),
        1,
        "the second request waits in the gate"
    );
    assert_eq!(mock.requests().len(), 1, "the second request is not sent");
    engine.send(Input::Interrupt).await.unwrap();
    let second = turn(&mut events).await;
    assert!(matches!(
        second.last(),
        Some(EventBody::TurnEnded {
            status: TurnStatus::Interrupted,
            ..
        })
    ));
    assert_eq!(
        mock.requests().len(),
        1,
        "an interrupted wait sends nothing"
    );
}
