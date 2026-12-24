//! Why a link could not be opened, as the page is told.

use std::fmt;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// No server runs, and none was to be started.
    NothingListens,
    /// The server speaks no protocol this app does.
    ProtocolMismatch,
    /// What answered does not know the home's key.
    NotOurs,
    /// The pipe belongs to an administrator or another user.
    Denied,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenError {
    pub kind: Kind,
    pub message: String,
}

impl OpenError {
    pub fn new(kind: Kind, message: impl Into<String>) -> OpenError {
        OpenError {
            kind,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> OpenError {
        OpenError::new(Kind::Failed, message)
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpenError {}
