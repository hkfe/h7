//! Subagent keys the Claude stream carries beside `parent_tool_use_id`:
//! `agent_id`, `parent_agent_id`, `task_started`, and the `AgentOutput` of a
//! Task call (PROBE.md). One canonical id per subagent: its start call's id.

use std::collections::BTreeMap;

use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{AgentId, BackendEvent, EventBody, LineHandler};
use serde_json::Value;

/// What one raw line says about subagents.
#[derive(Debug, Default)]
struct Facts {
    agent_id: Option<String>,
    parent_agent_id: Option<String>,
    parent_tool_use_id: Option<String>,
    task_started: Option<(String, String)>,
    output: Option<Output>,
}

#[derive(Debug)]
struct Output {
    tool_use_id: String,
    agent_id: Option<String>,
    total_tokens: Option<u64>,
    duration_ms: Option<u64>,
}

impl Facts {
    fn of(line: &str) -> Facts {
        // Every rule below needs one of these keys: skip the parse for the
        // other lines (they can be megabytes).
        let relevant = ["agent_id", "task_started", "tool_use_result"]
            .iter()
            .any(|key| line.contains(key));
        if !relevant {
            return Facts::default();
        }
        let Ok(value) = serde_json::from_str::<Value>(&lenient(line)) else {
            return Facts::default();
        };
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let task_started = (value["type"] == "system" && value["subtype"] == "task_started")
            .then(|| Some((text(&value["task_id"])?, text(&value["tool_use_id"])?)))
            .flatten();
        let result = &value["tool_use_result"];
        let output = (value["type"] == "user" && result.is_object())
            .then(|| {
                let tool_use_id = (value["message"]["content"].as_array()?.iter())
                    .find(|block| block["type"] == "tool_result")
                    .and_then(|block| text(&block["tool_use_id"]))?;
                Some(Output {
                    tool_use_id,
                    agent_id: text(&result["agentId"]),
                    total_tokens: result["totalTokens"].as_u64(),
                    duration_ms: result["totalDurationMs"].as_u64(),
                })
            })
            .flatten();
        Facts {
            agent_id: text(&value["agent_id"]),
            parent_agent_id: text(&value["parent_agent_id"]),
            parent_tool_use_id: text(&value["parent_tool_use_id"]),
            task_started,
            output,
        }
    }
}

/// A [`LineHandler`] that puts one canonical [`AgentId`] on every subagent
/// event of `inner`.
#[derive(Debug)]
pub struct AgentKeys<H: LineHandler> {
    inner: H,
    /// Other names of a subagent (`agent_id`, `task_id`, a later call's id)
    /// to its canonical id.
    aliases: BTreeMap<String, AgentId>,
    /// Implicit subagents re-parented by `parent_agent_id`: child to parent.
    parents: BTreeMap<AgentId, AgentId>,
}

impl<H: LineHandler> AgentKeys<H> {
    pub fn new(inner: H) -> AgentKeys<H> {
        AgentKeys {
            inner,
            aliases: BTreeMap::new(),
            parents: BTreeMap::new(),
        }
    }

