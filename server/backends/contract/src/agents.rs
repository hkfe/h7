//! Which subagents a session has open, from the start calls, results and
//! task notices its stream shows: the parent-call tree a stream shows,
//! mirrored as events (spec 7.2). Ported from the spike's fakeback.

use std::collections::{HashMap, HashSet};

use crate::{AgentId, BackendEvent, EventBody, SubagentKind, SubagentStatus};

/// The most of a subagent's answer its `SubagentFinished` keeps, in bytes.
pub const MAX_RESULT: usize = 200;

/// The id prefix that marks an implicitly started agent as a skill.
pub const FORKED_SKILL: &str = "forked-command-";

/// A call that starts a subagent.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnRequest {
    pub id: AgentId,
    /// The agent whose stream holds the call; `None` for the main agent.
    pub parent: Option<AgentId>,
    pub kind: SubagentKind,
    pub description: String,
    pub subagent_type: Option<String>,
    /// It runs outside turns: only its task's end ends it.
    pub background: bool,
    /// No result ends it: the main turn's end does, as a completion.
    pub ends_with_turn: bool,
}

#[derive(Debug)]
struct Sub {
    parent: Option<AgentId>,
    background: bool,
    ends_with_turn: bool,
}

#[derive(Debug, Default)]
pub struct AgentTree {
    open: HashMap<AgentId, Sub>,
    /// Every agent ever started, open or not. Like `aliases`, it only grows
    /// for the life of a session: bounded by the agents it starts.
    seen: HashSet<AgentId>,
    /// Other names of an agent (a task id, an agent id) to its id.
    aliases: HashMap<String, AgentId>,
}

impl AgentTree {
    pub fn new() -> AgentTree {
        AgentTree::default()
    }

    pub fn is_open(&self, id: &AgentId) -> bool {
        self.open.contains_key(id)
    }

    pub fn open_count(&self) -> usize {
        self.open.len()
    }

    /// A start call. A second start of a known agent (it was seen through
    /// its messages first, or the call repeated in a split message) only
    /// corrects what it is: no second `SubagentSpawned`. A correction that
    /// would put the agent under itself or under its own descendant keeps
    /// its old parent, and a first start that would do so starts it under
    /// the main agent: parents always form a tree.
    pub fn spawn(&mut self, mut request: SpawnRequest) -> Vec<BackendEvent> {
        if !self.seen.insert(request.id.clone()) {
            let loops = request.parent.as_ref().is_some_and(|parent| {
                parent == &request.id || self.depth_under(parent, &request.id).is_some()
            });
            if let Some(sub) = self.open.get_mut(&request.id) {
                if !loops {
                    sub.parent = request.parent;
                }
                sub.background = request.background;
                sub.ends_with_turn = request.ends_with_turn;
            }
            return Vec::new();
        }
        // Open agents can already name it as their parent (their lines came
        // first), so even a new agent's parent can be its own descendant.
        if request.parent.as_ref().is_some_and(|parent| {
            parent == &request.id || self.depth_under(parent, &request.id).is_some()
        }) {
            request.parent = None;
        }
        self.open.insert(
            request.id.clone(),
            Sub {
                parent: request.parent.clone(),
                background: request.background,
                ends_with_turn: request.ends_with_turn,
            },
        );
        vec![BackendEvent::of(
            request.parent,
            EventBody::SubagentSpawned {
                id: request.id,
                kind: request.kind,
                description: request.description,
                subagent_type: request.subagent_type,
                background: request.background,
                implicit: false,
            },
        )]
    }

    /// A line names `id` as its agent: an agent never seen is started
    /// implicitly. `in_turn`: a main turn is open.
    pub fn touch(&mut self, id: &AgentId, in_turn: bool) -> Vec<BackendEvent> {
        if !self.seen.insert(id.clone()) {
            return Vec::new();
        }
        let kind = if id.as_str().starts_with(FORKED_SKILL) {
            SubagentKind::Skill
        } else {
            SubagentKind::Unknown
        };
        self.open.insert(
            id.clone(),
            Sub {
                parent: None,
                background: !in_turn,
                ends_with_turn: in_turn,
            },
        );
        vec![BackendEvent::main(EventBody::SubagentSpawned {
            id: id.clone(),
            kind,
            description: String::new(),
            subagent_type: None,
            background: !in_turn,
            implicit: true,
        })]
    }

    /// The result of call `id` arrived: it ends a foreground subagent. A
    /// background agent's call answers at once with its launch notice.
    /// Every agent still open under it ends first, as `Interrupted`, deepest
    /// first: nothing outlives the agent that started it.
    pub fn call_result(&mut self, id: &AgentId, output: &str, is_error: bool) -> Vec<BackendEvent> {
        if !matches!(self.open.get(id), Some(sub) if !sub.background) {
            return Vec::new();
        }
        let mut out = self.interrupt_descendants(id);
        let Some(sub) = self.open.remove(id) else {
            return out;
        };
        let status = if is_error {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Completed
        };
        out.push(finished(id.clone(), sub.parent, status, first_line(output)));
        out
    }

