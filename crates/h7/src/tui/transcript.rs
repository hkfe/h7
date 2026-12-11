//! Agent events -> transcript items -> wrapped lines.

use h7_protocol::event::AgentEvent;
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
        name: String,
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
}

/// A session's transcript: its items and the seq of the last event applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    items: Vec<Item>,
    last_seq: u64,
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

    /// Appends an item that did not come from the event stream.
    pub fn push(&mut self, item: Item) {
        self.items.push(item);
    }

    /// Applies one event. Returns false, changing nothing, when `seq` is not
    /// greater than the last seq applied (a replayed or duplicated event).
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
                self.items.push(Item::Notice(text));
            }
            AgentEvent::UserMessage { text, .. } => {
                self.close_partial();
                self.items.push(Item::User(text.clone()));
            }
            AgentEvent::AssistantText { text, partial } => self.assistant_text(text, *partial),
            AgentEvent::ToolCall { id, name, input } => {
                self.close_partial();
                self.items.push(Item::Tool {
                    id: id.clone(),
                    name: name.clone(),
                    summary: summarize(input),
                    status: ToolStatus::Running,
                });
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                let found = self.items.iter_mut().rev().find_map(|item| match item {
                    Item::Tool {
                        id: call, status, ..
                    } if call == id => Some(status),
                    _ => None,
                });
                if let Some(status) = found {
                    *status = if *is_error {
                        ToolStatus::Failed(first_line(output))
                    } else {
                        ToolStatus::Done
                    };
                }
            }
            AgentEvent::ApprovalRequested { id, tool, input } => {
                self.close_partial();
                self.items.push(Item::Approval {
                    id: id.clone(),
                    tool: tool.clone(),
                    summary: summarize(input),
                    outcome: ApprovalOutcome::Pending,
                });
            }
            AgentEvent::ApprovalResolved { id, approved } => {
                let found = self.items.iter_mut().rev().find_map(|item| match item {
                    Item::Approval {
                        id: request,
                        outcome,
                        ..
                    } if request == id => Some(outcome),
                    _ => None,
                });
                if let Some(outcome) = found {
                    *outcome = if *approved {
                        ApprovalOutcome::Approved
                    } else {
                        ApprovalOutcome::Denied
                    };
                }
            }
            AgentEvent::TurnCompleted {
                is_error, result, ..
            } => {
                // An interrupted turn may leave streamed text without its
                // final chunk; it is all there will be.
                self.close_partial();
                if let (true, Some(result)) = (is_error, result) {
                    self.items.push(Item::Error(result.clone()));
                }
            }
            AgentEvent::BackendError { message } => {
                self.close_partial();
                self.items.push(Item::Error(message.clone()));
            }
            AgentEvent::SessionExited { code } => {
                self.close_partial();
                self.items.push(Item::Exited(*code));
            }
            AgentEvent::Usage { .. } | AgentEvent::Raw { .. } | AgentEvent::Unknown => {}
        }
        true
    }

    fn assistant_text(&mut self, chunk: &str, partial: bool) {
        if let Some(Item::Assistant {
            text,
            partial: open @ true,
        }) = self.items.last_mut()
        {
            if partial {
                text.push_str(chunk);
            } else {
                // The final text carries the whole message.
                *text = chunk.to_owned();
                *open = false;
            }
            return;
        }
        self.items.push(Item::Assistant {
            text: chunk.to_owned(),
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
    one_line(&text)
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
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned()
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
}

/// One screen line of the transcript, never wider than the width it was
/// wrapped to (except a single grapheme wider than that width).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

/// Wraps the items to `width` display cells (0 counts as 1).
pub fn wrap(items: &[Item], width: u16) -> Vec<Line> {
    let width = usize::from(width.max(1));
    let mut lines = Vec::new();
    let mut push = |kind, text: String| lines.push(Line { kind, text });
    for (index, item) in items.iter().enumerate() {
        match item {
            Item::User(text) => {
                if index > 0 {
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
                summary,
                status,
                ..
            } => {
                let kind = match status {
                    ToolStatus::Running => LineKind::ToolRunning,
                    ToolStatus::Done => LineKind::ToolDone,
                    ToolStatus::Failed(_) => LineKind::ToolFailed,
                };
                push(kind, truncate(&format!("⏵ {name}  {summary}"), width));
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
        }
    }
    lines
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
                summary: "src/main.rs".into(),
                status: ToolStatus::Running,
            },
            Item::Tool {
                id: "u".into(),
                name: "Read".into(),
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
                    summary: "ls -la".into(),
                    status: ToolStatus::Done,
                },
                Item::Tool {
                    id: "t2".into(),
                    name: "Bash".into(),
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
    }
}
