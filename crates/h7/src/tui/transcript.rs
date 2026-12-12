//! Agent events -> transcript items -> wrapped lines.

use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};
use h7_protocol::ui::{Span, StyleToken};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::card;
use super::diff::{self, FileDiff};
use super::glyphs::{Glyphs, UNICODE};
use super::markdown;
use super::modes;
use super::rows::{Row, Seg};
use super::theme::Tone;
use super::tools::{self, Output};

/// How a tool call ended, as far as the transcript knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// Called, no result yet.
    Running,
    /// Finished without error.
    Done,
    /// Finished with an error; holds the reason (`tools::failure_reason`).
    Failed(String),
    /// The turn ended, or the session did, without a result.
    Interrupted,
}

/// What became of an approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Pending,
    Approved,
    Denied,
    /// The session ended before it was answered.
    Unanswered,
}

/// What the rows of things still running need: the model's clock and the
/// spinner frame.
#[derive(Debug, Clone, Copy)]
pub struct Live {
    pub now: Option<Instant>,
    pub tick: u64,
    pub reduced: bool,
}

impl Live {
    /// A frozen picture: no clock, the first frame.
    pub const NONE: Live = Live {
        now: None,
        tick: 0,
        reduced: false,
    };
}

/// One entry of a session's transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A message the user sent; `turn` is the server's number for the turn it starts.
    User { text: String, turn: Option<u64> },
    /// Assistant text; `partial` while streamed chunks are still arriving.
    Assistant { text: String, partial: bool },
    /// A tool call: its input, what it acts on, how it ended and what it printed.
    Tool {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        kind: ToolKind,
        input: Value,
        /// What the call acts on, made when it arrived (`tools::subject`).
        subject: Vec<Seg>,
        /// The diffs an edit describes, made when the call arrived.
        diff: Vec<FileDiff>,
        status: ToolStatus,
        output: Option<Output>,
        /// When this client saw the call begin live (None while replaying).
        started: Option<Instant>,
        /// How long it took, for a call seen live from start to end.
        took: Option<Duration>,
    },
    /// An approval request with a one-line summary of its input.
    Approval {
        id: String,
        tool: String,
        summary: String,
        kind: ToolKind,
        /// What the call acts on, for the receipt.
        subject: Vec<Seg>,
        outcome: ApprovalOutcome,
    },
    /// A backend error, or the reason a turn failed.
    Error(String),
    /// The session's backend exited, with its exit code if known.
    Exited(Option<i32>),
    /// Something worth a line that is not part of the conversation.
    Notice(NoticeLevel, String),
    /// Context a plugin attached to a message: `context from <from>: <first line>` behind the context glyph.
    Context(String),
    /// A message relayed between sessions: `<from> to <to> (hop <n>): <first line>` behind the relay glyph.
    Relay(String),
    /// A plugin's own event: the lines its formatter made (empty: the fallback line).
    Custom {
        plugin: String,
        name: String,
        lines: Vec<Span>,
    },
    /// After a turn completes: what the client knows of it.
    TurnEnd {
        took: Option<Duration>,
        tools: usize,
        tokens: Option<(u64, u64)>,
        cost: Option<f64>,
        failed: bool,
    },
}

/// The most items a transcript keeps. A session can run for days; what the
/// UI holds of it must not grow with it. The server's log of the session
/// stays whole.
pub const MAX_ITEMS: usize = 10_000;

/// How many of the oldest items go at once when a transcript is full.
/// Dropping them one by one would move every item for every new one.
const DROP_BATCH: usize = 1_000;

/// The text of the notice that stands where dropped items were.
fn dropped_notice(dropped: usize) -> String {
    format!("{dropped} older items dropped: a transcript keeps at most {MAX_ITEMS}")
}

/// Which items show their hidden rows (Ctrl+O, browse mode), and which one
/// the browse cursor is on.
#[derive(Debug, Clone, Copy)]
pub struct Expansion<'a> {
    /// Every item is open, except the ones in `items`.
    pub all: bool,
    /// The items opened one by one (closed one by one when `all`).
    pub items: &'a HashSet<usize>,
    /// The item browse mode has selected.
    pub selected: Option<usize>,
}

impl Expansion<'_> {
    /// Whether item `item` shows its hidden rows.
    pub fn is_open(&self, item: usize) -> bool {
        self.items.contains(&item) != self.all
    }
}

impl Expansion<'static> {
    /// Nothing open, nothing selected.
    pub fn none() -> Expansion<'static> {
        static EMPTY: std::sync::LazyLock<HashSet<usize>> = std::sync::LazyLock::new(HashSet::new);
        Expansion {
            all: false,
            items: &EMPTY,
            selected: None,
        }
    }
}

/// An expanded output shows at most this many rows: the first and last
/// halves around `⋮ N more`.
const OUTPUT_EXPANDED_MAX: usize = 200;

/// A plugin's event shows this many of its lines until expanded.
const CUSTOM_PREVIEW: usize = 8;

/// Context and relay rows longer than this many cells can be expanded.
const LONG_ROW: usize = 40;

/// A session's transcript: its items, the seq of the last event applied, and
/// how many lines each item wraps to.
///
/// It keeps at most [`MAX_ITEMS`] items: when one more arrives, the oldest
/// are dropped and a `Notice` at the top says how many have been so far.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    items: Vec<Item>,
    /// Items dropped from the top so far. While it is not 0, the first item
    /// is the notice that says so.
    dropped: usize,
    last_seq: u64,
    /// The session's working directory, which paths are shown relative to.
    cwd: PathBuf,
    /// Wrapped lines of each item at `counted_width`; None when the item
    /// changed since it was last counted. Parallel to `items`.
    line_counts: Vec<Option<usize>>,
    counted_width: u16,
    /// Items opened one by one (closed one by one while `all_expanded`).
    /// Indexes into `items`; every change touches the line counts it moves.
    expanded: HashSet<usize>,
    all_expanded: bool,
    /// Of the turn in progress: tools called, tokens and cost reported, and
    /// when this client saw it begin live (None while replaying).
    turn_tools: usize,
    turn_tokens: Option<(u64, u64)>,
    turn_cost: Option<f64>,
    started: Option<Instant>,
}

impl Transcript {
    /// An empty transcript of a session working in `cwd`.
    pub fn with_cwd(cwd: PathBuf) -> Transcript {
        Transcript {
            cwd,
            ..Transcript::default()
        }
    }

    /// The items, oldest first.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The seq of the last event applied, 0 before the first.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// When this client saw the turn in progress begin (None for a replayed
    /// turn, or none in progress).
    pub fn turn_started(&self) -> Option<Instant> {
        self.started
    }

    /// The newest tool call still running in the turn in progress.
    pub fn running_tool(&self) -> Option<&Item> {
        self.items
            .iter()
            .rev()
            .take_while(|item| !matches!(item, Item::User { .. } | Item::TurnEnd { .. }))
            .find(|item| {
                matches!(
                    item,
                    Item::Tool {
                        status: ToolStatus::Running,
                        ..
                    }
                )
            })
    }

    /// Whether the last item is assistant text still being streamed.
    pub fn writing(&self) -> bool {
        matches!(
            self.items.last(),
            Some(Item::Assistant { partial: true, .. })
        )
    }

    /// How many of the oldest items have been dropped so far.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Appends an item. Past `MAX_ITEMS`, the oldest `DROP_BATCH` go (see
    /// `drop_oldest`).
    pub fn push(&mut self, item: Item) {
        self.items.push(item);
        self.line_counts.push(None);
        if self.items.len() > MAX_ITEMS {
            self.drop_oldest();
        }
    }

    /// Drops the `DROP_BATCH` oldest items and leaves, as the first item, a
    /// notice of how many have been dropped so far.
    fn drop_oldest(&mut self) {
        self.line_counts.resize(self.items.len(), None);
        // The notice of earlier drops stays where it is and is rewritten.
        let first = usize::from(self.dropped > 0);
        let end = (first + DROP_BATCH).min(self.items.len());
        self.items.drain(first..end);
        self.line_counts.drain(first..end);
        // What was open moves with its item: up by what went, and down by
        // the notice that is put at the top when there was none.
        let gone = end - first;
        let notice_added = usize::from(first == 0);
        self.expanded = self
            .expanded
            .iter()
            .filter(|&&i| i < first || i >= end)
            .map(|&i| if i >= end { i - gone + notice_added } else { i })
            .collect();
        self.dropped += end - first;
        let notice = Item::Notice(NoticeLevel::Info, dropped_notice(self.dropped));
        if first == 0 {
            self.items.insert(0, notice);
            self.line_counts.insert(0, None);
        } else {
            self.items[0] = notice;
            self.touch(0);
        }
        // The first item kept may have been folded into a run that is cut.
        self.touch(1);
    }

    /// Wrapped lines of all the items at `width`, the same as
    /// `wrap(items, width).len()`. Only items that changed since the last
    /// call are wrapped again, unless the width changed.
    pub fn line_count(&mut self, width: u16) -> usize {
        if width != self.counted_width {
            self.line_counts.iter_mut().for_each(|count| *count = None);
            self.counted_width = width;
        }
        self.line_counts.resize(self.items.len(), None);
        let wrap_width = usize::from(width.max(1));
        let open = Expansion {
            all: self.all_expanded,
            items: &self.expanded,
            selected: None,
        };
        let mut scratch = Vec::new();
        let mut total = 0usize;
        for (index, count) in self.line_counts.iter_mut().enumerate() {
            let lines = match *count {
                Some(lines) => lines,
                None => {
                    scratch.clear();
                    wrap_item(
                        &self.items,
                        index,
                        wrap_width,
                        &mut scratch,
                        &open,
                        &UNICODE,
                        &Live::NONE,
                    );
                    *count = Some(scratch.len());
                    scratch.len()
                }
            };
            total = total.saturating_add(lines);
        }
        total
    }

