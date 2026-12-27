//! `h7_errors::Coded` for the API backend's errors.

use h7_errors::{Code, Coded};

use crate::engine::ApiError;
use crate::stream::StreamError;
use crate::transport::HttpError;

const INTERNAL: Code = Code::new("h7/internal");

fn typed(text: &'static str) -> Code {
    Code::parse(text).unwrap_or(INTERNAL)
}

impl Coded for HttpError {
    fn code(&self) -> Code {
        typed(HttpError::code(self))
    }

    fn next_step(&self) -> Option<String> {
        Some(match self.status() {
            Some(401 | 403) => "check the API key in the vault".to_owned(),
            _ if self.retryable() => "try again in a moment; H7 already retried".to_owned(),
            _ => "read the cause; it may be a bug in H7 (h7 bug --with-log)".to_owned(),
        })
    }
}

impl Coded for StreamError {
    fn code(&self) -> Code {
        typed(StreamError::code(self))
    }
}

impl Coded for ApiError {
    fn code(&self) -> Code {
        typed(ApiError::code(self))
    }
}
