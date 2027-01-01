//! One ACP session's stdout lines as events, without I/O: answers the
//! parser must send itself come out of `take_replies`.

use std::collections::{BTreeMap, HashMap};

use h7_backend_contract::rpc::{self, RpcError, RpcId, RpcMessage, RpcResponse};
use h7_backend_contract::{
    BackendEvent, EventBody, LineHandler, TurnStatus, Usage, codes, opens_turn,
};
use serde_json::{Value, json};

use crate::map::{self, Mapper, PermissionOption};

/// Which of H7's requests an answer belongs to.
#[derive(Debug, Clone, Copy)]
enum Ask {
    /// `session/new` or `session/load`.
    Session,
    /// `session/set_config_option`.
    ConfigOption,
}

#[derive(Debug, Default)]
pub struct AcpParser {
    mapper: Mapper,
    session_id: Option<String>,
    /// The `session/prompt` request whose reply ends the turn.
    prompt: Option<RpcId>,
    /// H7's requests whose answers list the agent's models and options.
    catalog_asks: HashMap<RpcId, Ask>,
    /// Open permission requests: their JSON-RPC id and options.
    permissions: HashMap<String, (RpcId, Vec<PermissionOption>)>,
    replies: Vec<String>,
    /// Replies to H7's own requests, for Plan 6B.
    responses: Vec<RpcResponse>,
    /// The agent streamed something of a turn that has not ended.
    streaming: bool,
}

impl AcpParser {
    /// `session_id`: the session resumed, if known.
    pub fn new(session_id: Option<String>) -> AcpParser {
        AcpParser {
            session_id,
            ..AcpParser::default()
        }
    }

    /// The same parser, giving models the context windows `windows`
    /// names (the preset's `[seed.windows]`).
    pub fn with_windows(mut self, windows: BTreeMap<String, u64>) -> AcpParser {
        self.mapper.catalog.set_windows(windows);
        self
    }

    /// The `session/prompt` request `id` was sent: its reply ends the turn.
    pub fn prompt_sent(&mut self, id: RpcId) {
        self.prompt = Some(id);
    }

    /// The `session/new` or `session/load` request `id` was sent: its
    /// answer reports the agent's whole model list (`ModelsOffered`) and
    /// the session's choices (`SelectionReported`).
    pub fn session_requested(&mut self, id: RpcId) {
        self.catalog_asks.insert(id, Ask::Session);
    }

    /// The `session/set_config_option` request `id` was sent: its answer
    /// carries every option again (with the changes that depend on the
    /// one set), so it reports the whole list again.
    pub fn config_option_requested(&mut self, id: RpcId) {
        self.catalog_asks.insert(id, Ask::ConfigOption);
    }

    /// The id of the agent's config option of `category` (`model`,
    /// `mode`), if it sent one.
    pub fn config_id(&self, category: &str) -> Option<String> {
        self.mapper.catalog.config_id(category)
    }

