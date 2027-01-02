//! Mirrored subagents (spec 7.2): backend events become records of the
//! thread they belong to. A subagent's thread is `<parent>.child("agent",
//! <segment>)`; its start and end are also recorded in its parent.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use h7_backend_contract::{
    AgentId, BackendEvent, EventBody, SubagentKind, SubagentStatus, SubagentSupport, TurnStatus,
    plugin_tool_name,
};
use h7_kernel::{Address, taint};
use serde::{Deserialize, Serialize};

use crate::session::TaintPolicy;

pub const AGENT_KIND: &str = "agent";
pub const WORKFLOW_KIND: &str = "workflow";
pub const OPAQUE_ID: &str = "opaque";

/// The `kind` of every log entry a backend session writes.
pub mod kinds {
    pub const SESSION_STARTED: &str = "session_started";
    pub const TURN_STARTED: &str = "turn_started";
    pub const TURN_ENDED: &str = "turn_ended";
    pub const TEXT: &str = "text";
    pub const THINKING: &str = "thinking";
    pub const TOOL_CALL: &str = "tool_call";
    pub const TOOL_RESULT: &str = "tool_result";
    pub const APPROVAL_NEEDED: &str = "approval_needed";
    pub const QUESTION: &str = "question";
    pub const APPROVAL_CANCELLED: &str = "approval_cancelled";
    pub const TASK_ENDED: &str = "task_ended";
    pub const AGENT_STARTED: &str = "agent_started";
    pub const AGENT_PROGRESS: &str = "agent_progress";
    pub const AGENT_ENDED: &str = "agent_ended";
    pub const AGENT_USAGE: &str = "agent_usage";
    pub const AGENT_REOPENED: &str = "agent_reopened";
    pub const USAGE: &str = "usage";
    pub const LIMITS: &str = "limits";
    pub const COMPACTED: &str = "compacted";
    pub const MODEL_CHANGED: &str = "model_changed";
    pub const MODE_CHANGED: &str = "mode_changed";
    pub const GOAL: &str = "goal";
    pub const HOOK: &str = "hook";
    pub const NOTICE: &str = "notice";
    pub const USER_MESSAGE: &str = "user_message";
    pub const APPROVAL: &str = "approval";
    pub const ANSWER: &str = "answer";
    /// Reserved: Plan 9's thread actor writes it (a file diff's blob hash).
    pub const FILE_DIFF: &str = "file_diff";
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "record", rename_all = "snake_case")]
pub enum RecordBody {
    Event(EventBody),
    AgentStarted {
        child: Address,
        parent: Address,
        kind: SubagentKind,
        description: String,
        subagent_type: Option<String>,
        background: bool,
        implicit: bool,
        opaque: bool,
    },
    AgentReopened {
        child: Address,
    },
    AgentEnded {
        child: Address,
        status: SubagentStatus,
        result: String,
    },
    /// What the user sent; image bytes are Plan 9's blobs, counted here.
    UserMessage {
        text: String,
        images: usize,
    },
    /// How an approval was answered: `allow`, `allow_edited` or `deny`.
    Approval {
        request_id: String,
        decision: String,
        edited: Option<serde_json::Value>,
        reason: Option<String>,
        mode: Option<String>,
    },
    Answer {
        request_id: String,
        answers: BTreeMap<String, String>,
    },
    /// The start of a turn H7 asked for so the agent writes a summary of
    /// the conversation (routes spec 8.2): stored as `turn_started`, with
    /// purpose `summary`.
    SummaryTurn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub thread: Address,
    pub kind: &'static str,
    pub body: RecordBody,
    pub taint: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Routed {
    Log(Record),
    Live { thread: Address, body: EventBody },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentEntry {
    pub address: Address,
    pub parent: Address,
    pub open: bool,
    pub opaque: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MirrorState {
    pub agents: Vec<(AgentId, AgentEntry)>,
}

pub struct Mirror {
    root: Address,
    policy: Arc<dyn TaintPolicy>,
    support: SubagentSupport,
    agents: BTreeMap<AgentId, AgentEntry>,
    used: BTreeSet<Address>,
    tools: BTreeMap<String, String>,
}

/// `id` as an address segment: itself when it is one, else `h-` and 32 hex
/// digits of its blake3.
pub fn agent_segment(id: &AgentId) -> String {
    let s = id.as_str();
    let fits = !s.is_empty()
        && s.len() <= h7_kernel::MAX_SEGMENT
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'));
    if fits { s.to_owned() } else { hashed(s) }
}

fn hashed(s: &str) -> String {
    let hex = blake3::hash(s.as_bytes()).to_hex();
    format!("h-{}", &hex.as_str()[..32])
}

/// The log entry kind of `body`, or `None` for events that are only live.
pub fn entry_kind(body: &EventBody) -> Option<&'static str> {
    Some(match body {
        EventBody::Started { .. } => kinds::SESSION_STARTED,
        EventBody::TurnStarted => kinds::TURN_STARTED,
        EventBody::TurnEnded { .. } => kinds::TURN_ENDED,
        EventBody::TextDelta { .. }
        | EventBody::ThinkingStarted
        | EventBody::ThinkingDelta { .. }
        | EventBody::ToolOutput { .. }
        | EventBody::ModelsOffered { .. }
        | EventBody::CommandsOffered { .. }
        | EventBody::SelectionReported { .. }
        | EventBody::ToolPrecheck { .. } => return None,
        EventBody::Text { .. } => kinds::TEXT,
        EventBody::Thinking { .. } => kinds::THINKING,
        EventBody::ToolCall { .. } => kinds::TOOL_CALL,
        EventBody::ToolResult { .. } => kinds::TOOL_RESULT,
        EventBody::ApprovalNeeded { .. } => kinds::APPROVAL_NEEDED,
        EventBody::Question { .. } => kinds::QUESTION,
        EventBody::ApprovalCancelled { .. } => kinds::APPROVAL_CANCELLED,
        EventBody::TaskEnded { .. } => kinds::TASK_ENDED,
        EventBody::SubagentSpawned { .. } => kinds::AGENT_STARTED,
        EventBody::SubagentProgress { .. } => kinds::AGENT_PROGRESS,
        EventBody::SubagentFinished { .. } => kinds::AGENT_ENDED,
        EventBody::SubagentUsage { .. } => kinds::AGENT_USAGE,
        EventBody::Usage { .. } => kinds::USAGE,
        EventBody::Limits(_) => kinds::LIMITS,
        EventBody::Compacted { .. } => kinds::COMPACTED,
        EventBody::ModelChanged { .. } => kinds::MODEL_CHANGED,
        EventBody::ModeChanged { .. } => kinds::MODE_CHANGED,
        EventBody::Goal { .. } => kinds::GOAL,
        EventBody::Hook { .. } => kinds::HOOK,
        EventBody::Notice { .. } => kinds::NOTICE,
    })
}

/// H7's tool whose result is a plugin's text: `h7.context_fetch` (plugin
/// API v3 23.3), on any backend.
const H7_FETCH: &str = "h7.context_fetch";

/// The taint of a result of H7's own tool `name`, as the agent names it:
/// `mcp__h7__h7_context_fetch` on a CLI, the H7 name on the `api`
/// backend. The thread logs the same text as `thread.context_pulled`.
fn h7_taint(name: &str) -> u32 {
    let h7 = plugin_tool_name(name);
    if h7.as_deref().unwrap_or(name) == H7_FETCH {
        taint::PLUGIN
    } else {
        taint::CLEAN
    }
}

fn log(thread: Address, kind: &'static str, body: RecordBody, taint: u32) -> Routed {
    Routed::Log(Record {
        thread,
        kind,
        body,
        taint,
    })
}

/// A report about a subagent rather than its own work: it may arrive after
/// the subagent ended (a CLI sends usage with or after the end), so it
/// never reopens one.
fn is_report(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::SubagentProgress { .. }
            | EventBody::SubagentFinished { .. }
            | EventBody::SubagentUsage { .. }
    )
}

fn is_subagent(body: &EventBody) -> bool {
    matches!(
        body,
        EventBody::SubagentSpawned { .. }
            | EventBody::SubagentProgress { .. }
            | EventBody::SubagentFinished { .. }
            | EventBody::SubagentUsage { .. }
    )
}

/// A child ended with its parent's turn gets the turn's status.
fn ended_with(status: &TurnStatus) -> SubagentStatus {
    match status {
        TurnStatus::Completed => SubagentStatus::Completed,
        TurnStatus::Failed => SubagentStatus::Failed,
        TurnStatus::Interrupted => SubagentStatus::Interrupted,
    }
}

impl Mirror {
    pub fn new(root: Address, policy: Arc<dyn TaintPolicy>) -> Mirror {
        Mirror::restore(root, policy, MirrorState::default())
    }

