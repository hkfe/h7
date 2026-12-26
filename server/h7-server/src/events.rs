//! Core events as protocol events.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use h7_core::Event as Core;
use h7_protocol::{
    Agent, AgentState, Event, GoalState, Level, Question, QuestionOption, Todo, ToolKind, ToolView,
};

/// The largest event clients get, as JSON. A larger one (a huge tool
/// result, say) has its long texts cut: see [`fit`].
pub const MAX_EVENT: usize = 1024 * 1024;

/// What an approval or question may take: its input is what the user
/// edits, so it is cut only past this.
pub const MAX_ASK: usize = 8 * 1024 * 1024;

/// How much of each long text a cut event keeps.
/// The one question a question too large to send even cut becomes: it can
/// only be skipped (Claude hears it could not be shown).
pub const TOO_LARGE: &str = "This question is too large to show.";

const KEEP: usize = 64 * 1024;

/// The longest open line [`WholeLines`] sends again whole, and how many
/// times: past either, what goes on with it is sent as it comes, so a
/// line that never ends costs no more than its own bytes from then on.
const RESEND_MAX: usize = 4 * 1024;
const RESENDS: u32 = 32;

/// `tool_output` events as a client without `output.delta` takes them:
/// each whole lines. A delta that goes on with a line still open is sent
/// with that line again, whole, so the client shows the line as it is now
/// on a line of its own, as servers did before; one that only ends it is
/// not sent again. A long line, or one sent again many times, is not sent
/// again: the rest of it comes as it is.
#[derive(Debug, Default)]
pub struct WholeLines {
    /// Each running tool's open line, by agent id (empty for the main
    /// agent) and tool id.
    open: HashMap<(String, String), Open>,
    /// How many events such a client was not sent: its `seq` is the
    /// session's less these, so it still goes up one at a time.
    skipped: u64,
}

/// A tool's line that has not ended yet.
#[derive(Debug)]
enum Open {
    /// Sent whole `resends` times so far.
    Line { text: String, resends: u32 },
    /// Too long, or sent again too often: the rest comes as it is.
    Given,
}

impl Open {
    /// What is open after `tail`, the start of a new line.
    fn start(tail: &str) -> Option<Open> {
        // The server's cut note is a line of its own, never gone on with.
        let cut = tail.starts_with('[') && tail.ends_with(" more bytes cut]");
        if tail.is_empty() || cut {
            None
        } else if tail.len() > RESEND_MAX {
            Some(Open::Given)
        } else {
            Some(Open::Line {
                text: tail.to_owned(),
                resends: 0,
            })
        }
    }
}

/// What a terminal shows of `line`: what follows its last lone `\r`, as
/// a progress frame overwrites the one before. A `\r` at the end is kept,
/// so what comes next starts over.
fn shown(line: &str) -> &str {
    match line.trim_end_matches('\r').rfind('\r') {
        Some(at) => &line[at + 1..],
        None => line,
    }
}

/// What a client without `output.delta` gets for an event.
#[derive(Debug, Clone, PartialEq)]
pub enum Whole {
    /// The event as it is.
    Same,
    /// This event instead.
    As(Box<Event>),
    /// Nothing: it only ends a line the client has whole.
    Skip,
}

impl WholeLines {
    /// What such a client gets for `event`.
    pub fn event(&mut self, event: &Event) -> Whole {
        let whole = self.nested("", event);
        if whole == Whole::Skip {
            self.skipped += 1;
        }
        whole
    }

    /// The `seq` such a client has for the session's `seq`.
    pub fn seq(&self, seq: u64) -> u64 {
        seq.saturating_sub(self.skipped)
    }

