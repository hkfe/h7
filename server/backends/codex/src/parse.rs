//! One Codex thread's stdout lines as events, with its collaboration
//! agents mirrored as children (their own threads).

use std::collections::{BTreeMap, HashMap};

use h7_backend_contract::rpc::{self, RpcId, RpcMessage, RpcResponse};
use h7_backend_contract::{
    AgentId, AgentTree, BackendEvent, EventBody, LineHandler, SpawnRequest, SubagentKind,
    SubagentStatus, TurnStatus, codes,
};
use serde_json::{Value, json};

use crate::catalog::{Listing, MODELS_CHANGED};
use crate::map::{COMMAND_APPROVAL, FILE_APPROVAL, Mapper, declined};

/// The most of a collaboration prompt a child's description keeps.
const DESCRIPTION: usize = 80;

/// A collaboration agent's thread.
#[derive(Debug, Default)]
struct Child {
    mapper: Mapper,
    /// The agent whose stream spawned it; `None` for the main agent.
    parent: Option<AgentId>,
    last_text: String,
    /// How its last turn ended; `None` while one runs.
    last_status: Option<TurnStatus>,
}

#[derive(Debug, Default)]
pub struct CodexParser {
    mapper: Mapper,
    /// The thread this parser reads; others (but its children) are dropped.
    thread: Option<String>,
    children: HashMap<String, Child>,
    agents: AgentTree,
    /// The child agent each pending child request came from, by request
    /// id: its resolution is tagged with it even after the agent ended.
    requests: HashMap<String, AgentId>,
    replies: Vec<String>,
    /// Replies to H7's own requests, for Plan 6B.
    responses: Vec<RpcResponse>,
    /// The model listing the parser drives itself.
    models: Listing,
    /// The model this thread runs, when known: its usage reports give
    /// that model's window.
    model: Option<String>,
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

    /// The windows `backend.toml` gives models `model/list` gives none
    /// (`[seed.windows]`).
    pub fn set_windows(&mut self, windows: BTreeMap<String, u64>) {
        self.models.set_windows(windows);
    }

    /// The thread now runs `model`, so its usage reports give that
    /// model's window. Before this, the model is the one Codex names when
    /// it starts or resumes the thread.
    pub fn set_model(&mut self, model: &str) {
        self.model = Some(model.to_owned());
    }

