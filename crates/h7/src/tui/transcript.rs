//! The chat as the TUI shows it, built from core events. A stored chat
//! and a live one go through the same `apply`.

use h7_core::Event;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::markdown;
use super::theme::Theme;

/// How many output lines an open tool shows.
const OUTPUT_LINES: usize = 12;
/// How many diff lines an edit shows.
const DIFF_LINES: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Assistant { text: String, done: bool },
    Thinking { done: bool },
    Tool(Tool),
    Notice(String),
    Compacted,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub input: Value,
    /// Output and whether it failed, once it finished.
    pub result: Option<(String, bool)>,
}

#[derive(Debug, Default)]
pub struct Transcript {
    pub items: Vec<Item>,
    /// Show every tool's output, not only failures.
    pub tools_open: bool,
}

impl Transcript {
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::UserMessage { text } => {
                self.settle();
                self.items.push(Item::User(text.clone()));
            }
            Event::ThinkingDelta { .. }
                if !matches!(self.items.last(), Some(Item::Thinking { done: false })) =>
            {
                self.items.push(Item::Thinking { done: false });
            }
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
                }));
            }
            Event::ToolResult {
                id,
                output,
                is_error,
            } => {
                let tool = self.items.iter_mut().rev().find_map(|item| match item {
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
                self.settle();
                if *is_error {
                    self.items.push(Item::Notice("the turn ended early".into()));
                }
            }
            Event::Ended { reason } => {
                self.settle();
                self.items.push(Item::Notice(reason.clone()));
            }
            _ => {}
        }
    }

    fn finish_thinking(&mut self) {
        if let Some(Item::Thinking { done }) = self.items.last_mut() {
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

    /// The transcript as unwrapped lines.
    pub fn lines(&self, theme: &Theme) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let mut after_tool = false;
        for item in &self.items {
            let is_tool = matches!(item, Item::Tool(_));
            if !(is_tool && after_tool) {
                lines.push(Line::default());
            }
            after_tool = is_tool;
            match item {
                Item::User(text) => {
                    for (i, row) in text.lines().enumerate() {
                        let mark = if i == 0 { "› " } else { "  " };
                        lines.push(Line::from(vec![
                            Span::styled(mark, theme.accent().add_modifier(Modifier::BOLD)),
                            Span::styled(row.to_string(), theme.bold()),
                        ]));
                    }
                }
                Item::Assistant { text, .. } => lines.extend(markdown::render(text, theme)),
                Item::Thinking { done } => {
                    let text = if *done {
                        "∴ thought"
                    } else {
                        "∴ thinking…"
                    };
                    lines.push(Line::styled(
                        text,
                        theme.dim().add_modifier(Modifier::ITALIC),
                    ));
                }
                Item::Tool(tool) => lines.extend(tool_lines(tool, self.tools_open, theme)),
                Item::Notice(text) => {
                    lines.push(Line::styled(
                        format!("! {text}"),
                        theme.dim().add_modifier(Modifier::ITALIC),
                    ));
                }
                Item::Compacted => {
                    lines.push(Line::styled("── conversation compacted ──", theme.dim()))
                }
            }
        }
        lines
    }
}

fn tool_lines(tool: &Tool, open: bool, theme: &Theme) -> Vec<Line<'static>> {
    let (mark, color) = match &tool.result {
        None => ("… ", theme.warn),
        Some((_, false)) => ("✓ ", theme.ok),
        Some((_, true)) => ("✗ ", theme.error),
    };
    let mut lines = vec![Line::from(vec![
        Span::styled(mark, Style::new().fg(color)),
        Span::styled(tool.name.clone(), theme.bold()),
        Span::raw("  "),
        Span::styled(tool_summary(&tool.name, &tool.input), theme.dim()),
    ])];
    lines.extend(diff_lines(&tool.name, &tool.input, theme));
    if let Some((output, failed)) = &tool.result
        && (open || *failed)
    {
        let rows: Vec<&str> = output.lines().collect();
        for row in rows.iter().take(OUTPUT_LINES) {
            lines.push(Line::from(vec![
                Span::styled("  │ ", theme.dim()),
                Span::styled(
                    row.to_string(),
                    if *failed {
                        Style::new().fg(theme.error)
                    } else {
                        theme.dim()
                    },
                ),
            ]));
        }
        if rows.len() > OUTPUT_LINES {
            lines.push(Line::styled(
                format!("  │ … {} more lines", rows.len() - OUTPUT_LINES),
                theme.dim(),
            ));
        }
    }
    lines
}