    /// Its task ended (a task notification, a closed peer agent). Every
    /// agent still open under it ends first, as `Interrupted`, deepest
    /// first: nothing outlives the agent that started it.
    pub fn task_ended(
        &mut self,
        id: &AgentId,
        status: SubagentStatus,
        summary: &str,
    ) -> Vec<BackendEvent> {
        if !self.open.contains_key(id) {
            return Vec::new();
        }
        let mut out = self.interrupt_descendants(id);
        if let Some(sub) = self.open.remove(id) {
            out.push(finished(
                id.clone(),
                sub.parent,
                status,
                cut(summary, MAX_RESULT).to_owned(),
            ));
        }
        out
    }

    /// A progress notice for an open agent; the summary is cut to
    /// `MAX_RESULT` like a final one.
    pub fn progress(&self, id: &AgentId, summary: &str) -> Vec<BackendEvent> {
        match self.open.get(id) {
            Some(sub) => vec![BackendEvent::of(
                sub.parent.clone(),
                EventBody::SubagentProgress {
                    id: id.clone(),
                    summary: cut(summary, MAX_RESULT).to_owned(),
                },
            )],
            None => Vec::new(),
        }
    }

    /// `other` (a task id, an agent id) names agent `id` too.
    pub fn alias(&mut self, other: &str, id: &AgentId) {
        if other != id.as_str() {
            self.aliases.insert(other.to_owned(), id.clone());
        }
    }

    /// The agent `name` names: an alias, or a seen agent's own id.
    pub fn resolve(&self, name: &str) -> Option<AgentId> {
        if let Some(id) = self.aliases.get(name) {
            return Some(id.clone());
        }
        let id = AgentId::new(name);
        self.seen.contains(&id).then_some(id)
    }

    /// The main turn ended: every open agent not running in the background
    /// (itself or through an ancestor) ends, deepest first, then in id
    /// order: like a task's end, no child ends after its parent.
    pub fn turn_ended(&mut self, is_error: bool) -> Vec<BackendEvent> {
        let mut ending: Vec<(usize, AgentId, SubagentStatus)> = self
            .open
            .iter()
            .filter(|(id, _)| !self.in_background(id))
            .map(|(id, sub)| {
                let status = match (sub.ends_with_turn, is_error) {
                    (true, _) => SubagentStatus::Completed,
                    (false, true) => SubagentStatus::Failed,
                    (false, false) => SubagentStatus::Interrupted,
                };
                (self.depth(id), id.clone(), status)
            })
            .collect();
        ending.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        ending
            .into_iter()
            .filter_map(|(_, id, status)| {
                let sub = self.open.remove(&id)?;
                Some(finished(id, sub.parent, status, String::new()))
            })
            .collect()
    }

    /// Ends every open agent under `id` as `Interrupted`, deepest first.
    fn interrupt_descendants(&mut self, id: &AgentId) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        for child in self.descendants(id) {
            if let Some(sub) = self.open.remove(&child) {
                out.push(finished(
                    child,
                    sub.parent,
                    SubagentStatus::Interrupted,
                    String::new(),
                ));
            }
        }
        out
    }

    /// The open agents under `id` (never `id` itself), deepest first, then
    /// in id order.
    fn descendants(&self, id: &AgentId) -> Vec<AgentId> {
        let mut found: Vec<(usize, AgentId)> = self
            .open
            .keys()
            .filter(|other| *other != id)
            .filter_map(|other| {
                self.depth_under(other, id)
                    .map(|depth| (depth, other.clone()))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        found.into_iter().map(|(_, other)| other).collect()
    }

    /// How many steps up from `other` its ancestor `ancestor` is, if it is one.
    fn depth_under(&self, other: &AgentId, ancestor: &AgentId) -> Option<usize> {
        let mut at = self.open.get(other)?.parent.as_ref();
        // Bounded: parents form a tree, but never loop on bad input.
        for depth in 1..=self.open.len() {
            let parent = at?;
            if parent == ancestor {
                return Some(depth);
            }
            at = self.open.get(parent)?.parent.as_ref();
        }
        None
    }

    /// How many open ancestors `id` has.
    fn depth(&self, id: &AgentId) -> usize {
        let mut depth = 0;
        let mut at = self.open.get(id).and_then(|sub| sub.parent.as_ref());
        // Bounded: parents form a tree, but never loop on bad input.
        while let Some(parent) = at {
            let Some(sub) = self.open.get(parent) else {
                break;
            };
            depth += 1;
            if depth > self.open.len() {
                break;
            }
            at = sub.parent.as_ref();
        }
        depth
    }

    fn in_background(&self, id: &AgentId) -> bool {
        let mut at = Some(id);
        // Bounded: parents form a tree, but never loop on bad input.
        for _ in 0..=self.open.len() {
            let Some(sub) = at.and_then(|id| self.open.get(id)) else {
                return false;
            };
            if sub.background {
                return true;
            }
            at = sub.parent.as_ref();
        }
        false
    }
}

fn finished(
    id: AgentId,
    parent: Option<AgentId>,
    status: SubagentStatus,
    result: String,
) -> BackendEvent {
    BackendEvent::of(parent, EventBody::SubagentFinished { id, status, result })
}

fn first_line(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| cut(line, MAX_RESULT).to_owned())
        .unwrap_or_default()
}

/// `text` cut to at most `max` bytes, on a char boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