    /// A new parser after `session/load`: it learns the session's options
    /// from the answer, which the old parser already reported.
    pub fn knows_session(&mut self, result: &Value) {
        let _ = self.mapper.catalog.session(result);
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn pending(&self, request_id: &str) -> Option<&(RpcId, Vec<PermissionOption>)> {
        self.permissions.get(request_id)
    }

    /// The user answered `request_id`: it is no longer open.
    pub fn answered(&mut self, request_id: &str) -> Option<(RpcId, Vec<PermissionOption>)> {
        self.permissions.remove(request_id)
    }

    fn foreign(&self, params: &Value) -> bool {
        params["sessionId"]
            .as_str()
            .is_some_and(|id| self.session_id.as_deref().is_some_and(|own| own != id))
    }

    fn message(&mut self, message: RpcMessage) -> Vec<EventBody> {
        match message {
            RpcMessage::Notification { method, params } => {
                if method == "session/update" && !self.foreign(&params) {
                    let events = self.mapper.update(&params["update"]);
                    // Catalog and mode reports are not part of a turn.
                    self.streaming |= events.iter().any(opens_turn);
                    events
                } else {
                    Vec::new()
                }
            }
            RpcMessage::Request { id, method, params } => {
                if method == "session/request_permission" && self.session_id.is_none() {
                    self.replies.push(rpc::response(&id, cancelled(), true));
                    Vec::new()
                } else if method == "session/request_permission" && !self.foreign(&params) {
                    self.permission(id, &params)
                } else {
                    // H7 offers no client file system or terminal.
                    self.replies.push(rpc::error_response(
                        &id,
                        -32601,
                        "not supported by H7",
                        true,
                    ));
                    Vec::new()
                }
            }
            RpcMessage::Response { id, result } => {
                if self.session_id.is_none()
                    && let Ok(value) = &result
                    && let Some(session) = value["sessionId"].as_str()
                {
                    self.session_id = Some(session.to_owned());
                }
                if let Some(ask) = self.catalog_asks.remove(&id) {
                    // Plan 6B still gets the answer (the session id).
                    let events = match (&result, ask) {
                        (Ok(value), Ask::Session) => self.mapper.catalog.session(value),
                        (Ok(value), Ask::ConfigOption) => {
                            self.mapper.catalog.options_changed(value)
                        }
                        (Err(_), _) => Vec::new(),
                    };
                    self.responses.push(RpcResponse { id, result });
                    return events;
                }
                let ends = self.prompt.as_ref() == Some(&id)
                    || matches!(&result, Ok(value) if value["stopReason"].is_string());
                if !ends {
                    // A reply to another of H7's requests: Plan 6B matches it.
                    self.responses.push(RpcResponse { id, result });
                    return Vec::new();
                }
                self.prompt = None;
                self.finish_turn(result)
            }
        }
    }

    fn permission(&mut self, id: RpcId, params: &Value) -> Vec<EventBody> {
        let request_id = rpc::key("acp", &id);
        if self.permissions.contains_key(&request_id) {
            self.replies.push(rpc::response(&id, cancelled(), true));
            return Vec::new();
        }
        self.streaming = true;
        let mut events = self.mapper.flush();
        let (tool, input) = self.mapper.permission_tool(&params["toolCall"]);
        self.permissions
            .insert(request_id.clone(), (id, map::permission_options(params)));
        events.push(EventBody::ApprovalNeeded {
            request_id,
            tool,
            input,
            tool_use_id: params["toolCall"]["toolCallId"].as_str().map(String::from),
        });
        events
    }

    fn finish_turn(&mut self, reply: Result<Value, RpcError>) -> Vec<EventBody> {
        let (reason, failed) = match &reply {
            Ok(result) => match result["stopReason"].as_str() {
                Some(reason) => (reason.to_owned(), false),
                None => ("no stop reason".to_owned(), true),
            },
            Err(error) => (error.message.clone(), true),
        };
        self.streaming = false;
        let mut events = Vec::new();
        let mut open: Vec<(String, RpcId)> = self
            .permissions
            .drain()
            .map(|(request, (id, _))| (request, id))
            .collect();
        open.sort_by(|a, b| a.0.cmp(&b.0));
        for (request_id, id) in open {
            self.replies.push(rpc::response(&id, cancelled(), true));
            events.push(EventBody::ApprovalCancelled { request_id });
        }
        events.extend(self.mapper.end_turn(&reason));
        if failed {
            events.push(EventBody::error(
                codes::TURN_FAILED,
                format!("The turn failed: {reason}"),
            ));
        } else if matches!(
            reason.as_str(),
            "refusal" | "max_tokens" | "max_turn_requests"
        ) {
            events.push(EventBody::warn(
                codes::TURN_STOPPED,
                format!("The turn stopped: {reason}"),
            ));
        }
        let status = if failed {
            TurnStatus::Failed
        } else if reason == "cancelled" {
            TurnStatus::Interrupted
        } else {
            TurnStatus::Completed
        };
        events.push(EventBody::TurnEnded {
            status,
            usage: Usage::default(),
            context_tokens: 0,
            context_window: 0,
            cost_usd: None,
            duration_ms: 0,
        });
        events
    }
}

fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

impl LineHandler for AcpParser {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let bodies = match rpc::parse(line) {
            Ok(message) => self.message(message),
            Err(error) => vec![
                EventBody::warn(
                    codes::BAD_LINE,
                    "skipped a line from the ACP agent that is not JSON-RPC".into(),
                )
                .with_cause(error.to_string()),
            ],
        };
        bodies.into_iter().map(BackendEvent::main).collect()
    }

    /// The agent's output ended mid-turn: the turn fails, its open
    /// approvals are withdrawn and its open tool calls end as errors.
    fn end(&mut self) -> Vec<BackendEvent> {
        if self.prompt.is_none() && self.permissions.is_empty() && !self.streaming {
            return Vec::new();
        }
        self.prompt = None;
        let queued = self.replies.len();
        let events = self.finish_turn(Err(RpcError {
            code: -32000,
            message: "the agent's output ended".into(),
            data: None,
        }));
        // The pipe is gone: nothing can carry the cancelled answers.
        self.replies.truncate(queued);
        events.into_iter().map(BackendEvent::main).collect()
    }

    fn take_replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        std::mem::take(&mut self.responses)
    }
}