    /// The mirror of a new process that goes on after the one that left
    /// `state`. No subagent outlives its process: one that works again
    /// reopens.
    pub fn restore(root: Address, policy: Arc<dyn TaintPolicy>, state: MirrorState) -> Mirror {
        let mut agents: BTreeMap<AgentId, AgentEntry> = state.agents.into_iter().collect();
        for agent in agents.values_mut() {
            agent.open = false;
        }
        let used = agents.values().map(|a| a.address.clone()).collect();
        Mirror {
            root,
            policy,
            support: SubagentSupport::Mirrored,
            agents,
            used,
            tools: BTreeMap::new(),
        }
    }

    /// How much of its subagents the backend exposes (its manifest's
    /// `capabilities.subagents`).
    pub fn with_support(mut self, support: SubagentSupport) -> Mirror {
        self.support = support;
        self
    }

    pub fn state(&self) -> MirrorState {
        MirrorState {
            agents: self
                .agents
                .iter()
                .map(|(id, a)| (id.clone(), a.clone()))
                .collect(),
        }
    }

    pub fn root(&self) -> &Address {
        &self.root
    }

    pub fn address_of(&self, agent: &AgentId) -> Option<&Address> {
        self.agents.get(agent).map(|a| &a.address)
    }

    pub fn open_children(&self) -> Vec<Address> {
        self.agents
            .values()
            .filter(|a| a.open)
            .map(|a| a.address.clone())
            .collect()
    }