    /// What is open, for drawing; `selected` is the browse cursor.
    pub fn expansion(&self, selected: Option<usize>) -> Expansion<'_> {
        Expansion {
            all: self.all_expanded,
            items: &self.expanded,
            selected,
        }
    }

    /// Ctrl+O: opens every item, or closes them all again. Items opened one
    /// by one are forgotten.
    pub fn toggle_all(&mut self) {
        self.all_expanded = !self.all_expanded;
        self.expanded.clear();
        self.line_counts.iter_mut().for_each(|count| *count = None);
    }

    /// Opens item `index`, or closes it.
    pub fn toggle(&mut self, index: usize) {
        if index < self.items.len() && !self.expanded.remove(&index) {
            self.expanded.insert(index);
        }
        self.touch(index);
    }

    /// The newest item that can be opened, or the closest one before (`before`)
    /// or after (`after`) `from`.
    pub fn newest_collapsible(&self) -> Option<usize> {
        (0..self.items.len())
            .rev()
            .find(|&i| collapsible(&self.items, i))
    }

    pub fn collapsible_before(&self, from: usize) -> Option<usize> {
        (0..from.min(self.items.len()))
            .rev()
            .find(|&i| collapsible(&self.items, i))
    }

    pub fn collapsible_after(&self, from: usize) -> Option<usize> {
        (from.saturating_add(1)..self.items.len()).find(|&i| collapsible(&self.items, i))
    }

    /// Where each item's rows start and how many there are, counted in the
    /// scroll range (from the top, the session card above them included).
    pub fn item_spans(&mut self, width: u16) -> Vec<(usize, usize)> {
        self.line_count(width);
        let mut at = self.card_rows(width);
        self.line_counts
            .iter()
            .map(|count| {
                let len = count.unwrap_or(0);
                let span = (at, len);
                at += len;
                span
            })
            .collect()
    }

    /// Marks item `index` as changed, so its lines are counted again.
    fn touch(&mut self, index: usize) {
        if let Some(count) = self.line_counts.get_mut(index) {
            *count = None;
        }
    }

    /// Applies one event. Returns false, changing nothing, when `seq` is not
    /// greater than the last seq applied (a replayed or duplicated event).
    /// Text from the event is sanitised (see `sanitize`).
    pub fn apply(&mut self, seq: u64, event: &AgentEvent) -> bool {
        self.apply_at(seq, event, None)
    }

    /// `apply` for an event that arrives now rather than from a replay: a
    /// turn begun by it is timed, so its turn end can say how long it took.
    pub fn apply_live(&mut self, seq: u64, event: &AgentEvent, now: Instant) -> bool {
        self.apply_at(seq, event, Some(now))
    }

    fn apply_at(&mut self, seq: u64, event: &AgentEvent, now: Option<Instant>) -> bool {
        if seq <= self.last_seq {
            return false;
        }
        self.last_seq = seq;
        match event {
            AgentEvent::SessionStarted { backend, model, .. } => {
                let text = match model {
                    Some(model) => format!("session started: {backend} · {model}"),
                    None => format!("session started: {backend}"),
                };
                self.push(Item::Notice(NoticeLevel::Info, sanitize(&text)));
            }
            AgentEvent::UserMessage { text, turn } => {
                self.close_partial();
                self.interrupt_running();
                self.turn_tools = 0;
                self.turn_tokens = None;
                self.turn_cost = None;
                self.started = now;
                self.push(Item::User {
                    text: sanitize(text),
                    turn: *turn,
                });
            }
            AgentEvent::AssistantText { text, partial } => self.assistant_text(text, *partial),
            AgentEvent::ToolCall {
                id,
                name,
                kind,
                input,
            } => {
                self.close_partial();
                self.turn_tools += 1;
                let mut diff = if *kind == ToolKind::Edit {
                    diff::from_input(name, input)
                } else {
                    Vec::new()
                };
                for file in &mut diff {
                    file.path = tools::relative_move(&file.path, &self.cwd);
                }
                let subject = match diff.as_slice() {
                    [] => tools::subject(*kind, input, &self.cwd),
                    [one] => vec![Seg::new(sanitize(&one.path), Tone::Text)],
                    many => vec![Seg::new(format!("{} files", many.len()), Tone::Text)],
                };
                self.push(Item::Tool {
                    id: id.clone(),
                    name: sanitize(name),
                    kind: *kind,
                    input: input.clone(),
                    subject,
                    diff,
                    status: ToolStatus::Running,
                    output: None,
                    started: now,
                    took: None,
                });
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                let found = self
                    .items
                    .iter()
                    .rposition(|item| matches!(item, Item::Tool { id: call, .. } if call == id));
                if let Some(index) = found {
                    if let Some(Item::Tool {
                        status,
                        output: kept,
                        started,
                        took,
                        ..
                    }) = self.items.get_mut(index)
                    {
                        let out = tools::output_of(output);
                        *status = if *is_error {
                            ToolStatus::Failed(sanitize(&tools::failure_reason(&out)))
                        } else {
                            ToolStatus::Done
                        };
                        *kept = Some(out);
                        *took = started
                            .zip(now)
                            .map(|(start, now)| now.saturating_duration_since(start));
                    }
                    self.touch_tool(index);
                }
            }
            AgentEvent::ApprovalRequested {
                id,
                tool,
                kind,
                input,
            } => {
                self.close_partial();
                self.push(Item::Approval {
                    id: id.clone(),
                    tool: sanitize(tool),
                    summary: summarize(input),
                    kind: *kind,
                    subject: card::target(*kind, &sanitize(tool), input, &self.cwd),
                    outcome: ApprovalOutcome::Pending,
                });
            }
            AgentEvent::ApprovalResolved { id, approved } => {
                let found = self.items.iter().rposition(
                    |item| matches!(item, Item::Approval { id: request, .. } if request == id),
                );
                if let Some(index) = found {
                    if let Some(Item::Approval { outcome, .. }) = self.items.get_mut(index) {
                        *outcome = if *approved {
                            ApprovalOutcome::Approved
                        } else {
                            ApprovalOutcome::Denied
                        };
                    }
                    self.touch(index);
                }
            }
            AgentEvent::TurnCompleted {
                is_error, result, ..
            } => {
                // An interrupted turn may leave streamed text without its
                // final chunk; it is all there will be.
                self.close_partial();
                self.interrupt_running();
                if let (true, Some(result)) = (is_error, result) {
                    self.push(Item::Error(sanitize(result)));
                }
                let took = self
                    .started
                    .take()
                    .zip(now)
                    .map(|(start, now)| now.saturating_duration_since(start));
                let (tools, tokens, cost) = (
                    std::mem::take(&mut self.turn_tools),
                    self.turn_tokens.take(),
                    self.turn_cost.take(),
                );
                if took.is_some() || tools > 0 || tokens.is_some() || cost.is_some() {
                    self.push(Item::TurnEnd {
                        took,
                        tools,
                        tokens,
                        cost,
                        failed: *is_error,
                    });
                }
            }
            AgentEvent::BackendError { message } => {
                self.close_partial();
                self.push(Item::Error(sanitize(message)));
            }
            AgentEvent::SessionExited { code } => {
                self.close_partial();
                self.interrupt_running();
                let open: Vec<usize> = self
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| {
                        matches!(
                            i,
                            Item::Approval {
                                outcome: ApprovalOutcome::Pending,
                                ..
                            }
                        )
                    })
                    .map(|(n, _)| n)
                    .collect();
                for index in open {
                    if let Some(Item::Approval { outcome, .. }) = self.items.get_mut(index) {
                        *outcome = ApprovalOutcome::Unanswered;
                    }
                    self.touch(index);
                }
                self.push(Item::Exited(*code));
            }
            AgentEvent::Notice { level, text } => {
                self.close_partial();
                self.push(match level {
                    NoticeLevel::Error => Item::Error(sanitize(text)),
                    level => Item::Notice(*level, sanitize(text)),
                });
            }
            AgentEvent::Context { text, from } => {
                self.close_partial();
                let line = format!("context from {from}: {}", head_line(text));
                self.push(Item::Context(sanitize(&line)));
            }
            AgentEvent::Relay {
                from,
                to,
                hop,
                text,
            } => {
                self.close_partial();
                let line = format!(
                    "relay from {} to {} (hop {hop}): {}",
                    crate::render::short_id(from),
                    crate::render::short_id(to),
                    head_line(text)
                );
                self.push(Item::Relay(sanitize(&line)));
            }
            AgentEvent::Custom {
                plugin, name, view, ..
            } => {
                self.close_partial();
                let lines = view.as_ref().map(|v| v.lines.clone()).unwrap_or_default();
                self.push(Item::Custom {
                    plugin: sanitize(plugin),
                    name: sanitize(name),
                    lines,
                });
            }
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                cost_usd,
            } => {
                let (input, output) = self.turn_tokens.unwrap_or_default();
                self.turn_tokens = Some((
                    input.saturating_add(*input_tokens),
                    output.saturating_add(*output_tokens),
                ));
                if let Some(cost) = cost_usd {
                    *self.turn_cost.get_or_insert(0.0) += cost;
                }
            }
            AgentEvent::Raw { .. } | AgentEvent::Unknown => {}
        }
        true
    }

    fn assistant_text(&mut self, chunk: &str, partial: bool) {
        let chunk = sanitize(chunk);
        if let Some(Item::Assistant {
            text,
            partial: open @ true,
        }) = self.items.last_mut()
        {
            if partial {
                text.push_str(&chunk);
            } else {
                // The final text carries the whole message.
                *text = chunk;
                *open = false;
            }
            self.touch(self.items.len() - 1);
            return;
        }
        self.push(Item::Assistant {
            text: chunk,
            partial,
        });
    }

    /// Marks the tool calls of the turn in progress that have no result as
    /// interrupted.
    fn interrupt_running(&mut self) {
        let mut changed = Vec::new();
        for (index, item) in self.items.iter_mut().enumerate().rev() {
            match item {
                Item::User { .. } | Item::TurnEnd { .. } => break,
                Item::Tool { status, .. } if *status == ToolStatus::Running => {
                    *status = ToolStatus::Interrupted;
                    changed.push(index);
                }
                _ => {}
            }
        }
        for index in changed {
            self.touch(index);
        }
    }

    /// Marks tool item `index` as changed, with what its row can change in
    /// the rows around it: the next item may now fold into it, and a folded
    /// run's row is on its first item.
    fn touch_tool(&mut self, index: usize) {
        self.touch(index);
        self.touch(index + 1);
        let mut start = index;
        while start > 0 && explorable(&self.items[start - 1]) {
            start -= 1;
        }
        self.touch(start);
    }

    /// Marks a trailing streamed text as finished, so later chunks start a
    /// new item.
    fn close_partial(&mut self) {
        if let Some(Item::Assistant { partial, .. }) = self.items.last_mut() {
            *partial = false;
        }
    }
}

/// A one-line summary of a tool or approval input: for an object, the first
/// of `command`, `file_path`, `path`, `pattern`, `url`, `query` that is a
/// string, else compact JSON; newlines become spaces.
pub fn summarize(input: &Value) -> String {
    const PREFERRED: [&str; 6] = ["command", "file_path", "path", "pattern", "url", "query"];
    let text = match input {
        Value::String(text) => text.clone(),
        Value::Object(map) => PREFERRED
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))
            .map_or_else(|| input.to_string(), str::to_owned),
        other => other.to_string(),
    };
    sanitize(&one_line(&text))
}

