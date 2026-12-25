//! One Codex thread's stdout lines as events.

use h7_backend_contract::rpc::{self, RpcMessage, RpcResponse};
use h7_backend_contract::{BackendEvent, EventBody, LineHandler, codes};
use serde_json::{Value, json};

use crate::map::{COMMAND_APPROVAL, FILE_APPROVAL, Mapper};

#[derive(Debug, Default)]
pub struct CodexParser {
    mapper: Mapper,
    /// The thread this parser reads; others are dropped.
    thread: Option<String>,
    replies: Vec<String>,
    /// Replies to H7's own requests, for Plan 6B.
    responses: Vec<RpcResponse>,
}

impl CodexParser {
    /// `thread`: the thread resumed, if known; else the first one seen.
    pub fn new(thread: Option<String>, context_tokens: u64) -> CodexParser {
        CodexParser {
            mapper: Mapper::with_context(context_tokens),
            thread,
            ..CodexParser::default()
        }
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.thread.as_deref()
    }

    pub fn mapper(&self) -> &Mapper {
        &self.mapper
    }

    pub fn mapper_mut(&mut self) -> &mut Mapper {
        &mut self.mapper
    }

    fn message(&mut self, message: RpcMessage) -> Vec<BackendEvent> {
        match message {
            RpcMessage::Request { id, method, params } => {
                let event = self.mapper.request(&id, &method, &params);
                // `request` returns a notice only when H7 declines an
                // approval or does not support the method.
                if let EventBody::Notice { text, .. } = &event {
                    self.replies.push(match method.as_str() {
                        COMMAND_APPROVAL | FILE_APPROVAL => {
                            rpc::response(&id, json!({"decision": "decline"}), false)
                        }
                        _ => rpc::error_response(&id, -32601, text, false),
                    });
                }
                vec![BackendEvent::main(event)]
            }
            RpcMessage::Notification { method, params } => {
                if !self.ours(&method, &params) {
                    return Vec::new();
                }
                let bodies = self.mapper.notification(&method, &params);
                bodies.into_iter().map(BackendEvent::main).collect()
            }
            RpcMessage::Response { id, result } => {
                if self.thread.is_none()
                    && let Ok(value) = &result
                    && let Some(thread) = value["thread"]["id"].as_str()
                {
                    self.thread = Some(thread.to_owned());
                }
                // Never dropped: Plan 6B matches it to the request it sent.
                self.responses.push(RpcResponse { id, result });
                Vec::new()
            }
        }
    }

    /// Whether a notification is this parser's thread's; learns the thread
    /// from the first one that names any.
    fn ours(&mut self, method: &str, params: &Value) -> bool {
        if method == "thread/started"
            && self.thread.is_none()
            && let Some(id) = params["thread"]["id"].as_str()
        {
            self.thread = Some(id.to_owned());
        }
        let Some(thread) = params["threadId"].as_str() else {
            return true;
        };
        match &self.thread {
            Some(own) => own == thread,
            None => {
                self.thread = Some(thread.to_owned());
                true
            }
        }
    }
}

impl LineHandler for CodexParser {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        match rpc::parse(line) {
            Ok(message) => self.message(message),
            Err(_) => vec![BackendEvent::main(EventBody::warn(
                codes::BAD_LINE,
                "skipped a line from codex that is not JSON-RPC".into(),
            ))],
        }
    }

    fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        std::mem::take(&mut self.responses)
    }
}
