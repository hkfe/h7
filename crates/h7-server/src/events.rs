//! Core events as protocol events.

use std::time::Instant;

use h7_core::Event as Core;
use h7_protocol::{Agent, AgentState, Event, Level, Question, QuestionOption, Todo};

/// The largest event clients get, as JSON. A larger one (a huge tool
/// result, say) has its long texts cut: see [`fit`].
pub const MAX_EVENT: usize = 1024 * 1024;

/// What an approval or question may take: its input is what the user
/// edits, so it is cut only past this.
pub const MAX_ASK: usize = 8 * 1024 * 1024;

/// How much of each long text a cut event keeps.
const KEEP: usize = 64 * 1024;

/// The protocol event for a core event, if clients see it, cut to fit (see
/// [`fit`]). Model and mode changes show as `status` events instead (see
/// [`Status`]).
pub fn convert(event: &Core) -> Option<Event> {
    convert_whole(event).map(fit)
}

/// The size of `event` as JSON.
pub fn size(event: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    let _ = serde_json::to_writer(&mut count, event);
    count.0
}

/// `event`, or, if it is larger than [`MAX_EVENT`] ([`MAX_ASK`] for an
/// approval or question), the same event with each long text cut to its
/// start and a note of how much was left out. One that is still too large
/// becomes a notice saying so. Every event then fits a line.
pub fn fit(event: Event) -> Event {
    let max = match event {
        Event::ApprovalNeeded { .. } | Event::Question { .. } => MAX_ASK,
        _ => MAX_EVENT,
    };
    if size(&event) <= max {
        return event;
    }
    let cut = serde_json::to_value(&event)
        .ok()
        .map(|mut value| {
            cut_texts(&mut value);
            value
        })
        .and_then(|value| serde_json::from_value::<Event>(value).ok())
        .filter(|cut| size(cut) <= max);
    cut.unwrap_or_else(|| notice("an event too large to show was left out", Level::Warn))
}

/// Cuts every string in `value` longer than [`KEEP`] bytes.
fn cut_texts(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) if text.len() > KEEP => {
            let mut at = KEEP;
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            let left = text.len() - at;
            text.truncate(at);
            text.push_str(&format!("\n[{left} more bytes cut]"));
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(cut_texts),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(cut_texts),
        _ => {}
    }
}

fn convert_whole(event: &Core) -> Option<Event> {
    Some(match event.clone() {
        Core::Started {
            session_id,
            model,
            cwd,
            tools,
            mcp_servers,
            slash_commands,
            ..
        } => Event::Started {
            session_id,
            model,
            cwd,
            tools,
            mcp_servers,
            slash_commands,
        },
        Core::UserMessage { text } => Event::User { text },
        Core::TextDelta { text } => Event::TextDelta { text },
        Core::ThinkingDelta { text } => Event::ThinkingDelta { text },
        Core::Text { text } => Event::Text { text },
        Core::ToolOutput { id, text } => Event::ToolOutput { id, text },
        // `Blocks` turns these into events: they need the session's state.
        Core::ThinkingStarted | Core::Thinking { .. } | Core::Usage { .. } => return None,
        Core::ToolCall { id, name, input } => Event::ToolCall { id, name, input },
        Core::ToolResult {
            id,
            output,
            is_error,
        } => Event::ToolResult {
            id,
            output,
            is_error,
        },
        Core::ApprovalNeeded {
            request_id,
            tool,
            input,
            tool_use_id,
        } => Event::ApprovalNeeded {
            always: h7_core::Rule::for_request(&tool, &input).map(|r| r.label()),
            request_id,
            tool,
            input,
            agent_id: None,
            tool_use_id,
        },
        Core::Question {
            request_id,
            questions,
            tool_use_id,
            ..
        } => Event::Question {
            request_id,
            questions: questions.into_iter().map(question).collect(),
            agent_id: None,
            tool_use_id,
        },
        Core::ApprovalCancelled { request_id } => Event::ApprovalCancelled { request_id },
        Core::ApprovalResolved { request_id } => Event::ApprovalResolved { request_id },
        Core::Compacted { .. } => notice("conversation compacted", Level::Info),
        Core::Notice { text } => notice(&text, Level::Info),
        Core::TurnEnded {
            usage,
            context_tokens,
            context_window,
            cost_usd,
            duration_ms,
            ..
        } => Event::TurnEnded {
            usage,
            cost_usd,
            duration_ms,
            context_used: context_tokens,
            context_window,
        },
        Core::Ended { reason } => Event::Ended { reason },
        Core::ModelChanged { .. } | Core::ModeChanged { .. } | Core::EffortChanged { .. } => {
            return None;
        }
        // Subagent events come as `agent_event`s (see [`nested`]).
        Core::Nested { .. } => return None,
    })
}

/// One event of subagent `agent_id`'s own stream, as clients see it:
/// thinking is named after the agent and its index; token counts are in
/// the agent's `tokens` instead.
pub fn nested(agent_id: &str, index: u64, event: &Core) -> Option<Event> {
    let inner = match event {
        Core::Thinking { text } => Event::Thinking {
            id: format!("{agent_id}-t{index}"),
            text: text.clone(),
            duration_ms: None,
        },
        Core::Usage { .. } => return None,
        other => convert(other)?,
    };
    Some(Event::AgentEvent {
        agent_id: agent_id.into(),
        index,
        event: Box::new(inner),
    })
}

