//! The Messages API through the official SDK: a client with the vault's
//! key, an idle timeout and no SDK retries (the engine retries with a
//! notice per wait), one streamed request, and its failures classified.

use std::pin::Pin;
use std::time::Duration;

use anthropic::types::messages::{MessageCreateParams, MessageStreamEvent};
use anthropic::{CallError, ErrorEvent, StreamError};
use futures_util::{Stream, StreamExt};
use h7_warden::{SecretName, SecretSink, Vault, VaultError};
use zeroize::Zeroizing;

use crate::codes;

/// An API key, wiped from memory when dropped. Never printed.
pub struct ApiKey(Zeroizing<String>);

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

/// Receives the key from `Vault::inject` without it passing through any
/// other type.
struct KeySink(Option<ApiKey>);

impl SecretSink for KeySink {
    fn put_secret(&mut self, _key: &str, value: &str) {
        self.0 = Some(ApiKey::new(value.to_owned()));
    }
}

impl ApiKey {
    /// Wraps `value`; it is wiped when the key is dropped.
    pub fn new(value: String) -> ApiKey {
        ApiKey(Zeroizing::new(value))
    }

    /// The key named `name` in the vault (spec 8: secrets live in the vault).
    pub fn from_vault(vault: &Vault, name: &SecretName) -> Result<ApiKey, VaultError> {
        let mut sink = KeySink(None);
        vault.inject(&[("x-api-key", name)], &mut sink)?;
        sink.0
            .ok_or_else(|| VaultError::Missing(name.as_str().to_owned()))
    }

    /// Whether this is the key `value`, for tests and checks; the key itself
    /// has no getter outside this module. The comparison is not
    /// constant-time: never use it to authenticate anyone.
    pub fn is(&self, value: &str) -> bool {
        self.0.as_str() == value
    }
}

/// Where and how the client talks to the API.
#[derive(Clone, Debug)]
pub struct ClientOptions {
    /// `None`: the SDK's default (`https://api.anthropic.com`).
    pub base_url: Option<String>,
    /// The longest wait for more of a streamed reply.
    pub idle: Duration,
}

impl Default for ClientOptions {
    fn default() -> ClientOptions {
        ClientOptions {
            base_url: None,
            idle: Duration::from_secs(120),
        }
    }
}

/// The SDK client's builder: the key, the idle timeout, no SDK retries.
pub fn client_builder(key: &ApiKey, options: &ClientOptions) -> anthropic::ClientBuilder {
    let mut builder = anthropic::Client::builder()
        .api_key(key.0.as_str())
        .max_retries(0)
        .read_timeout(options.idle);
    if let Some(base) = &options.base_url {
        builder = builder.base_url(base.as_str());
    }
    builder
}

/// The SDK client for `key` and `options`.
pub fn client(key: &ApiKey, options: &ClientOptions) -> Result<anthropic::Client, HttpError> {
    client_builder(key, options)
        .build()
        .map_err(HttpError::Build)
}

/// A failed API request or reply stream, classified with the SDK's own
/// reading of it.
#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("could not set up the API client")]
    Build(#[source] anthropic::ConfigError),
    #[error("the API request failed")]
    Call(#[source] CallError),
    #[error("the API reply stream failed")]
    Stream(#[source] StreamError),
}

impl HttpError {
    /// The SDK's `is_retryable`: connection failures, timeouts, 408, 409,
    /// 429, 5xx and 529, and `x-should-retry`.
    pub fn retryable(&self) -> bool {
        match self {
            HttpError::Build(_) => false,
            HttpError::Call(e) => e.is_retryable(),
            HttpError::Stream(e) => e.is_retryable(),
        }
    }

    /// The SDK's reading of `retry-after-ms` / `retry-after`.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            HttpError::Build(_) => None,
            HttpError::Call(CallError::Api(e)) => e.retry_after(),
            HttpError::Call(e) => e
                .downcast_ref::<ErrorEvent>()
                .and_then(ErrorEvent::retry_after),
            HttpError::Stream(StreamError::Event(e)) => e.retry_after(),
            HttpError::Stream(e) => e
                .downcast_ref::<ErrorEvent>()
                .and_then(ErrorEvent::retry_after),
        }
    }

    /// The idle timeout (or the request timeout) fired.
    pub fn timed_out(&self) -> bool {
        match self {
            HttpError::Build(_) => false,
            HttpError::Call(e) => e.is_timeout(),
            HttpError::Stream(e) => e.is_timeout(),
        }
    }

    /// The HTTP status of an error answer. `None` for anything that is not
    /// an HTTP error answer, including an error event inside a stream (an
    /// `overloaded_error` mid-stream has no status): do not read `None` as
    /// "not the API's fault"; use [`HttpError::retryable`] to decide.
    pub fn status(&self) -> Option<u16> {
        match self {
            HttpError::Call(e) => e.status().map(|s| s.as_u16()),
            _ => None,
        }
    }

    /// Always [`codes::API_HTTP`], as the plan's interface says. A
    /// [`HttpError::Build`] (a bad base URL) is a setup mistake rather than
    /// an HTTP failure, but it has the same next step (check the API
    /// settings), so it shares the code.
    pub fn code(&self) -> &'static str {
        codes::API_HTTP
    }
}

/// The typed events of one streamed reply.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<MessageStreamEvent, HttpError>> + Send>>;

/// Sends `params` as a streamed request; the stream ends after
/// `message_stop` or with an `Err` item (an error event, a lost connection,
/// the idle timeout).
pub async fn open_stream(
    client: &anthropic::Client,
    params: MessageCreateParams,
) -> Result<EventStream, HttpError> {
    let stream = client
        .messages()
        .create_stream(params)
        .await
        .map_err(HttpError::Call)?;
    Ok(Box::pin(stream.map(|item| item.map_err(HttpError::Stream))))
}
