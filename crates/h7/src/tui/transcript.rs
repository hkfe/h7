//! The chat as the TUI shows it, built from core events. A stored chat
//! and a live one go through the same `apply`.
//!
//! Finished cells move into history (the terminal's scrollback) in order
//! and are never drawn again; a streaming answer moves there line by line
//! as each line completes. What is not finished yet is the live part,
//! drawn in the viewport.

use std::path::{Path, PathBuf};

use h7_core::Event;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::markdown::Markdown;
use super::theme::Theme;

/// Output lines a command shows under it.
const OUTPUT_LINES: usize = 4;
/// Diff lines an edit shows under it.
const DIFF_LINES: usize = 6;
/// Characters of one preview line.
const PREVIEW_WIDTH: usize = 160;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Assistant {
        text: String,
        done: bool,
    },
    Thinking {
        text: String,
        done: bool,
    },
    Tool(Tool),
    Notice(String),
    Compacted,
    /// Lines H7 shows as they are (help).
    Info(Vec<Line<'static>>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub input: Value,
    /// Output and whether it failed, once it finished.
    pub result: Option<(String, bool)>,
    /// The turn ended without a result.
    pub ended: bool,
}

impl Item {
    fn finished(&self) -> bool {
        match self {
            Item::Assistant { done, .. } | Item::Thinking { done, .. } => *done,
            Item::Tool(tool) => tool.result.is_some() || tool.ended,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Transcript {
    pub items: Vec<Item>,
    /// The folder paths are shown relative to.
    pub cwd: PathBuf,
    /// Items wholly written to history.
    flushed: usize,
    /// The answer being written to history line by line (`items[flushed]`).
    stream: Option<Stream>,
}

/// An answer on its way to history.
#[derive(Debug, Clone, Default)]
struct Stream {
    /// Source lines handled.
    lines: usize,
    markdown: Markdown,
    /// Its first line (with the bullet) was written.
    started: bool,
    /// Blank lines held back until more text follows.
    blanks: usize,
}

impl Stream {
    fn push(&mut self, raw: &str, gap: bool, theme: &Theme, out: &mut Vec<Line<'static>>) {
        let Some(line) = self.markdown.line(raw.trim_end_matches('\r'), theme) else {
            return;
        };
        if line.to_string().trim().is_empty() {
            if self.started {
                self.blanks += 1;
            }
            return;
        }
        let gutter = if self.started {
            out.extend((0..std::mem::take(&mut self.blanks)).map(|_| Line::default()));
            "  "
        } else {
            if gap {
                out.push(Line::default());
            }
            self.started = true;
            "• "
        };
        let mut spans = vec![Span::raw(gutter)];
        spans.extend(line.spans);
        out.push(Line::from(spans).style(line.style));
    }
}

impl Transcript {
    pub fn new(cwd: PathBuf) -> Transcript {
        Transcript {
            cwd,
            ..Transcript::default()
        }
    }

    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::UserMessage { text } => {
                self.settle();
                self.items.push(Item::User(text.clone()));
            }
            Event::ThinkingDelta { text } => match self.items.last_mut() {
                Some(Item::Thinking {
                    text: current,
                    done: false,
                }) => current.push_str(text),
                _ => self.items.push(Item::Thinking {
                    text: text.clone(),
                    done: false,
                }),
            },
            Event::TextDelta { text } => {
                self.finish_thinking();
                match self.items.last_mut() {
                    Some(Item::Assistant {
                        text: current,
                        done: false,
                    }) => current.push_str(text),
                    _ => self.items.push(Item::Assistant {
                        text: text.clone(),
                        done: false,
                    }),
                }
            }
            Event::Text { text } => {
                self.finish_thinking();
                match self.items.last_mut() {
                    Some(Item::Assistant {
                        text: current,
                        done,
                    }) if !*done => {
                        *current = text.clone();
                        *done = true;
                    }
                    _ => self.items.push(Item::Assistant {
                        text: text.clone(),
                        done: true,
                    }),
                }
            }
            Event::ToolCall { id, name, input } => {
                self.settle();
                self.items.push(Item::Tool(Tool {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                    result: None,
                    ended: false,
                }));
            }
            Event::ToolResult {
                id,
                output,
                is_error,
            } => {
                let tool =
                    self.items[self.flushed..]
                        .iter_mut()
                        .rev()
                        .find_map(|item| match item {
                            Item::Tool(tool) if tool.id == *id => Some(tool),
                            _ => None,
                        });
                if let Some(tool) = tool {
                    tool.result = Some((output.clone(), *is_error));
                }
            }
            Event::Compacted { .. } => {
                self.settle();
                self.items.push(Item::Compacted);
            }
            Event::Notice { text } => self.items.push(Item::Notice(text.clone())),
            Event::TurnEnded { is_error, .. } => {
                self.close();
                if *is_error {
                    self.items.push(Item::Notice("the turn ended early".into()));
                }
            }
            Event::Ended { reason } => {
                self.close();
                self.items.push(Item::Notice(reason.clone()));
            }
            _ => {}
        }
    }

    /// Marks everything finished: streaming text, and tools that will get
    /// no result.
    pub fn close(&mut self) {
        self.settle();
        for item in &mut self.items[self.flushed..] {
            if let Item::Tool(tool) = item {
                tool.ended = true;
            }
        }
    }

    fn finish_thinking(&mut self) {
        if let Some(Item::Thinking { done, .. }) = self.items.last_mut() {
            *done = true;
        }
    }

    /// Marks streaming items finished.
    fn settle(&mut self) {
        self.finish_thinking();
        if let Some(Item::Assistant { done, .. }) = self.items.last_mut() {
            *done = true;
        }
    }

    /// A blank line goes before every cell but a tool after a tool.
    fn gap_before(items: &[Item], index: usize) -> bool {
        let tool = |i: usize| matches!(items.get(i), Some(Item::Tool(_)));
        !(index > 0 && tool(index) && tool(index - 1))
    }

    /// The lines that are ready for history since the last call: finished
    /// cells in order, and the complete lines of a streaming answer.
    pub fn take_history(&mut self, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        while let Some(item) = self.items.get(self.flushed) {
            let gap = Self::gap_before(&self.items, self.flushed);
            if let Item::Assistant { text, done } = item {
                let stream = self.stream.get_or_insert_with(Stream::default);
                let complete = complete_lines(text, *done);
                for raw in complete.iter().skip(stream.lines) {
                    stream.push(raw, gap, theme, &mut out);
                }
                stream.lines = stream.lines.max(complete.len());
                if !*done {
                    break;
                }
                self.stream = None;
            } else {
                if !item.finished() {
                    break;
                }
                if gap {
                    out.push(Line::default());
                }
                out.extend(cell_lines(item, &self.cwd, theme));
            }
            self.flushed += 1;
        }
        out
    }

    /// What is not in history yet: running tools, the line of the answer
    /// being written, and anything after them.
    pub fn live_lines(&self, theme: &Theme) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for (i, item) in self.items.iter().enumerate().skip(self.flushed) {
            let gap = i > self.flushed && Self::gap_before(&self.items, i);
            match item {
                Item::Assistant { text, done } => {
                    let mut stream = match &self.stream {
                        Some(stream) if i == self.flushed => stream.clone(),
                        _ => Stream::default(),
                    };
                    let complete = complete_lines(text, *done);
                    for raw in complete.iter().skip(stream.lines) {
                        stream.push(raw, gap, theme, &mut out);
                    }
                    if !*done && let Some(tail) = text.rsplit('\n').next() {
                        stream.push(tail, gap, theme, &mut out);
                    }
                }
                // The working line says it is thinking.
                Item::Thinking { done: false, .. } => {}
                _ => {
                    if gap {
                        out.push(Line::default());
                    }
                    out.extend(cell_lines(item, &self.cwd, theme));
                }
            }
        }
        out
    }

