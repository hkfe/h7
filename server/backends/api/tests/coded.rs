#![allow(clippy::unwrap_used, clippy::expect_used)]

use anthropic::ErrorType;
use anthropic::transport::mock::{InstantSleep, MockHttpClient};
use anthropic::types::messages::{MessageCreateParams, MessageParam};
use h7_backend_api::codes;
use h7_backend_api::engine::ApiError;
use h7_backend_api::stream::StreamError;
use h7_backend_api::transport::{ApiKey, ClientOptions, HttpError, client_builder, open_stream};
use h7_errors::{Code, Coded, Registry};

#[test]
fn api_errors_are_coded_and_registered() {
    let registry = Registry::builtin();
    let stream = StreamError::Order { event: "x".into() };
    assert_eq!(
        Coded::code(&stream).as_str(),
        h7_backend_contract::codes::TURN_FAILED
    );
    let unknown = ApiError::UnknownModel("m".into());
    assert_eq!(
        Coded::code(&unknown).as_str(),
        h7_backend_contract::codes::MANIFEST
    );
    for code in codes::ALL {
        assert!(registry.by_text(code).is_some(), "{code}");
    }
}

#[test]
fn every_api_code_parses_so_none_falls_back_to_internal() {
    for code in codes::ALL {
        assert!(Code::parse(code).is_ok(), "{code}");
    }
}

/// The error the SDK's mock gives for an error answer with `status`.
async fn answered(status: u16, kind: ErrorType) -> HttpError {
    let mock = MockHttpClient::new();
    mock.push_api_error(status, kind, "no");
    let client = client_builder(
        &ApiKey::new("sk-test-coded".into()),
        &ClientOptions::default(),
    )
    .http_client(mock.clone())
    .async_sleep(InstantSleep::new())
    .build()
    .unwrap();
    let params = MessageCreateParams::new("claude-opus-5-6", [MessageParam::user("hi")], 1024);
    open_stream(&client, params).await.err().unwrap()
}

#[tokio::test]
async fn an_http_error_names_a_next_step_for_its_answer() {
    let refused = answered(401, ErrorType::Authentication).await;
    assert_eq!(Coded::code(&refused).as_str(), codes::API_HTTP);
    assert_eq!(
        Coded::next_step(&refused).as_deref(),
        Some("check the API key in the vault")
    );
    let overloaded = answered(529, ErrorType::Overloaded).await;
    assert_eq!(
        Coded::next_step(&overloaded).as_deref(),
        Some("try again in a moment; H7 already retried")
    );
    let bad = answered(400, ErrorType::InvalidRequest).await;
    assert_eq!(
        Coded::next_step(&bad).as_deref(),
        Some("read the cause; it may be a bug in H7 (h7 bug --with-log)")
    );
}
