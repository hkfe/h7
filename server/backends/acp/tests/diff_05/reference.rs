//! The 0.5 ACP stream as a model: 0.5's line reader and JSON-RPC parser
//! (`h7_backend::rpc::read_messages` and `parse`, private there, so
//! copied) and the session logic of 0.5's pump (`h7_acp::driver::Pump`
//! `handle`, `permission`, `finish_turn`, also private), around the real
//! 0.5 mapper `h7_acp::map::Mapper`, without threads or I/O.
//!
//! The pump knew which request was its prompt and when it sent it; a
//! stream does not say. The model takes what 0.6 takes (`PROMPT_REPLY`),
//! and a prompt counts as sent while the turn has streamed something or
//! [`Ref05::prompt_sent`] named it. Every place the model follows 0.6
//! instead of 0.5 calls [`Ref05::allow`] with a `KNOWN_DIVERGENCES` id.

use std::collections::BTreeMap;

use h7_acp::map::{self as map05, Mapper as Mapper05};
use h7_backend::Event as Event05;
use h7_backend::rpc::{Id as Id05, RpcError as RpcError05};
use h7_backend_contract::lenient::lenient;
use serde_json::{Value, json};

use super::canon::{Out, known};

/// One line as 0.5's reader framed it.
pub enum Framed {
    Line(Vec<u8>),
    /// Over the limit: 0.5 skipped it, 0.6 warns.
    TooLong,
}

/// 0.5's framing (`read_messages`): lines end at `\n`, one `\r` before it
/// goes, a last line without a newline still counts, a line longer than
/// `max` (without its line ending) is skipped.
pub fn frame(bytes: &[u8], max: usize) -> Vec<Framed> {
    let mut pieces: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    if pieces.last().is_some_and(|last| last.is_empty()) {
        pieces.pop();
    }
    pieces
        .into_iter()
        .map(|raw| {
            let line = raw.strip_suffix(b"\r").unwrap_or(raw);
            if line.len() > max {
                Framed::TooLong
            } else {
                Framed::Line(line.to_vec())
            }
        })
        .collect()
}

enum Msg {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Id05,
        method: String,
        params: Value,
    },
    Response {
        id: Value,
        result: Result<Value, RpcError05>,
    },
}

#[derive(Default)]
pub struct Ref05 {
    mapper: Mapper05,
    session_id: Option<String>,
    prompt: Option<i64>,
    /// Open permission requests by H7's request id.
    permissions: BTreeMap<String, Id05>,
    /// The turn has streamed something (the pump had a prompt out).
    active: bool,
    pub out: Vec<Out>,
    /// What the pump wrote back to the agent.
    pub replies: Vec<Value>,
    /// Replies to H7's other requests, in canonical form.
    pub responses: Vec<Value>,
    /// How often each known divergence was applied.
    pub applied: BTreeMap<&'static str, usize>,
}

/// 0.5's name for a request: `acp-n<number>` or `acp-s<string>`.
fn request_id(id: &Id05) -> String {
    match id {
        Id05::Num(n) => format!("acp-n{n}"),
        Id05::Str(s) => format!("acp-s{s}"),
    }
}

fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

/// A reply in the form the comparison uses.
pub fn response_value(id: Value, result: &Result<Value, (i64, String, Option<Value>)>) -> Value {
    match result {
        Ok(value) => json!({"id": id, "ok": value}),
        Err((code, message, data)) => {
            json!({"id": id, "err": {"code": code, "message": message, "data": data}})
        }
    }
}

/// The events 0.6's gate counts as part of a turn (`opens_turn`), on 0.5's
/// side; a mode change is not one.
fn of_a_turn(event: &Event05) -> bool {
    matches!(
        event,
        Event05::TextDelta { .. }
            | Event05::Text { .. }
            | Event05::ThinkingStarted
            | Event05::ThinkingDelta { .. }
            | Event05::Thinking { .. }
            | Event05::ToolCall { .. }
            | Event05::ToolOutput { .. }
            | Event05::ToolResult { .. }
            | Event05::ApprovalNeeded { .. }
    )
}

