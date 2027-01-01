//! JSON-RPC lines: reading one, writing replies.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A request id, echoed unchanged in the reply.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcId {
    Num(i64),
    Str(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RpcMessage {
    Request {
        id: RpcId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: RpcId,
        result: Result<Value, RpcError>,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

/// A reply to one of H7's own requests, as the backend sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcResponse {
    pub id: RpcId,
    pub result: Result<Value, RpcError>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcParseError {
    #[error("the line is not JSON")]
    NotJson,
    #[error("the line is not a JSON-RPC message")]
    Shape,
}

/// The code given to an error reply whose `error` has no integer `code`.
const INTERNAL_ERROR: i64 = -32603;

/// One line as a JSON-RPC message. `jsonrpc` may be left out (some peers do).
///
/// A reply must carry `result` or `error`. An `error` that is not a
/// well-formed error object still answers its request (code -32603 unless
/// it has an integer `code`), so no reply disappears. Refused as
/// [`RpcParseError::Shape`]: a `method` that is not a string, an error
/// reply with a null id (the peer could not read the request's id, so it
/// answers no request of ours), and ids that are floats or beyond `i64`.
pub fn parse(line: &str) -> Result<RpcMessage, RpcParseError> {
    let value: Value =
        serde_json::from_str(&crate::lenient::lenient(line)).map_err(|_| RpcParseError::NotJson)?;
    let id = value
        .get("id")
        .filter(|id| !id.is_null())
        .map(|id| RpcId::deserialize(id).map_err(|_| RpcParseError::Shape))
        .transpose()?;
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let method = match value.get("method") {
        None => None,
        Some(Value::String(method)) => Some(method.as_str()),
        Some(_) => return Err(RpcParseError::Shape),
    };
    match (method, id) {
        (Some(method), Some(id)) => Ok(RpcMessage::Request {
            id,
            method: method.to_owned(),
            params,
        }),
        (Some(method), None) => Ok(RpcMessage::Notification {
            method: method.to_owned(),
            params,
        }),
        (None, Some(id)) => {
            let error = value.get("error").filter(|error| !error.is_null());
            let result = match (error, value.get("result")) {
                (Some(error), _) => Err(rpc_error(error)),
                (None, Some(result)) => Ok(result.clone()),
                (None, None) => return Err(RpcParseError::Shape),
            };
            Ok(RpcMessage::Response { id, result })
        }
        (None, None) => Err(RpcParseError::Shape),
    }
}

/// `error` as an [`RpcError`]; a malformed one keeps what it can.
fn rpc_error(error: &Value) -> RpcError {
    serde_json::from_value::<RpcError>(error.clone()).unwrap_or_else(|_| RpcError {
        code: error
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(INTERNAL_ERROR),
        message: match error.get("message").and_then(Value::as_str) {
            Some(message) => message.to_owned(),
            None => error.to_string(),
        },
        data: error.get("data").cloned(),
    })
}

/// A success reply. `version`: add `"jsonrpc": "2.0"` (some JSON-RPC
/// peers want it, others leave it out).
pub fn response(id: &RpcId, result: Value, version: bool) -> String {
    let mut message = json!({"id": id, "result": result});
    if version {
        message["jsonrpc"] = json!("2.0");
    }
    message.to_string()
}

/// An error reply.
pub fn error_response(id: &RpcId, code: i64, message: &str, version: bool) -> String {
    let mut reply = json!({"id": id, "error": {"code": code, "message": message}});
    if version {
        reply["jsonrpc"] = json!("2.0");
    }
    reply.to_string()
}

/// The request's id as H7 names it: `<prefix>-n<number>` or
/// `<prefix>-s<string>`, so a number and a string never share a name.
pub fn key(prefix: &str, id: &RpcId) -> String {
    match id {
        RpcId::Num(n) => format!("{prefix}-n{n}"),
        RpcId::Str(s) => format!("{prefix}-s{s}"),
    }
}
