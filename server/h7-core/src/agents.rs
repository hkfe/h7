//! Claude's subagents (its `Task` tool) and todo lists, followed from a
//! session's events.
//!
//! A subagent starts with a `Task` (or `Agent`) tool call; what it does
//! arrives as [`Event::Nested`] events under that call's id; it ends with
//! the call's result (in its parent's stream, for a Task inside a Task or
//! inside a forked skill). One started with `run_in_background` gets its
//! call's result at once, a launch notice: it works on, and ends with the
//! CLI's task notification ([`Event::TaskEnded`]). While one of its
//! approvals or questions is open it is waiting. Its todos are its latest
//! `TodoWrite`; the main agent's are kept apart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use h7_backend::Event;
use serde::Serialize;
use serde_json::{Value, json};

/// Tools that start a subagent.
const TASK_TOOLS: &[&str] = &["Task", "Agent"];
const TODO_TOOL: &str = "TodoWrite";

/// The `parent_tool_use_id` of a forked skill's (`/<skill>`) forwarded
/// messages. They come after the skill finished, with no tool call to end
/// it: such an agent is done as soon as it is seen.
const FORKED_SKILL: &str = "forked-command-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    Waiting,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Todo {
    pub content: String,
    /// `pending`, `in_progress` or `completed`.
    pub status: String,
    pub active_form: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Agent {
    /// The id of the tool call that started it.
    pub id: String,
    /// 1 for the session's first subagent, and so on.
    pub n: u32,
    /// The task's description, else its agent type.
    pub name: String,
    /// The agent type (`general-purpose`, ...), if given.
    pub kind: String,
    pub state: AgentState,
    /// What it does now (or last did), e.g. `Bash cargo test`.
    pub action: Option<String>,
    /// Unix time in milliseconds.
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// Tool calls so far.
    pub tools: u32,
    /// Output tokens so far.
    pub tokens: u64,
    pub todos: Vec<Todo>,
    /// The first line of its result, once it ended.
    pub result: Option<String>,
    /// The main todo in progress when it started (the first, if several).
    pub todo: Option<String>,
}

/// What changed, for the session's listeners.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// An agent's new state.
    Agent(Agent),
    /// One event of an agent's own stream; `index` counts from 0 per agent.
    Event {
        agent_id: String,
        index: u64,
        event: Event,
    },
    /// The main agent's todo list.
    Todos(Vec<Todo>),
    /// An open approval or question of an agent that ended: it can no
    /// longer be answered. The session withdraws it.
    Withdrawn(String),
}

struct Entry {
    agent: Agent,
    events: Vec<Event>,
    /// Started with `run_in_background`.
    background: bool,
    /// Once a background agent's launch notice came: its task id (the
    /// notice's `agentId`, empty if it gave none).
    launched: Option<String>,
    /// The agent whose own Task started it, for a nested agent.
    parent: Option<String>,
}

#[derive(Default)]
pub struct Agents {
    cwd: PathBuf,
    entries: Vec<Entry>,
    /// Tool call id (the Task's, or one of a subagent's calls) to agent id.
    owners: HashMap<String, String>,
    /// Open approvals and questions of subagents: request id to agent id.
    waiting: HashMap<String, String>,
    todos: Vec<Todo>,
}

impl Agents {
    /// `cwd`: the folder paths in actions are shown relative to.
    pub fn new(cwd: &Path) -> Agents {
        Agents {
            cwd: cwd.to_path_buf(),
            ..Agents::default()
        }
    }