impl Ref05 {
    pub fn new(session_id: Option<&str>) -> Ref05 {
        Ref05 {
            session_id: session_id.map(String::from),
            ..Ref05::default()
        }
    }

    pub fn allow(&mut self, id: &'static str) {
        assert!(
            known(id),
            "the model applied {id}, which KNOWN_DIVERGENCES does not list"
        );
        *self.applied.entry(id).or_default() += 1;
    }

    pub fn prompt_sent(&mut self, id: i64) {
        self.prompt = Some(id);
    }

    fn emit(&mut self, events: Vec<Event05>) {
        self.active |= events.iter().any(of_a_turn);
        self.out.extend(events.into_iter().map(Out::Event));
    }

    pub fn framed(&mut self, line: Framed) {
        match line {
            Framed::Line(bytes) => self.line(&bytes),
            Framed::TooLong => {
                self.allow("BAD_LINE");
                self.out.push(Out::BadLine);
            }
        }
    }

    pub fn line(&mut self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        // 0.5: an empty line is skipped and blank ones fail to parse,
        // silently; 0.6 trims them to nothing.
        if text.trim().is_empty() {
            return;
        }
        match self.parse(&text) {
            Some(message) => self.handle(message),
            None => {
                self.allow("BAD_LINE");
                self.out.push(Out::BadLine);
            }
        }
    }