    pub fn inner(&self) -> &H {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut H {
        &mut self.inner
    }

    /// The canonical id an `agent_id` or later tool use id stands for;
    /// `None` for a canonical id or a name never seen.
    pub fn resolve(&self, name: &str) -> Option<&AgentId> {
        self.aliases.get(name)
    }

    fn canon(&self, name: &str) -> AgentId {
        self.aliases
            .get(name)
            .cloned()
            .unwrap_or_else(|| AgentId::new(name))
    }

    /// `name` is `target` (first one wins, never itself).
    fn alias(&mut self, name: &str, target: &str) {
        let target = self.canon(target);
        if name != target.as_str() && !self.aliases.contains_key(name) {
            self.aliases.insert(name.to_owned(), target);
        }
    }

    fn learn_before(&mut self, facts: &Facts) {
        if let Some((task, call)) = &facts.task_started {
            self.alias(task, call);
        }
        if let (Some(agent), Some(call)) = (&facts.agent_id, &facts.parent_tool_use_id) {
            match self.aliases.get(agent).cloned() {
                // A known agent under another call: that call is it too.
                Some(known) if known.as_str() != call => self.alias(call, known.as_str()),
                Some(_) => {}
                None => self.alias(agent, call),
            }
        }
    }

    fn learn_after(&mut self, facts: &Facts) {
        if let Some(Output {
            tool_use_id,
            agent_id: Some(agent),
            ..
        }) = &facts.output
        {
            self.alias(agent, tool_use_id);
        }
    }

    /// The parent of subagent `id`: the parser's tag, unless `id` was
    /// re-parented and the parser has no tag for it.
    fn parent_of(&self, id: &AgentId, agent: Option<AgentId>) -> Option<AgentId> {
        agent.or_else(|| self.parents.get(id).cloned())
    }

    fn rewrite(&mut self, facts: &Facts, events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        let owner = facts
            .parent_tool_use_id
            .is_none()
            .then(|| {
                facts
                    .agent_id
                    .as_deref()
                    .and_then(|a| self.aliases.get(a))
                    .cloned()
            })
            .flatten();
        let parent = facts
            .parent_agent_id
            .as_deref()
            .and_then(|p| self.aliases.get(p))
            .cloned();
        let mut out = Vec::with_capacity(events.len() + 1);
        for event in events {
            let BackendEvent { agent, body } = event;
            let mut agent = agent
                .map(|a| self.canon(a.as_str()))
                .or_else(|| owner.clone());
            let body = match body {
                EventBody::SubagentSpawned {
                    id,
                    kind,
                    description,
                    subagent_type,
                    background,
                    implicit,
                } => {
                    if implicit && self.aliases.contains_key(id.as_str()) {
                        continue;
                    }
                    let id = self.canon(id.as_str());
                    if implicit && let Some(parent) = parent.as_ref().filter(|p| **p != id) {
                        agent = Some(parent.clone());
                        self.parents.insert(id.clone(), parent.clone());
                    }
                    EventBody::SubagentSpawned {
                        id,
                        kind,
                        description,
                        subagent_type,
                        background,
                        implicit,
                    }
                }
                EventBody::SubagentProgress { id, summary } => {
                    let id = self.canon(id.as_str());
                    agent = self.parent_of(&id, agent);
                    EventBody::SubagentProgress { id, summary }
                }
                EventBody::SubagentFinished { id, status, result } => {
                    let id = self.canon(id.as_str());
                    agent = self.parent_of(&id, agent);
                    let usage = facts
                        .output
                        .as_ref()
                        .filter(|o| self.canon(&o.tool_use_id) == id)
                        .filter(|o| o.total_tokens.is_some() || o.duration_ms.is_some())
                        .map(|o| EventBody::SubagentUsage {
                            id: id.clone(),
                            total_tokens: o.total_tokens.unwrap_or(0),
                            duration_ms: o.duration_ms.unwrap_or(0),
                        });
                    out.push(BackendEvent::of(
                        agent.clone(),
                        EventBody::SubagentFinished { id, status, result },
                    ));
                    if let Some(usage) = usage {
                        out.push(BackendEvent::of(agent, usage));
                    }
                    continue;
                }
                EventBody::SubagentUsage {
                    id,
                    total_tokens,
                    duration_ms,
                } => {
                    let id = self.canon(id.as_str());
                    agent = self.parent_of(&id, agent);
                    EventBody::SubagentUsage {
                        id,
                        total_tokens,
                        duration_ms,
                    }
                }
                other => other,
            };
            out.push(BackendEvent::of(agent, body));
        }
        out
    }
}

impl<H: LineHandler> LineHandler for AgentKeys<H> {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let facts = Facts::of(line);
        // Aliases this line reveals apply to its own events; the `agentId`
        // of a call's result applies from the next line on.
        self.learn_before(&facts);
        let events = self.inner.line(line);
        let out = self.rewrite(&facts, events);
        self.learn_after(&facts);
        out
    }

    fn end(&mut self) -> Vec<BackendEvent> {
        let events = self.inner.end();
        self.rewrite(&Facts::default(), events)
    }

    fn take_replies(&mut self) -> Vec<String> {
        self.inner.take_replies()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.inner.take_responses()
    }
}