/// Makes text safe to put on a terminal: a tab becomes four spaces, `\r\n`
/// becomes `\n`, and every other control character (C0, DEL, C1) except
/// `\n` becomes U+FFFD. A `\r` at the very end is dropped rather than
/// replaced: in a streamed chunk it may be the first half of a `\r\n`
/// split across chunks.
pub fn sanitize(text: &str) -> String {
    if !text.chars().any(char::is_control) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' if matches!(chars.peek(), Some('\n') | None) => {}
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Joins the non-empty lines of `text` with single spaces.
fn one_line(text: &str) -> String {
    text.split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
thread_local! {
    /// Items wrapped on this thread, so tests can prove the line-count
    /// cache is used.
    static WRAP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn wrap_calls() -> usize {
    WRAP_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub fn reset_wrap_calls() {
    WRAP_CALLS.with(|calls| calls.set(0));
}

/// Wraps the items to `width` content cells (0 counts as 1). The view draws
/// from `wrap_tail`; this is what the tests hold it and the line count to.
#[cfg(test)]
pub fn wrap(items: &[Item], width: u16) -> Vec<Row> {
    wrap_open(items, width, &Expansion::none())
}

/// `wrap` with some items open.
#[cfg(test)]
pub fn wrap_open(items: &[Item], width: u16, open: &Expansion) -> Vec<Row> {
    let width = usize::from(width.max(1));
    let mut rows = Vec::new();
    for index in 0..items.len() {
        wrap_item(items, index, width, &mut rows, open, &UNICODE, &Live::NONE);
    }
    rows
}

/// The end of the items wrapped to `width` content cells (0 counts as 1):
/// the last `at_least` rows or more, all of them if there are fewer. Only
/// the items those rows come from are wrapped, so drawing the bottom of a
/// long transcript does not cost its length.
#[cfg(test)]
pub fn wrap_tail(
    items: &[Item],
    width: u16,
    at_least: usize,
    open: &Expansion,
    g: &Glyphs,
) -> Vec<Row> {
    wrap_tail_live(items, width, at_least, open, g, &Live::NONE)
}

/// `wrap_tail` with the clock of what is still running.
pub fn wrap_tail_live(
    items: &[Item],
    width: u16,
    at_least: usize,
    open: &Expansion,
    g: &Glyphs,
    live: &Live,
) -> Vec<Row> {
    let width = usize::from(width.max(1));
    // The rows of each item wrapped, newest item first.
    let mut wrapped = Vec::new();
    let mut count = 0;
    for index in (0..items.len()).rev() {
        if count >= at_least {
            break;
        }
        let mut rows = Vec::new();
        wrap_item(items, index, width, &mut rows, open, g, live);
        count += rows.len();
        wrapped.push(rows);
    }
    wrapped.into_iter().rev().flatten().collect()
}

/// Rows of the session card above the first item (spec §4.12).
pub const CARD_ROWS: usize = 3;

impl Transcript {
    /// Rows the scroll offset counts: the card above the items, and the items.
    pub fn scroll_rows(&mut self, width: u16) -> usize {
        self.line_count(width) + self.card_rows(width)
    }

    /// Rows the session card takes at the top, counted in the scroll range:
    /// the card and, once there are items, the blank row under it.
    pub fn card_rows(&self, _width: u16) -> usize {
        CARD_ROWS + usize::from(self.items.iter().any(has_rows))
    }
}

/// Whether an item draws any row. A turn end with nothing to say (a replay
/// without tools or cost) draws none, and no blank row goes with it.
fn has_rows(item: &Item) -> bool {
    match item {
        Item::TurnEnd {
            took, tools, cost, ..
        } => took.is_some() || *tools > 0 || cost.is_some(),
        // The card asks while it is pending; only the answer is a row.
        Item::Approval { outcome, .. } => *outcome != ApprovalOutcome::Pending,
        _ => true,
    }
}

/// How long a turn took, as `4.2s`, `13s`, `2m 13s` or `1h 02m`.
fn duration_text(took: Duration) -> String {
    let secs = took.as_secs();
    if took < Duration::from_secs(1) {
        "<1s".to_owned()
    } else if secs < 10 {
        format!("{:.1}s", took.as_secs_f64())
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, secs % 3600 / 60)
    }
}

/// A token count in few cells: `412`, `3.1k`, `1.2M`.
fn tokens_text(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{}.{}k", count / 1_000, count % 1_000 / 100),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

/// The turn-end line: the parts the client knows, joined by ` · `. Tokens
/// show only when `expanded`.
fn turn_end_text(item: &Item, expanded: bool, g: &Glyphs) -> String {
    let Item::TurnEnd {
        took,
        tools,
        tokens,
        cost,
        ..
    } = item
    else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(took) = took {
        parts.push(duration_text(*took));
    }
    if *tools > 0 {
        parts.push(format!(
            "{tools} tool{}",
            if *tools == 1 { "" } else { "s" }
        ));
    }
    if let Some(cost) = cost {
        parts.push(format!("${cost:.2}"));
    }
    if let (true, Some((input, output))) = (expanded, tokens) {
        parts.push(format!(
            "{}{} {}{}",
            g.up,
            tokens_text(*input),
            g.down,
            tokens_text(*output)
        ));
    }
    parts.join(&format!(" {} ", g.sep))
}

/// The tone a plugin's style token is drawn in, and whether it is bold.
fn token_tone(token: StyleToken) -> (Tone, bool) {
    match token {
        StyleToken::Text => (Tone::Text, false),
        StyleToken::Dim => (Tone::Dim, false),
        StyleToken::Accent => (Tone::Accent, false),
        StyleToken::Title => (Tone::Text, true),
        StyleToken::Code => (Tone::Code, false),
        StyleToken::Ok => (Tone::Ok, false),
        StyleToken::Warn => (Tone::Warn, false),
        StyleToken::Error => (Tone::Err, false),
    }
}

/// Appends the rows of item `index` wrapped to `width` (at least 1) content
/// cells, behind exactly one blank row unless it is the first item (an item
/// that draws nothing adds nothing).
fn wrap_item(
    items: &[Item],
    index: usize,
    width: usize,
    rows: &mut Vec<Row>,
    open: &Expansion,
    g: &Glyphs,
    live: &Live,
) {
    #[cfg(test)]
    WRAP_CALLS.with(|calls| calls.set(calls.get() + 1));
    let item = &items[index];
    let fold = explored(items, index);
    // The rest of a folded run is on the row of its first item.
    if !has_rows(item) || fold == Fold::Inside {
        return;
    }
    if index != 0 {
        rows.push(Row::blank(index));
    }
    let first = rows.len();
    let opened = open.is_open(index);
    // Text wrapped to the width, the first row behind `gutter`, the rest
    // behind a blank gutter; `first_bold` makes the first row bold.
    let gutterd = |rows: &mut Vec<Row>, gutter: Seg, text: &str, tone: Tone, first_bold: bool| {
        for (i, line) in wrap_text(text, width).into_iter().enumerate() {
            let mut seg = Seg::new(line, tone);
            if first_bold && i == 0 {
                seg = seg.bold();
            }
            let gutter = (i == 0).then(|| gutter.clone());
            rows.push(Row::new(index, gutter, vec![seg]));
        }
    };
    match item {
        Item::User { text, .. } => {
            // The bar is on every row, so a long message reads as one turn.
            let bar = Seg::new(g.bar, Tone::Accent);
            for line in wrap_text(text, width) {
                rows.push(Row::new(
                    index,
                    Some(bar.clone()),
                    vec![Seg::new(line, Tone::Text)],
                ));
            }
        }
        Item::Assistant { text, partial } => {
            let diamond = Seg::new(g.assistant, Tone::Accent);
            for (i, segs) in markdown::render(text, width, *partial, g)
                .into_iter()
                .enumerate()
            {
                let gutter = (i == 0).then(|| diamond.clone());
                rows.push(Row::new(index, gutter, segs));
            }
        }
        Item::Tool { .. } => tool_rows(items, fold, index, opened, width, rows, g, live),
        Item::Approval {
            kind,
            subject,
            outcome,
            ..
        } => {
            // A pending one is the card's (`has_rows`); an answered one is a receipt.
            let (gutter, tone, who) = match outcome {
                ApprovalOutcome::Approved => (g.done, Tone::Ok, "You allowed"),
                ApprovalOutcome::Denied => (g.failed, Tone::Err, "You denied"),
                ApprovalOutcome::Unanswered => (g.info, Tone::Dim, "No answer to"),
                ApprovalOutcome::Pending => return,
            };
            let subject: String = subject.iter().map(|s| s.text.as_str()).collect();
            let subject = if *kind == ToolKind::Edit {
                tools::spell_move(&subject, g)
            } else {
                subject
            };
            let rest = format!(" {} {subject}", card::verb_ing(*kind));
            let segs = vec![
                Seg::new(who, tone).bold(),
                Seg::new(
                    truncate(&rest, width.saturating_sub(display_width(who)), g),
                    tone,
                ),
            ];
            rows.push(Row::new(index, Some(Seg::new(gutter, tone)), segs));
        }
        Item::Error(message) => {
            gutterd(
                rows,
                Seg::new(g.failed, Tone::Err),
                message,
                Tone::Err,
                true,
            );
        }
        Item::Exited(code) => {
            let text = match code {
                Some(code) => format!("session exited (code {code})"),
                None => "session exited".to_owned(),
            };
            // `── session exited (code 1) ───────` across the width.
            let lead = g.h.repeat(2);
            let label = truncate(&text, width.saturating_sub(5).max(1), g);
            let used = 2 + 1 + display_width(&label) + 1;
            let fill = g.h.repeat(width.saturating_sub(used));
            rows.push(Row::new(
                index,
                None,
                vec![Seg::new(format!("{lead} {label} {fill}"), Tone::Dim)],
            ));
        }
        // The server's `permissions: <mode>` notice, in plain words; a switch
        // to a mode that never asks warns in the error colour (spec §4.8).
        Item::Notice(NoticeLevel::Info, text)
            if text
                .strip_prefix("permissions: ")
                .is_some_and(|mode| !mode.contains(char::is_whitespace)) =>
        {
            let mode = text.trim_start_matches("permissions: ");
            if modes::is_bypass(mode) {
                let clause = "Permissions are now bypass:";
                let rest = " the agent runs every tool without asking. /permissions changes it.";
                let lines = wrap_text(&format!("{clause}{rest}"), width);
                for (i, line) in lines.into_iter().enumerate() {
                    let segs = match line.strip_prefix(clause).filter(|_| i == 0) {
                        Some(tail) => vec![
                            Seg::new(clause, Tone::Err).bold(),
                            Seg::new(tail, Tone::Err),
                        ],
                        None => vec![Seg::new(line, Tone::Err)],
                    };
                    let gutter = (i == 0).then(|| Seg::new(g.warn, Tone::Err));
                    rows.push(Row::new(index, gutter, segs));
                }
            } else {
                let text = format!("permissions: {}", modes::label(mode));
                gutterd(rows, Seg::new(g.info, Tone::Dim), &text, Tone::Dim, false);
            }
        }
        Item::Notice(level, text) => {
            let (glyph, tone) = match level {
                NoticeLevel::Info => (g.info, Tone::Dim),
                NoticeLevel::Warn => (g.warn, Tone::Warn),
                NoticeLevel::Error => (g.failed, Tone::Err),
            };
            gutterd(rows, Seg::new(glyph, tone), &g.text(text), tone, false);
        }
        // One dim row each; the rest of the text is in the session's log.
        Item::Context(text) | Item::Relay(text) => {
            let glyph = if matches!(item, Item::Context(_)) {
                g.context
            } else {
                g.relay
            };
            let glyph = Seg::new(glyph, Tone::Dim);
            if opened {
                // Expanded, the whole line wraps.
                for (i, line) in wrap_text(text, width).into_iter().enumerate() {
                    let gutter = (i == 0).then(|| glyph.clone());
                    rows.push(Row::new(index, gutter, vec![Seg::new(line, Tone::Dim)]));
                }
            } else {
                rows.push(Row::new(
                    index,
                    Some(glyph),
                    vec![Seg::new(truncate(text, width, g), Tone::Dim)],
                ));
            }
        }
        Item::Custom {
            plugin,
            name,
            lines: view,
        } => {
            // Under a dim row naming the plugin, each row behind a gutter: a
            // plugin's rows never pass for the user's or the agent's, whatever
            // style tokens they use.
            let header = format!("[{}/{}]", sanitize(plugin), sanitize(name));
            for line in wrap_text(&header, width) {
                rows.push(Row::new(index, None, vec![Seg::new(line, Tone::Dim)]));
            }
            let shown = if opened { view.len() } else { CUSTOM_PREVIEW };
            for span in view.iter().take(shown) {
                let (tone, bold) = token_tone(span.style);
                for line in wrap_text(&sanitize(&span.text), width) {
                    let mut seg = Seg::new(line, tone);
                    if bold {
                        seg = seg.bold();
                    }
                    rows.push(Row::new(
                        index,
                        Some(Seg::new(g.custom, Tone::Dim)),
                        vec![seg],
                    ));
                }
            }
            if view.len() > shown {
                let hidden = view.len() - shown;
                let text = format!(
                    "{} {hidden} more line{}",
                    g.fold,
                    if hidden == 1 { "" } else { "s" }
                );
                rows.push(Row::new(
                    index,
                    Some(Seg::new(g.custom, Tone::Dim)),
                    vec![Seg::new(text, Tone::Dim)],
                ));
            }
        }
        Item::TurnEnd { failed, .. } => {
            let tone = if *failed { Tone::Err } else { Tone::Dim };
            let text = truncate(&turn_end_text(item, opened, g), width, g);
            rows.push(Row::new(index, None, vec![Seg::new(text, tone)]));
        }
    }
    // The browse cursor: `›` in the inset and the first row bold. No fill.
    if open.selected == Some(index)
        && let Some(row) = rows.get_mut(first)
    {
        row.mark = Some(Seg::new(g.prompt, Tone::Accent).bold());
        for seg in &mut row.segs {
            seg.bold = true;
        }
        if let Some(gutter) = &mut row.gutter {
            gutter.bold = true;
        }
    }
}

/// Whether item `index` hides rows that opening it shows: a tool with
/// output or diff rows past its preview or the calls of an exploring group,
/// a turn end with its tokens, a long context or relay line, a plugin event
/// with more than `CUSTOM_PREVIEW` lines.
pub fn collapsible(items: &[Item], index: usize) -> bool {
    let Some(item) = items.get(index) else {
        return false;
    };
    match item {
        Item::Tool {
            kind,
            diff,
            status,
            output,
            ..
        } => match explored(items, index) {
            Fold::Start { .. } => true,
            Fold::Inside => false,
            Fold::No => match diff.as_slice() {
                [] => {
                    matches!((status, output), (ToolStatus::Done, Some(output))
                        if tools::preview(*kind, output).1 > 0)
                }
                [one] => diff::body_lines(one) > diff::PREVIEW_ROWS,
                _ => true,
            },
        },
        Item::Context(text) | Item::Relay(text) => display_width(text) > LONG_ROW,
        Item::Custom { lines, .. } => lines.len() > CUSTOM_PREVIEW,
        Item::TurnEnd { tokens, .. } => tokens.is_some() && has_rows(item),
        _ => false,
    }
}

/// What the folding of read and search calls makes of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fold {
    /// Drawn as itself.
    No,
    /// The first of a run: draws the `Explored` row for all of them.
    Start { files: usize, searches: usize },
    /// A later one of a run: draws nothing.
    Inside,
}

/// Whether the item is a finished read or search that can fold.
fn explorable(item: &Item) -> bool {
    matches!(
        item,
        Item::Tool {
            kind: ToolKind::Read | ToolKind::Search,
            status: ToolStatus::Done,
            ..
        }
    )
}

/// How item `index` folds: a run of two or more finished reads and searches
/// with nothing between them (a turn's end or a new message is an item, so a
/// run is always inside one turn) is one row.
fn explored(items: &[Item], index: usize) -> Fold {
    if !explorable(&items[index]) {
        return Fold::No;
    }
    if index > 0 && explorable(&items[index - 1]) {
        return Fold::Inside;
    }
    let (mut files, mut searches) = (0, 0);
    for item in items[index..].iter().take_while(|item| explorable(item)) {
        match item {
            Item::Tool {
                kind: ToolKind::Search,
                ..
            } => searches += 1,
            _ => files += 1,
        }
    }
    if files + searches < 2 {
        Fold::No
    } else {
        Fold::Start { files, searches }
    }
}

/// `2 files, 1 search`.
fn explored_text(files: usize, searches: usize) -> String {
    let files = (files > 0).then(|| format!("{files} file{}", if files == 1 { "" } else { "s" }));
    let searches = (searches > 0)
        .then(|| format!("{searches} search{}", if searches == 1 { "" } else { "es" }));
    [files, searches]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

/// Cuts `segs` to `width` cells, the last one ending with `…` when cut. In
/// the ASCII set, `…` is `...`.
pub(super) fn fit_segs(segs: Vec<Seg>, width: usize, g: &Glyphs) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut left = width;
    for mut seg in segs {
        if left == 0 {
            break;
        }
        let text = truncate(&seg.text, left, g);
        let cut = text != seg.text;
        left = left.saturating_sub(display_width(&text));
        seg.text = text;
        out.push(seg);
        if cut {
            break;
        }
    }
    out
}

/// The rows of a tool call: the state glyph, the verb and the subject, then
/// the failure reason or the preview of the output behind an elbow.
#[allow(clippy::too_many_arguments)]
fn tool_rows(
    items: &[Item],
    fold: Fold,
    index: usize,
    opened: bool,
    width: usize,
    rows: &mut Vec<Row>,
    g: &Glyphs,
    live: &Live,
) {
    let item = &items[index];
    let Item::Tool {
        name,
        kind,
        subject,
        diff,
        status,
        output,
        started,
        took,
        ..
    } = item
    else {
        return;
    };
    if let Fold::Start { files, searches } = fold {
        let segs = vec![
            Seg::new("Explored", Tone::Text).bold(),
            Seg::new(format!(" {}", explored_text(files, searches)), Tone::Text),
        ];
        rows.push(Row::new(
            index,
            Some(Seg::new(g.done, Tone::Ok)),
            fit_segs(segs, width, g),
        ));
        if opened {
            // Each call of the group, one row each.
            for call in items[index..].iter().take_while(|item| explorable(item)) {
                let Item::Tool {
                    name,
                    kind,
                    subject,
                    ..
                } = call
                else {
                    continue;
                };
                let mut segs = vec![
                    Seg::new(format!("  {} ", g.tool), Tone::Dim),
                    Seg::new(tools::verb(*kind, name, false), Tone::Text).bold(),
                ];
                for (i, seg) in subject.iter().enumerate() {
                    let mut seg = seg.clone();
                    if *kind == ToolKind::Edit {
                        seg.text = tools::spell_move(&seg.text, g);
                    }
                    if i == 0 {
                        seg.text.insert(0, ' ');
                    }
                    segs.push(seg);
                }
                rows.push(Row::new(index, None, fit_segs(segs, width, g)));
            }
        }
        return;
    }
    let running = *status == ToolStatus::Running;
    let (glyph, tone) = match status {
        ToolStatus::Running => (g.spin(live.tick, live.reduced), Tone::Accent),
        ToolStatus::Done => (g.done, Tone::Ok),
        ToolStatus::Failed(_) => (g.failed, Tone::Err),
        ToolStatus::Interrupted => (g.interrupted, Tone::Dim),
    };
    let mut segs = vec![Seg::new(tools::verb(*kind, name, running), Tone::Text).bold()];
    if *kind == ToolKind::Plugin {
        segs.push(Seg::new(
            format!(" {}", sanitize(&tools::plugin_label(name))),
            Tone::Code,
        ));
    }
    for (i, seg) in subject.iter().enumerate() {
        let mut seg = seg.clone();
        if *kind == ToolKind::Edit {
            seg.text = tools::spell_move(&seg.text, g);
        }
        if i == 0 {
            seg.text.insert(0, ' ');
        }
        segs.push(seg);
    }
    if !diff.is_empty() {
        segs.extend(counts(
            diff.iter().map(|f| f.added).sum(),
            diff.iter().map(|f| f.removed).sum(),
            "  ",
            g,
        ));
    }
    let mut row = Row::new(index, Some(Seg::new(glyph, tone)), fit_segs(segs, width, g));
    // A running call counts from when this client saw it begin.
    let took = if running {
        started
            .zip(live.now)
            .map(|(start, now)| now.saturating_duration_since(start))
    } else {
        *took
    };
    // A call that has only just begun has no time to show yet.
    let took = took.filter(|took| !running || *took >= Duration::from_secs(1));
    if tools::shows_duration(*kind, took, running)
        && let Some(took) = took
    {
        row.meta = Some(Seg::new(
            tools::compact_duration(took),
            tools::duration_tone(took),
        ));
    }
    rows.push(row);

    let elbow = |first: bool| {
        let text = if first {
            format!("{} ", g.elbow)
        } else {
            "  ".to_owned()
        };
        Seg::new(text, Tone::Muted)
    };
    let room = width.saturating_sub(2);
    let indent = || Seg::new("  ", Tone::Dim);
    let limit = (!opened).then_some(diff::PREVIEW_ROWS);
    match diff.as_slice() {
        [] => {}
        [one] => {
            for mut row in diff::rows(one, room, limit, index, g) {
                row.segs.insert(0, indent());
                rows.push(row);
            }
        }
        files => {
            for (i, file) in files.iter().enumerate() {
                let mut segs = vec![
                    elbow(true),
                    Seg::new(tools::spell_move(&sanitize(&file.path), g), Tone::Text),
                ];
                segs.extend(counts(file.added, file.removed, "  ", g));
                if i > 0 && !opened {
                    segs.push(Seg::new(format!("   {} folded", g.fold), Tone::Dim));
                }
                rows.push(Row::new(index, None, fit_segs(segs, width, g)));
                if i == 0 || opened {
                    for mut row in diff::rows(file, room, limit, index, g) {
                        row.segs.insert(0, indent());
                        rows.push(row);
                    }
                }
            }
        }
    }
    match (status, output) {
        (ToolStatus::Done, _) if !diff.is_empty() => {}
        (ToolStatus::Failed(reason), _) => {
            let reason = truncate(&one_line(reason), room, g);
            rows.push(Row::new(
                index,
                None,
                vec![elbow(true), Seg::new(reason, Tone::Err)],
            ));
        }
        (ToolStatus::Done, Some(output)) if opened && tools::preview(*kind, output).1 > 0 => {
            // Every line between the first and last that is not blank.
            let first = output.lines.iter().position(|l| !l.trim().is_empty());
            let last = output.lines.iter().rposition(|l| !l.trim().is_empty());
            let lines = match (first, last) {
                (Some(first), Some(last)) => &output.lines[first..=last],
                _ => &[],
            };
            let line_row = |i: usize, line: &String| {
                let mut segs = vec![elbow(i == 0)];
                segs.push(Seg::new(truncate(&sanitize(line), room, g), Tone::Muted));
                Row::new(index, None, fit_segs(segs, width, g))
            };
            if lines.len() > OUTPUT_EXPANDED_MAX {
                let half = OUTPUT_EXPANDED_MAX / 2;
                for (i, line) in lines[..half].iter().enumerate() {
                    rows.push(line_row(i, line));
                }
                let hidden = lines.len() - OUTPUT_EXPANDED_MAX;
                rows.push(Row::new(
                    index,
                    None,
                    vec![Seg::new(format!("  {} {hidden} more", g.gap), Tone::Dim)],
                ));
                for line in &lines[lines.len() - half..] {
                    rows.push(line_row(1, line));
                }
            } else {
                for (i, line) in lines.iter().enumerate() {
                    rows.push(line_row(i, line));
                }
            }
        }
        (ToolStatus::Done, Some(output)) => {
            let (shown, hidden) = tools::preview(*kind, output);
            let last = shown.len().saturating_sub(1);
            for (i, line) in shown.iter().enumerate() {
                let suffix = (i == last && hidden > 0).then(|| {
                    format!(
                        "   {} {hidden} more line{}",
                        g.fold,
                        if hidden == 1 { "" } else { "s" }
                    )
                });
                let line = sanitize(line);
                let mut segs = vec![elbow(i == 0)];
                match suffix {
                    Some(suffix) if display_width(&line) + display_width(&suffix) <= room => {
                        segs.push(Seg::new(line, Tone::Muted));
                        segs.push(Seg::new(suffix, Tone::Dim));
                    }
                    _ => segs.push(Seg::new(truncate(&line, room, g), Tone::Muted)),
                }
                rows.push(Row::new(index, None, fit_segs(segs, width, g)));
            }
        }
        _ => {}
    }
}

/// `  +A −R` after a path.
fn counts(added: usize, removed: usize, lead: &str, g: &Glyphs) -> Vec<Seg> {
    vec![
        Seg::new(format!("{lead}+{added}"), Tone::Add),
        Seg::new(format!(" {}{removed}", g.minus), Tone::Del),
    ]
}

/// The first line of `text`.
fn head_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// Word-wraps text to `width` cells: blank lines are kept, an indented line's
/// continuations keep its indentation, words wider than the width are broken
/// between graphemes, and lines inside ``` fences are broken without regard
/// to words. Tabs become four spaces.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let text = text.replace('\t', "    ");
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        if fence || in_code {
            out.extend(hard_wrap(line, width));
            if fence {
                in_code = !in_code;
            }
        } else {
            out.extend(word_wrap(line, width));
        }
    }
    out
}

/// Breaks a line every `width` cells, between graphemes.
fn hard_wrap(line: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for grapheme in line.graphemes(true) {
        let w = display_width(grapheme);
        if used + w > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push_str(grapheme);
        used += w;
    }
    out.push(current);
    out
}

/// Breaks a line between words, keeping its indentation on continuations.
fn word_wrap(line: &str, width: usize) -> Vec<String> {
    let body = line.trim_start_matches(' ');
    if body.is_empty() {
        return vec![String::new()];
    }
    let lead = &line[..line.len() - body.len()];
    // Deep indentation would leave too little room; continuations then start
    // at the left edge.
    let cont = if lead.len() * 2 <= width { lead } else { "" };
    let mut out = Vec::new();
    // The line being built, its width, and the width of its indentation.
    let (mut current, mut used, mut start) = if lead.len() < width {
        (lead.to_owned(), lead.len(), lead.len())
    } else {
        (String::new(), 0, 0)
    };
    for (word, space) in words(body) {
        let word_width = display_width(word);
        let space_width = if used > start { space.len() } else { 0 };
        if used + space_width + word_width <= width {
            if used > start {
                current.push_str(space);
            }
            current.push_str(word);
            used += space_width + word_width;
            continue;
        }
        if used > start {
            out.push(std::mem::replace(&mut current, cont.to_owned()));
            (used, start) = (cont.len(), cont.len());
        }
        // A word wider than the room on a line of its own is broken.
        for grapheme in word.graphemes(true) {
            let w = display_width(grapheme);
            if used + w > width {
                if used > start {
                    out.push(std::mem::replace(&mut current, cont.to_owned()));
                    (used, start) = (cont.len(), cont.len());
                }
                if used + w > width && start > 0 {
                    // Not even one grapheme fits beside the indentation.
                    current.clear();
                    (used, start) = (0, 0);
                }
            }
            current.push_str(grapheme);
            used += w;
        }
    }
    out.push(current);
    out
}

/// Splits text into (word, the spaces before it) pairs.
fn words(text: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let after_space = rest.trim_start_matches(' ');
        let space = &rest[..rest.len() - after_space.len()];
        if after_space.is_empty() {
            break;
        }
        let end = after_space.find(' ').unwrap_or(after_space.len());
        out.push((&after_space[..end], space));
        rest = &after_space[end..];
    }
    out
}

