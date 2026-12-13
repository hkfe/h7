//! JSON-RPC 2.0 envelope types and error codes.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC: &str = "2.0";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Message {
    Request(Request),
    Response(Response),
    Notification(Notification),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    #[serde(rename = "result")]
    Ok(Value),
    #[serde(rename = "error")]
    Err(RpcError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

pub mod code {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const NOT_INITIALIZED: i32 = -32000;
    pub const VERSION_MISMATCH: i32 = -32001;
    pub const SESSION_NOT_FOUND: i32 = -32002;
    pub const BACKEND_FAILED: i32 = -32003;
    pub const UNKNOWN_BACKEND: i32 = -32004;
    /// `session.approve` for an approval that is unknown or already answered.
    pub const APPROVAL_NOT_PENDING: i32 = -32005;
    /// `session.create` while the server is shutting down.
    pub const SHUTTING_DOWN: i32 = -32006;
    /// `command.run` of a name no plugin holds.
    pub const UNKNOWN_COMMAND: i32 = -32007;
    /// `plugin.reload`/`enable`/`disable` of an unknown name.
    pub const PLUGIN_NOT_FOUND: i32 = -32008;
    /// A command raised or overran; a reload or enable failed to load.
    pub const PLUGIN_FAILED: i32 = -32009;
    /// `config.get`/`config.set` of an unknown key or a value of the wrong type.
    pub const INVALID_SETTING: i32 = -32010;
    /// `plugin.approve` whose permissions differ from the plugin's `plugin.toml` now.
    pub const APPROVAL_STALE: i32 = -32011;
    /// `plugin.reload` without `force` of a plugin with running tasks or in-flight calls;
    /// `data.tasks` names them.
    pub const PLUGIN_BUSY: i32 = -32012;
    /// `ui.event` for a panel that does not exist or is another window's overlay.
    pub const UI_PANEL_NOT_FOUND: i32 = -32020;
    /// `session.send`: a plugin's pre-send hook refused the message; `data` is `MessageRefused`.
    pub const MESSAGE_REFUSED: i32 = -32030;
    /// `plugin.dev`: the folder is not a plugin (no `init.luau`, bad name, or a name an installed plugin holds).
    pub const PLUGIN_DEV_INVALID: i32 = -32031;
    /// `session.resume`: the session's backend is not available in this server.
    pub const NOT_RESUMABLE: i32 = -32032;
    /// AgentTunnel: the message was refused (hop limit, accept policy, a denied hold).
    pub const TUNNEL_REFUSED: i32 = -32033;
    /// AgentTunnel: an ask or wait whose target already waits on the caller.
    pub const TUNNEL_DEADLOCK: i32 = -32034;
    /// AgentTunnel: a rate, size or inbox limit.
    pub const TUNNEL_LIMIT: i32 = -32035;
}

impl Request {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

impl Response {
    pub fn ok(id: u64, value: Value) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            id,
            outcome: Outcome::Ok(value),
        }
    }

    pub fn err(id: u64, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            id,
            outcome: Outcome::Err(error),
        }
    }
}

impl Notification {
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC.to_string(),
            method: method.into(),
            params,
        }
    }
}

impl RpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn round_trip(msg: Message) -> Message {
        let text = serde_json::to_string(&msg).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn plugin_codes_are_distinct() {
        use code::*;
        assert_eq!(
            (UNKNOWN_COMMAND, PLUGIN_NOT_FOUND, PLUGIN_FAILED),
            (-32007, -32008, -32009)
        );
        let all = [
            PARSE_ERROR,
            INVALID_REQUEST,
            METHOD_NOT_FOUND,
            INVALID_PARAMS,
            INTERNAL_ERROR,
            NOT_INITIALIZED,
            VERSION_MISMATCH,
            SESSION_NOT_FOUND,
            BACKEND_FAILED,
            UNKNOWN_BACKEND,
            APPROVAL_NOT_PENDING,
            SHUTTING_DOWN,
            UNKNOWN_COMMAND,
            PLUGIN_NOT_FOUND,
            PLUGIN_FAILED,
            INVALID_SETTING,
            APPROVAL_STALE,
            UI_PANEL_NOT_FOUND,
            MESSAGE_REFUSED,
            PLUGIN_DEV_INVALID,
            NOT_RESUMABLE,
            TUNNEL_REFUSED,
            TUNNEL_DEADLOCK,
            TUNNEL_LIMIT,
            PLUGIN_BUSY,
        ];
        assert_eq!(
            (NOT_RESUMABLE, TUNNEL_REFUSED, TUNNEL_DEADLOCK, TUNNEL_LIMIT),
            (-32032, -32033, -32034, -32035)
        );
        assert_eq!(PLUGIN_BUSY, -32012);
        let unique: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }

    #[test]
    fn request_round_trips() {
        let msg = Message::Request(Request::new(1, "x", json!({"k": 1})));
        assert!(matches!(round_trip(msg.clone()), Message::Request(_)));
        assert_eq!(round_trip(msg.clone()), msg);
    }

    #[test]
    fn ok_response_round_trips() {
        let msg = Message::Response(Response::ok(2, json!([1, 2])));
        assert!(matches!(round_trip(msg.clone()), Message::Response(_)));
        assert_eq!(round_trip(msg.clone()), msg);
    }

    #[test]
    fn error_response_round_trips() {
        let err = RpcError {
            code: code::INVALID_PARAMS,
            message: "bad".into(),
            data: Some(json!({"why": "because"})),
        };
        let msg = Message::Response(Response::err(3, err));
        assert!(matches!(round_trip(msg.clone()), Message::Response(_)));
        assert_eq!(round_trip(msg.clone()), msg);
    }

    #[test]
    fn notification_round_trips() {
        let msg = Message::Notification(Notification::new("n", json!({"a": true})));
        assert!(matches!(round_trip(msg.clone()), Message::Notification(_)));
        assert_eq!(round_trip(msg.clone()), msg);
    }

    #[test]
    fn ok_response_exact_json() {
        let text = serde_json::to_string(&Response::ok(7, json!({"a": 1}))).unwrap();
        assert_eq!(text, r#"{"jsonrpc":"2.0","id":7,"result":{"a":1}}"#);
    }

    #[test]
    fn error_without_data_omits_data() {
        let text = serde_json::to_string(&Response::err(1, RpcError::new(-1, "m"))).unwrap();
        assert_eq!(
            text,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"m"}}"#
        );
    }

    #[test]
    fn missing_params_on_notification_is_null() {
        let msg: Message = serde_json::from_str(r#"{"jsonrpc":"2.0","method":"x"}"#).unwrap();
        match msg {
            Message::Notification(n) => assert_eq!(n.params, Value::Null),
            other => panic!("expected notification, got {other:?}"),
        }
    }

    #[test]
    fn id_and_method_is_request() {
        let msg: Message =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":1,"method":"x"}"#).unwrap();
        assert!(matches!(msg, Message::Request(_)));
    }

    #[test]
    fn non_integer_id_is_not_any_message() {
        for text in [
            r#"{"jsonrpc":"2.0","id":"abc","method":"x"}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"x"}"#,
        ] {
            assert!(serde_json::from_str::<Message>(text).is_err(), "{text}");
        }
    }
}
