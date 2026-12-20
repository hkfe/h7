//! The values H7 hands a driver: the user's answer to an approval, and
//! the images sent with a message.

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
