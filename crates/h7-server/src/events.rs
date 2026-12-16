//! Core events as protocol events.

use h7_core::Event as Core;
use h7_protocol::{Event, Level, Question, QuestionOption};

/// The protocol event for a core event, if clients see it. Model and mode
/// changes show as `status` events instead (see [`Status`]).
pub fn convert(event: &Core) -> Option<Event> {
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
        } => Event::ApprovalNeeded {
            always: h7_core::Rule::for_request(&tool, &input).map(|r| r.label()),
            request_id,
            tool,
            input,
        },
        Core::Question {
            request_id,
            questions,
            ..
        } => Event::Question {
            request_id,
            questions: questions.into_iter().map(question).collect(),
        },
        Core::ApprovalCancelled { request_id } => Event::ApprovalCancelled { request_id },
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
        Core::ModelChanged { .. } | Core::ModeChanged { .. } => return None,
    })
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

/// A session's model, mode and busy, followed from its events.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub model: Option<String>,
    pub mode: String,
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
            Core::UserMessage { .. } => self.busy = true,
            Core::TurnEnded { .. } | Core::Ended { .. } => self.busy = false,
            _ => {}
        }
        (*self != before).then(|| Event::Status {
            model: self.model.clone(),
            mode: self.mode.clone(),
            busy: self.busy,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_events_come_only_on_change() {
        let mut status = Status {
            model: None,
            mode: "default".into(),
            busy: false,
        };
        let send = Core::UserMessage { text: "hi".into() };
        assert_eq!(
            status.follow(&send),
            Some(Event::Status {
                model: None,
                mode: "default".into(),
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