    pub fn route(&mut self, event: BackendEvent) -> Vec<Routed> {
        let BackendEvent { agent, body } = event;
        let mut out = Vec::new();
        if self.support == SubagentSupport::None && (agent.is_some() || is_subagent(&body)) {
            self.fold(body, &mut out);
            return out;
        }
        if agent.is_none()
            && self.support != SubagentSupport::Mirrored
            && let EventBody::TurnEnded { status, .. } = &body
        {
            self.end_open(ended_with(status), &mut out);
        }
        let target = match &agent {
            None => self.root.clone(),
            Some(a) if is_report(&body) => self.known(a, &mut out),
            Some(a) => self.ensure(a, &mut out),
        };
        let inner = if agent.is_some() {
            taint::OTHER_AGENT
        } else {
            taint::CLEAN
        };
        match body {
            EventBody::SubagentSpawned {
                id,
                kind,
                description,
                subagent_type,
                background,
                implicit,
            } => {
                let start = Start {
                    kind,
                    description,
                    subagent_type,
                    background,
                    implicit,
                };
                self.spawn(&target, inner, id, start, &mut out);
            }
            EventBody::SubagentProgress { id, summary } => {
                let child = self.known(&id, &mut out);
                let body = RecordBody::Event(EventBody::SubagentProgress { id, summary });
                out.push(log(child, kinds::AGENT_PROGRESS, body, taint::OTHER_AGENT));
            }
            EventBody::SubagentUsage {
                id,
                total_tokens,
                duration_ms,
            } => {
                let child = self.known(&id, &mut out);
                let body = RecordBody::Event(EventBody::SubagentUsage {
                    id,
                    total_tokens,
                    duration_ms,
                });
                out.push(log(child, kinds::AGENT_USAGE, body, taint::OTHER_AGENT));
            }
            EventBody::SubagentFinished { id, status, result } => {
                self.finish(id, status, result, &mut out)
            }
            body => match entry_kind(&body) {
                None => out.push(Routed::Live {
                    thread: target,
                    body,
                }),
                Some(kind) => {
                    let mut bits = inner;
                    match &body {
                        EventBody::ToolCall { id, name, .. } => {
                            self.tools.insert(id.clone(), name.clone());
                        }
                        EventBody::ToolResult { id, .. } => {
                            if let Some(name) = self.tools.remove(id) {
                                bits |= self.policy.tool_result(&name) | h7_taint(&name);
                            }
                        }
                        _ => {}
                    }
                    out.push(log(target, kind, RecordBody::Event(body), bits));
                }
            },
        }
        out
    }

    /// `None` support: every subagent event goes to one opaque child.
    fn fold(&mut self, body: EventBody, out: &mut Vec<Routed>) {
        let opaque = AgentId::new(OPAQUE_ID);
        let child = if is_report(&body) {
            self.known(&opaque, out)
        } else {
            self.ensure(&opaque, out)
        };
        let kind = if is_subagent(&body) {
            Some(kinds::AGENT_PROGRESS)
        } else {
            entry_kind(&body)
        };
        match kind {
            Some(kind) => out.push(log(
                child,
                kind,
                RecordBody::Event(body),
                taint::OTHER_AGENT,
            )),
            None => out.push(Routed::Live {
                thread: child,
                body,
            }),
        }
    }

    /// Ends every child still open, as the engine that ran them is gone.
    pub fn end_all(&mut self, status: SubagentStatus) -> Vec<Routed> {
        let mut out = Vec::new();
        self.end_open(status, &mut out);
        out
    }

    /// Ends every open child, each with no result of its own.
    fn end_open(&mut self, status: SubagentStatus, out: &mut Vec<Routed>) {
        let open: Vec<AgentId> = self
            .agents
            .iter()
            .filter(|(_, a)| a.open)
            .map(|(id, _)| id.clone())
            .collect();
        for id in open {
            self.finish(id, status, String::new(), out);
        }
    }