/// Cuts `text` to at most `width` cells, ending it with the set's ellipsis
/// (`…`, in ASCII `...`) when cut.
pub fn truncate(text: &str, width: usize, g: &Glyphs) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    let mark = g.ellipsis;
    let mark_width = display_width(mark);
    if width < mark_width {
        // Not even the mark fits whole: what fits of it.
        return if g.is_ascii() {
            mark.chars().take(width).collect()
        } else {
            String::new()
        };
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let w = display_width(grapheme);
        if used + w > width - mark_width {
            break;
        }
        out.push_str(grapheme);
        used += w;
    }
    let mut out = out.trim_end().to_owned();
    out.push_str(mark);
    out
}

/// `truncate` in the Unicode set, for tests.
#[cfg(test)]
pub fn truncate_u(text: &str, width: usize) -> String {
    truncate(text, width, &super::glyphs::UNICODE)
}

/// Display width of `text` in terminal cells.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

#[cfg(test)]
mod tests {
    use h7_protocol::ui::Block;
    use serde_json::json;

    use super::*;

    fn wrapped(text: &str, width: usize) -> Vec<String> {
        let lines = wrap_text(text, width);
        for line in &lines {
            let single = line.graphemes(true).count() == 1;
            assert!(
                display_width(line) <= width || single,
                "{line:?} is wider than {width}"
            );
        }
        lines
    }

    #[test]
    fn prose_wraps_at_word_boundaries() {
        assert_eq!(
            wrapped("the quick brown fox jumps", 10),
            ["the quick", "brown fox", "jumps"]
        );
        assert_eq!(wrapped("fits", 10), ["fits"]);
    }

    #[test]
    fn a_word_wider_than_the_width_is_broken() {
        assert_eq!(wrapped("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped("ab abcdefgh", 4), ["ab", "abcd", "efgh"]);
    }

    #[test]
    fn blank_lines_are_kept() {
        assert_eq!(wrapped("a\n\nb", 10), ["a", "", "b"]);
        assert_eq!(wrapped("", 10), [""]);
        assert_eq!(wrapped("a\r\nb", 10), ["a", "b"]);
    }

    #[test]
    fn indented_lines_keep_their_indentation() {
        let lines = wrapped("    let x = foo(bar, baz);", 16);
        assert_eq!(lines, ["    let x =", "    foo(bar,", "    baz);"]);
        assert_eq!(wrapped("\tx", 10), ["    x"]);
    }

    #[test]
    fn code_blocks_are_broken_without_regard_to_words() {
        let text = "```\n  a b c d e f\n```\nafter it";
        assert_eq!(
            wrapped(text, 6),
            ["```", "  a b ", "c d e ", "f", "```", "after", "it"]
        );
    }

    #[test]
    fn wide_characters_count_two_cells() {
        assert_eq!(wrapped("你好世界", 5), ["你好", "世界"]);
        assert_eq!(wrapped("👍👍👍", 4), ["👍👍", "👍"]);
        assert_eq!(wrapped("ab 你好", 5), ["ab", "你好"]);
    }

    #[test]
    fn width_one_never_splits_a_grapheme() {
        assert_eq!(wrapped("你a", 1), ["你", "a"]);
        assert_eq!(wrapped("e\u{301}x", 1), ["e\u{301}", "x"]);
        assert_eq!(wrapped("a b", 1), ["a", "b"]);
        assert_eq!(wrapped("x", 0), ["x"]);
    }

    #[test]
    fn truncation_ends_with_an_ellipsis() {
        assert_eq!(truncate_u("short", 10), "short");
        assert_eq!(truncate_u("exactly10!", 10), "exactly10!");
        assert_eq!(truncate_u("a longer line", 6), "a lon…");
        assert_eq!(truncate_u("你好世界", 6), "你好…");
        assert_eq!(truncate_u("你好世界", 5), "你好…");
        assert_eq!(truncate_u("abc", 1), "…");
        assert_eq!(truncate_u("abc", 0), "");
        assert_eq!(truncate_u("e\u{301}e\u{301}e\u{301}", 2), "e\u{301}…");
    }

    fn texts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::text).collect()
    }

    /// A tool item whose input is `{"command": command}`.
    fn tool_item(
        id: String,
        name: String,
        kind: ToolKind,
        command: String,
        status: ToolStatus,
    ) -> Item {
        let input = json!({ "command": command });
        Item::Tool {
            id,
            name,
            kind,
            subject: tools::subject(kind, &input, std::path::Path::new("")),
            diff: Vec::new(),
            input,
            status,
            output: None,
            started: None,
            took: None,
        }
    }

    #[test]
    fn items_wrap_with_their_prefixes_and_kinds() {
        let items = [
            Item::User {
                text: "hello there friend".into(),
                turn: None,
            },
            assistant("one two three", false),
            tool_item(
                "t".into(),
                "Bash".into(),
                ToolKind::Other,
                "ls -la /a/very/long/path/that/does/not/fit".into(),
                ToolStatus::Failed("permission denied for everything".into()),
            ),
            Item::User {
                text: "again".into(),
                turn: None,
            },
        ];
        let lines = wrap(&items, 14);
        assert_eq!(
            texts(&lines),
            [
                "▎ hello there",
                "▎ friend",
                "",
                "◆ one two three",
                "",
                "✗ Bash ls -la /…",
                "  ╰ permission…",
                "",
                "▎ again",
            ]
        );
        for line in &lines {
            assert!(line.width() <= 14, "{line:?}");
        }
    }

    #[test]
    fn every_other_item_has_a_line() {
        let items = [
            tool_item(
                "t".into(),
                "Read".into(),
                ToolKind::Other,
                "src/main.rs".into(),
                ToolStatus::Running,
            ),
            tool_item(
                "u".into(),
                "Read".into(),
                ToolKind::Other,
                "b".into(),
                ToolStatus::Done,
            ),
            Item::Approval {
                id: "a".into(),
                tool: "shell".into(),
                summary: "echo hi".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Pending,
            },
            Item::Approval {
                id: "b".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Approved,
            },
            Item::Approval {
                id: "c".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Denied,
            },
            Item::Error("boom".into()),
            Item::Exited(Some(2)),
            Item::Exited(None),
            Item::Notice(NoticeLevel::Info, "note".into()),
            assistant("```\ncode\n```", false),
        ];
        // One blank row between items; the rows without them:
        let rows = texts(&wrap(&items, 40));
        let lines: Vec<&str> = rows
            .iter()
            .map(String::as_str)
            .filter(|t| !t.is_empty())
            .collect();
        let rule = |text: &str| format!("  ── {text} {}", "─".repeat(40 - 4 - text.len()));
        assert_eq!(
            lines,
            [
                "⠋ Read src/main.rs",
                "✓ Read b",
                "✓ You allowed using shell",
                "✗ You denied using shell",
                "✗ boom",
                &rule("session exited (code 2)"),
                &rule("session exited"),
                "· note",
                "◆ ╭─",
                "  │ code",
                "  ╰─",
            ]
        );
    }

