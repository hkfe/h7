//! The values H7 hands a driver: the user's answer to an approval, the
//! images sent with a message, and a plugin's one-off question.

use serde_json::Value;

/// How the user answered an approval.
#[derive(Debug, Clone, PartialEq)]
pub enum Approval {
    /// Run the tool with the input the agent asked about.
    Allow,
    /// Run the tool with this input instead.
    AllowEdited(Value),
    /// Do not run it; the agent sees the reason (if its CLI passes one on).
    Deny(String),
}

/// An image sent with a message: its media type and its bytes, base64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub media_type: String,
    pub data: String,
}

/// A one-off question a plugin asks a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// A model name or alias: `haiku`, `sonnet`, ...
    pub model: String,
    pub prompt: String,
    /// About how long the answer may be; a CLI with no such limit cuts a
    /// longer answer (at about four characters a token).
    pub max_tokens: u32,
}