    /// The `model/list` request line that starts a fresh listing, for
    /// Plan 6B to write at startup. The parser asks for the later pages
    /// itself (through `take_replies`) and reports the whole list as one
    /// `ModelsOffered`; its replies never reach `take_responses`.
    pub fn list_models(&mut self) -> String {
        self.models.start()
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
                let agent = self.child_of(&params);
                let event = match &agent {
                    Some(child) if method == FILE_APPROVAL => {
                        self.child_file_approval(child, &id, &params)
                    }
                    _ => self.mapper.request(&id, &method, &params),
                };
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
                if let (
                    Some(child),
                    EventBody::ApprovalNeeded { request_id, .. }
                    | EventBody::Question { request_id, .. },
                ) = (&agent, &event)
                {
                    self.requests.insert(request_id.clone(), child.clone());
                }
                vec![BackendEvent::of(agent, event)]
            }
            RpcMessage::Notification { method, params } => {
                if method == MODELS_CHANGED {
                    let line = self.models.start();
                    self.replies.push(line);
                }
                if method == "serverRequest/resolved" {
                    return self.resolved(&params);
                }
                if let Some(agent) = self.child_of(&params) {
                    return self.child(agent, &method, &params);
                }
                if !self.ours(&method, &params) {
                    return Vec::new();
                }
                let bodies = self.mapper.notification(&method, &params);
                if method == "thread/tokenUsage/updated"
                    && let (Some(model), Some(window)) = (&self.model, self.mapper.window())
                {
                    self.models.reported(model, window);
                }
                self.main_events(&method, &params, bodies)
            }
            RpcMessage::Response { id, result } if Listing::owns(&id) => {
                let (bodies, next) = self.models.reply(&id, result);
                self.replies.extend(next);
                bodies.into_iter().map(BackendEvent::main).collect()
            }
            RpcMessage::Response { id, result } => {
                if self.thread.is_none()
                    && let Ok(value) = &result
                    && let Some(thread) = value["thread"]["id"].as_str()
                {
                    self.thread = Some(thread.to_owned());
                }
                // The model Codex starts or resumes the thread on, unless
                // H7 already named one.
                if self.model.is_none()
                    && let Ok(value) = &result
                    && let Some(model) = value["model"].as_str().filter(|m| !m.is_empty())
                {
                    self.model = Some(model.to_owned());
                }
                // Never dropped: Plan 6B matches it to the request it sent.
                self.responses.push(RpcResponse { id, result });
                Vec::new()
            }
        }
    }

    /// A child's file-change approval, asked of the main mapper with the
    /// changes the child's own mapper saw. Declined when it saw none: H7
    /// never asks to approve a change it cannot show.
    fn child_file_approval(&mut self, child: &AgentId, id: &RpcId, params: &Value) -> EventBody {
        let item = params["itemId"].as_str().unwrap_or_default();
        let change = self
            .children
            .get(child.as_str())
            .and_then(|c| c.mapper.change(item))
            .cloned();
        match change {
            Some(change) => self.mapper.request_with_change(id, params, change),
            None => declined(
                "a file change",
                "H7 never saw the changes this agent asks to make",
            ),
        }
    }

    /// Every request is pending in the main mapper, whichever thread asked
    /// and even when its agent has ended (Codex clears a closed agent's
    /// requests): the resolution goes there, tagged with the asking agent.
    fn resolved(&mut self, params: &Value) -> Vec<BackendEvent> {
        let agent = serde_json::from_value::<RpcId>(params["requestId"].clone())
            .ok()
            .and_then(|id| self.requests.remove(&rpc::key("codex", &id)));
        self.mapper
            .notification("serverRequest/resolved", params)
            .into_iter()
            .map(|body| BackendEvent::of(agent.clone(), body))
            .collect()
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
                out.extend(self.end_children());
                out.extend(self.agents.turn_ended(*status == TurnStatus::Failed));
                self.prune();
                let mapper = &self.mapper;
                self.requests.retain(|id, _| mapper.pending(id).is_some());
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
                EventBody::TurnStarted => child.last_status = None,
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
                    // Never this parser's own thread (it would take over
                    // the main stream), and never an agent already seen:
                    // a closed one is not reopened, so its lines are
                    // dropped rather than mapped under a finished agent.
                    if self.thread.as_deref() == Some(id.as_str())
                        || self.agents.resolve(&id).is_some()
                    {
                        continue;
                    }
                    self.children.insert(
                        id.clone(),
                        Child {
                            parent: parent.clone(),
                            ..Child::default()
                        },
                    );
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
                    out.extend(self.end_child(&id));
                    self.children.remove(&id);
                }
                // Its own agents ended with it.
                self.prune();
            }
            _ => {}
        }
        out
    }

    /// Ends child `id`'s agent the way its last turn ended, with its last
    /// text as the result; its own open agents end first, interrupted.
    fn end_child(&mut self, id: &str) -> Vec<BackendEvent> {
        let Some(child) = self.children.get(id) else {
            return Vec::new();
        };
        let status = match child.last_status {
            Some(TurnStatus::Failed) => SubagentStatus::Failed,
            Some(TurnStatus::Interrupted) => SubagentStatus::Stopped,
            _ => SubagentStatus::Completed,
        };
        self.agents
            .task_ended(&AgentId::new(id), status, &child.last_text)
    }

    /// The main turn ended: every child still open ends as its last turn
    /// did, deepest first, then in id order, like `AgentTree::turn_ended`.
    fn end_children(&mut self) -> Vec<BackendEvent> {
        let mut ending: Vec<(usize, String)> = self
            .children
            .keys()
            .map(|id| (self.depth(id), id.clone()))
            .collect();
        ending.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        ending
            .into_iter()
            .flat_map(|(_, id)| self.end_child(&id))
            .collect()
    }

    /// How many child agents a child sits under.
    fn depth(&self, id: &str) -> usize {
        let mut depth = 0;
        let mut parent = self.children.get(id).and_then(|c| c.parent.as_ref());
        // Bounded: spawn never makes a loop, but never trust it to.
        while let Some(up) = parent
            && depth < self.children.len()
        {
            depth += 1;
            parent = self
                .children
                .get(up.as_str())
                .and_then(|c| c.parent.as_ref());
        }
        depth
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