    fn nested(&mut self, agent: &str, event: &Event) -> Whole {
        match event {
            Event::ToolOutput { id, text } => {
                let key = (agent.to_owned(), id.clone());
                let before = self.open.remove(&key);
                let first = text.split('\n').next().unwrap_or_default();
                let (whole, open) = match before {
                    None | Some(Open::Given) => {
                        let open = match text.rsplit_once('\n') {
                            Some((_, tail)) => Open::start(tail),
                            None => before.map(|_| Open::Given).or_else(|| Open::start(text)),
                        };
                        (Whole::Same, open)
                    }
                    // The open line was sent whole: what ends it adds nothing.
                    Some(Open::Line { .. })
                        if text.starts_with('\n') || text.starts_with("\r\n") =>
                    {
                        let rest = &text[text.find('\n').map_or(0, |at| at + 1)..];
                        let open = text
                            .rsplit_once('\n')
                            .and_then(|(_, tail)| Open::start(tail));
                        let whole = if rest.is_empty() {
                            Whole::Skip
                        } else {
                            Whole::As(Box::new(Event::ToolOutput {
                                id: id.clone(),
                                text: rest.to_owned(),
                            }))
                        };
                        (whole, open)
                    }
                    Some(Open::Line {
                        text: before,
                        resends,
                    }) if resends < RESENDS && before.len() + first.len() <= RESEND_MAX => {
                        let line = format!("{before}{first}");
                        let line = shown(&line);
                        let open = match text.rsplit_once('\n') {
                            Some((_, tail)) => Open::start(tail),
                            None => Some(Open::Line {
                                text: line.to_owned(),
                                resends: resends + 1,
                            }),
                        };
                        let whole = Whole::As(Box::new(Event::ToolOutput {
                            id: id.clone(),
                            text: format!("{line}{}", &text[first.len()..]),
                        }));
                        (whole, open)
                    }
                    // Sent again often enough: the rest of the line comes as it is.
                    Some(Open::Line { .. }) => {
                        let open = match text.rsplit_once('\n') {
                            Some((_, tail)) => Open::start(tail),
                            None => Some(Open::Given),
                        };
                        (Whole::Same, open)
                    }
                };
                if let Some(open) = open {
                    self.open.insert(key, open);
                }
                whole
            }
            Event::ToolResult { id, .. } => {
                self.open.remove(&(agent.to_owned(), id.clone()));
                Whole::Same
            }
            // A turn that ends, or the agent, ends what its tools left open.
            // The main turn's end leaves the subagents' lines: one may run on
            // past it, and its own replay never sees that end.
            Event::Ended { .. } if agent.is_empty() => {
                self.open.clear();
                Whole::Same
            }
            Event::TurnEnded { .. } | Event::Ended { .. } => {
                self.open.retain(|(of, _), _| of != agent);
                Whole::Same
            }
            Event::AgentEvent {
                agent_id,
                index,
                event,
            } => match self.nested(agent_id, event) {
                Whole::As(event) => Whole::As(Box::new(Event::AgentEvent {
                    agent_id: agent_id.clone(),
                    index: *index,
                    event,
                })),
                other => other,
            },
            _ => Whole::Same,
        }
    }

    /// A transcript, from its first event, as such a client gets it.
    pub fn shared(events: &[Arc<Event>]) -> Vec<Arc<Event>> {
        let mut whole = WholeLines::default();
        (events.iter())
            .filter_map(|e| match whole.event(e) {
                Whole::Same => Some(Arc::clone(e)),
                Whole::As(event) => Some(Arc::new(*event)),
                Whole::Skip => None,
            })
            .collect()
    }

    /// Events, from the first, as such a client gets them.
    pub fn owned(events: Vec<Event>) -> Vec<Event> {
        let mut whole = WholeLines::default();
        (events.into_iter())
            .filter_map(|e| match whole.event(&e) {
                Whole::Same => Some(e),
                Whole::As(event) => Some(*event),
                Whole::Skip => None,
            })
            .collect()
    }
}

/// The protocol event for a core event, if clients see it, cut to fit (see
/// [`fit`]). Model and mode changes show as `status` events instead (see
/// [`Status`]). `cwd` is the thread's folder: tool views show paths
/// relative to it.
pub fn convert(event: &Core, cwd: &Path) -> Option<Event> {
    convert_whole(event, cwd).map(fit)
}

/// The canonical view of tool `name` called with `input`, as clients get it.
pub fn tool_view(name: &str, input: &serde_json::Value, cwd: &Path) -> ToolView {
    let view = h7_core::ToolView::of(name, input, cwd);
    ToolView {
        kind: match view.kind {
            h7_core::ToolKind::Run => ToolKind::Run,
            h7_core::ToolKind::Look => ToolKind::Look,
            h7_core::ToolKind::Edit => ToolKind::Edit,
            h7_core::ToolKind::Create => ToolKind::Create,
            h7_core::ToolKind::Web => ToolKind::Web,
            h7_core::ToolKind::Agent => ToolKind::Agent,
            h7_core::ToolKind::Plan => ToolKind::Plan,
            h7_core::ToolKind::Mcp => ToolKind::Mcp,
            h7_core::ToolKind::Other => ToolKind::Other,
        },
        verb: view.verb,
        target: view.target,
        summary: view.summary,
    }
}

