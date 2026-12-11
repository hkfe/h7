//! Method names, params and result types.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::event::{AgentEvent, SessionState};

pub mod method {
    pub const HELLO: &str = "hello";
    pub const SERVER_STATUS: &str = "server.status";
    pub const SERVER_SHUTDOWN: &str = "server.shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const SESSION_SUBSCRIBE: &str = "session.subscribe";
    pub const SESSION_SEND: &str = "session.send";
    pub const SESSION_INTERRUPT: &str = "session.interrupt";
    pub const SESSION_CLOSE: &str = "session.close";
    // server -> client notifications
    pub const SESSION_EVENT: &str = "session.event";
    pub const SESSION_STATE: &str = "session.state";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Cli,
    Plugin,
    Remote,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
    pub kind: ClientKind,
    pub pid: u32,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol_version: u32,
    pub client: ClientInfo,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol_version: u32,
    pub server_version: String,
    pub client_id: u64,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerStatusResult {
    pub server_version: String,
    pub protocol_version: u32,
    pub pid: u32,
    pub uptime_ms: u64,
    pub clients: u32,
    pub sessions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateParams {
    pub backend: String,
    pub cwd: PathBuf,
    pub prompt: Option<String>,
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreateResult {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub backend: String,
    pub cwd: PathBuf,
    pub state: SessionState,
    pub created_at_ms: u64,
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionListResult {
    pub sessions: Vec<SessionInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSubscribeParams {
    pub session_id: String,
    pub from_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSubscribeResult {
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSendParams {
    pub session_id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionIdParams {
    pub session_id: String,
}

/// Result of send, interrupt, close and shutdown.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEventParams {
    pub session_id: String,
    pub seq: u64,
    pub event: AgentEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStateParams {
    pub session_id: String,
    pub state: SessionState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_params_round_trip() {
        let params = HelloParams {
            protocol_version: crate::PROTOCOL_VERSION,
            client: ClientInfo {
                name: "h7".into(),
                version: "0.1.0".into(),
                kind: ClientKind::Cli,
                pid: 42,
                cwd: PathBuf::from("work"),
            },
            capabilities: vec!["a".into()],
        };
        let text = serde_json::to_string(&params).unwrap();
        let back: HelloParams = serde_json::from_str(&text).unwrap();
        assert_eq!(back, params);
    }

    #[test]
    fn client_kind_is_snake_case() {
        assert_eq!(serde_json::to_string(&ClientKind::Cli).unwrap(), r#""cli""#);
    }

    #[test]
    fn empty_is_an_object() {
        assert_eq!(serde_json::to_string(&Empty {}).unwrap(), "{}");
    }
}