    /// The thread of `agent`: started implicitly under the root when
    /// unknown, reopened when finished.
    fn ensure(&mut self, agent: &AgentId, out: &mut Vec<Routed>) -> Address {
        match self.agents.get(agent).map(|a| (a.address.clone(), a.open)) {
            Some((address, true)) => address,
            Some((_, false)) => self.reopen(agent, out),
            None => {
                let root = self.root.clone();
                let start = Start {
                    kind: SubagentKind::Unknown,
                    description: String::new(),
                    subagent_type: None,
                    background: false,
                    implicit: true,
                };
                self.spawn(&root, taint::CLEAN, agent.clone(), start, out)
            }
        }
    }

    /// The thread of `agent` for a report about it: started implicitly
    /// when unknown, but left ended when finished.
    fn known(&mut self, agent: &AgentId, out: &mut Vec<Routed>) -> Address {
        match self.agents.get(agent) {
            Some(a) => a.address.clone(),
            None => self.ensure(agent, out),
        }
    }

    fn reopen(&mut self, agent: &AgentId, out: &mut Vec<Routed>) -> Address {
        let Some(entry) = self.agents.get_mut(agent) else {
            return self.root.clone();
        };
        entry.open = true;
        let (child, parent) = (entry.address.clone(), entry.parent.clone());
        let bits = if parent == self.root {
            taint::CLEAN
        } else {
            taint::OTHER_AGENT
        };
        let body = RecordBody::AgentReopened {
            child: child.clone(),
        };
        out.push(log(parent, kinds::AGENT_REOPENED, body.clone(), bits));
        out.push(log(child.clone(), kinds::AGENT_REOPENED, body, bits));
        child
    }

    fn spawn(
        &mut self,
        parent: &Address,
        bits: u32,
        id: AgentId,
        start: Start,
        out: &mut Vec<Routed>,
    ) -> Address {
        match self.agents.get(&id).map(|e| (e.open, e.address.clone())) {
            Some((true, address)) => return address,
            Some((false, _)) => return self.reopen(&id, out),
            None => {}
        }
        let child = self.child_address(parent, &id, &start.kind);
        let opaque = start.kind == SubagentKind::Workflow
            || start.background
            || self.support != SubagentSupport::Mirrored;
        self.used.insert(child.clone());
        self.agents.insert(
            id,
            AgentEntry {
                address: child.clone(),
                parent: parent.clone(),
                open: true,
                opaque,
            },
        );
        let body = RecordBody::AgentStarted {
            child: child.clone(),
            parent: parent.clone(),
            kind: start.kind,
            description: start.description,
            subagent_type: start.subagent_type,
            background: start.background,
            implicit: start.implicit,
            opaque,
        };
        out.push(log(
            parent.clone(),
            kinds::AGENT_STARTED,
            body.clone(),
            bits,
        ));
        out.push(log(child.clone(), kinds::AGENT_STARTED, body, bits));
        child
    }

    fn child_address(&self, parent: &Address, id: &AgentId, kind: &SubagentKind) -> Address {
        let segment_kind = if *kind == SubagentKind::Workflow {
            WORKFLOW_KIND
        } else {
            AGENT_KIND
        };
        let candidates = [agent_segment(id), hashed(id.as_str())];
        for segment in candidates {
            if let Ok(address) = parent.child(segment_kind, &segment)
                && !self.used.contains(&address)
            {
                return address;
            }
        }
        // Both forms are valid segments and the hash is unique per id, so
        // this is reached only for an id spawned twice under one parent,
        // which `spawn` already answered.
        parent.clone()
    }

    fn finish(
        &mut self,
        id: AgentId,
        status: SubagentStatus,
        result: String,
        out: &mut Vec<Routed>,
    ) {
        if !self.agents.contains_key(&id) {
            self.ensure(&id, out);
        }
        let Some(entry) = self.agents.get_mut(&id) else {
            return;
        };
        if !entry.open {
            return;
        }
        entry.open = false;
        let (child, parent) = (entry.address.clone(), entry.parent.clone());
        let body = RecordBody::AgentEnded {
            child: child.clone(),
            status,
            result,
        };
        out.push(log(
            child,
            kinds::AGENT_ENDED,
            body.clone(),
            taint::OTHER_AGENT,
        ));
        out.push(log(parent, kinds::AGENT_ENDED, body, taint::OTHER_AGENT));
    }
}

struct Start {
    kind: SubagentKind,
    description: String,
    subagent_type: Option<String>,
    background: bool,
    implicit: bool,
}