/// [`convert`], but an approval is not cut: the hub cuts it to send, and
/// keeps its whole input for the tool call it revises.
pub fn convert_keep_ask(event: &Core, cwd: &Path) -> Option<Event> {
    convert_whole(event, cwd).map(|event| match event {
        Event::ApprovalNeeded { .. } => event,
        event => fit(event),
    })
}

/// `value` as JSON, `None` if it is not JSON.
///
/// Written by serde_json's own code (`Value`'s `Display`), which builds
/// with the dependencies' optimisation. `serde_json::to_string` of one of
/// our types builds its writer in this crate instead, unoptimised in a
/// debug build (the tests'), where it escapes long texts many times
/// slower: every open of a long chat paid for it twice, once to fit each
/// event and once to send it. Maps come out in serde_json's map order
/// (as written where its `preserve_order` is on, sorted otherwise): JSON
/// readers take either (see the workspace Cargo.toml).
pub fn json(value: &impl serde::Serialize) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .map(|value| value.to_string())
}

/// The size of `event` as JSON, as [`json`] counts it (without the text).
pub fn size(event: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl std::fmt::Write for Count {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut count = Count(0);
    if let Ok(value) = serde_json::to_value(event) {
        let _ = std::fmt::Write::write_fmt(&mut count, format_args!("{value}"));
    }
    count.0
}

/// `event`, or, if it is larger than [`MAX_EVENT`] ([`MAX_ASK`] for an
/// approval or question), the same event with each long text cut to its
/// start and a note of how much was left out, cut harder until it fits.
/// Every event then fits a line.
///
/// An ask is never left out: Claude waits for its answer. A cut approval
/// is marked `cut` (it can be allowed or denied, not edited); one still too
/// large shows a stub input. Any other event still too large becomes a
/// notice saying so.
pub fn fit(event: Event) -> Event {
    let max = match event {
        Event::ApprovalNeeded { .. } | Event::Question { .. } => MAX_ASK,
        _ => MAX_EVENT,
    };
    if size(&event) <= max {
        return event;
    }
    let whole = serde_json::to_value(&event).unwrap_or_default();
    for keep in [KEEP, KEEP / 16, KEEP / 256] {
        let mut value = whole.clone();
        cut_texts(&mut value, keep);
        if let Ok(mut cut) = serde_json::from_value::<Event>(value) {
            if let Event::ApprovalNeeded { cut, .. } | Event::Question { cut, .. } = &mut cut {
                *cut = true;
            }
            if size(&cut) <= max {
                return cut;
            }
        }
    }
    match event {
        Event::ApprovalNeeded {
            request_id,
            tool,
            input,
            view,
            always,
            always_scopes,
            agent_id,
            tool_use_id,
            ..
        } => Event::ApprovalNeeded {
            input: serde_json::json!({
                "h7_cut": format!("this input is too large to show ({} bytes)", size(&input)),
            }),
            request_id,
            tool,
            view,
            always,
            always_scopes,
            agent_id,
            tool_use_id,
            cut: true,
        },
        Event::Question {
            request_id,
            agent_id,
            tool_use_id,
            ..
        } => Event::Question {
            request_id,
            questions: vec![Question {
                question: TOO_LARGE.into(),
                header: "Question".into(),
                multi_select: false,
                options: vec![QuestionOption {
                    label: "Skip it".into(),
                    description: "Claude hears that it could not be shown.".into(),
                }],
            }],
            agent_id,
            tool_use_id,
            cut: true,
        },
        _ => notice("an event too large to show was left out", Level::Warn),
    }
}

/// Cuts every string in `value` longer than `keep` bytes.
fn cut_texts(value: &mut serde_json::Value, keep: usize) {
    match value {
        serde_json::Value::String(text) if text.len() > keep => {
            let mut at = keep;
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            let left = text.len() - at;
            text.truncate(at);
            text.push_str(&format!("\n[{left} more bytes cut]"));
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| cut_texts(v, keep)),
        serde_json::Value::Object(fields) => fields.values_mut().for_each(|v| cut_texts(v, keep)),
        _ => {}
    }
}

fn convert_whole(event: &Core, cwd: &Path) -> Option<Event> {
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
        Core::UserMessage { text, send_id } => Event::User {
            context: h7_core::chips::split_context(&text).0,
            text,
            send_id,
        },
        Core::TextDelta { text } => Event::TextDelta { text },
        Core::ThinkingDelta { text } => Event::ThinkingDelta { text },
        Core::Text { text } => Event::Text { text },
        Core::ToolOutput { id, text } => Event::ToolOutput { id, text },
        // `Blocks` turns these into events: they need the session's state.
        Core::ThinkingStarted | Core::Thinking { .. } | Core::Usage { .. } => return None,
        Core::ToolCall { id, name, input } => Event::ToolCall {
            view: Some(tool_view(&name, &input, cwd)),
            id,
            name,
            input,
        },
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
            view: Some(tool_view(&tool, &input, cwd)),
            // Filled in by the hub, which knows the session's offer.
            always_scopes: None,
            request_id,
            tool,
            input,
            agent_id: None,
            tool_use_id,
            cut: false,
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
            cut: false,
        },
        Core::ApprovalCancelled { request_id } => Event::ApprovalCancelled { request_id },
        Core::ApprovalResolved { request_id } => Event::ApprovalResolved { request_id },
        Core::Compacted { .. } => notice("conversation compacted", Level::Info),
        Core::Goal {
            condition,
            state,
            reason,
        } => Event::Goal {
            condition,
            state: match state.as_str() {
                "set" => GoalState::Set,
                "unmet" => GoalState::Unmet,
                "met" => GoalState::Met,
                "cleared" => GoalState::Cleared,
                _ => return None,
            },
            reason,
        },
        Core::Notice { text, level } => notice(&text, level_of(level)),
        Core::TurnEnded {
            usage,
            context_tokens,
            context_window,
            cost_usd,
            duration_ms,
            is_error,
        } => Event::TurnEnded {
            usage,
            cost_usd,
            duration_ms,
            context_used: context_tokens,
            context_window,
            is_error,
        },
        Core::Ended { reason } => Event::Ended { reason },
        Core::ModelChanged { .. } | Core::ModeChanged { .. } | Core::EffortChanged { .. } => {
            return None;
        }
        // Clients do not get the limits yet: they come as a session value.
        Core::Limits(_) => return None,
        // The agent it ends comes as an `agent` update.
        Core::TaskEnded { .. } => return None,
        // Subagent events come as `agent_event`s (see [`nested`]).
        Core::Nested { .. } | Core::Hook { .. } => return None,
    })
}