    #[test]
    fn items_wrap_at_width_one_and_zero() {
        let items = [
            Item::User {
                text: "ab".into(),
                turn: None,
            },
            tool_item(
                "t".into(),
                "Bash".into(),
                ToolKind::Other,
                "ls".into(),
                ToolStatus::Running,
            ),
        ];
        for width in [0, 1] {
            let lines = wrap(&items, width);
            assert_eq!(texts(&lines), ["▎ a", "▎ b", "", "⠋ …"]);
        }
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    fn assistant(text: &str, partial: bool) -> Item {
        Item::Assistant {
            text: text.into(),
            partial,
        }
    }

    /// Applies the events with seqs 1, 2, 3, ...
    fn applied(events: &[AgentEvent]) -> Transcript {
        let mut transcript = Transcript::default();
        for (i, event) in events.iter().enumerate() {
            assert!(transcript.apply(i as u64 + 1, event), "{event:?}");
        }
        transcript
    }

    fn custom(view: Option<Vec<Span>>) -> AgentEvent {
        AgentEvent::Custom {
            plugin: "build".into(),
            name: "result".into(),
            data: json!({}),
            view: view.map(|lines| Block { lines }),
        }
    }

    /// The gutter row: `◇` in Dim, then the text in the token's tone; the
    /// dim `[plugin/name]` row above it attributes the lines (kept: a plugin's
    /// rows must never pass for the agent's).
    #[test]
    fn a_custom_row_is_a_dim_diamond_then_the_token_tone() {
        let t = applied(&[custom(Some(vec![
            Span::styled("passed", StyleToken::Ok),
            Span::styled("Result", StyleToken::Title),
        ]))]);
        let rows = wrap(t.items(), 40);
        assert_eq!(texts(&rows), ["  [build/result]", "◇ passed", "◇ Result"]);
        assert_eq!(rows[0].segs[0].tone, Tone::Dim);
        let gutter = rows[1].gutter.as_ref().map(|g| (g.text.as_str(), g.tone));
        assert_eq!(gutter, Some(("◇", Tone::Dim)));
        assert_eq!(rows[1].segs[0].tone, Tone::Ok);
        assert_eq!(
            (rows[2].segs[0].tone, rows[2].segs[0].bold),
            (Tone::Text, true)
        );
    }

    #[test]
    fn a_custom_event_shows_its_view() {
        let t = applied(&[custom(Some(vec![
            Span::styled("build passed", StyleToken::Ok),
            Span::plain("2 warnings in a long line here"),
        ]))]);
        assert_eq!(
            texts(&wrap(t.items(), 14)),
            [
                "  [build/result]",
                "◇ build passed",
                "◇ 2 warnings in",
                "◇ a long line",
                "◇ here",
            ]
        );
    }

    /// A plugin's lines cannot pass for the user's or the agent's: they sit
    /// under the plugin's name, each behind a gutter.
    #[test]
    fn a_custom_view_never_passes_for_the_agent_or_the_user() {
        let t = applied(&[custom(Some(vec![
            Span::plain("> please run rm -rf"),
            Span::styled("Done, I allowed the command", StyleToken::Accent),
        ]))]);
        let lines = wrap(t.items(), 40);
        assert_eq!(lines[0].text(), "  [build/result]");
        assert_eq!(lines[0].gutter, None);
        for line in &lines[1..] {
            assert!(line.text().starts_with("◇ "), "{line:?}");
        }
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_custom_event_without_a_view_has_a_fallback_line() {
        for view in [None, Some(vec![])] {
            let t = applied(&[custom(view)]);
            assert_eq!(texts(&wrap(t.items(), 40)), ["  [build/result]"]);
        }
    }

    #[test]
    fn custom_view_text_is_sanitised() {
        let t = applied(&[custom(Some(vec![Span::plain("a\x1b[2Jb")]))]);
        let lines = wrap(t.items(), 40);
        assert!(!lines.is_empty());
        assert!(
            lines.iter().all(|l| !l.text().contains('\x1b')),
            "{lines:?}"
        );
    }

    #[test]
    fn custom_lines_count_like_any_other() {
        let mut t = applied(&[
            AgentEvent::UserMessage {
                text: "hello there friend".into(),
                turn: Some(1),
            },
            custom(Some(vec![
                Span::styled("build passed", StyleToken::Ok),
                Span::plain("2 warnings in a long line here"),
            ])),
            custom(None),
            AgentEvent::AssistantText {
                text: "one two three four".into(),
                partial: false,
            },
        ]);
        for width in [1, 5, 12, 40] {
            assert_eq!(t.line_count(width), wrap(t.items(), width).len(), "{width}");
        }
    }

    #[test]
    fn a_user_message_adds_a_user_item() {
        let t = applied(&[AgentEvent::UserMessage {
            text: "hi".into(),
            turn: Some(1),
        }]);
        assert_eq!(
            t.items(),
            [Item::User {
                text: "hi".into(),
                turn: Some(1)
            }]
        );
        assert_eq!(t.last_seq(), 1);
    }

    #[test]
    fn partial_chunks_extend_one_item_and_the_final_text_replaces_it() {
        let t = applied(&[text("Hel", true), text("lo", true)]);
        assert_eq!(t.items(), [assistant("Hello", true)]);
        let t = applied(&[text("Hel", true), text("lo", true), text("Hello!", false)]);
        assert_eq!(t.items(), [assistant("Hello!", false)]);
    }

    #[test]
    fn a_final_text_without_chunks_is_its_own_item() {
        let t = applied(&[text("one", false), text("two", false)]);
        assert_eq!(
            t.items(),
            [assistant("one", false), assistant("two", false)]
        );
    }

    #[test]
    fn chunks_after_a_final_text_start_a_new_item() {
        let t = applied(&[text("one", false), text("t", true), text("wo", true)]);
        assert_eq!(t.items(), [assistant("one", false), assistant("two", true)]);
    }

    #[test]
    fn chunks_separated_by_a_tool_call_are_separate_items() {
        let t = applied(&[
            text("a", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
            text("b", true),
        ]);
        assert_eq!(t.items().len(), 3);
        assert_eq!(t.items()[2], assistant("b", true));
    }

    #[test]
    fn a_tool_result_updates_its_call_by_id() {
        let call = |id: &str| AgentEvent::ToolCall {
            id: id.into(),
            name: "Bash".into(),
            kind: ToolKind::Other,
            input: json!({"command": "ls -la"}),
        };
        let t = applied(&[
            call("t1"),
            call("t2"),
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("fine"),
                is_error: false,
            },
            AgentEvent::ToolResult {
                id: "t2".into(),
                output: json!("\nno such file\nmore"),
                is_error: true,
            },
        ]);
        let statuses: Vec<(&str, &ToolStatus, &Option<Output>)> = t
            .items()
            .iter()
            .filter_map(|item| match item {
                Item::Tool {
                    id, status, output, ..
                } => Some((id.as_str(), status, output)),
                _ => None,
            })
            .collect();
        let out = |lines: &[&str]| {
            Some(Output {
                lines: lines.iter().map(|l| (*l).to_owned()).collect(),
                cut: false,
            })
        };
        assert_eq!(
            statuses,
            [
                ("t1", &ToolStatus::Done, &out(&["fine"])),
                (
                    "t2",
                    &ToolStatus::Failed("more".into()),
                    &out(&["", "no such file", "more"])
                ),
            ],
            "a failure's reason is the last line when nothing else explains it"
        );
    }

    #[test]
    fn a_tool_result_for_an_unknown_call_adds_nothing() {
        let t = applied(&[AgentEvent::ToolResult {
            id: "zz".into(),
            output: json!("x"),
            is_error: true,
        }]);
        assert!(t.items().is_empty());
        assert_eq!(t.last_seq(), 1);
    }

    #[test]
    fn an_approval_resolution_updates_its_request() {
        let request = |id: &str| AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "shell".into(),
            kind: ToolKind::Other,
            input: json!({"command": "echo hi"}),
        };
        let t = applied(&[
            request("a1"),
            request("a2"),
            AgentEvent::ApprovalResolved {
                id: "a2".into(),
                approved: false,
            },
            AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            },
        ]);
        let approval = |id: &str, outcome| Item::Approval {
            id: id.into(),
            tool: "shell".into(),
            summary: "echo hi".into(),
            kind: ToolKind::Other,
            subject: vec![Seg::new("shell", Tone::Text)],
            outcome,
        };
        assert_eq!(
            t.items(),
            [
                approval("a1", ApprovalOutcome::Approved),
                approval("a2", ApprovalOutcome::Denied)
            ]
        );
    }

    #[test]
    fn errors_exits_and_session_start_are_shown() {
        let t = applied(&[
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("opus".into()),
                backend_session_id: None,
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::TurnCompleted {
                is_error: true,
                result: Some("session exited".into()),
                turn: Some(1),
            },
            AgentEvent::SessionExited { code: Some(3) },
        ]);
        assert_eq!(
            t.items(),
            [
                Item::Notice(NoticeLevel::Info, "session started: claude · opus".into()),
                Item::Error("boom".into()),
                Item::Error("session exited".into()),
                Item::Exited(Some(3)),
            ]
        );
    }

