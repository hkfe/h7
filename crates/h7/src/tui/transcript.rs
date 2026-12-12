//! Agent events -> transcript items -> wrapped lines.

use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};
use h7_protocol::ui::{Span, StyleToken};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How a tool call ended, as far as the transcript knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// Called, no result yet.
    Running,
    /// Finished without error.
    Done,
    /// Finished with an error; holds the first line of its output.
    Failed(String),
}

/// What became of an approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Pending,
    Approved,
    Denied,
}

/// One entry of a session's transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A message the user sent.
    User(String),
    /// Assistant text; `partial` while streamed chunks are still arriving.
    Assistant { text: String, partial: bool },
    /// A tool call with a one-line summary of its input.
    Tool {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        kind: ToolKind,
        summary: String,
        status: ToolStatus,
    },
    /// An approval request with a one-line summary of its input.
    Approval {
        id: String,
        tool: String,
        summary: String,
        outcome: ApprovalOutcome,
    },
    /// A backend error, or the reason a turn failed.
    Error(String),
    /// The session's backend exited, with its exit code if known.
    Exited(Option<i32>),
    /// Something worth a line that is not part of the conversation.
    Notice(String),
    /// Context a plugin attached to a message: `⊕ context from <from>: <first line>`.
    Context(String),
    /// A message relayed between sessions: `⇄ <from> → <to> (hop <n>): <first line>`.
    Relay(String),
    /// A plugin's own event: the lines its formatter made (empty: the fallback line).
    Custom {
        plugin: String,
        name: String,
        lines: Vec<Span>,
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
    /// Wrapped lines of each item at `counted_width`; None when the item
    /// changed since it was last counted. Parallel to `items`.
    line_counts: Vec<Option<usize>>,
    counted_width: u16,
}