/// One event of subagent `agent_id`'s own stream, as clients see it:
/// thinking is named after the agent and its index; token counts are in
/// the agent's `tokens` instead.
pub fn nested(agent_id: &str, index: u64, event: &Core, cwd: &Path) -> Option<Event> {
    let inner = match event {
        Core::Thinking { text } => Event::Thinking {
            id: format!("{agent_id}-t{index}"),
            text: text.clone(),
            duration_ms: None,
        },
        Core::Usage { .. } => return None,
        other => convert(other, cwd)?,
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
        todo: a.todo.clone(),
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

/// [`agent`] the other way round: from a transcript H7 kept.
pub fn core_agent(a: &Agent) -> h7_core::Agent {
    h7_core::Agent {
        id: a.id.clone(),
        n: a.n,
        name: a.name.clone(),
        kind: a.kind.clone(),
        state: match a.state {
            AgentState::Running => h7_core::AgentState::Running,
            AgentState::Waiting => h7_core::AgentState::Waiting,
            AgentState::Done => h7_core::AgentState::Done,
            AgentState::Failed => h7_core::AgentState::Failed,
        },
        action: a.action.clone(),
        started_at: a.started_at,
        ended_at: a.ended_at,
        tools: a.tools,
        tokens: a.tokens,
        todos: core_todos(&a.todos),
        result: a.result.clone(),
        todo: a.todo.clone(),
    }
}

/// [`todos`] the other way round.
pub fn core_todos(list: &[Todo]) -> Vec<h7_core::Todo> {
    list.iter()
        .map(|t| h7_core::Todo {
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

/// A core notice's level, as the protocol has it.
fn level_of(level: h7_core::Level) -> Level {
    match level {
        h7_core::Level::Info => Level::Info,
        h7_core::Level::Warn => Level::Warn,
        h7_core::Level::Error => Level::Error,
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
    /// A turn runs: a message steered into it does not start a new one.
    busy: bool,
}

impl Blocks {
    /// Follows `event`; the `thinking` or `usage` event it makes, if any.
    pub fn follow(&mut self, event: &Core) -> Option<Event> {
        match event {
            Core::ThinkingStarted => {
                self.started = Some(Instant::now());
                None
            }
            Core::ThinkingDelta { .. } => {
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
                if !self.busy {
                    self.tokens = 0;
                    self.started = None;
                }
                self.busy = true;
                None
            }
            // A thought cut short never finishes: the next one is timed
            // from its own start.
            Core::TurnEnded { .. } | Core::Ended { .. } => {
                self.started = None;
                self.busy = false;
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
            Core::EffortChanged { effort } => {
                self.effort = (effort != "default").then(|| effort.clone());
            }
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

    fn output(id: &str, text: &str) -> Event {
        Event::ToolOutput {
            id: id.into(),
            text: text.into(),
        }
    }

    // A core notice keeps its level on the wire: the windows show a
    // warning or an error as one.
    #[test]
    fn a_notice_keeps_its_level() {
        let cwd = std::path::Path::new("/");
        for (core, level) in [
            (Core::notice("n".into()), Level::Info),
            (Core::warn("n".into()), Level::Warn),
            (Core::error("n".into()), Level::Error),
        ] {
            let text = "n".to_string();
            assert_eq!(convert(&core, cwd), Some(Event::Notice { text, level }));
        }
    }

    // A client without `output.delta` (an older TUI) takes each event as
    // whole lines: a line still open is sent again, whole.
    #[test]
    fn whole_lines_for_a_client_without_output_delta() {
        let mut whole = WholeLines::default();
        let as_ = |id: &str, text: &str| Whole::As(Box::new(output(id, text)));
        assert_eq!(whole.event(&output("t", "working")), Whole::Same);
        assert_eq!(whole.event(&output("t", " 50%")), as_("t", "working 50%"));
        assert_eq!(
            whole.event(&output("t", " done\nnext")),
            as_("t", "working 50% done\nnext")
        );
        // What only ends the line it has whole is not sent; what follows it is.
        assert_eq!(whole.event(&output("t", "\n")), Whole::Skip);
        assert_eq!(whole.event(&output("t", "more")), Whole::Same);
        assert_eq!(whole.event(&output("t", "\nlast\n")), as_("t", "last\n"));
        // Each tool its own line, and its result ends it.
        assert_eq!(whole.event(&output("t", "half")), Whole::Same);
        assert_eq!(whole.event(&output("u", "other")), Whole::Same);
        let result = Event::ToolResult {
            id: "t".into(),
            output: "half".into(),
            is_error: false,
        };
        assert_eq!(whole.event(&result), Whole::Same);
        assert_eq!(whole.event(&output("t", "again")), Whole::Same);
        assert_eq!(whole.event(&output("u", "!")), as_("u", "other!"));
        // The server's cut note is never gone on with.
        assert_eq!(
            whole.event(&output("v", "a\n[300 more bytes cut]")),
            Whole::Same
        );
        assert_eq!(whole.event(&output("v", "b")), Whole::Same);
        // A subagent's tool has its own line.
        let nested = |text: &str| Event::AgentEvent {
            agent_id: "a1".into(),
            index: 0,
            event: Box::new(output("t", text)),
        };
        assert_eq!(whole.event(&nested("x")), Whole::Same);
        assert_eq!(whole.event(&nested("y")), Whole::As(Box::new(nested("xy"))));
    }

    // Progress frames (`\r`) overwrite the line: such a client, which
    // drops `\r`, gets each frame alone, not all of them run together.
    #[test]
    fn progress_frames_are_sent_alone() {
        let mut whole = WholeLines::default();
        let as_ = |text: &str| Whole::As(Box::new(output("t", text)));
        assert_eq!(whole.event(&output("t", "working")), Whole::Same);
        assert_eq!(whole.event(&output("t", "\r 50%")), as_(" 50%"));
        assert_eq!(whole.event(&output("t", "\r 90%")), as_(" 90%"));
        // A frame that ends with `\r` gives way to the next.
        assert_eq!(whole.event(&output("t", " done\r")), as_(" 90% done\r"));
        assert_eq!(whole.event(&output("t", "next")), as_("next"));
        // `\r\n` ends a line; it is no frame.
        assert_eq!(whole.event(&output("t", "!\r\nb")), as_("next!\r\nb"));
    }

    // A window that attaches mid-line gets the transcript as it would
    // have live: the same whole lines.
    #[test]
    fn a_transcript_as_whole_lines() {
        let log: Vec<Arc<Event>> = (["working", " 50%", "\n", "next\n"].iter())
            .map(|t| Arc::new(output("t", t)))
            .collect();
        let whole = WholeLines::shared(&log);
        let texts: Vec<Event> = whole.iter().map(|e| (**e).clone()).collect();
        assert_eq!(
            texts,
            [
                output("t", "working"),
                output("t", "working 50%"),
                output("t", "next\n")
            ]
        );
        // What it does not change is the log's own.
        assert!(Arc::ptr_eq(&whole[0], &log[0]));
        let owned = WholeLines::owned(vec![output("t", "a"), output("t", "b\n")]);
        assert_eq!(owned, [output("t", "a"), output("t", "ab\n")]);
    }

    // A line that never ends is not sent again and again: 10,000 one-byte
    // deltas cost about their own bytes, not the square of them.
    #[test]
    fn a_line_that_grows_byte_by_byte_is_not_sent_again_without_end() {
        let mut whole = WholeLines::default();
        let mut sent = 0;
        for _ in 0..10_000 {
            sent += match whole.event(&output("t", "x")) {
                Whole::Same => 1,
                Whole::As(event) => match *event {
                    Event::ToolOutput { text, .. } => text.len(),
                    _ => 0,
                },
                Whole::Skip => 0,
            };
        }
        assert!(sent < 2 * 10_000, "{sent} bytes for 10,000");
        // A new line is sent whole again.
        assert_eq!(whole.event(&output("t", "\nab")), Whole::Same);
        assert_eq!(
            whole.event(&output("t", "c")),
            Whole::As(Box::new(output("t", "abc")))
        );
        // One past the most that is sent again comes as it is.
        let long = "y".repeat(RESEND_MAX);
        assert_eq!(whole.event(&output("u", &long)), Whole::Same);
        assert_eq!(whole.event(&output("u", "z")), Whole::Same);
    }

    // A tool cut off by the end of its turn leaves no open line behind: an
    // id used again does not start with it.
    #[test]
    fn the_end_of_a_turn_ends_the_open_lines() {
        let nested = |event: Event| Event::AgentEvent {
            agent_id: "a1".into(),
            index: 0,
            event: Box::new(event),
        };
        let turn_ended = Event::TurnEnded {
            usage: serde_json::Value::Null,
            cost_usd: 0.0,
            duration_ms: 0,
            context_used: 0,
            context_window: 0,
            is_error: false,
        };
        let mut whole = WholeLines::default();
        whole.event(&output("t", "half"));
        whole.event(&nested(output("s", "half")));
        // The subagent's end ends only its own.
        whole.event(&nested(Event::Ended {
            reason: "done".into(),
        }));
        assert_eq!(whole.event(&nested(output("s", "new"))), Whole::Same);
        assert_ne!(whole.event(&output("t", "!")), Whole::Same);
        whole.event(&turn_ended);
        assert_eq!(whole.event(&output("t", "new")), Whole::Same);
        // The main turn's end leaves the subagent's line open.
        assert_ne!(whole.event(&nested(output("s", "!"))), Whole::Same);
        assert_eq!(whole.open.len(), 2);
        whole.event(&Event::Ended {
            reason: "closed".into(),
        });
        assert!(whole.open.is_empty());
    }

    // A client without output.delta is not sent what only ends a line: its
    // seq still goes up one at a time, live and after it attaches mid-line.
    #[test]
    fn a_client_without_output_delta_sees_no_gap_in_seq() {
        let events = ["working", " 50%", "\n", "next", "\n", "done\n"].map(|t| output("t", t));
        let mut whole = WholeLines::default();
        let mut seqs = Vec::new();
        for (n, event) in events.iter().enumerate() {
            let seq = n as u64 + 1;
            if whole.event(event) != Whole::Skip {
                seqs.push(whole.seq(seq));
            }
        }
        assert_eq!(seqs, [1, 2, 3, 4]);
        // One that attaches after the third event: its reply's seq, then the rest.
        let mut whole = WholeLines::default();
        for event in &events[..3] {
            whole.event(event);
        }
        let attached = whole.seq(3);
        let mut next = Vec::new();
        for (n, event) in events.iter().enumerate().skip(3) {
            if whole.event(event) != Whole::Skip {
                next.push(whole.seq(n as u64 + 1));
            }
        }
        assert_eq!(next, [attached + 1, attached + 2]);
    }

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
        blocks.follow(&Core::Ended {
            reason: "done".into(),
        });
        blocks.follow(&Core::UserMessage {
            text: "x".into(),
            send_id: None,
        });
        assert_eq!(
            blocks.follow(&usage(1)),
            Some(Event::Usage { output_tokens: 1 })
        );
    }

    #[test]
    fn a_steered_message_keeps_the_turns_tokens_and_thought() {
        let mut blocks = Blocks::default();
        blocks.follow(&Core::UserMessage {
            text: "go".into(),
            send_id: None,
        });
        blocks.follow(&Core::Usage { output_tokens: 5 });
        blocks.follow(&Core::ThinkingStarted);
        std::thread::sleep(std::time::Duration::from_millis(20));
        blocks.follow(&Core::UserMessage {
            text: "steer".into(),
            send_id: None,
        });
        assert_eq!(
            blocks.follow(&Core::Usage { output_tokens: 2 }),
            Some(Event::Usage { output_tokens: 7 })
        );
        let Some(Event::Thinking { duration_ms, .. }) =
            blocks.follow(&Core::Thinking { text: "hm".into() })
        else {
            panic!("no thinking event");
        };
        assert!(duration_ms.unwrap() >= 20, "{duration_ms:?}");
    }

    #[test]
    fn a_thought_cut_short_does_not_time_the_next() {
        let mut blocks = Blocks::default();
        blocks.follow(&Core::ThinkingDelta { text: "a".into() });
        blocks.follow(&Core::Ended {
            reason: "claude exited".into(),
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        blocks.follow(&Core::ThinkingStarted);
        let Some(Event::Thinking { duration_ms, .. }) =
            blocks.follow(&Core::Thinking { text: "b".into() })
        else {
            panic!("no thinking event");
        };
        assert!(duration_ms.unwrap() < 300, "{duration_ms:?}");
    }

    #[test]
    fn tool_calls_and_asks_reach_clients_with_their_view() {
        let cwd = Path::new("/w");
        let input = serde_json::json!({"file_path": "/w/src/lib.rs"});
        let call = Core::ToolCall {
            id: "t1".into(),
            name: "Read".into(),
            input: input.clone(),
        };
        let read = ToolView {
            kind: ToolKind::Look,
            verb: "Read".into(),
            target: "src/lib.rs".into(),
            summary: "Read src/lib.rs".into(),
        };
        let Some(Event::ToolCall { view, .. }) = convert(&call, cwd) else {
            panic!("no tool call");
        };
        assert_eq!(view.as_ref(), Some(&read));
        let ask = Core::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Read".into(),
            input,
            tool_use_id: None,
        };
        let Some(Event::ApprovalNeeded { view, .. }) = convert(&ask, cwd) else {
            panic!("no approval");
        };
        assert_eq!(view, Some(read.clone()));
        // A subagent's call too.
        let Some(Event::AgentEvent { event, .. }) = nested("a1", 0, &call, cwd) else {
            panic!("no agent event");
        };
        assert!(matches!(&*event, Event::ToolCall { view: Some(v), .. } if *v == read));
    }

    #[test]
    fn a_goal_reaches_clients_with_its_state() {
        let goal = |state: &str| Core::Goal {
            condition: "tests pass".into(),
            state: state.into(),
            reason: Some("one fails".into()),
        };
        assert_eq!(
            convert(&goal("unmet"), Path::new("")),
            Some(Event::Goal {
                condition: "tests pass".into(),
                state: GoalState::Unmet,
                reason: Some("one fails".into()),
            })
        );
        let states = ["set", "met", "cleared"].map(|s| match convert(&goal(s), Path::new("")) {
            Some(Event::Goal { state, .. }) => Some(state),
            _ => None,
        });
        assert_eq!(
            states,
            [
                Some(GoalState::Set),
                Some(GoalState::Met),
                Some(GoalState::Cleared)
            ]
        );
        assert_eq!(convert(&goal("someday"), Path::new("")), None);
    }

    #[test]
    fn status_events_come_only_on_change() {
        let mut status = Status {
            model: None,
            mode: "default".into(),
            effort: None,
            busy: false,
        };
        let send = Core::UserMessage {
            text: "hi".into(),
            send_id: None,
        };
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
        assert_eq!(convert(&mode, Path::new("")), None);
    }

    fn ask(input: serde_json::Value) -> Event {
        Event::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "MultiEdit".into(),
            input,
            view: None,
            always: None,
            always_scopes: None,
            agent_id: None,
            tool_use_id: Some("t1".into()),
            cut: false,
        }
    }

    #[test]
    fn a_small_ask_is_not_cut() {
        let small = ask(serde_json::json!({"content": "hi"}));
        assert_eq!(fit(small.clone()), small);
    }

    #[test]
    fn a_large_ask_is_cut_and_marked() {
        let big = ask(serde_json::json!({"content": "x".repeat(MAX_ASK + 1)}));
        let Event::ApprovalNeeded { input, cut, .. } = fit(big) else {
            panic!("not an ask");
        };
        assert!(cut);
        let content = input["content"].as_str().unwrap();
        assert!(
            content.ends_with("more bytes cut]"),
            "{}",
            &content[content.len() - 40..]
        );
        assert!(content.len() < KEEP + 64);
    }

    // `json` and `size` go through `Value`: the same JSON as `to_string`,
    // escapes, non-ASCII text and numbers included.
    #[test]
    fn json_and_size_are_what_to_string_writes() {
        let events = [
            Event::Text {
                text: "quote \" back \\ tab \t nul \u{0} bell \u{7} é 中 🙂".into(),
            },
            output("t1", &"x".repeat(70_000)),
            ask(serde_json::json!({"command": "ls", "n": 1.5, "big": u64::MAX, "neg": -3})),
            notice("a notice", Level::Warn),
        ];
        for event in events {
            let written = serde_json::to_string(&event).unwrap();
            let ours = json(&event).unwrap();
            assert_eq!(size(&event), written.len());
            assert_eq!(ours.len(), written.len());
            let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
            assert_eq!(read(&ours), read(&written));
        }
    }

    // Many texts each under the first cut's size: cut harder, still a card.
    #[test]
    fn an_ask_of_many_medium_texts_is_cut_harder() {
        let edits: Vec<_> = (0..200)
            .map(|_| serde_json::json!({"old_string": "a".repeat(50 * 1024), "new_string": "b"}))
            .collect();
        let big = ask(serde_json::json!({ "edits": edits }));
        assert!(size(&big) > MAX_ASK);
        let fitted = fit(big);
        assert!(size(&fitted) <= MAX_ASK);
        let Event::ApprovalNeeded {
            input,
            cut,
            request_id,
            ..
        } = fitted
        else {
            panic!("not an ask");
        };
        assert!(cut);
        assert_eq!(request_id, "r1");
        assert_eq!(input["edits"].as_array().unwrap().len(), 200);
    }

    // Too many texts even for the hardest cut: a stub input, never a notice.
    #[test]
    fn an_ask_too_large_for_any_cut_keeps_its_card() {
        let edits: Vec<_> = (0..40_000)
            .map(|_| serde_json::json!({"old_string": "a".repeat(300), "new_string": "b"}))
            .collect();
        let big = ask(serde_json::json!({ "edits": edits }));
        let fitted = fit(big);
        assert!(size(&fitted) <= MAX_ASK);
        let Event::ApprovalNeeded {
            input,
            cut,
            request_id,
            tool,
            tool_use_id,
            ..
        } = fitted
        else {
            panic!("not an ask: {fitted:?}");
        };
        assert!(cut);
        assert_eq!((request_id.as_str(), tool.as_str()), ("r1", "MultiEdit"));
        assert_eq!(tool_use_id.as_deref(), Some("t1"));
        assert!(
            input["h7_cut"]
                .as_str()
                .unwrap()
                .contains("too large to show")
        );

        let questions: Vec<_> = (0..40_000)
            .map(|_| Question {
                question: "q".repeat(300),
                header: "h".into(),
                multi_select: false,
                options: vec![],
            })
            .collect();
        let question = Event::Question {
            request_id: "q1".into(),
            questions,
            agent_id: None,
            tool_use_id: None,
            cut: false,
        };
        let Event::Question {
            request_id,
            questions,
            cut,
            ..
        } = fit(question)
        else {
            panic!("not a question");
        };
        assert_eq!(request_id, "q1");
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].question, TOO_LARGE);
        assert!(cut, "a stub is cut");
    }

    #[test]
    fn a_question_cut_to_fit_says_so() {
        let question = Event::Question {
            request_id: "q1".into(),
            questions: vec![Question {
                question: "q".repeat(MAX_ASK),
                header: "h".into(),
                multi_select: false,
                options: vec![],
            }],
            agent_id: None,
            tool_use_id: None,
            cut: false,
        };
        let Event::Question { questions, cut, .. } = fit(question) else {
            panic!("not a question");
        };
        assert!(cut);
        assert!(questions[0].question.ends_with("more bytes cut]"));
    }
}