/// One line saying what a tool call does.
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
    let summary = summary.unwrap_or_else(|| match input {
        Value::Object(map) if map.is_empty() => String::new(),
        Value::Null => String::new(),
        other => other.to_string(),
    });
    let line = summary.lines().next().unwrap_or_default();
    let mut cut: String = line.chars().take(100).collect();
    if line.chars().count() > 100 || summary.lines().count() > 1 {
        cut.push('…');
    }
    cut
}

/// A short `-`/`+` diff for edits, the line count for writes.
fn diff_lines(name: &str, input: &Value, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut push = |prefix: &str, text: &str, style: Style| {
        for row in text.lines() {
            lines.push(Line::from(vec![
                Span::styled("    ", theme.dim()),
                Span::styled(format!("{prefix}{row}"), style),
            ]));
        }
    };
    let removed = Style::new().fg(theme.removed);
    let added = Style::new().fg(theme.added);
    match name {
        "Edit" => {
            push(
                "- ",
                input["old_string"].as_str().unwrap_or_default(),
                removed,
            );
            push(
                "+ ",
                input["new_string"].as_str().unwrap_or_default(),
                added,
            );
        }
        "MultiEdit" => {
            for edit in input["edits"].as_array().into_iter().flatten() {
                push(
                    "- ",
                    edit["old_string"].as_str().unwrap_or_default(),
                    removed,
                );
                push("+ ", edit["new_string"].as_str().unwrap_or_default(), added);
            }
        }
        "Write" => {
            let count = input["content"]
                .as_str()
                .unwrap_or_default()
                .lines()
                .count();
            push("", &format!("{count} lines"), theme.dim());
        }
        _ => {}
    }
    if lines.len() > DIFF_LINES {
        let more = lines.len() - DIFF_LINES;
        lines.truncate(DIFF_LINES);
        lines.push(Line::styled(
            format!("    … {more} more lines"),
            theme.dim(),
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn texts(t: &Transcript) -> Vec<String> {
        t.lines(&Theme::DARK)
            .iter()
            .map(|l| l.to_string())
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

    #[test]
    fn streamed_text_is_replaced_by_the_finished_block() {
        let mut t = Transcript::default();
        t.apply(&Event::UserMessage { text: "hi".into() });
        t.apply(&Event::ThinkingDelta {
            text: String::new(),
        });
        t.apply(&Event::TextDelta { text: "Hel".into() });
        t.apply(&Event::TextDelta { text: "lo".into() });
        assert_eq!(texts(&t), ["› hi", "∴ thought", "Hello"]);
        t.apply(&Event::Text {
            text: "Hello **you**".into(),
        });
        assert_eq!(texts(&t), ["› hi", "∴ thought", "Hello you"]);
        assert_eq!(
            t.items[2],
            Item::Assistant {
                text: "Hello **you**".into(),
                done: true
            }
        );
    }

    #[test]
    fn done_tools_fold_and_failures_stay_open() {
        let mut t = Transcript::default();
        t.apply(&bash("1", "ls"));
        assert_eq!(texts(&t), ["… Bash  ls"]);
        t.apply(&Event::ToolResult {
            id: "1".into(),
            output: "a\nb".into(),
            is_error: false,
        });
        t.apply(&bash("2", "false"));
        t.apply(&Event::ToolResult {
            id: "2".into(),
            output: "exit 1".into(),
            is_error: true,
        });
        assert_eq!(texts(&t), ["✓ Bash  ls", "✗ Bash  false", "  │ exit 1"]);
        t.tools_open = true;
        assert_eq!(
            texts(&t),
            [
                "✓ Bash  ls",
                "  │ a",
                "  │ b",
                "✗ Bash  false",
                "  │ exit 1"
            ]
        );
    }

    #[test]
    fn edits_show_a_diff() {
        let mut t = Transcript::default();
        t.apply(&Event::ToolCall {
            id: "e".into(),
            name: "Edit".into(),
            input: json!({"file_path": "src/a.rs", "old_string": "one", "new_string": "two"}),
        });
        assert_eq!(texts(&t), ["… Edit  src/a.rs", "    - one", "    + two"]);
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
        assert_eq!(
            texts(&t),
            ["── conversation compacted ──", "! claude exited"]
        );
    }

    #[test]
    fn long_or_structured_inputs_are_summarized_on_one_line() {
        assert_eq!(tool_summary("Bash", &json!({"command": "a\nb"})), "a…");
        assert_eq!(tool_summary("Custom", &json!({"x": 1})), r#"{"x":1}"#);
        assert_eq!(tool_summary("Custom", &json!({})), "");
    }
}
