//! One Codex thread's stdout lines as events, with its collaboration
//! agents mirrored as children (their own threads).

use std::collections::HashMap;

use h7_backend_contract::rpc::{self, RpcMessage, RpcResponse};
use h7_backend_contract::{
    AgentId, AgentTree, BackendEvent, EventBody, LineHandler, SpawnRequest, SubagentKind,
    SubagentStatus, TurnStatus, codes,
};
use serde_json::{Value, json};

use crate::map::{COMMAND_APPROVAL, FILE_APPROVAL, Mapper};

/// The most of a collaboration prompt a child's description keeps.
const DESCRIPTION: usize = 80;

/// A collaboration agent's thread.
#[derive(Debug, Default)]
struct Child {
    mapper: Mapper,
    last_text: String,
    last_status: Option<TurnStatus>,
}

#[derive(Debug, Default)]
pub struct CodexParser {
    mapper: Mapper,
    /// The thread this parser reads; others (but its children) are dropped.
    thread: Option<String>,
    children: HashMap<String, Child>,
    agents: AgentTree,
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

    /// The child agent a message's `threadId` names, if it is one.
    fn child_of(&self, params: &Value) -> Option<AgentId> {
        params["threadId"]
            .as_str()
            .filter(|thread| self.children.contains_key(*thread))
            .map(AgentId::new)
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
                // A child's requests are kept by the main mapper (Plan 6B
                // answers them through it), tagged with that child.
                vec![BackendEvent::of(self.child_of(&params), event)]
            }
            RpcMessage::Notification { method, params } => {
                if let Some(agent) = self.child_of(&params) {
                    if method == "serverRequest/resolved" {
                        // The request is pending in the main mapper.
                        return self
                            .mapper
                            .notification(&method, &params)
                            .into_iter()
                            .map(|body| BackendEvent::sub(agent.clone(), body))
                            .collect();
                    }
                    return self.child(agent, &method, &params);
                }
                if !self.ours(&method, &params) {
                    return Vec::new();
                }
                let bodies = self.mapper.notification(&method, &params);
                self.main_events(&method, &params, bodies)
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

    /// This thread's events; its turn's end also ends the children that
    /// end with it.
    fn main_events(
        &mut self,
        method: &str,
        params: &Value,
        bodies: Vec<EventBody>,
    ) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        for body in bodies {
            if method == "turn/completed"
                && let EventBody::TurnEnded { status, .. } = &body
            {
                out.extend(self.agents.turn_ended(*status == TurnStatus::Failed));
                self.prune();
            }
            out.push(BackendEvent::main(body));
        }
        if method == "item/completed" {
            out.extend(self.collab(None, &params["item"]));
        }
        out
    }

    /// A child thread's notification, through that child's own mapper.
    fn child(&mut self, agent: AgentId, method: &str, params: &Value) -> Vec<BackendEvent> {
        let Some(child) = self.children.get_mut(&agent.0) else {
            return Vec::new();
        };
        let bodies = child.mapper.notification(method, params);
        for body in &bodies {
            match body {
                EventBody::Text { text } => child.last_text = text.clone(),
                EventBody::TurnEnded { status, .. } => child.last_status = Some(*status),
                _ => {}
            }
        }
        let mut out: Vec<BackendEvent> = bodies
            .into_iter()
            .map(|body| BackendEvent::sub(agent.clone(), body))
            .collect();
        if method == "item/completed" {
            out.extend(self.collab(Some(agent), &params["item"]));
        }
        out
    }

    /// A finished `collabAgentToolCall` of `parent`: spawns or closes agents.
    fn collab(&mut self, parent: Option<AgentId>, item: &Value) -> Vec<BackendEvent> {
        if item["type"] != "collabAgentToolCall" || item["status"] == "failed" {
            return Vec::new();
        }
        let receivers: Vec<String> = item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        let mut out = Vec::new();
        match item["tool"].as_str() {
            Some("spawnAgent") => {
                for id in receivers {
                    if self.children.contains_key(&id) {
                        continue;
                    }
                    self.children.insert(id.clone(), Child::default());
                    out.extend(self.agents.spawn(SpawnRequest {
                        id: AgentId::new(id),
                        parent: parent.clone(),
                        kind: SubagentKind::Peer,
                        description: describe(&item["prompt"]),
                        subagent_type: None,
                        background: false,
                        ends_with_turn: true,
                    }));
                }
            }
            Some("closeAgent") => {
                for id in receivers {
                    let Some(child) = self.children.remove(&id) else {
                        continue;
                    };
                    let status = match child.last_status {
                        Some(TurnStatus::Failed) => SubagentStatus::Failed,
                        Some(TurnStatus::Interrupted) => SubagentStatus::Stopped,
                        _ => SubagentStatus::Completed,
                    };
                    out.extend(
                        self.agents
                            .task_ended(&AgentId::new(id), status, &child.last_text),
                    );
                }
                // Its own agents ended with it.
                self.prune();
            }
            _ => {}
        }
        out
    }

    /// Forgets the children whose agents have ended.
    fn prune(&mut self) {
        let agents = &self.agents;
        self.children
            .retain(|id, _| agents.is_open(&AgentId::new(id.as_str())));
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

/// A prompt's first line, cut to [`DESCRIPTION`] characters.
fn describe(prompt: &Value) -> String {
    let line = prompt
        .as_str()
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    line.chars().take(DESCRIPTION).collect()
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