    /// No subagent and no todos seen.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.todos.is_empty()
    }

    pub fn list(&self) -> Vec<Agent> {
        self.entries.iter().map(|e| e.agent.clone()).collect()
    }

    pub fn todos(&self) -> Vec<Todo> {
        self.todos.clone()
    }

    /// True while a subagent runs or waits for an answer.
    pub fn active(&self) -> bool {
        (self.entries.iter())
            .any(|e| matches!(e.agent.state, AgentState::Running | AgentState::Waiting))
    }

    /// An agent and its own events so far.
    pub fn get(&self, id: &str) -> Option<(Agent, Vec<Event>)> {
        self.entry(id).map(|e| (e.agent.clone(), e.events.clone()))
    }

    /// The agent an approval or question is from, if a subagent's.
    pub fn for_request(&self, request_id: &str) -> Option<String> {
        self.waiting.get(request_id).cloned()
    }

    /// The subagent that made tool call `call`, if a subagent did.
    pub fn owner_of_call(&self, call: &str) -> Option<String> {
        self.owners.get(call).cloned()
    }

    /// Whether `event` is an approval or question of a subagent that failed
    /// already: it can no longer be answered, so it is withdrawn, never
    /// allowed (not even by a rule).
    pub fn asks_for_failed(&self, event: &Event) -> bool {
        let (Event::ApprovalNeeded {
            tool_use_id: Some(call),
            ..
        }
        | Event::Question {
            tool_use_id: Some(call),
            ..
        }) = event
        else {
            return false;
        };
        (self.owners.get(call))
            .and_then(|agent_id| self.entry(agent_id))
            .is_some_and(|e| e.agent.state == AgentState::Failed)
    }

    /// Follows one event at `now_ms`; what changed.
    pub fn fold(&mut self, event: &Event, now_ms: u64) -> Vec<Change> {
        match event {
            Event::ToolCall { id, name, input } if TASK_TOOLS.contains(&name.as_str()) => {
                vec![Change::Agent(self.start(id, input, now_ms))]
            }
            Event::ToolCall { name, input, .. } if name == TODO_TOOL => {
                self.todos = todos(input);
                vec![Change::Todos(self.todos.clone())]
            }
            Event::ToolResult {
                id,
                output,
                is_error,
            } => self.end(id, output, *is_error, now_ms),
            Event::TaskEnded {
                task_id,
                tool_use_id,
                status,
                summary,
            } => self.task_ended(task_id, tool_use_id.as_deref(), status, summary, now_ms),
            Event::Nested { parent, event } => self.nested(parent, event, now_ms),
            Event::ApprovalNeeded {
                request_id,
                tool_use_id: Some(call),
                ..
            }
            | Event::Question {
                request_id,
                tool_use_id: Some(call),
                ..
            } => {
                // One that comes after its agent failed (held for the hooks
                // while the agent failed with its parent, say) can no longer
                // be answered. A forked skill shows as done at once, yet its
                // calls still ask.
                if self.asks_for_failed(event) {
                    return vec![Change::Withdrawn(request_id.clone())];
                }
                let Some(agent_id) = self.owners.get(call).cloned() else {
                    return Vec::new();
                };
                self.waiting.insert(request_id.clone(), agent_id.clone());
                self.set_state(&agent_id, AgentState::Waiting)
            }
            Event::ApprovalCancelled { request_id } | Event::ApprovalResolved { request_id } => {
                self.answered(request_id)
            }
            Event::Ended { .. } => {
                self.waiting.clear();
                let open: Vec<String> = self
                    .entries
                    .iter()
                    .filter(|e| matches!(e.agent.state, AgentState::Running | AgentState::Waiting))
                    .map(|e| e.agent.id.clone())
                    .collect();
                // A child may have failed with its parent already.
                let mut changes = Vec::new();
                for id in open {
                    if self.entry(&id).is_some_and(|e| {
                        matches!(e.agent.state, AgentState::Running | AgentState::Waiting)
                    }) {
                        changes.extend(self.finish(&id, AgentState::Failed, "stopped", now_ms));
                    }
                }
                changes
            }
            _ => Vec::new(),
        }
    }

    /// An approval or question was answered (or withdrawn): its agent runs on.
    pub fn answered(&mut self, request_id: &str) -> Vec<Change> {
        let Some(agent_id) = self.waiting.remove(request_id) else {
            return Vec::new();
        };
        if self.waiting.values().any(|a| *a == agent_id) {
            return Vec::new();
        }
        self.set_state(&agent_id, AgentState::Running)
    }

    fn start(&mut self, id: &str, input: &Value, now_ms: u64) -> Agent {
        let kind = str_field(input, "subagent_type");
        let name = match str_field(input, "description") {
            d if !d.is_empty() => d,
            _ if !kind.is_empty() => kind.clone(),
            _ => "agent".into(),
        };
        let agent = Agent {
            id: id.into(),
            n: self.entries.len() as u32 + 1,
            name,
            kind,
            state: AgentState::Running,
            action: None,
            started_at: now_ms,
            ended_at: None,
            tools: 0,
            tokens: 0,
            todos: Vec::new(),
            result: None,
            todo: (self.todos.iter())
                .find(|t| t.status == "in_progress")
                .map(|t| t.content.clone()),
        };
        self.owners.insert(id.into(), id.into());
        self.entries.push(Entry {
            agent: agent.clone(),
            events: Vec::new(),
            background: input["run_in_background"].as_bool() == Some(true),
            launched: None,
            parent: None,
        });
        agent
    }

    fn end(&mut self, id: &str, output: &str, is_error: bool, now_ms: u64) -> Vec<Change> {
        let Some(entry) = self.entry_mut(id) else {
            return Vec::new();
        };
        // A background agent's call is answered at once with a launch
        // notice ("Async agent launched successfully."); the agent works on.
        let first = output.trim_start().lines().next().unwrap_or_default();
        let notice = first.starts_with("Async agent launched")
            || (entry.background && first.to_ascii_lowercase().contains("launched"));
        if !is_error
            && notice
            && entry.launched.is_none()
            && matches!(entry.agent.state, AgentState::Running | AgentState::Waiting)
        {
            entry.launched = Some(task_id(output));
            return Vec::new();
        }
        let state = if is_error {
            AgentState::Failed
        } else {
            AgentState::Done
        };
        // The answer's first line, not the CLI's `agentId:` or `<usage>` lines.
        let line = (output.lines().map(str::trim))
            .find(|l| !l.is_empty() && !l.starts_with("agentId:") && !l.starts_with("<usage>"));
        self.finish(id, state, line.unwrap_or_default(), now_ms)
    }

    /// A background task ended: the agent it is, if one still works.
    fn task_ended(
        &mut self,
        task_id: &str,
        tool_use_id: Option<&str>,
        status: &str,
        summary: &str,
        now_ms: u64,
    ) -> Vec<Change> {
        let found = self.entries.iter().find(|e| {
            matches!(e.agent.state, AgentState::Running | AgentState::Waiting)
                && (tool_use_id == Some(e.agent.id.as_str())
                    || (!task_id.is_empty() && e.launched.as_deref() == Some(task_id)))
        });
        let Some(id) = found.map(|e| e.agent.id.clone()) else {
            return Vec::new();
        };
        let state = if status == "completed" {
            AgentState::Done
        } else {
            AgentState::Failed
        };
        let line = summary.lines().map(str::trim).find(|l| !l.is_empty());
        self.finish(&id, state, line.unwrap_or(status), now_ms)
    }

    fn finish(&mut self, id: &str, state: AgentState, result: &str, now_ms: u64) -> Vec<Change> {
        let mut open: Vec<String> = (self.waiting.iter())
            .filter(|(_, a)| *a == id)
            .map(|(request, _)| request.clone())
            .collect();
        open.sort();
        self.waiting.retain(|_, a| a != id);
        let Some(entry) = self.entry_mut(id) else {
            return Vec::new();
        };
        let agent = &mut entry.agent;
        agent.state = state;
        agent.ended_at = Some(now_ms);
        agent.result = (!result.is_empty()).then(|| cut(result, 160));
        let mut changes = vec![Change::Agent(agent.clone())];
        changes.extend(open.into_iter().map(Change::Withdrawn));
        // A failed agent (stopped, say) gets no result for the Tasks it was
        // still waiting on: those children failed with it. A launched
        // background child works on.
        if state == AgentState::Failed {
            let children: Vec<String> = (self.entries.iter())
                .filter(|e| {
                    e.parent.as_deref() == Some(id)
                        && e.launched.is_none()
                        && matches!(e.agent.state, AgentState::Running | AgentState::Waiting)
                })
                .map(|e| e.agent.id.clone())
                .collect();
            for child in children {
                changes.extend(self.finish(&child, AgentState::Failed, "stopped", now_ms));
            }
        }
        changes
    }

    fn nested(&mut self, parent: &str, event: &Event, now_ms: u64) -> Vec<Change> {
        let mut changes = Vec::new();
        if self.entry(parent).is_none() {
            if parent.starts_with(FORKED_SKILL) {
                self.start(parent, &json!({"description": "skill"}), now_ms);
                changes = self.finish(parent, AgentState::Done, "", now_ms);
            } else {
                // A subagent whose Task call came before H7 saw the session.
                self.start(parent, &Value::Null, now_ms);
            }
        }
        let cwd = self.cwd.clone();
        let mut owned = None;
        let Some(entry) = self.entry_mut(parent) else {
            return Vec::new();
        };
        let index = entry.events.len() as u64;
        entry.events.push(event.clone());
        changes.push(Change::Event {
            agent_id: parent.into(),
            index,
            event: event.clone(),
        });
        let agent = &mut entry.agent;
        let changed = match event {
            Event::ToolCall { id, name, input } => {
                owned = Some(id.clone());
                agent.tools += 1;
                agent.action = Some(action(name, input, &cwd));
                if name == TODO_TOOL {
                    agent.todos = todos(input);
                }
                true
            }
            Event::Usage { output_tokens } => {
                agent.tokens += output_tokens;
                true
            }
            _ => false,
        };
        if changed {
            changes.push(Change::Agent(agent.clone()));
        }
        // A subagent's own Task starts a child agent, named from its call,
        // so its result, launch notice and later text all find it.
        if let Event::ToolCall { id, name, input } = event
            && TASK_TOOLS.contains(&name.as_str())
            && self.entry(id).is_none()
        {
            changes.push(Change::Agent(self.start(id, input, now_ms)));
            if let Some(child) = self.entry_mut(id) {
                child.parent = Some(parent.into());
            }
        }
        // The call itself is the parent's: an approval for it makes the
        // parent wait.
        if let Some(call) = owned {
            self.owners.insert(call, parent.into());
        }
        // A subagent's own Task (or a forked skill's) is answered in its
        // parent's stream: that ends the child agent.
        if let Event::ToolResult {
            id,
            output,
            is_error,
        } = event
            && id != parent
            && self.entry(id).is_some()
        {
            changes.extend(self.end(id, output, *is_error, now_ms));
        }
        changes
    }

    fn set_state(&mut self, id: &str, state: AgentState) -> Vec<Change> {
        let Some(entry) = self.entry_mut(id) else {
            return Vec::new();
        };
        if matches!(entry.agent.state, AgentState::Done | AgentState::Failed)
            || entry.agent.state == state
        {
            return Vec::new();
        }
        entry.agent.state = state;
        vec![Change::Agent(entry.agent.clone())]
    }

    fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.agent.id == id)
    }

    fn entry_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.agent.id == id)
    }
}