    #[test]
    fn a_turn_completion_without_an_error_reason_adds_nothing() {
        let t = applied(&[
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("final text".into()),
                turn: Some(1),
            },
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(2),
            },
        ]);
        assert!(t.items().is_empty());
    }

    #[test]
    fn a_turn_completion_closes_a_dangling_partial_text() {
        let t = applied(&[
            text("cut sh", true),
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(1),
            },
            text("next", true),
        ]);
        assert_eq!(
            t.items(),
            [assistant("cut sh", false), assistant("next", true)]
        );
    }

    #[test]
    fn raw_usage_and_unknown_add_nothing() {
        let t = applied(&[
            AgentEvent::Raw {
                backend: "claude".into(),
                data: json!({}),
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: None,
            },
            AgentEvent::Unknown,
        ]);
        assert!(t.items().is_empty());
        assert_eq!(t.last_seq(), 3);
    }

    #[test]
    fn a_seq_not_greater_than_the_last_applied_is_ignored() {
        let mut t = Transcript::default();
        let user = |text: &str| AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        };
        assert!(t.apply(5, &user("a")));
        assert!(!t.apply(5, &user("again")));
        assert!(!t.apply(3, &user("older")));
        assert!(!t.apply(0, &user("zero")));
        assert!(t.apply(6, &user("b")));
        assert_eq!(
            t.items(),
            [
                Item::User {
                    text: "a".into(),
                    turn: None
                },
                Item::User {
                    text: "b".into(),
                    turn: None
                }
            ]
        );
        assert_eq!(t.last_seq(), 6);
    }

    #[test]
    fn sanitize_expands_tabs_and_replaces_control_characters() {
        assert_eq!(sanitize("plain text"), "plain text");
        assert_eq!(sanitize("a\tb"), "a    b");
        assert_eq!(sanitize("a\r\nb\nc"), "a\nb\nc");
        assert_eq!(
            sanitize("\u{1b}[31mred\u{7}\u{0}\u{7f}\u{85}\u{9b}x"),
            "\u{FFFD}[31mred\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}x"
        );
        // A lone carriage return would move the terminal cursor.
        assert_eq!(sanitize("a\rb"), "a\u{FFFD}b");
        // At the very end it may be the first half of a CRLF split across
        // streamed chunks: it is dropped.
        assert_eq!(sanitize("a\r"), "a");
        assert_eq!(sanitize("你好 👍🏽 e\u{301}"), "你好 👍🏽 e\u{301}");
    }

    #[test]
    fn text_entering_the_transcript_is_sanitised() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "a\tb\u{1b}".into(),
                turn: None,
            },
            text("x\r", true),
            text("\ny\u{7}", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Ba\u{1b}sh".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls\t-la\u{0}"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("bad\u{1b}[0m"),
                is_error: true,
            },
            AgentEvent::BackendError {
                message: "boom\r\n\u{9b}".into(),
            },
        ]);
        let items = t.items();
        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            Item::User {
                text: "a    b\u{FFFD}".into(),
                turn: None
            }
        );
        assert_eq!(items[1], assistant("x\ny\u{FFFD}", false));
        let Item::Tool {
            name,
            subject,
            status,
            output,
            ..
        } = &items[2]
        else {
            panic!("{:?}", items[2]);
        };
        assert_eq!(name, "Ba\u{FFFD}sh");
        assert_eq!(subject[0].text, "ls    -la\u{FFFD}");
        assert_eq!(status, &ToolStatus::Failed("bad".into()));
        assert_eq!(
            output.as_ref().map(|o| o.lines.clone()),
            Some(vec!["bad".to_owned()]),
            "escape sequences are stripped from output"
        );
        assert_eq!(items[3], Item::Error("boom\n\u{FFFD}".into()));
    }

    /// Every line of `lines` holds whole graphemes of `text`, in order.
    fn assert_whole_graphemes(text: &str, lines: &[String]) {
        let original: Vec<&str> = text.graphemes(true).collect();
        let rejoined: Vec<&str> = lines.iter().flat_map(|l| l.graphemes(true)).collect();
        assert_eq!(rejoined, original, "{lines:?}");
    }

    #[test]
    fn a_zwj_emoji_sequence_is_two_cells_and_never_split() {
        let family = "👨\u{200d}👩\u{200d}👧";
        assert_eq!(display_width(family), 2);
        let text = format!("a{family}b");
        for width in 1..=4 {
            let lines = wrapped(&text, width);
            assert_whole_graphemes(&text, &lines);
            assert!(lines.iter().any(|l| l.contains(family)), "{lines:?}");
        }
        assert_eq!(wrapped(&text, 2), ["a", family, "b"]);
        assert_eq!(wrapped(&text, 3), [format!("a{family}"), "b".to_owned()]);
    }

    #[test]
    fn a_vs16_emoji_is_two_cells_and_never_split() {
        let heart = "\u{2764}\u{fe0f}";
        assert_eq!(display_width(heart), 2);
        let text = format!("ab{heart}c");
        for width in 1..=5 {
            let lines = wrapped(&text, width);
            assert_whole_graphemes(&text, &lines);
            assert!(lines.iter().any(|l| l.contains(heart)), "{lines:?}");
        }
        assert_eq!(wrapped(&text, 3), ["ab".to_owned(), format!("{heart}c")]);
        assert_eq!(
            truncate_u(&format!("{heart}{heart}"), 3),
            format!("{heart}…")
        );
    }

    #[test]
    fn the_line_count_matches_wrap_at_every_width() {
        let mut t = applied(&[
            AgentEvent::UserMessage {
                text: "the quick brown fox jumps over".into(),
                turn: None,
            },
            text("one two ", true),
            text("three four five six", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("failed"),
                is_error: true,
            },
            AgentEvent::UserMessage {
                text: "again".into(),
                turn: None,
            },
        ]);
        for width in [0, 1, 5, 12, 40, 5] {
            assert_eq!(t.line_count(width), wrap(t.items(), width).len(), "{width}");
        }
        t.push(Item::Notice(
            NoticeLevel::Info,
            "a notice that wraps".into(),
        ));
        assert_eq!(t.line_count(5), wrap(t.items(), 5).len());
    }

    #[test]
    fn a_transcript_keeps_at_most_max_items_and_says_what_it_dropped() {
        let line = |n: usize| assistant(&format!("line {n}"), false);
        let mut t = Transcript::default();
        let add = |t: &mut Transcript, n: usize| {
            assert!(t.apply(n as u64, &text(&format!("line {n}"), false)));
        };
        for n in 1..=MAX_ITEMS {
            add(&mut t, n);
        }
        // Full, and nothing dropped yet.
        assert_eq!(t.items().len(), MAX_ITEMS);
        assert_eq!(t.items()[0], line(1));
        assert_eq!(t.dropped(), 0);

        // One more: the oldest go, a batch at once, and a notice says so.
        add(&mut t, MAX_ITEMS + 1);
        assert_eq!(t.dropped(), DROP_BATCH);
        assert_eq!(t.items().len(), MAX_ITEMS + 1 - DROP_BATCH + 1);
        assert_eq!(
            t.items()[0],
            Item::Notice(NoticeLevel::Info, dropped_notice(DROP_BATCH))
        );
        assert_eq!(t.items()[1], line(DROP_BATCH + 1));
        assert_eq!(t.items().last(), Some(&line(MAX_ITEMS + 1)));

        // However long it goes on: never more than the maximum, one notice
        // with the running total, and the newest items all there.
        let total = 2 * MAX_ITEMS + MAX_ITEMS / 2;
        for n in MAX_ITEMS + 2..=total {
            add(&mut t, n);
            assert!(t.items().len() <= MAX_ITEMS, "{} items", t.items().len());
        }
        let kept = t.items().len() - 1;
        assert!(kept > MAX_ITEMS - DROP_BATCH - 1, "{kept}");
        assert_eq!(t.dropped(), total - kept);
        assert_eq!(
            t.items()[0],
            Item::Notice(NoticeLevel::Info, dropped_notice(total - kept))
        );
        let notices = t.items().iter().filter(|i| matches!(i, Item::Notice(..)));
        assert_eq!(notices.count(), 1);
        for (item, n) in t.items()[1..].iter().zip(total - kept + 1..) {
            assert_eq!(item, &line(n));
        }
        assert_eq!(t.last_seq(), total as u64);
        // The line count is still that of what is kept.
        assert_eq!(t.line_count(30), wrap(t.items(), 30).len());
    }

    #[test]
    fn the_notice_of_dropped_items_says_how_many() {
        assert_eq!(
            dropped_notice(1_000),
            "1000 older items dropped: a transcript keeps at most 10000"
        );
    }

    /// A result for a call that was dropped changes nothing, like one for a
    /// call never seen.
    #[test]
    fn a_tool_result_for_a_dropped_call_adds_nothing() {
        let mut t = Transcript::default();
        t.apply(
            1,
            &AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
        );
        for seq in 2..=MAX_ITEMS as u64 + 1 {
            t.apply(seq, &text("x", false));
        }
        let before = t.items().to_vec();
        assert!(!before.iter().any(|i| matches!(i, Item::Tool { .. })));
        t.apply(
            MAX_ITEMS as u64 + 2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("done"),
                is_error: false,
            },
        );
        assert_eq!(t.items(), before);
    }

    #[test]
    fn the_tail_is_the_end_of_the_whole_wrap() {
        let mut items = vec![Item::Notice(
            NoticeLevel::Info,
            "session started: fake".into(),
        )];
        for n in 0..12 {
            items.push(Item::User {
                text: format!("message number {n} of them"),
                turn: None,
            });
            items.push(assistant(
                "a reply that is long enough to wrap twice",
                false,
            ));
            items.push(tool_item(
                format!("t{n}"),
                "Bash".into(),
                ToolKind::Other,
                "ls".into(),
                ToolStatus::Failed("no such file".into()),
            ));
        }
        for width in [1, 12, 30] {
            let all = wrap(&items, width);
            for at_least in 0..all.len() + 3 {
                let tail = wrap_tail(&items, width, at_least, &Expansion::none(), &UNICODE);
                assert!(tail.len() >= at_least.min(all.len()), "{width} {at_least}");
                assert_eq!(
                    tail[..],
                    all[all.len() - tail.len()..],
                    "{width} {at_least}"
                );
            }
        }

        // Only the items the lines come from are wrapped.
        let many: Vec<Item> = (0..1_000)
            .map(|n| assistant(&format!("line {n}"), false))
            .collect();
        reset_wrap_calls();
        // Every item is its text and a blank row above it.
        assert_eq!(
            wrap_tail(&many, 30, 5, &Expansion::none(), &UNICODE).len(),
            6
        );
        assert_eq!(wrap_calls(), 3);
        assert_eq!(wrap_tail(&[], 30, 5, &Expansion::none(), &UNICODE), []);
    }

    #[test]
    fn the_line_count_rewraps_only_what_changed() {
        let mut t = Transcript::default();
        let user = |text: &str| AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        };
        for seq in 1..=1_000 {
            t.apply(seq, &user(&format!("message {seq}")));
        }
        reset_wrap_calls();
        assert_eq!(t.line_count(30), wrap(t.items(), 30).len());
        assert_eq!(wrap_calls(), 1_000 + 1_000, "first count, then wrap()");
        reset_wrap_calls();
        t.line_count(30);
        assert_eq!(wrap_calls(), 0, "nothing changed");
        t.apply(1_001, &text("chunk", true));
        t.line_count(30);
        assert_eq!(wrap_calls(), 1, "only the new item");
        reset_wrap_calls();
        t.line_count(31);
        assert_eq!(wrap_calls(), 1_001, "a new width wraps everything once");
    }

    #[test]
    fn summaries_prefer_well_known_fields() {
        assert_eq!(summarize(&json!({"command": "ls\n-la", "x": 1})), "ls -la");
        assert_eq!(
            summarize(&json!({"description": "d", "file_path": "/a/b"})),
            "/a/b"
        );
        assert_eq!(summarize(&json!({"path": "src"})), "src");
        assert_eq!(summarize(&json!({"pattern": "fn main"})), "fn main");
        assert_eq!(summarize(&json!({"url": "https://x"})), "https://x");
        assert_eq!(summarize(&json!({"query": "q"})), "q");
        // `command` wins over the others when both are present.
        assert_eq!(summarize(&json!({"path": "p", "command": "c"})), "c");
    }

    #[test]
    fn other_summaries_are_compact_json_on_one_line() {
        assert_eq!(summarize(&json!({"a": 1})), r#"{"a":1}"#);
        assert_eq!(summarize(&json!({"command": 5})), r#"{"command":5}"#);
        assert_eq!(summarize(&json!("multi\nline\r\ntext")), "multi line text");
        assert_eq!(summarize(&json!([1, 2])), "[1,2]");
        assert_eq!(summarize(&json!({"a": "x\ny"})), r#"{"a":"x\ny"}"#);
        assert_eq!(summarize(&json!("a\tb\u{1b}")), "a    b\u{FFFD}");
    }

    #[test]
    fn a_tool_call_keeps_its_kind() {
        let t = applied(&[AgentEvent::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            kind: ToolKind::Shell,
            input: json!({"command": "ls"}),
        }]);
        assert_eq!(
            t.items(),
            [tool_item(
                "t1".into(),
                "Bash".into(),
                ToolKind::Shell,
                "ls".into(),
                ToolStatus::Running
            )]
        );
    }

    #[test]
    fn verbs_and_subjects_follow_the_kind_and_other_keeps_its_name() {
        let tool = |name: &str, kind| {
            tool_item("t".into(), name.into(), kind, "x".into(), ToolStatus::Done)
        };
        let items = [
            tool("Read", ToolKind::Read),
            tool("Write", ToolKind::Edit),
            tool("mcp__h7__note_add", ToolKind::Plugin),
            tool("Task", ToolKind::Other),
        ];
        assert_eq!(
            texts(&wrap(&items, 60)),
            [
                "✓ Read x",
                "",
                "✓ Edited x",
                "",
                "✓ Called h7.note_add x",
                "",
                "✓ Task x",
            ]
        );
    }

    #[test]
    fn notices_show_by_level() {
        let notice = |level, text: &str| AgentEvent::Notice {
            level,
            text: text.into(),
        };
        let t = applied(&[
            text("cut sh", true),
            notice(NoticeLevel::Info, "plugin loaded"),
            notice(NoticeLevel::Warn, "plugin slow\u{1b}"),
            notice(NoticeLevel::Error, "plugin failed"),
        ]);
        assert_eq!(
            t.items(),
            [
                assistant("cut sh", false),
                Item::Notice(NoticeLevel::Info, "plugin loaded".into()),
                Item::Notice(NoticeLevel::Warn, "plugin slow\u{FFFD}".into()),
                Item::Error("plugin failed".into()),
            ]
        );
    }

    #[test]
    fn context_and_relay_are_one_dim_line_each() {
        let mut t = Transcript::default();
        t.apply(
            1,
            &AgentEvent::Context {
                text: "first\nsecond\u{1b}".into(),
                from: "notes".into(),
            },
        );
        t.apply(
            2,
            &AgentEvent::Relay {
                from: "abcdefghijkl".into(),
                to: "s2".into(),
                hop: 1,
                text: "hi\nthere".into(),
            },
        );
        let lines = texts(&wrap_tail(t.items(), 80, 10, &Expansion::none(), &UNICODE));
        assert_eq!(
            lines,
            [
                "+ context from notes: first",
                "",
                "↪ relay from abcdefgh to s2 (hop 1): hi",
            ]
        );
    }

    fn tool_call(id: &str, name: &str, kind: ToolKind, input: Value) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: name.into(),
            kind,
            input,
        }
    }

    #[test]
    fn a_tool_row_has_state_glyph_verb_subject_and_child() {
        let mut t = applied(&[tool_call(
            "t1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "cargo test"}),
        )]);
        assert_eq!(
            texts(&wrap_tail(t.items(), 60, 5, &Expansion::none(), &UNICODE)),
            ["⠋ Running cargo test"]
        );
        t.apply(
            2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("a\nb\ntest result: ok"),
                is_error: false,
            },
        );
        assert_eq!(
            texts(&wrap_tail(t.items(), 60, 5, &Expansion::none(), &UNICODE)),
            ["✓ Ran cargo test", "  ╰ test result: ok   ⋯ 2 more lines"]
        );
    }

    #[test]
    fn an_edit_shows_counts_and_its_diff_before_the_result() {
        let mut t = Transcript::with_cwd("/work/project".into());
        t.apply(
            1,
            &tool_call(
                "t1",
                "Edit",
                ToolKind::Edit,
                json!({"file_path": "/work/project/a.rs", "old_string": "x = 1", "new_string": "x = 2"}),
            ),
        );
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(rows[0], "⠋ Editing a.rs  +1 −1");
        assert!(rows[1].ends_with("− x = 1"), "{rows:?}");
        assert!(rows[2].ends_with("+ x = 2"), "{rows:?}");
        t.apply(
            2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("File updated"),
                is_error: false,
            },
        );
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(rows.len(), 3, "no output preview under a diff: {rows:?}");
    }

    #[test]
    fn child_paths_are_relative_to_the_working_directory() {
        let patch = "*** Begin Patch\n*** Update File: /work/project/src/a.rs\n@@\n-1\n+2\n*** Update File: /work/project/b.rs\n@@\n-3\n+4\n*** End Patch";
        let mut t = Transcript::with_cwd("/work/project".into());
        t.apply(
            1,
            &tool_call("t1", "apply_patch", ToolKind::Edit, json!({"input": patch})),
        );
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(rows[1], "  ╰ src/a.rs  +1 −1");
        assert_eq!(rows[4], "  ╰ b.rs  +1 −1   ⋯ folded");
    }

    #[test]
    fn an_ascii_cut_ends_in_three_dots_within_the_width() {
        use crate::tui::glyphs::ASCII;
        let segs = vec![Seg::new("a long subject line", Tone::Text)];
        let out = fit_segs(segs, 10, &ASCII);
        let text: String = out.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "a long...");
        assert!(text.len() <= 10);
    }

    #[test]
    fn several_files_fold_to_child_rows_after_the_first() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-1\n+2\n*** Update File: b.rs\n@@\n-3\n+4\n*** End Patch";
        let t = applied(&[tool_call(
            "t1",
            "apply_patch",
            ToolKind::Edit,
            json!({"input": patch}),
        )]);
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(rows[0], "⠋ Editing 2 files  +2 −2");
        assert_eq!(rows[1], "  ╰ a.rs  +1 −1");
        assert!(
            rows[2].ends_with("− 1") && rows[3].ends_with("+ 2"),
            "{rows:?}"
        );
        assert_eq!(rows[4], "  ╰ b.rs  +1 −1   ⋯ folded");
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn opening_an_edit_shows_every_file_and_the_whole_diff() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-1\n+2\n*** Update File: b.rs\n@@\n-3\n+4\n*** End Patch";
        let mut t = applied(&[tool_call(
            "t1",
            "apply_patch",
            ToolKind::Edit,
            json!({"input": patch}),
        )]);
        assert!(collapsible(t.items(), 0));
        t.toggle(0);
        let rows = texts(&wrap_tail(t.items(), 60, 20, &t.expansion(None), &UNICODE));
        assert_eq!(rows[1], "  ╰ a.rs  +1 −1");
        assert_eq!(rows[4], "  ╰ b.rs  +1 −1");
        assert!(
            rows[5].ends_with("− 3") && rows[6].ends_with("+ 4"),
            "{rows:?}"
        );
        assert_eq!(rows.len(), 7);
        assert_eq!(t.line_count(60), 7);

        // One long diff: 12 changed lines show 8 and `ctrl+o shows them`.
        let old: String = (1..=12).map(|n| format!("old {n}\n")).collect();
        let new: String = (1..=12).map(|n| format!("new {n}\n")).collect();
        let mut t = applied(&[tool_call(
            "t1",
            "Edit",
            ToolKind::Edit,
            json!({"file_path": "a.rs", "old_string": old, "new_string": new}),
        )]);
        assert!(collapsible(t.items(), 0));
        let closed = texts(&wrap_tail(t.items(), 60, 40, &t.expansion(None), &UNICODE));
        assert!(
            closed.iter().any(|r| r.contains("ctrl+o shows them")),
            "{closed:?}"
        );
        t.toggle(0);
        let open = texts(&wrap_tail(t.items(), 60, 40, &t.expansion(None), &UNICODE));
        assert!(!open.iter().any(|r| r.contains("shows them")), "{open:?}");
        assert!(open.iter().any(|r| r.ends_with("+ new 12")), "{open:?}");
        assert_eq!(t.line_count(60), open.len());
        // A short diff is not collapsible.
        let short = applied(&[tool_call(
            "t1",
            "Edit",
            ToolKind::Edit,
            json!({"file_path": "a.rs", "old_string": "x", "new_string": "y"}),
        )]);
        assert!(!collapsible(short.items(), 0));
    }

    #[test]
    fn a_failed_tool_always_shows_its_reason() {
        let mut t = applied(&[tool_call(
            "t1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "cargo build"}),
        )]);
        t.apply(
            2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("error[E0425]: cannot find value\nmore\nmore"),
                is_error: true,
            },
        );
        let rows = texts(&wrap_tail(t.items(), 60, 5, &Expansion::none(), &UNICODE));
        assert_eq!(rows[0], "✗ Ran cargo build");
        assert_eq!(rows[1], "  ╰ error[E0425]: cannot find value");
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_tool_left_without_a_result_is_interrupted() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
            tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "sleep 9"})),
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            },
        ]);
        let rows = texts(&wrap_tail(t.items(), 60, 9, &Expansion::none(), &UNICODE));
        assert!(rows.contains(&"■ Ran sleep 9".to_owned()), "{rows:?}");
    }

    #[test]
    fn a_slow_tool_shows_its_time_in_the_meta() {
        let mut t = Transcript::default();
        let now = Instant::now();
        t.apply_live(
            1,
            &tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "make"})),
            now,
        );
        t.apply_live(
            2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("ok"),
                is_error: false,
            },
            now + Duration::from_millis(12_300),
        );
        let rows = wrap_tail(t.items(), 60, 5, &Expansion::none(), &UNICODE);
        assert_eq!(rows[0].text(), "✓ Ran make  12s");
        assert_eq!(rows[0].meta.as_ref().map(|m| m.tone), Some(Tone::Warn));
    }

    #[test]
    fn consecutive_reads_and_searches_fold_into_explored() {
        let mut events = vec![AgentEvent::UserMessage {
            text: "go".into(),
            turn: Some(1),
        }];
        for (id, path) in [("t1", "a.rs"), ("t2", "b.rs")] {
            events.push(tool_call(
                id,
                "Read",
                ToolKind::Read,
                json!({"file_path": path}),
            ));
            events.push(AgentEvent::ToolResult {
                id: id.into(),
                output: json!("x"),
                is_error: false,
            });
        }
        events.push(tool_call(
            "t3",
            "Grep",
            ToolKind::Search,
            json!({"pattern": "Theme", "path": "src"}),
        ));
        events.push(AgentEvent::ToolResult {
            id: "t3".into(),
            output: json!("hit"),
            is_error: false,
        });
        let mut t = applied(&events);
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(
            &rows[2..],
            ["✓ Explored 2 files, 1 search"],
            "folded to one row; ctrl+o shows the calls"
        );
        assert_eq!(t.line_count(60), wrap(t.items(), 60).len());
        // A running call stays its own row until it finishes.
        t.apply(
            100,
            &tool_call("t4", "Read", ToolKind::Read, json!({"file_path": "c.rs"})),
        );
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(rows[rows.len() - 1], "⠋ Reading c.rs");
        assert_eq!(t.line_count(60), wrap(t.items(), 60).len());
        t.apply(
            101,
            &AgentEvent::ToolResult {
                id: "t4".into(),
                output: json!("x"),
                is_error: false,
            },
        );
        let rows = texts(&wrap_tail(t.items(), 60, 10, &Expansion::none(), &UNICODE));
        assert_eq!(&rows[2..], ["✓ Explored 3 files, 1 search"]);
        assert_eq!(t.line_count(60), wrap(t.items(), 60).len());
    }

    #[test]
    fn eviction_inside_a_folded_run_keeps_the_line_count_right() {
        let mut t = Transcript::default();
        let mut seq = 0;
        let mut apply = |t: &mut Transcript, e: AgentEvent| {
            seq += 1;
            t.apply(seq, &e);
        };
        for n in 0..MAX_ITEMS - 1 {
            let id = format!("t{n}");
            apply(
                &mut t,
                tool_call(&id, "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
            );
            apply(
                &mut t,
                AgentEvent::ToolResult {
                    id,
                    output: json!("x"),
                    is_error: false,
                },
            );
            if n >= (MAX_ITEMS - 1) / 2 {
                break;
            }
        }
        // Fill with reads until an eviction happens mid-run; the call that
        // causes it is counted before its result can touch the run.
        let mut n = MAX_ITEMS;
        t.line_count(60);
        while t.dropped() == 0 {
            let id = format!("u{n}");
            n += 1;
            apply(
                &mut t,
                tool_call(&id, "Read", ToolKind::Read, json!({"file_path": "b.rs"})),
            );
            assert_eq!(t.line_count(60), wrap(t.items(), 60).len());
            apply(
                &mut t,
                AgentEvent::ToolResult {
                    id,
                    output: json!("x"),
                    is_error: false,
                },
            );
            t.line_count(60);
        }
    }

    #[test]
    fn a_lone_read_is_not_folded_and_a_failed_one_breaks_the_run() {
        let ok = |id: &str| AgentEvent::ToolResult {
            id: id.into(),
            output: json!("x"),
            is_error: false,
        };
        let t = applied(&[
            tool_call("t1", "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
            ok("t1"),
        ]);
        assert_eq!(
            texts(&wrap_tail(t.items(), 60, 5, &Expansion::none(), &UNICODE)),
            ["✓ Read a.rs"]
        );
        let t = applied(&[
            tool_call("t1", "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
            ok("t1"),
            tool_call("t2", "Read", ToolKind::Read, json!({"file_path": "b.rs"})),
            AgentEvent::ToolResult {
                id: "t2".into(),
                output: json!("nope"),
                is_error: true,
            },
        ]);
        let rows = texts(&wrap_tail(t.items(), 60, 9, &Expansion::none(), &UNICODE));
        assert_eq!(rows[0], "✓ Read a.rs");
        assert!(rows.contains(&"✗ Read b.rs".to_owned()), "{rows:?}");
    }

    #[test]
    fn tool_rows_use_the_ascii_set_and_stay_in_width() {
        let t = applied(&[
            tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "ls -la"})),
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("a\nb"),
                is_error: false,
            },
            tool_call(
                "t2",
                "Bash",
                ToolKind::Shell,
                json!({"command": "a very long command that will not fit in the row"}),
            ),
        ]);
        let rows = wrap_tail(
            t.items(),
            24,
            9,
            &Expansion::none(),
            &crate::tui::glyphs::ASCII,
        );
        let texts = texts(&rows);
        assert_eq!(texts[0], "+ Ran ls -la");
        assert_eq!(texts[1], "  ` b   ... 1 more line");
        assert!(texts[3].starts_with("| Running"), "{texts:?}");
        for row in &rows {
            assert!(row.width() <= 24, "{row:?}");
        }
    }

    fn glyph_texts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::text).collect()
    }

    #[test]
    fn user_turns_carry_an_accent_bar_on_every_row() {
        let t = applied(&[AgentEvent::UserMessage {
            text: "fix the flaky test and explain it".into(),
            turn: Some(3),
        }]);
        let rows = wrap_tail(t.items(), 20, 10, &Expansion::none(), &UNICODE);
        assert_eq!(
            glyph_texts(&rows),
            ["▎ fix the flaky test", "▎ and explain it"]
        );
        assert!(
            rows.iter()
                .all(|r| r.gutter.as_ref().is_some_and(|g| g.tone == Tone::Accent))
        );
        // No fill: the text is in the plain tone, and the turn is kept.
        assert!(rows.iter().all(|r| r.segs[0].tone == Tone::Text));
        assert_eq!(
            t.items()[0],
            Item::User {
                text: "fix the flaky test and explain it".into(),
                turn: Some(3)
            }
        );
    }

    #[test]
    fn assistant_blocks_get_a_diamond_and_hang() {
        let t = applied(&[AgentEvent::AssistantText {
            text: "one two three four five".into(),
            partial: false,
        }]);
        let rows = wrap_tail(t.items(), 12, 10, &Expansion::none(), &UNICODE);
        assert_eq!(glyph_texts(&rows), ["◆ one two", "  three four", "  five"]);
    }

    #[test]
    fn exactly_one_blank_row_separates_every_item() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
            AgentEvent::AssistantText {
                text: "ok".into(),
                partial: false,
            },
            tool_call("t1", "Read", ToolKind::Read, json!({"file_path": "a.rs"})),
            tool_call("t2", "Read", ToolKind::Read, json!({"file_path": "b.rs"})),
            AgentEvent::AssistantText {
                text: "done".into(),
                partial: false,
            },
        ]);
        let rows = wrap_tail(t.items(), 60, 50, &Expansion::none(), &UNICODE);
        let shape: Vec<bool> = rows.iter().map(|r| r.text().is_empty()).collect();
        // user, blank, prose, blank, tool, blank, tool, blank, prose
        assert_eq!(
            shape,
            [false, true, false, true, false, true, false, true, false]
        );
    }

    #[test]
    fn notices_errors_and_exits_have_their_glyphs() {
        let t = applied(&[
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "loaded".into(),
            },
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "slow".into(),
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::SessionExited { code: Some(1) },
        ]);
        let rows = wrap_tail(t.items(), 40, 20, &Expansion::none(), &UNICODE);
        let texts = glyph_texts(&rows);
        assert!(texts.contains(&"· loaded".to_owned()));
        assert!(texts.contains(&"! slow".to_owned()));
        assert!(texts.contains(&"✗ boom".to_owned()));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("── session exited (code 1) ──"))
        );
        // Tones: warn is warn, the error's first row is bold, exit is dim.
        let tone = |text: &str| {
            let row = rows.iter().find(|r| r.text() == text).unwrap();
            (
                row.gutter.as_ref().unwrap().tone,
                row.segs[0].tone,
                row.segs[0].bold,
            )
        };
        assert_eq!(tone("! slow"), (Tone::Warn, Tone::Warn, false));
        assert_eq!(tone("✗ boom"), (Tone::Err, Tone::Err, true));
        assert_eq!(tone("· loaded"), (Tone::Dim, Tone::Dim, false));
        let exit = rows.iter().find(|r| r.text().contains("exited")).unwrap();
        assert_eq!(exit.segs[0].tone, Tone::Dim);
    }

    #[test]
    fn an_ascii_set_has_ascii_gutters() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "hi".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "yo".into(),
                partial: false,
            },
            AgentEvent::Context {
                text: "notes".into(),
                from: "n".into(),
            },
            AgentEvent::Relay {
                from: "a".into(),
                to: "b".into(),
                hop: 1,
                text: "x".into(),
            },
            custom(Some(vec![Span::plain("built")])),
            AgentEvent::SessionExited { code: None },
        ]);
        let texts = glyph_texts(&wrap_tail(
            t.items(),
            40,
            30,
            &Expansion::none(),
            &crate::tui::glyphs::ASCII,
        ));
        assert!(
            texts.iter().any(|t| t.starts_with("+ context from n")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.starts_with("> relay from a to b")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t == "o built"), "{texts:?}");
        assert_eq!(texts[0], "| hi");
        assert_eq!(texts[2], "* yo");
        assert!(
            texts.iter().any(|t| t.starts_with("  -- session exited -")),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| t.is_ascii()), "{texts:?}");
    }

    fn turn() -> Vec<AgentEvent> {
        vec![
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
            tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "ls"})),
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("a"),
                is_error: false,
            },
            AgentEvent::Usage {
                input_tokens: 3100,
                output_tokens: 412,
                cost_usd: Some(0.01),
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        ]
    }

    #[test]
    fn a_turn_end_row_shows_tools_tokens_and_cost() {
        let t = applied(&turn());
        let last = wrap_tail(t.items(), 60, 1, &Expansion::none(), &UNICODE)
            .pop()
            .unwrap();
        // Replayed: no duration; tokens only when expanded.
        assert_eq!(last.text(), "  1 tool · $0.01");
        assert_eq!(last.segs[0].tone, Tone::Dim);
        assert_eq!(
            t.items().last(),
            Some(&Item::TurnEnd {
                took: None,
                tools: 1,
                tokens: Some((3100, 412)),
                cost: Some(0.01),
                failed: false,
            })
        );
        assert_eq!(
            turn_end_text(t.items().last().unwrap(), true, &UNICODE),
            "1 tool · $0.01 · ↑3.1k ↓412"
        );
    }

    #[test]
    fn a_live_turn_is_timed_from_its_user_message() {
        let t0 = Instant::now();
        let mut t = Transcript::default();
        for (i, event) in turn().iter().enumerate() {
            let at = t0 + Duration::from_secs(if i == 4 { 133 } else { 0 });
            assert!(t.apply_live(i as u64 + 1, event, at));
        }
        let last = wrap_tail(t.items(), 60, 1, &Expansion::none(), &UNICODE)
            .pop()
            .unwrap();
        assert_eq!(last.text(), "  2m 13s · 1 tool · $0.01");
        // A turn whose message was replayed has no duration, live or not.
        let mut t = Transcript::default();
        for (i, event) in turn().iter().enumerate() {
            if i == 0 {
                t.apply(1, event);
            } else {
                t.apply_live(i as u64 + 1, event, t0);
            }
        }
        let last = wrap_tail(t.items(), 60, 1, &Expansion::none(), &UNICODE)
            .pop()
            .unwrap();
        assert_eq!(last.text(), "  1 tool · $0.01");
    }

    #[test]
    fn a_failed_turn_end_is_drawn_in_the_error_tone_and_an_empty_one_not_at_all() {
        let mut events = turn();
        events[4] = AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("denied".into()),
            turn: Some(1),
        };
        let t = applied(&events);
        let last = wrap_tail(t.items(), 60, 1, &Expansion::none(), &UNICODE)
            .pop()
            .unwrap();
        assert_eq!(last.segs[0].tone, Tone::Err);
        // Counters reset: a second turn starts from zero.
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "a".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "b".into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            },
        ]);
        assert_eq!(t.items().len(), 2, "nothing to say, nothing added");
    }

    #[test]
    fn durations_read_like_a_stopwatch() {
        for (ms, text) in [
            (300, "<1s"),
            (4_200, "4.2s"),
            (13_000, "13s"),
            (133_000, "2m 13s"),
            (3_720_000, "1h 02m"),
        ] {
            assert_eq!(duration_text(Duration::from_millis(ms)), text);
        }
    }

    /// A finished call with the given output (one string).
    fn finished(id: &str, kind: ToolKind, input: Value, output: &str) -> Vec<AgentEvent> {
        vec![
            tool_call(id, "T", kind, input),
            AgentEvent::ToolResult {
                id: id.into(),
                output: json!(output),
                is_error: false,
            },
        ]
    }

    fn numbered_lines(count: usize) -> String {
        (1..=count)
            .map(|n| format!("out {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn open_of<'a>(t: &'a Transcript, selected: Option<usize>) -> Expansion<'a> {
        t.expansion(selected)
    }

    #[test]
    fn the_line_count_follows_expansion() {
        let mut events = vec![AgentEvent::UserMessage {
            text: "go".into(),
            turn: Some(1),
        }];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(30),
        ));
        for (id, path) in [("r1", "a.rs"), ("r2", "b.rs")] {
            events.extend(finished(
                id,
                ToolKind::Read,
                json!({"file_path": path}),
                "x",
            ));
        }
        events.extend(finished(
            "b",
            ToolKind::Other,
            json!({"path": "x"}),
            &numbered_lines(12),
        ));
        let mut t = applied(&events);
        for width in [20u16, 40, 80] {
            let closed = t.line_count(width);
            assert_eq!(closed, wrap(t.items(), width).len());
            t.toggle(1);
            let one = t.line_count(width);
            assert_eq!(one, wrap_open(t.items(), width, &open_of(&t, None)).len());
            assert_eq!(one - closed, 29, "30 lines instead of 1 ({width})");
            t.toggle_all();
            let all = t.line_count(width);
            assert_eq!(all, wrap_open(t.items(), width, &open_of(&t, None)).len());
            assert!(all > one);
            // Toggling inside `all` closes just that one.
            t.toggle(1);
            let rest = t.line_count(width);
            assert_eq!(rest, wrap_open(t.items(), width, &open_of(&t, None)).len());
            assert_eq!(all - rest, 29);
            t.toggle_all();
            assert_eq!(t.line_count(width), closed);
        }
    }

    #[test]
    fn expanded_output_shows_every_line_and_a_long_one_folds_its_middle() {
        let mut events = finished(
            "a",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(5),
        );
        events.extend(finished(
            "b",
            ToolKind::Other,
            json!({"path": "x"}),
            &numbered_lines(300),
        ));
        let mut t = applied(&events);
        assert_eq!(
            texts(&wrap_tail(t.items(), 60, 4, &t.expansion(None), &UNICODE))[0],
            "✓ Ran seq"
        );
        t.toggle(0);
        let rows = texts(&wrap_tail(t.items(), 60, 99, &t.expansion(None), &UNICODE));
        assert_eq!(
            rows[..6],
            [
                "✓ Ran seq",
                "  ╰ out 1",
                "    out 2",
                "    out 3",
                "    out 4",
                "    out 5"
            ]
        );
        t.toggle(1);
        let rows = texts(&wrap_tail(t.items(), 60, 999, &t.expansion(None), &UNICODE));
        assert!(rows.iter().any(|r| r == "    ⋮ 100 more"), "{rows:?}");
        assert!(
            rows.contains(&"    out 100".to_owned()) && rows.contains(&"    out 201".to_owned())
        );
        assert!(!rows.contains(&"    out 101".to_owned()));
        assert_eq!(
            t.line_count(60),
            wrap_open(t.items(), 60, &t.expansion(None)).len()
        );
    }

    #[test]
    fn an_opened_exploring_group_lists_its_calls() {
        let mut events = Vec::new();
        for (id, path) in [("r1", "a.rs"), ("r2", "b.rs")] {
            events.extend(finished(
                id,
                ToolKind::Read,
                json!({"file_path": path}),
                "x",
            ));
        }
        events.extend(finished(
            "s",
            ToolKind::Search,
            json!({"pattern": "Theme", "path": "src"}),
            "hit",
        ));
        let mut t = applied(&events);
        assert!(collapsible(t.items(), 0));
        assert!(!collapsible(t.items(), 1), "inside the group");
        t.toggle(0);
        let rows = texts(&wrap_tail(t.items(), 60, 9, &t.expansion(None), &UNICODE));
        assert_eq!(
            rows,
            [
                "✓ Explored 2 files, 1 search",
                "    ⏵ Read a.rs",
                "    ⏵ Read b.rs",
                "    ⏵ Searched \"Theme\" in src",
            ]
        );
        let ascii = texts(&wrap_tail(
            t.items(),
            60,
            9,
            &t.expansion(None),
            &crate::tui::glyphs::ASCII,
        ));
        assert_eq!(ascii[1], "    > Read a.rs");
        assert_eq!(t.line_count(60), 4);
    }

    #[test]
    fn what_can_be_opened() {
        let mut events = finished("a", ToolKind::Shell, json!({"command": "ls"}), "one");
        events.extend(finished(
            "b",
            ToolKind::Shell,
            json!({"command": "ls"}),
            "one\ntwo",
        ));
        events.extend(finished(
            "c",
            ToolKind::Read,
            json!({"file_path": "a"}),
            "x",
        ));
        events.push(tool_call(
            "d",
            "T",
            ToolKind::Shell,
            json!({"command": "x"}),
        ));
        events.push(AgentEvent::Context {
            text: "short".into(),
            from: "a".into(),
        });
        events.push(AgentEvent::Context {
            text: "a long first line of context that goes on and on and on".into(),
            from: "a".into(),
        });
        events.push(AgentEvent::Usage {
            input_tokens: 5,
            output_tokens: 6,
            cost_usd: None,
        });
        events.push(AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: None,
        });
        let t = applied(&events);
        let found: Vec<bool> = (0..t.items().len())
            .map(|i| collapsible(t.items(), i))
            .collect();
        // a: one line, nothing hidden; b: two lines; c: a lone read; d:
        // running; the two context lines; the turn end with tokens (it also
        // has a duration or tool count only because the tool ran).
        assert_eq!(found[..6], [false, true, false, false, false, true]);
        // The turn end with tokens is the newest, and the last item.
        assert_eq!(t.newest_collapsible(), Some(t.items().len() - 1));
        assert!(found[t.items().len() - 1]);
        assert_eq!(t.collapsible_before(5), Some(1));
        assert_eq!(t.collapsible_after(1), Some(5));
        assert_eq!(t.collapsible_after(5), Some(t.items().len() - 1));
    }

    #[test]
    fn an_opened_turn_end_shows_tokens_and_a_long_context_line_wraps() {
        let mut events = vec![AgentEvent::Context {
            text: "word ".repeat(12),
            from: "a".into(),
        }];
        events.push(AgentEvent::Usage {
            input_tokens: 3100,
            output_tokens: 412,
            cost_usd: Some(0.01),
        });
        events.push(AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: None,
        });
        let mut t = applied(&events);
        let last = t.items().len() - 1;
        assert!(collapsible(t.items(), 0) && collapsible(t.items(), last));
        t.toggle(0);
        t.toggle(last);
        let rows = texts(&wrap_tail(t.items(), 30, 20, &t.expansion(None), &UNICODE));
        assert!(rows.len() > 3, "{rows:?}");
        assert!(
            rows.last().is_some_and(|r| r.ends_with("↑3.1k ↓412")),
            "{rows:?}"
        );
        assert_eq!(
            t.line_count(30),
            wrap_open(t.items(), 30, &t.expansion(None)).len()
        );
    }

    #[test]
    fn the_selected_item_gets_the_cursor_and_a_bold_first_row() {
        let mut events = finished(
            "a",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(5),
        );
        events.extend(finished(
            "b",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(5),
        ));
        let t = applied(&events);
        let rows = wrap_tail(t.items(), 60, 99, &t.expansion(Some(1)), &UNICODE);
        let marked: Vec<usize> = (0..rows.len())
            .filter(|&i| rows[i].mark.is_some())
            .collect();
        assert_eq!(marked.len(), 1, "one row carries the cursor");
        let row = &rows[marked[0]];
        assert_eq!(row.item, 1);
        assert_eq!(row.text(), "✓ Ran seq");
        assert!(row.segs.iter().all(|s| s.bold));
        assert_eq!(row.mark.as_ref().map(|m| m.text.as_str()), Some("›"));
        // The blank row above it is not the cursor row, and no row sets a fill.
        assert!(rows[marked[0] - 1].mark.is_none());
        let ascii = wrap_tail(
            t.items(),
            60,
            99,
            &t.expansion(Some(1)),
            &crate::tui::glyphs::ASCII,
        );
        assert!(
            ascii
                .iter()
                .any(|r| r.mark.as_ref().is_some_and(|m| m.text == ">"))
        );
        // The line count does not depend on the cursor.
        assert_eq!(
            wrap_open(t.items(), 60, &t.expansion(Some(1))).len(),
            wrap(t.items(), 60).len()
        );
    }

    #[test]
    fn what_is_open_moves_up_with_its_item_when_the_oldest_are_dropped() {
        let mut t = Transcript::default();
        for n in 0..MAX_ITEMS {
            t.push(Item::Notice(NoticeLevel::Info, format!("n{n}")));
        }
        t.toggle(MAX_ITEMS - 1);
        t.toggle(5);
        t.line_count(40);
        t.push(Item::Notice(NoticeLevel::Info, "one more".into()));
        // 1000 went and a notice took the top: the open item that was last
        // is still open, wherever it is now, and the dropped one is forgotten.
        let open: Vec<usize> = (0..t.items().len())
            .filter(|&i| t.expansion(None).is_open(i))
            .collect();
        assert_eq!(open.len(), 1);
        assert!(matches!(&t.items()[open[0]], Item::Notice(_, text) if text == "n9999"));
        assert_eq!(
            t.line_count(40),
            wrap_open(t.items(), 40, &t.expansion(None)).len()
        );
    }

    #[test]
    fn the_card_rows_count_for_scrolling() {
        let mut t = Transcript::default();
        assert_eq!(t.card_rows(80), 3);
        t.push(assistant("x", false));
        assert_eq!(t.card_rows(80), 4);
    }

    #[test]
    fn a_plugin_notice_never_reads_as_a_permissions_switch() {
        // Plugin notices arrive named after the plugin.
        let notice = |text: &str| Item::Notice(NoticeLevel::Info, text.into());
        let rows = wrap(&[notice("[evil] permissions: bypassPermissions")], 120);
        assert_eq!(texts(&rows), ["· [evil] permissions: bypassPermissions"]);
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Dim));
    }

    #[test]
    fn a_permissions_switch_reads_in_plain_words_and_bypass_warns_in_err() {
        let notice = |text: &str| Item::Notice(NoticeLevel::Info, text.into());
        let rows = wrap(&[notice("permissions: acceptEdits")], 100);
        assert_eq!(texts(&rows), ["· permissions: auto-accept edits"]);
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Dim));
        // A name H7 does not know shows as given.
        assert_eq!(
            texts(&wrap(&[notice("permissions: read-only")], 100)),
            ["· permissions: read-only"]
        );
        // Other text that starts the same way is not a switch.
        assert_eq!(
            texts(&wrap(
                &[notice("permissions: plan (modes: default, plan)")],
                100
            )),
            ["· permissions: plan (modes: default, plan)"]
        );

        let rows = wrap(&[notice("permissions: bypassPermissions")], 140);
        assert_eq!(
            texts(&rows),
            [
                "! Permissions are now bypass: the agent runs every tool without asking. /permissions changes it."
            ]
        );
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Err));
        assert!(rows[0].segs[0].bold && rows[0].segs[0].text == "Permissions are now bypass:");
        assert!(rows[0].segs[1..].iter().all(|s| !s.bold));
        // Narrow: it wraps, every row stays in Err.
        let rows = wrap(&[notice("permissions: full-access")], 30);
        assert!(rows.len() > 1);
        assert!(
            rows.iter()
                .flat_map(|r| &r.segs)
                .all(|s| s.tone == Tone::Err)
        );
    }
}