pub fn agent(a: &h7_core::Agent) -> Agent {
    Agent {
        id: a.id.clone(),
        n: a.n,
        name: a.name.clone(),
        kind: a.kind.clone(),
        state: match a.state {
            h7_core::AgentState::Running => AgentState::Running,
            h7_core::AgentState::Waiting => AgentState::Waiting,
            h7_core::AgentState::Done => AgentState::Done,
            h7_core::AgentState::Failed => AgentState::Failed,
        },
        action: a.action.clone(),
        started_at: a.started_at,
        ended_at: a.ended_at,
        tools: a.tools,
        tokens: a.tokens,
        todos: todos(&a.todos),
        result: a.result.clone(),
    }
}

pub fn todos(list: &[h7_core::Todo]) -> Vec<Todo> {
    list.iter()
        .map(|t| Todo {
            content: t.content.clone(),
            status: t.status.clone(),
            active_form: t.active_form.clone(),
        })
        .collect()
}

/// Extra events that follow a core event: a notice for a turn that ended
/// early.
pub fn after(event: &Core) -> Option<Event> {
    match event {
        Core::TurnEnded { is_error: true, .. } => Some(notice("the turn ended early", Level::Warn)),
        _ => None,
    }
}

fn notice(text: &str, level: Level) -> Event {
    Event::Notice {
        text: text.into(),
        level,
    }
}

fn question(q: h7_core::Question) -> Question {
    Question {
        question: q.question,
        header: q.header,
        multi_select: q.multi_select,
        options: q
            .options
            .into_iter()
            .map(|o| QuestionOption {
                label: o.label,
                description: o.description,
            })
            .collect(),
    }
}

/// Thinking blocks and token counts of a session: numbers its thinking
/// blocks, times them from start to end, and sums a turn's output tokens.
#[derive(Debug, Default)]
pub struct Blocks {
    started: Option<Instant>,
    thinking: u64,
    tokens: u64,
}

impl Blocks {
    /// Follows `event`; the `thinking` or `usage` event it makes, if any.
    pub fn follow(&mut self, event: &Core) -> Option<Event> {
        match event {
            Core::ThinkingStarted | Core::ThinkingDelta { .. } => {
                self.started.get_or_insert_with(Instant::now);
                None
            }
            Core::Thinking { text } => {
                self.thinking += 1;
                let duration_ms = self.started.take().map(|t| t.elapsed().as_millis() as u64);
                Some(Event::Thinking {
                    id: format!("t{}", self.thinking),
                    text: text.clone(),
                    duration_ms,
                })
            }
            Core::UserMessage { .. } => {
                self.tokens = 0;
                None
            }
            Core::Usage { output_tokens } => {
                self.tokens += output_tokens;
                Some(Event::Usage {
                    output_tokens: self.tokens,
                })
            }
            _ => None,
        }
    }
}

/// A session's model, mode and busy, followed from its events.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub model: Option<String>,
    pub mode: String,
    pub effort: Option<String>,
    pub busy: bool,
}

impl Status {
    /// Follows `event`; a `status` event if anything changed.
    pub fn follow(&mut self, event: &Core) -> Option<Event> {
        let before = self.clone();
        match event {
            Core::Started {
                model,
                permission_mode,
                ..
            } => {
                self.model = Some(model.clone());
                self.mode = permission_mode.clone();
            }
            Core::ModelChanged { model } => self.model = Some(model.clone()),
            Core::ModeChanged { mode } => self.mode = mode.clone(),
            Core::EffortChanged { effort } => self.effort = Some(effort.clone()),
            Core::UserMessage { .. } => self.busy = true,
            Core::TurnEnded { .. } | Core::Ended { .. } => self.busy = false,
            _ => {}
        }
        (*self != before).then(|| Event::Status {
            model: self.model.clone(),
            mode: self.mode.clone(),
            effort: self.effort.clone(),
            busy: self.busy,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_blocks_are_numbered_and_timed_and_tokens_add_up_per_turn() {
        let mut blocks = Blocks::default();
        assert_eq!(blocks.follow(&Core::ThinkingStarted), None);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let Some(Event::Thinking {
            id,
            text,
            duration_ms,
        }) = blocks.follow(&Core::Thinking { text: "hm".into() })
        else {
            panic!("no thinking event");
        };
        assert_eq!((id.as_str(), text.as_str()), ("t1", "hm"));
        assert!(duration_ms.unwrap() >= 20);
        let second = blocks.follow(&Core::Thinking {
            text: String::new(),
        });
        assert!(
            matches!(second, Some(Event::Thinking { ref id, duration_ms: None, .. }) if id == "t2")
        );
        let usage = |n| Core::Usage { output_tokens: n };
        assert_eq!(
            blocks.follow(&usage(5)),
            Some(Event::Usage { output_tokens: 5 })
        );
        assert_eq!(
            blocks.follow(&usage(7)),
            Some(Event::Usage { output_tokens: 12 })
        );
        blocks.follow(&Core::UserMessage { text: "x".into() });
        assert_eq!(
            blocks.follow(&usage(1)),
            Some(Event::Usage { output_tokens: 1 })
        );
    }

    #[test]
    fn status_events_come_only_on_change() {
        let mut status = Status {
            model: None,
            mode: "default".into(),
            effort: None,
            busy: false,
        };
        let send = Core::UserMessage { text: "hi".into() };
        assert_eq!(
            status.follow(&send),
            Some(Event::Status {
                model: None,
                mode: "default".into(),
                effort: None,
                busy: true
            })
        );
        assert_eq!(status.follow(&send), None);
        assert_eq!(status.follow(&Core::Text { text: "a".into() }), None);
        let mode = Core::ModeChanged {
            mode: "plan".into(),
        };
        assert!(status.follow(&mode).is_some());
        assert_eq!(convert(&mode), None);
    }
}