/// The `agentId` of a background agent's launch notice, else empty.
fn task_id(notice: &str) -> String {
    (notice.lines())
        .find_map(|l| l.trim().strip_prefix("agentId:"))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_default()
        .to_string()
}

/// A `TodoWrite` call's list.
pub fn todos(input: &Value) -> Vec<Todo> {
    input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| Todo {
            content: str_field(t, "content"),
            status: match str_field(t, "status") {
                s if s.is_empty() => "pending".into(),
                s => s,
            },
            active_form: Some(str_field(t, "activeForm")).filter(|s| !s.is_empty()),
        })
        .collect()
}

/// A tool call in a few words: `Bash cargo test`, `Read src/lib.rs`.
pub fn action(name: &str, input: &Value, cwd: &Path) -> String {
    let path = |key: &str| relative(&str_field(input, key), cwd);
    let (verb, arg) = match name {
        "Bash" | "PowerShell" => (
            "Bash",
            str_field(input, "command")
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        ),
        "Read" => ("Read", path("file_path")),
        "Write" => ("Write", path("file_path")),
        "Edit" | "MultiEdit" => ("Edit", path("file_path")),
        "Grep" => {
            let at = str_field(input, "path");
            let at = if at.is_empty() {
                String::new()
            } else {
                format!(" {}", relative(&at, cwd))
            };
            ("Search", format!("\"{}\"{at}", str_field(input, "pattern")))
        }
        "Glob" => ("Search", str_field(input, "pattern")),
        "WebFetch" => ("Fetch", str_field(input, "url")),
        "WebSearch" => ("Search", str_field(input, "query")),
        TODO_TOOL => ("Todos", String::new()),
        other => (other, String::new()),
    };
    cut(format!("{verb} {arg}").trim(), 120)
}

/// `path` relative to `cwd` when it is inside it; else `path` as it is.
/// Whole folder names only: `C:\work\h7-review` is not inside `C:\work\h7`.
fn relative(path: &str, cwd: &Path) -> String {
    let base = cwd.to_string_lossy();
    let separator = |c: char| c == '\\' || c == '/';
    let inside = path
        .get(..base.len())
        .is_some_and(|start| !base.is_empty() && start.eq_ignore_ascii_case(&base));
    match path.get(base.len()..) {
        Some(rest)
            if inside
                && !rest.is_empty()
                && (rest.starts_with(separator) || base.ends_with(separator)) =>
        {
            rest.trim_start_matches(separator).to_string()
        }
        _ => path.to_string(),
    }
}

fn str_field(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}