    /// True while the model is thinking (and has not started answering).
    pub fn thinking(&self) -> bool {
        matches!(self.items.last(), Some(Item::Thinking { done: false, .. }))
    }
}

/// The source lines of an answer that are complete: all of them once it
/// is done, else those before the last newline.
fn complete_lines(text: &str, done: bool) -> Vec<&str> {
    if done {
        return text.split('\n').collect();
    }
    match text.rfind('\n') {
        Some(end) => text[..end].split('\n').collect(),
        None => Vec::new(),
    }
}

/// A finished (or live) cell other than an answer.
fn cell_lines(item: &Item, cwd: &Path, theme: &Theme) -> Vec<Line<'static>> {
    match item {
        Item::User(text) => text
            .lines()
            .enumerate()
            .map(|(i, row)| {
                let mark = if i == 0 { "› " } else { "  " };
                Line::from(vec![
                    Span::styled(mark, theme.dim().add_modifier(Modifier::BOLD)),
                    Span::styled(row.to_string(), theme.dim()),
                ])
            })
            .collect(),
        Item::Assistant { text, .. } => {
            let mut stream = Stream::default();
            let mut out = Vec::new();
            for raw in text.split('\n') {
                stream.push(raw, false, theme, &mut out);
            }
            out
        }
        Item::Thinking { text, .. } => {
            let style = theme.dim().add_modifier(Modifier::ITALIC);
            let first = text.lines().map(str::trim).find(|l| !l.is_empty());
            let summary = first.map_or_else(|| "Thought".to_string(), |l| cut(l, 100));
            vec![Line::from(vec![
                Span::styled("∴ ", style),
                Span::styled(summary, style),
            ])]
        }
        Item::Tool(tool) => tool_lines(tool, cwd, theme),
        Item::Notice(text) => {
            let error = text.starts_with("error") || text.starts_with("could not");
            let (mark, style) = if error {
                ("■ ", Style::new().fg(theme.error))
            } else {
                ("• ", theme.dim())
            };
            vec![Line::from(vec![
                Span::styled(mark, style),
                Span::styled(text.clone(), style),
            ])]
        }
        Item::Info(lines) => lines.clone(),
        Item::Compacted => vec![Line::from(vec![
            Span::styled("• ", theme.dim()),
            Span::styled("Conversation compacted", theme.dim()),
        ])],
    }
}