    /// 0.5's `rpc::parse`; `None` where it dropped the line.
    fn parse(&mut self, text: &str) -> Option<Msg> {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                let trimmed = text.trim();
                if let Ok(value) = serde_json::from_str(trimmed) {
                    self.allow("TRIM");
                    value
                } else if let Ok(value) = serde_json::from_str(&lenient(trimmed)) {
                    self.allow("LENIENT");
                    value
                } else {
                    return None;
                }
            }
        };
        let Value::Object(mut fields) = value else {
            return None;
        };
        if let Some(method) = fields.remove("method") {
            let Value::String(method) = method else {
                return None;
            };
            let params = fields.remove("params").unwrap_or_default();
            return Some(match fields.remove("id") {
                Some(Value::Null) => {
                    self.allow("NULL_ID");
                    Msg::Notification { method, params }
                }
                Some(id) => Msg::Request {
                    id: serde_json::from_value(id).ok()?,
                    method,
                    params,
                },
                None => Msg::Notification { method, params },
            });
        }
        let id = match fields.get("id") {
            Some(Value::Number(n)) if n.as_i64().is_some() => Value::Number(n.clone()),
            Some(Value::String(s)) => {
                self.allow("STRING_ID_REPLY");
                Value::String(s.clone())
            }
            _ => return None,
        };
        let result = match fields.remove("error") {
            Some(Value::Null) => {
                self.allow("ERROR_NULL");
                Ok(fields.remove("result")?)
            }
            Some(error) => Err(self.rpc_error(&error)),
            None => Ok(fields.remove("result")?),
        };
        Some(Msg::Response { id, result })
    }

    /// 0.5's reading of an `error`, or 0.6's where 0.5 lost what it said.
    fn rpc_error(&mut self, error: &Value) -> RpcError05 {
        if let Ok(read) = serde_json::from_value::<RpcError05>(error.clone()) {
            return read;
        }
        let as05 = RpcError05 {
            code: -32603,
            message: error.to_string(),
            data: None,
        };
        let as06 = RpcError05 {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
            message: match error.get("message").and_then(Value::as_str) {
                Some(message) => message.to_owned(),
                None => error.to_string(),
            },
            data: error.get("data").cloned(),
        };
        if as05 != as06 {
            self.allow("ERROR_MESSAGE");
        }
        as06
    }

    fn foreign(&self, params: &Value) -> bool {
        params["sessionId"]
            .as_str()
            .is_some_and(|id| self.session_id.as_deref().is_some_and(|own| own != id))
    }

    fn handle(&mut self, message: Msg) {
        match message {
            Msg::Notification { method, params } => {
                if method == "session/update" && !self.foreign(&params) {
                    let update = &params["update"];
                    // 0.5 dropped every `config_option_update`; 0.6
                    // reads it (`catalog.rs::options_changed`) and warns
                    // when it has no option list.
                    if update["sessionUpdate"] == "config_option_update"
                        && !update["configOptions"].is_array()
                    {
                        self.allow("CATALOG");
                        self.out.push(Out::BadLine);
                    }
                    let events = self.mapper.update(update);
                    self.emit(events);
                }
            }
            Msg::Request { id, method, params } => {
                if method == "session/request_permission" && self.session_id.is_none() {
                    self.replies
                        .push(json!({"jsonrpc": "2.0", "id": id, "result": cancelled()}));
                } else if method == "session/request_permission" && !self.foreign(&params) {
                    self.permission(id, &params);
                } else {
                    self.replies.push(json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": "not supported by H7"}}));
                }
            }
            Msg::Response { id, result } => {
                // The `session/new` reply names the session.
                if self.session_id.is_none()
                    && let Ok(value) = &result
                    && let Some(session) = value["sessionId"].as_str()
                {
                    self.session_id = Some(session.to_owned());
                }
                let mine = self.prompt.is_some() && id.as_i64() == self.prompt;
                let stops = matches!(&result, Ok(value) if value["stopReason"].is_string());
                if !mine && !stops {
                    let result = result.map_err(|e| (e.code, e.message, e.data));
                    self.responses.push(response_value(id, &result));
                    return;
                }
                if !mine {
                    self.allow("PROMPT_REPLY");
                }
                self.prompt = None;
                self.finish_turn(result);
            }
        }
    }

    fn permission(&mut self, id: Id05, params: &Value) {
        let request = request_id(&id);
        if self.permissions.contains_key(&request) {
            self.replies
                .push(json!({"jsonrpc": "2.0", "id": id, "result": cancelled()}));
            return;
        }
        self.active = true;
        let flushed = self.mapper.flush();
        let (tool, input) = self.mapper.permission_tool(&params["toolCall"]);
        self.permissions.insert(request.clone(), id);
        self.emit(flushed);
        self.emit(vec![Event05::ApprovalNeeded {
            request_id: request,
            tool,
            input,
            tool_use_id: params["toolCall"]["toolCallId"].as_str().map(String::from),
        }]);
    }

    fn finish_turn(&mut self, reply: Result<Value, RpcError05>) {
        let (reason, failed) = match &reply {
            Ok(result) => match result["stopReason"].as_str() {
                Some(reason) => (reason.to_string(), false),
                None => ("no stop reason".to_string(), true),
            },
            Err(error) => (error.message.clone(), true),
        };
        let open = std::mem::take(&mut self.permissions);
        if open.len() > 1 {
            self.allow("APPROVAL_ORDER");
        }
        for (request_id, id) in open {
            self.replies
                .push(json!({"jsonrpc": "2.0", "id": id, "result": cancelled()}));
            self.out
                .push(Out::Event(Event05::ApprovalCancelled { request_id }));
        }
        let ended = self.mapper.end_turn(&reason);
        self.out.extend(ended.into_iter().map(Out::Event));
        if failed {
            self.out.push(Out::Event(Event05::error(format!(
                "The turn failed: {reason}"
            ))));
        } else if reason == "refusal" || reason == "max_tokens" || reason == "max_turn_requests" {
            self.out.push(Out::Event(Event05::warn(format!(
                "The turn stopped: {reason}"
            ))));
        }
        self.allow("TURN_ENDED_SHAPE");
        self.out.push(Out::TurnEnded { failed, reason });
        self.active = false;
    }

    /// The agent's output ended.
    pub fn end(&mut self) {
        if self.prompt.is_none() && self.permissions.is_empty() && !self.active {
            return;
        }
        self.allow("EOF");
        self.prompt = None;
        let queued = self.replies.len();
        self.finish_turn(Err(RpcError05 {
            code: -32000,
            message: "the agent's output ended".into(),
            data: None,
        }));
        self.replies.truncate(queued);
    }
}

/// The options both versions read, as `(id, kind)` pairs.
pub fn options05(params: &Value) -> Vec<(String, String)> {
    map05::permission_options(params)
        .into_iter()
        .map(|o| (o.id, o.kind))
        .collect()
}