impl Transcript {
    /// The items, oldest first.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The seq of the last event applied, 0 before the first.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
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
        self.dropped += end - first;
        let notice = Item::Notice(dropped_notice(self.dropped));
        if first == 0 {
            self.items.insert(0, notice);
            self.line_counts.insert(0, None);
        } else {
            self.items[0] = notice;
            self.touch(0);
        }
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
        let mut scratch = Vec::new();
        let mut total = 0usize;
        for (index, (item, count)) in self.items.iter().zip(&mut self.line_counts).enumerate() {
            let lines = match *count {
                Some(lines) => lines,
                None => {
                    scratch.clear();
                    wrap_item(index == 0, item, wrap_width, &mut scratch);
                    *count = Some(scratch.len());
                    scratch.len()
                }
            };
            total = total.saturating_add(lines);
        }
        total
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
                self.push(Item::Notice(sanitize(&text)));
            }
            AgentEvent::UserMessage { text, .. } => {
                self.close_partial();
                self.push(Item::User(sanitize(text)));
            }
            AgentEvent::AssistantText { text, partial } => self.assistant_text(text, *partial),
            AgentEvent::ToolCall {
                id,
                name,
                kind,
                input,
            } => {
                self.close_partial();
                self.push(Item::Tool {
                    id: id.clone(),
                    name: sanitize(name),
                    kind: *kind,
                    summary: summarize(input),
                    status: ToolStatus::Running,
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
                    if let Some(Item::Tool { status, .. }) = self.items.get_mut(index) {
                        *status = if *is_error {
                            ToolStatus::Failed(first_line(output))
                        } else {
                            ToolStatus::Done
                        };
                    }
                    self.touch(index);
                }
            }
            AgentEvent::ApprovalRequested {
                id, tool, input, ..
            } => {
                self.close_partial();
                self.push(Item::Approval {
                    id: id.clone(),
                    tool: sanitize(tool),
                    summary: summarize(input),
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
                if let (true, Some(result)) = (is_error, result) {
                    self.push(Item::Error(sanitize(result)));
                }
            }
            AgentEvent::BackendError { message } => {
                self.close_partial();
                self.push(Item::Error(sanitize(message)));
            }
            AgentEvent::SessionExited { code } => {
                self.close_partial();
                self.push(Item::Exited(*code));
            }
            AgentEvent::Notice { level, text } => {
                self.close_partial();
                self.push(match level {
                    NoticeLevel::Info => Item::Notice(sanitize(text)),
                    NoticeLevel::Warn => Item::Notice(sanitize(&format!("warning: {text}"))),
                    NoticeLevel::Error => Item::Error(sanitize(text)),
                });
            }
            AgentEvent::Context { text, from } => {
                self.close_partial();
                let line = format!("⊕ context from {from}: {}", head_line(text));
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
                    "⇄ {} → {} (hop {hop}): {}",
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
            AgentEvent::Usage { .. } | AgentEvent::Raw { .. } | AgentEvent::Unknown => {}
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

/// The first non-blank line of a tool's output.
fn first_line(output: &Value) -> String {
    let text = match output {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    sanitize(line)
}

/// What a wrapped line shows, so the view can style it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Gap between turns.
    Blank,
    User,
    Assistant,
    /// Inside (or a fence of) a ``` code block in assistant text.
    Code,
    ToolRunning,
    ToolDone,
    ToolFailed,
    /// The `✗ first line of the error` under a failed tool call.
    ToolError,
    ApprovalPending,
    ApprovalApproved,
    ApprovalDenied,
    Error,
    Exited,
    Notice,
    /// A line drawn in a plugin's style token.
    Styled(StyleToken),
}

/// One screen line of the transcript, never wider than the width it was
/// wrapped to (except a single grapheme wider than that width).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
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

/// Wraps the items to `width` display cells (0 counts as 1). The view draws
/// from `wrap_tail`; this is what the tests hold it and the line count to.
#[cfg(test)]
pub fn wrap(items: &[Item], width: u16) -> Vec<Line> {
    let width = usize::from(width.max(1));
    let mut lines = Vec::new();
    for (index, item) in items.iter().enumerate() {
        wrap_item(index == 0, item, width, &mut lines);
    }
    lines
}

/// The end of the items wrapped to `width` display cells (0 counts as 1):
/// the last `at_least` lines or more, all of them if there are fewer. Only
/// the items those lines come from are wrapped, so drawing the bottom of a
/// long transcript does not cost its length.
pub fn wrap_tail(items: &[Item], width: u16, at_least: usize) -> Vec<Line> {
    let width = usize::from(width.max(1));
    // The lines of each item wrapped, newest item first.
    let mut wrapped = Vec::new();
    let mut count = 0;
    for (index, item) in items.iter().enumerate().rev() {
        if count >= at_least {
            break;
        }
        let mut lines = Vec::new();
        wrap_item(index == 0, item, width, &mut lines);
        count += lines.len();
        wrapped.push(lines);
    }
    wrapped.into_iter().rev().flatten().collect()
}

/// Appends the lines of one item wrapped to `width` (at least 1) cells. A
/// user message that is not the `first` item gets a blank line above it.
fn wrap_item(first: bool, item: &Item, width: usize, lines: &mut Vec<Line>) {
    #[cfg(test)]
    WRAP_CALLS.with(|calls| calls.set(calls.get() + 1));
    let mut push = |kind, text: String| lines.push(Line { kind, text });
    match item {
        Item::User(text) => {
            if !first {
                push(LineKind::Blank, String::new());
            }
            for line in prefixed(text, "> ", width) {
                push(LineKind::User, line);
            }
        }
        Item::Assistant { text, .. } => {
            for (code, line) in wrap_marked(text, width) {
                let kind = if code {
                    LineKind::Code
                } else {
                    LineKind::Assistant
                };
                push(kind, line);
            }
        }
        Item::Tool {
            name,
            kind,
            summary,
            status,
            ..
        } => {
            let line_kind = match status {
                ToolStatus::Running => LineKind::ToolRunning,
                ToolStatus::Done => LineKind::ToolDone,
                ToolStatus::Failed(_) => LineKind::ToolFailed,
            };
            // `other` says nothing the name does not.
            let label = match kind {
                ToolKind::Other => name.clone(),
                kind => format!("{name} ({})", kind.as_str()),
            };
            push(line_kind, truncate(&format!("⏵ {label}  {summary}"), width));
            if let ToolStatus::Failed(error) = status {
                push(LineKind::ToolError, truncate(&format!("✗ {error}"), width));
            }
        }
        Item::Approval {
            tool,
            summary,
            outcome,
            ..
        } => {
            let (kind, text) = match outcome {
                ApprovalOutcome::Pending => (
                    LineKind::ApprovalPending,
                    format!("? Allow {tool}: {summary}"),
                ),
                ApprovalOutcome::Approved => (
                    LineKind::ApprovalApproved,
                    format!("✓ Allowed {tool}: {summary}"),
                ),
                ApprovalOutcome::Denied => (
                    LineKind::ApprovalDenied,
                    format!("✗ Denied {tool}: {summary}"),
                ),
            };
            push(kind, truncate(&text, width));
        }
        Item::Error(message) => {
            for line in prefixed(message, "✗ ", width) {
                push(LineKind::Error, line);
            }
        }
        Item::Exited(code) => {
            let text = match code {
                Some(code) => format!("session exited (code {code})"),
                None => "session exited".to_owned(),
            };
            for line in wrap_text(&text, width) {
                push(LineKind::Exited, line);
            }
        }
        Item::Notice(text) => {
            for line in prefixed(text, "· ", width) {
                push(LineKind::Notice, line);
            }
        }
        // One dim line each; the rest of the text is in the session's log.
        Item::Context(text) | Item::Relay(text) => {
            push(LineKind::Notice, truncate(text, width));
        }
        Item::Custom {
            plugin,
            name,
            lines: view,
        } => {
            // Under a dim line naming the plugin, each line behind a gutter:
            // a plugin's lines never pass for the user's or the agent's,
            // whatever style tokens they use.
            let header = format!("[{}/{}]", sanitize(plugin), sanitize(name));
            for line in wrap_text(&header, width) {
                push(LineKind::Notice, line);
            }
            let gutter = CUSTOM_GUTTER;
            let inner = width.saturating_sub(display_width(gutter)).max(1);
            for span in view {
                for line in wrap_text(&sanitize(&span.text), inner) {
                    push(LineKind::Styled(span.style), format!("{gutter}{line}"));
                }
            }
        }
    }
}

/// What every line of a plugin's custom block starts with.
const CUSTOM_GUTTER: &str = "│ ";

/// The first line of `text`.
fn head_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// Wraps `text` behind `prefix`, indenting continuation lines to match; when
/// the width leaves no room for the prefix, it is left out.
fn prefixed(text: &str, prefix: &str, width: usize) -> Vec<String> {
    let prefix_width = display_width(prefix);
    if width <= prefix_width {
        return wrap_text(text, width);
    }
    let indent = " ".repeat(prefix_width);
    wrap_text(text, width - prefix_width)
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let lead = if i == 0 { prefix } else { indent.as_str() };
            format!("{lead}{line}")
        })
        .collect()
}

/// Word-wraps text to `width` cells: blank lines are kept, an indented line's
/// continuations keep its indentation, words wider than the width are broken
/// between graphemes, and lines inside ``` fences are broken without regard
/// to words. Tabs become four spaces.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    wrap_marked(text, width)
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

/// `wrap_text`, with each line marked true when it belongs to a code block.
fn wrap_marked(text: &str, width: usize) -> Vec<(bool, String)> {
    let width = width.max(1);
    let text = text.replace('\t', "    ");
    if text.is_empty() {
        return vec![(false, String::new())];
    }
    let mut out = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        if fence || in_code {
            for piece in hard_wrap(line, width) {
                out.push((true, piece));
            }
            if fence {
                in_code = !in_code;
            }
        } else {
            for piece in word_wrap(line, width) {
                out.push((false, piece));
            }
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

/// Cuts `text` to at most `width` cells, ending it with `…` when cut.
pub fn truncate(text: &str, width: usize) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let w = display_width(grapheme);
        if used + w > width - 1 {
            break;
        }
        out.push_str(grapheme);
        used += w;
    }
    let mut out = out.trim_end().to_owned();
    out.push('…');
    out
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
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("exactly10!", 10), "exactly10!");
        assert_eq!(truncate("a longer line", 6), "a lon…");
        assert_eq!(truncate("你好世界", 6), "你好…");
        assert_eq!(truncate("你好世界", 5), "你好…");
        assert_eq!(truncate("abc", 1), "…");
        assert_eq!(truncate("abc", 0), "");
        assert_eq!(truncate("e\u{301}e\u{301}e\u{301}", 2), "e\u{301}…");
    }

    fn texts(lines: &[Line]) -> Vec<(LineKind, &str)> {
        lines.iter().map(|l| (l.kind, l.text.as_str())).collect()
    }

    #[test]
    fn items_wrap_with_their_prefixes_and_kinds() {
        let items = [
            Item::User("hello there friend".into()),
            assistant("one two three", false),
            Item::Tool {
                id: "t".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                summary: "ls -la /a/very/long/path/that/does/not/fit".into(),
                status: ToolStatus::Failed("permission denied for everything".into()),
            },
            Item::User("again".into()),
        ];
        let lines = wrap(&items, 14);
        assert_eq!(
            texts(&lines),
            [
                (LineKind::User, "> hello there"),
                (LineKind::User, "  friend"),
                (LineKind::Assistant, "one two three"),
                (LineKind::ToolFailed, "⏵ Bash  ls -l…"),
                (LineKind::ToolError, "✗ permission…"),
                (LineKind::Blank, ""),
                (LineKind::User, "> again"),
            ]
        );
        for line in &lines {
            assert!(display_width(&line.text) <= 14, "{line:?}");
        }
    }

    #[test]
    fn every_other_item_has_a_line() {
        let items = [
            Item::Tool {
                id: "t".into(),
                name: "Read".into(),
                kind: ToolKind::Other,
                summary: "src/main.rs".into(),
                status: ToolStatus::Running,
            },
            Item::Tool {
                id: "u".into(),
                name: "Read".into(),
                kind: ToolKind::Other,
                summary: "b".into(),
                status: ToolStatus::Done,
            },
            Item::Approval {
                id: "a".into(),
                tool: "shell".into(),
                summary: "echo hi".into(),
                outcome: ApprovalOutcome::Pending,
            },
            Item::Approval {
                id: "b".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                outcome: ApprovalOutcome::Approved,
            },
            Item::Approval {
                id: "c".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                outcome: ApprovalOutcome::Denied,
            },
            Item::Error("boom".into()),
            Item::Exited(Some(2)),
            Item::Exited(None),
            Item::Notice("note".into()),
            assistant("```\ncode\n```", false),
        ];
        assert_eq!(
            texts(&wrap(&items, 40)),
            [
                (LineKind::ToolRunning, "⏵ Read  src/main.rs"),
                (LineKind::ToolDone, "⏵ Read  b"),
                (LineKind::ApprovalPending, "? Allow shell: echo hi"),
                (LineKind::ApprovalApproved, "✓ Allowed shell: rm"),
                (LineKind::ApprovalDenied, "✗ Denied shell: rm"),
                (LineKind::Error, "✗ boom"),
                (LineKind::Exited, "session exited (code 2)"),
                (LineKind::Exited, "session exited"),
                (LineKind::Notice, "· note"),
                (LineKind::Code, "```"),
                (LineKind::Code, "code"),
                (LineKind::Code, "```"),
            ]
        );
    }

    #[test]
    fn items_wrap_at_width_one_and_zero() {
        let items = [
            Item::User("ab".into()),
            Item::Tool {
                id: "t".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                summary: "ls".into(),
                status: ToolStatus::Running,
            },
        ];
        for width in [0, 1] {
            let lines = wrap(&items, width);
            assert_eq!(
                texts(&lines),
                [
                    (LineKind::User, "a"),
                    (LineKind::User, "b"),
                    (LineKind::ToolRunning, "…")
                ]
            );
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

    #[test]
    fn a_custom_event_shows_its_view() {
        let t = applied(&[custom(Some(vec![
            Span::styled("build passed", StyleToken::Ok),
            Span::plain("2 warnings in a long line here"),
        ]))]);
        assert_eq!(
            texts(&wrap(t.items(), 14)),
            [
                (LineKind::Notice, "[build/result]"),
                (LineKind::Styled(StyleToken::Ok), "│ build passed"),
                (LineKind::Styled(StyleToken::Text), "│ 2 warnings"),
                (LineKind::Styled(StyleToken::Text), "│ in a long"),
                (LineKind::Styled(StyleToken::Text), "│ line here"),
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
        assert_eq!(lines[0].kind, LineKind::Notice);
        assert_eq!(lines[0].text, "[build/result]");
        for line in &lines[1..] {
            assert!(line.text.starts_with("│ "), "{line:?}");
        }
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_custom_event_without_a_view_has_a_fallback_line() {
        for view in [None, Some(vec![])] {
            let t = applied(&[custom(view)]);
            assert_eq!(
                texts(&wrap(t.items(), 40)),
                [(LineKind::Notice, "[build/result]")]
            );
        }
    }

    #[test]
    fn custom_view_text_is_sanitised() {
        let t = applied(&[custom(Some(vec![Span::plain("a\x1b[2Jb")]))]);
        let lines = wrap(t.items(), 40);
        assert!(!lines.is_empty());
        assert!(lines.iter().all(|l| !l.text.contains('\x1b')), "{lines:?}");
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
        assert_eq!(t.items(), [Item::User("hi".into())]);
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
        assert_eq!(
            t.items(),
            [
                Item::Tool {
                    id: "t1".into(),
                    name: "Bash".into(),
                    kind: ToolKind::Other,
                    summary: "ls -la".into(),
                    status: ToolStatus::Done,
                },
                Item::Tool {
                    id: "t2".into(),
                    name: "Bash".into(),
                    kind: ToolKind::Other,
                    summary: "ls -la".into(),
                    status: ToolStatus::Failed("no such file".into()),
                },
            ]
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
                Item::Notice("session started: claude · opus".into()),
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
        assert_eq!(t.items(), [Item::User("a".into()), Item::User("b".into())]);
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
        assert_eq!(
            t.items(),
            [
                Item::User("a    b\u{FFFD}".into()),
                assistant("x\ny\u{FFFD}", false),
                Item::Tool {
                    id: "t1".into(),
                    name: "Ba\u{FFFD}sh".into(),
                    kind: ToolKind::Other,
                    summary: "ls    -la\u{FFFD}".into(),
                    status: ToolStatus::Failed("bad\u{FFFD}[0m".into()),
                },
                Item::Error("boom\n\u{FFFD}".into()),
            ]
        );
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
        assert_eq!(truncate(&format!("{heart}{heart}"), 3), format!("{heart}…"));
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
        t.push(Item::Notice("a notice that wraps".into()));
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
        assert_eq!(t.items()[0], Item::Notice(dropped_notice(DROP_BATCH)));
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
        assert_eq!(t.items()[0], Item::Notice(dropped_notice(total - kept)));
        let notices = t.items().iter().filter(|i| matches!(i, Item::Notice(_)));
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
        let mut items = vec![Item::Notice("session started: fake".into())];
        for n in 0..12 {
            items.push(Item::User(format!("message number {n} of them")));
            items.push(assistant(
                "a reply that is long enough to wrap twice",
                false,
            ));
            items.push(Item::Tool {
                id: format!("t{n}"),
                name: "Bash".into(),
                kind: ToolKind::Other,
                summary: "ls".into(),
                status: ToolStatus::Failed("no such file".into()),
            });
        }
        for width in [1, 12, 30] {
            let all = wrap(&items, width);
            for at_least in 0..all.len() + 3 {
                let tail = wrap_tail(&items, width, at_least);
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
        assert_eq!(wrap_tail(&many, 30, 5).len(), 5);
        assert_eq!(wrap_calls(), 5);
        assert_eq!(wrap_tail(&[], 30, 5), []);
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
            [Item::Tool {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                summary: "ls".into(),
                status: ToolStatus::Running,
            }]
        );
    }

    #[test]
    fn a_tool_line_shows_the_kind_unless_it_is_other() {
        let tool = |name: &str, kind| Item::Tool {
            id: "t".into(),
            name: name.into(),
            kind,
            summary: "x".into(),
            status: ToolStatus::Done,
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
                (LineKind::ToolDone, "⏵ Read (read)  x"),
                (LineKind::ToolDone, "⏵ Write (edit)  x"),
                (LineKind::ToolDone, "⏵ mcp__h7__note_add (plugin)  x"),
                (LineKind::ToolDone, "⏵ Task  x"),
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
                Item::Notice("plugin loaded".into()),
                Item::Notice("warning: plugin slow\u{FFFD}".into()),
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
        let lines: Vec<(LineKind, String)> = wrap_tail(t.items(), 80, 10)
            .into_iter()
            .map(|l| (l.kind, l.text))
            .collect();
        assert_eq!(
            lines,
            [
                (LineKind::Notice, "⊕ context from notes: first".to_owned()),
                (LineKind::Notice, "⇄ abcdefgh → s2 (hop 1): hi".to_owned()),
            ]
        );
    }
}