/// What a tool call says on its line: the verb (done and running), what
/// it worked on, and counts.
struct Header {
    done: &'static str,
    running: &'static str,
    detail: String,
}

fn header(tool: &Tool, cwd: &Path) -> Header {
    let input = &tool.input;
    let field = |key: &str| input[key].as_str().unwrap_or_default().to_string();
    let path = |key: &str| relative(&field(key), cwd);
    let (done, running, detail) = match tool.name.as_str() {
        "Bash" | "PowerShell" => ("Ran", "Running", first_line(&field("command"))),
        "Read" => ("Read", "Reading", path("file_path")),
        "Write" => ("Wrote", "Writing", path("file_path")),
        "Edit" | "MultiEdit" => ("Edited", "Editing", path("file_path")),
        "NotebookEdit" => ("Edited", "Editing", path("notebook_path")),
        "Grep" | "Glob" => {
            let mut detail = field("pattern");
            if input["path"].is_string() {
                detail = format!("{detail} in {}", path("path"));
            }
            ("Searched", "Searching", detail)
        }
        "WebFetch" => ("Fetched", "Fetching", field("url")),
        "WebSearch" => (
            "Searched the web for",
            "Searching the web for",
            field("query"),
        ),
        "Task" | "Agent" => ("Ran agent", "Running agent", field("description")),
        "Skill" => ("Used skill", "Using skill", field("skill")),
        "TodoWrite" => ("Updated the plan", "Updating the plan", String::new()),
        name => match name.strip_prefix("mcp__") {
            Some(rest) => ("Called", "Calling", rest.replacen("__", ".", 1)),
            None => ("Used", "Using", format!("{name} {}", summary(input))),
        },
    };
    Header {
        done,
        running,
        detail: cut(detail.trim(), 120),
    }
}

