#![allow(clippy::unwrap_used, clippy::expect_used)]

use anthropic::ErrorType;
use anthropic::transport::mock::{InstantSleep, MockHttpClient};
use anthropic::transport::{Body, Bytes, TransportError, http};
use anthropic::types::messages::{Message, MessageCreateParams, MessageParam, MessageStreamEvent};
use futures_util::StreamExt;
use h7_backend_api::codes;
use h7_backend_api::transport::{
    ApiKey, ClientOptions, HttpError, client, client_builder, open_stream,
};
use h7_warden::{SecretName, SecretValue, Vault, VaultError};
use std::time::Duration;

fn key() -> ApiKey {
    ApiKey::new("sk-test-transport".into())
}

fn on(mock: &MockHttpClient) -> anthropic::Client {
    client_builder(&key(), &ClientOptions::default())
        .http_client(mock.clone())
        .async_sleep(InstantSleep::new())
        .build()
        .unwrap()
}

fn params() -> MessageCreateParams {
    MessageCreateParams::new("claude-opus-5-6", [MessageParam::user("hi")], 1024)
}

#[tokio::test]
async fn a_request_streams_typed_events_and_carries_the_key() {
    let mock = MockHttpClient::new();
    mock.push_message_stream(Message::mock("Hi there"));
    let mut stream = open_stream(&on(&mock), params()).await.unwrap();
    let mut kinds = Vec::new();
    while let Some(event) = stream.next().await {
        kinds.push(event.unwrap().kind().to_owned());
    }
    assert_eq!(kinds.first().map(String::as_str), Some("message_start"));
    assert_eq!(kinds.last().map(String::as_str), Some("message_stop"));
    let sent = mock.last_request();
    assert_eq!(sent.json()["stream"], true);
    assert_eq!(sent.json()["model"], "claude-opus-5-6");
    let carried = [sent.header("x-api-key"), sent.header("authorization")];
    assert!(
        carried
            .iter()
            .flatten()
            .any(|v| v.contains("sk-test-transport")),
        "the key is a header"
    );
    assert!(sent.header("anthropic-version").is_some());
}

#[tokio::test]
async fn an_overloaded_answer_is_retryable_and_the_sdk_leaves_the_retry_to_h7() {
    let mock = MockHttpClient::new();
    mock.push_api_error(529, ErrorType::Overloaded, "Overloaded");
    let err = open_stream(&on(&mock), params()).await.err().unwrap();
    assert!(matches!(err, HttpError::Call(_)));
    assert!(err.retryable());
    assert_eq!(err.status(), Some(529));
    assert_eq!(err.code(), codes::API_HTTP);
    assert_eq!(
        mock.requests().len(),
        1,
        "max_retries(0): the engine retries, with a notice per wait"
    );
}

#[tokio::test]
async fn retry_after_is_read_from_the_answer() {
    let mock = MockHttpClient::new();
    let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#;
    let response = http::Response::builder()
        .status(429)
        .header("retry-after", "3")
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    mock.push_response(response);
    let err = open_stream(&on(&mock), params()).await.err().unwrap();
    assert!(err.retryable());
    assert_eq!(err.retry_after(), Some(Duration::from_secs(3)));
}

#[tokio::test]
async fn a_bad_request_is_not_retryable() {
    let mock = MockHttpClient::new();
    mock.push_api_error(400, ErrorType::InvalidRequest, "bad");
    let err = open_stream(&on(&mock), params()).await.err().unwrap();
    assert!(!err.retryable());
    assert_eq!(err.status(), Some(400));
}

#[tokio::test]
async fn a_stream_that_stops_sending_times_out_as_an_error_item() {
    let mock = MockHttpClient::new();
    let start = r#"{"type":"message_start","message":{"id":"m","type":"message","role":"assistant","model":"claude-opus-5-6","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":1}}}"#;
    let chunk = Bytes::from(format!("event: message_start\ndata: {start}\n\n"));
    let body = futures_util::stream::iter([Ok::<Bytes, TransportError>(chunk)])
        .chain(futures_util::stream::pending());
    let response = http::Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(body))
        .unwrap();
    mock.push_response(response);
    // InstantSleep makes the idle timeout fire as soon as no data is ready.
    let mut stream = open_stream(&on(&mock), params()).await.unwrap();
    assert!(matches!(
        stream.next().await,
        Some(Ok(MessageStreamEvent::MessageStart(_)))
    ));
    let err = stream.next().await.unwrap().err().unwrap();
    assert!(matches!(err, HttpError::Stream(_)));
    assert!(err.timed_out(), "{err:?}");
}

#[test]
fn the_key_never_prints_and_comes_from_the_vault() {
    assert_eq!(format!("{:?}", key()), "ApiKey(..)");
    let built = client(&key(), &ClientOptions::default()).unwrap();
    assert!(
        !format!("{built:?}").contains("sk-test-transport"),
        "the SDK client holds the key and redacts it"
    );
    let mut vault = Vault::new();
    vault.insert(
        SecretName::new("ANTHROPIC").unwrap(),
        SecretValue::new("sk-from-vault".into()),
    );
    assert!(
        ApiKey::from_vault(&vault, &SecretName::new("ANTHROPIC").unwrap())
            .unwrap()
            .is("sk-from-vault")
    );
    let missing = ApiKey::from_vault(&vault, &SecretName::new("OTHER").unwrap())
        .err()
        .unwrap();
    assert_eq!(missing, VaultError::Missing("OTHER".into()));
}

#[test]
fn the_api_codes_are_registered() {
    let registry = h7_errors::Registry::builtin();
    for code in codes::ALL {
        let spec = registry
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in h7_errors::BUILTIN"));
        assert!(!spec.next.is_empty(), "{code}");
    }
}

/// Counts the text codes and the typed codes written in a `codes.rs`, so a
/// new constant left out of `ALL` or `typed` fails a test.
fn count_codes(src: &str) -> (usize, usize) {
    let text = src
        .lines()
        .filter(|l| l.starts_with("pub const ") && l.contains(": &str = \"h7/"))
        .count();
    let typed = src
        .lines()
        .filter(|l| l.trim_start().starts_with("pub const ") && l.contains(": Code = Code::new("))
        .count();
    (text, typed)
}

#[test]
fn every_written_api_code_is_in_all_and_typed() {
    let (text, typed) = count_codes(include_str!("../src/codes.rs"));
    assert_eq!(text, codes::ALL.len());
    assert_eq!(typed, codes::typed::ALL.len());
    assert_eq!(codes::typed::ALL.map(|c| c.as_str()), codes::ALL);
}