fn tool_lines(tool: &Tool, cwd: &Path, theme: &Theme) -> Vec<Line<'static>> {
    let head = header(tool, cwd);
    let failed = matches!(tool.result, Some((_, true)));
    let (bullet, verb) = match &tool.result {
        None if !tool.ended => (theme.dim(), head.running),
        None => (theme.dim(), head.done),
        Some((_, false)) => (Style::new().fg(theme.ok), head.done),
        Some((_, true)) => (Style::new().fg(theme.error), head.done),
    };
    let mut line = vec![Span::styled("• ", bullet), Span::styled(verb, theme.bold())];
    if !head.detail.is_empty() {
        line.push(Span::raw(format!(" {}", head.detail)));
    }
    line.extend(counts(tool, theme));
    let mut lines = vec![Line::from(line)];
    let preview = preview(tool, failed, theme);
    for (i, row) in preview.into_iter().enumerate() {
        let gutter = if i == 0 { "  └ " } else { "    " };
        let mut spans = vec![Span::styled(gutter, theme.dim())];
        spans.extend(row.spans);
        lines.push(Line::from(spans));
    }
    lines
}

/// `(+12 -3)` after an edit, `(+40)` after a write.
fn counts(tool: &Tool, theme: &Theme) -> Vec<Span<'static>> {
    let lines = |v: &Value| v.as_str().map_or(0, |s| s.lines().count());
    let (added, removed) = match tool.name.as_str() {
        "Edit" => (
            lines(&tool.input["new_string"]),
            lines(&tool.input["old_string"]),
        ),
        "MultiEdit" => tool.input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .fold((0, 0), |(a, r), e| {
                (a + lines(&e["new_string"]), r + lines(&e["old_string"]))
            }),
        "Write" => (lines(&tool.input["content"]), 0),
        _ => return Vec::new(),
    };
    let mut spans = vec![
        Span::raw(" ("),
        Span::styled(format!("+{added}"), Style::new().fg(theme.added)),
    ];
    if tool.name != "Write" {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!("-{removed}"),
            Style::new().fg(theme.removed),
        ));
    }
    spans.push(Span::raw(")"));
    spans
}

/// The short preview under a tool: a diff, the plan, or the first lines
/// of output.
fn preview(tool: &Tool, failed: bool, theme: &Theme) -> Vec<Line<'static>> {
    let input = &tool.input;
    let removed = Style::new().fg(theme.removed);
    let added = Style::new().fg(theme.added);
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut diff = |old: &Value, new: &Value| {
        for (text, mark, style) in [(old, "-", removed), (new, "+", added)] {
            for row in text.as_str().unwrap_or_default().lines() {
                rows.push(styled(format!("{mark}{}", cut(row, PREVIEW_WIDTH)), style));
            }
        }
    };
    match tool.name.as_str() {
        "Edit" if !failed => diff(&input["old_string"], &input["new_string"]),
        "MultiEdit" if !failed => {
            for edit in input["edits"].as_array().into_iter().flatten() {
                diff(&edit["old_string"], &edit["new_string"]);
            }
        }
        "Write" if !failed => diff(&Value::Null, &input["content"]),
        "TodoWrite" if !failed => {
            for todo in input["todos"].as_array().into_iter().flatten() {
                let text = todo["content"].as_str().unwrap_or_default().to_string();
                rows.push(match todo["status"].as_str() {
                    Some("completed") => styled(
                        format!("✔ {text}"),
                        theme.dim().add_modifier(Modifier::CROSSED_OUT),
                    ),
                    Some("in_progress") => styled(format!("◐ {text}"), theme.bold()),
                    _ => Line::raw(format!("□ {text}")),
                });
            }
            return rows;
        }
        _ => {
            let shows_output = matches!(tool.name.as_str(), "Bash" | "PowerShell");
            let Some((output, _)) = &tool.result else {
                return rows;
            };
            if !shows_output && !failed {
                return rows;
            }
            let output = strip_ansi(output);
            let lines: Vec<&str> = output.trim_end().lines().collect();
            if lines.is_empty() {
                return vec![styled("(no output)", theme.dim())];
            }
            let style = if failed {
                Style::new().fg(theme.error)
            } else {
                theme.dim()
            };
            for row in lines.iter().take(OUTPUT_LINES) {
                rows.push(styled(cut(row, PREVIEW_WIDTH), style));
            }
            if lines.len() > OUTPUT_LINES {
                rows.push(styled(
                    format!("… +{} lines", lines.len() - OUTPUT_LINES),
                    theme.dim(),
                ));
            }
            return rows;
        }
    }
    if rows.len() > DIFF_LINES {
        let more = rows.len() - DIFF_LINES;
        rows.truncate(DIFF_LINES);
        rows.push(styled(format!("… +{more} lines"), theme.dim()));
    }
    rows
}

/// A line of one styled span (so the style survives being put in
/// another line).
fn styled(text: impl Into<String>, style: Style) -> Line<'static> {
    Line::from(Span::styled(text.into(), style))
}

/// One line saying what a tool call works on.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().map(str::to_owned);
    let summary = match name {
        "Bash" | "PowerShell" => field("command"),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => field("file_path"),
        "Grep" | "Glob" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        "Skill" => field("skill"),
        _ => None,
    };
    let summary = summary.unwrap_or_else(|| summary_of(input));
    cut(&first_line(&summary), 100)
}

fn summary(input: &Value) -> String {
    cut(&first_line(&summary_of(input)), 100)
}

fn summary_of(input: &Value) -> String {
    match input {
        Value::Object(map) if map.is_empty() => String::new(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The first line, with `…` when there were more.
fn first_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().to_string();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

/// At most `max` characters, with `…` when cut.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// `path` relative to `cwd` when it is inside it.
fn relative(path: &str, cwd: &Path) -> String {
    if cwd.as_os_str().is_empty() {
        return path.to_string();
    }
    if let Ok(rest) = Path::new(path).strip_prefix(cwd) {
        return rest.display().to_string();
    }
    // Windows drive letters and folder names differ in case at times.
    let (lower, base) = (
        path.to_lowercase(),
        cwd.display().to_string().to_lowercase(),
    );
    match lower.strip_prefix(&base) {
        Some(rest) if rest.starts_with(['/', '\\']) => path[path.len() - rest.len() + 1..].into(),
        _ => path.to_string(),
    }
}

/// Text without terminal escape sequences.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn strings(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    /// History so far and the live part, without blank lines.
    fn texts(t: &Transcript) -> Vec<String> {
        let mut t = t.clone();
        let mut lines = t.take_history(&Theme::DARK);
        lines.extend(t.live_lines(&Theme::DARK));
        strings(&lines)
            .into_iter()
            .filter(|l| !l.is_empty())
            .collect()
    }

    fn bash(id: &str, command: &str) -> Event {
        Event::ToolCall {
            id: id.into(),
            name: "Bash".into(),
            input: json!({"command": command}),
        }
    }

    fn result(id: &str, output: &str, is_error: bool) -> Event {
        Event::ToolResult {
            id: id.into(),
            output: output.into(),
            is_error,
        }
    }

    #[test]
    fn streamed_text_is_replaced_by_the_finished_block() {
        let mut t = Transcript::default();
        t.apply(&Event::UserMessage { text: "hi".into() });
        t.apply(&Event::ThinkingDelta {
            text: String::new(),
        });
        t.apply(&Event::TextDelta { text: "Hel".into() });
        t.apply(&Event::TextDelta { text: "lo".into() });
        assert_eq!(texts(&t), ["› hi", "∴ Thought", "• Hello"]);
        t.apply(&Event::Text {
            text: "Hello **you**".into(),
        });
        assert_eq!(texts(&t), ["› hi", "∴ Thought", "• Hello you"]);
        assert_eq!(
            t.items[2],
            Item::Assistant {
                text: "Hello **you**".into(),
                done: true
            }
        );
    }

    #[test]
    fn a_streaming_answer_moves_to_history_line_by_line() {
        let theme = Theme::DARK;
        let mut t = Transcript::default();
        t.apply(&Event::TextDelta { text: "One".into() });
        assert!(t.take_history(&theme).is_empty());
        assert_eq!(strings(&t.live_lines(&theme)), ["• One"]);
        t.apply(&Event::TextDelta {
            text: " line\n\nTw".into(),
        });
        assert_eq!(strings(&t.take_history(&theme)), ["", "• One line"]);
        // The blank line waits for the text after it.
        assert_eq!(strings(&t.live_lines(&theme)), ["", "  Tw"]);
        t.apply(&Event::TextDelta { text: "o\n".into() });
        assert_eq!(strings(&t.take_history(&theme)), ["", "  Two"]);
        assert!(t.live_lines(&theme).is_empty());
        t.apply(&Event::Text {
            text: "One line\n\nTwo\n".into(),
        });
        assert!(t.take_history(&theme).is_empty());
        assert!(t.live_lines(&theme).is_empty());
    }

    #[test]
    fn finished_cells_move_into_history_in_order() {
        let theme = Theme::DARK;
        let mut t = Transcript::default();
        t.apply(&bash("1", "sleep 1"));
        t.apply(&bash("2", "ls"));
        t.apply(&result("2", "a", false));
        // The first tool still runs, so both stay live.
        assert!(t.take_history(&theme).is_empty());
        assert_eq!(
            strings(&t.live_lines(&theme)),
            ["• Running sleep 1", "• Ran ls", "  └ a"]
        );
        t.apply(&result("1", "", false));
        assert_eq!(
            strings(&t.take_history(&theme)),
            ["", "• Ran sleep 1", "  └ (no output)", "• Ran ls", "  └ a"]
        );
        assert!(t.live_lines(&theme).is_empty());
        assert!(t.take_history(&theme).is_empty());
    }

    #[test]
    fn a_turn_that_ends_closes_its_tools() {
        let mut t = Transcript::default();
        t.apply(&bash("1", "sleep 9"));
        t.apply(&Event::TurnEnded {
            usage: serde_json::Value::Null,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error: true,
        });
        let history = t.take_history(&Theme::DARK);
        assert_eq!(
            strings(&history),
            ["", "• Ran sleep 9", "", "• the turn ended early"]
        );
    }

    #[test]
    fn commands_show_their_first_output_lines_and_failures_show_red() {
        let mut t = Transcript::default();
        t.apply(&bash("1", "seq 6"));
        t.apply(&result("1", "1\n2\n3\n4\n5\n6\n", false));
        t.apply(&Event::ToolCall {
            id: "2".into(),
            name: "Read".into(),
            input: json!({"file_path": "/work/x.rs"}),
        });
        t.apply(&result("2", "file text", false));
        t.apply(&bash("3", "false"));
        t.apply(&result("3", "exit 1", true));
        assert_eq!(
            texts(&t),
            [
                "• Ran seq 6",
                "  └ 1",
                "    2",
                "    3",
                "    4",
                "    … +2 lines",
                "• Read /work/x.rs",
                "• Ran false",
                "  └ exit 1"
            ]
        );
        let lines = t.clone().take_history(&Theme::DARK);
        let failed = lines.last().unwrap();
        assert_eq!(failed.spans[1].style.fg, Some(Theme::DARK.error));
    }

    #[test]
    fn edits_show_counts_and_a_diff_with_paths_made_relative() {
        let mut t = Transcript::new(PathBuf::from("/work"));
        t.apply(&Event::ToolCall {
            id: "e".into(),
            name: "Edit".into(),
            input: json!({"file_path": "/work/src/a.rs", "old_string": "one", "new_string": "two\nthree"}),
        });
        t.apply(&result("e", "ok", false));
        assert_eq!(
            texts(&t),
            [
                "• Edited src/a.rs (+2 -1)",
                "  └ -one",
                "    +two",
                "    +three"
            ]
        );
    }

    #[test]
    fn notices_compaction_and_exit_are_shown() {
        let mut t = Transcript::default();
        t.apply(&Event::Compacted {
            pre_tokens: 1,
            post_tokens: 0,
        });
        t.apply(&Event::Ended {
            reason: "claude exited".into(),
        });
        assert_eq!(texts(&t), ["• Conversation compacted", "• claude exited"]);
    }

    #[test]
    fn long_or_structured_inputs_are_summarized_on_one_line() {
        assert_eq!(tool_summary("Bash", &json!({"command": "a\nb"})), "a …");
        assert_eq!(tool_summary("Custom", &json!({"x": 1})), r#"{"x":1}"#);
        assert_eq!(tool_summary("Custom", &json!({})), "");
    }

    #[test]
    fn escape_sequences_are_stripped_from_output() {
        assert_eq!(
            strip_ansi("\x1b[31mred\x1b[0m \x1b]0;title\x07ok"),
            "red ok"
        );
    }
}
