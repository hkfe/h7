//! Drawing the TUI: transcript, the panel above the input (approval,
//! questions or `/` menu), input, status line, and the chat picker.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use super::app::App;
use super::cards::Card;
use super::picker::age;
use super::theme::Theme;
use super::transcript::tool_summary;
use super::wrap::wrap;

/// The most rows the input grows to.
const MAX_INPUT_ROWS: usize = 8;

pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let width = area.width.saturating_sub(2) as usize;
    let (rows, cursor) = app.composer.layout(width);
    let input_height = rows.len().clamp(1, MAX_INPUT_ROWS) as u16 + 1;
    let panel = panel_lines(app, width);
    let panel_height = (panel.len() as u16 + 1).min(area.height / 2);
    let panel_height = if panel.is_empty() { 0 } else { panel_height };
    let [transcript, panel_area, input, status] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(panel_height),
        Constraint::Length(input_height),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_transcript(frame, app, transcript);
    if !panel.is_empty() {
        let block = Block::new()
            .borders(Borders::TOP)
            .border_style(app.theme.accent());
        let inner = block.inner(panel_area);
        frame.render_widget(block, panel_area);
        frame.render_widget(Paragraph::new(panel), inner.inner(Margin::new(1, 0)));
    }
    draw_input(frame, app, input, &rows, cursor);
    draw_status(frame, app, status);
    if app.picker.is_some() {
        draw_picker(frame, app, area);
    }
}

fn draw_transcript(frame: &mut Frame, app: &App, area: Rect) {
    let width = area.width.saturating_sub(2) as usize;
    let lines: Vec<Line> = app
        .transcript
        .lines(&app.theme)
        .iter()
        .flat_map(|line| wrap(line, width))
        .collect();
    let height = area.height as usize;
    let bottom = lines
        .len()
        .saturating_sub(app.scroll.min(lines.len().saturating_sub(height)));
    let top = bottom.saturating_sub(height);
    let visible: Vec<Line> = lines[top..bottom].to_vec();
    frame.render_widget(Paragraph::new(visible), area.inner(Margin::new(1, 0)));
}

/// The panel above the input: an approval, questions, or the `/` menu.
fn panel_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let mut lines = Vec::new();
    match app.cards.front() {
        Some(Card::Approval { tool, input, .. }) if app.editing.is_none() => {
            lines.push(Line::from(vec![
                Span::styled("Allow ", theme.bold()),
                Span::styled(tool.clone(), theme.accent().add_modifier(Modifier::BOLD)),
                Span::styled("?  ", theme.bold()),
                Span::raw(tool_summary(tool, input)),
            ]));
            let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
            for row in pretty.lines().take(6) {
                lines.extend(wrap(&Line::styled(row.to_string(), theme.dim()), width));
            }
            lines.push(hint(
                "y allow · n deny · e edit input · Esc stop the turn",
                theme,
            ));
        }
        Some(Card::Approval { .. }) => {
            lines.push(hint(
                "Editing the tool input: Enter allows with it, Esc goes back",
                theme,
            ));
        }
        Some(Card::Questions(q)) => {
            let Some(question) = q.current() else {
                return Vec::new();
            };
            let count = q.questions.len();
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ({}/{count})  ", question.header, q.index + 1),
                    theme.accent(),
                ),
                Span::styled(question.question.clone(), theme.bold()),
            ]));
            for (i, option) in question.options.iter().enumerate() {
                let pointer = if i == q.cursor { "› " } else { "  " };
                let tick = match (question.multi_select, q.ticked.contains(&i)) {
                    (false, _) => "",
                    (true, true) => "[x] ",
                    (true, false) => "[ ] ",
                };
                let style = if i == q.cursor {
                    theme.accent()
                } else {
                    Style::new()
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{pointer}{tick}{}", option.label), style),
                    Span::styled(format!("  {}", option.description), theme.dim()),
                ]));
            }
            let keys = if question.multi_select {
                "Space tick · "
            } else {
                ""
            };
            lines.push(hint(
                &format!("↑↓ choose · {keys}Enter answer · Esc dismiss"),
                theme,
            ));
        }
        None => {
            let Some(entries) = app.menu() else {
                return Vec::new();
            };
            let selected = app.menu_selected.min(entries.len() - 1);
            let first = selected.saturating_sub(7);
            for (i, entry) in entries.iter().enumerate().skip(first).take(8) {
                let style = if i == selected {
                    theme.accent().add_modifier(Modifier::BOLD)
                } else {
                    Style::new()
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("/{:<22}", entry.name), style),
                    Span::styled(entry.description.clone(), theme.dim()),
                ]));
            }
        }
    }
    lines
}

fn hint(text: &str, theme: &Theme) -> Line<'static> {
    Line::styled(text.to_string(), theme.dim().add_modifier(Modifier::ITALIC))
}

fn draw_input(frame: &mut Frame, app: &App, area: Rect, rows: &[String], cursor: (usize, usize)) {
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(app.theme.dim());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let height = inner.height as usize;
    let first = cursor.0.saturating_sub(height.saturating_sub(1));
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .map(|(i, row)| {
            let mark = if i == 0 { "›" } else { " " };
            Line::from(vec![
                Span::styled(mark, app.theme.accent()),
                Span::raw(" "),
                Span::raw(row.clone()),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
    if app.picker.is_none() {
        let x = inner.x + 2 + cursor.1 as u16;
        let y = inner.y + (cursor.0 - first) as u16;
        frame.set_cursor_position(Position::new(x.min(inner.right().saturating_sub(1)), y));
    }
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.theme;
    let status = app.session.status();
    let folder = status
        .cwd
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| status.cwd.display().to_string());
    let mut parts = vec![
        Span::styled(folder, theme.accent()),
        Span::raw(
            status
                .model
                .clone()
                .unwrap_or_else(|| "default model".into()),
        ),
        Span::raw(status.mode.clone()),
    ];
    if status.context_tokens > 0 {
        let window = if status.context_window > 0 {
            format!("/{}", tokens(status.context_window))
        } else {
            String::new()
        };
        parts.push(Span::raw(format!(
            "ctx {}{window}",
            tokens(status.context_tokens)
        )));
    }
    if status.cost_usd > 0.0 {
        parts.push(Span::raw(format!("${:.2}", status.cost_usd)));
    }
    if status.busy {
        parts.push(Span::styled(
            "working… (Esc to stop)",
            Style::new().fg(theme.warn),
        ));
    }
    let mut spans = vec![Span::raw(" ")];
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" │ ", theme.dim()));
        }
        spans.push(part);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(theme.dim()), area);
}

fn draw_picker(frame: &mut Frame, app: &App, area: Rect) {
    let Some(picker) = &app.picker else { return };
    let theme = &app.theme;
    let box_area = area.inner(Margin::new(area.width / 10, area.height / 8));
    frame.render_widget(Clear, box_area);
    let title = format!(
        " Chats {} · type to filter · Enter open · Esc close ",
        picker.filter
    );
    let block = Block::bordered().title(title).border_style(theme.accent());
    let inner = block.inner(box_area);
    frame.render_widget(block, box_area);
    let height = inner.height as usize;
    let first = picker.selected.saturating_sub(height.saturating_sub(1));
    let mut lines: Vec<Line> = picker
        .visible()
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .map(|(i, chat)| {
            let style = if i == picker.selected {
                theme.accent().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let folder = if chat.here {
                "here".to_string()
            } else {
                chat.cwd
                    .as_ref()
                    .and_then(|d| d.file_name())
                    .map(|n| n.to_string_lossy().chars().take(12).collect())
                    .unwrap_or_default()
            };
            Line::from(vec![
                Span::styled(format!("{:>4} ", age(chat.modified)), theme.dim()),
                Span::styled(format!("{folder:<12} "), theme.dim()),
                Span::styled(chat.title.clone(), style),
            ])
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::styled("no chats", theme.dim()));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// 950, 39k, 1.2M.
fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0).replace(".0M", "M"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crossterm::event::KeyCode;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::super::app::tests::{World, ctrl, has_text, key, type_text, wait_for};
    use super::*;

    /// The screen as text, one string per row.
    pub fn screen(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn a_finished_turn_shows_message_reply_and_status() {
        let world = World::new("text.jsonl");
        let mut app = world.app();
        type_text(&mut app, "Reply with exactly: pong");
        app.key(key(KeyCode::Enter));
        wait_for(&mut app, |a| {
            has_text(a, "pong") && !a.session.status().busy
        });
        let rows = screen(&app, 80, 12);
        let all = rows.join("\n");
        assert!(all.contains("› Reply with exactly: pong"), "{all}");
        assert!(all.contains(" pong"), "{all}");
        let status = rows.last().unwrap();
        assert!(
            status.contains("chat │ claude-fable-5-2 │ default │ ctx 41k"),
            "{status}"
        );
        assert!(status.contains("$0.38"), "{status}");
    }

    #[test]
    fn the_input_grows_with_its_lines() {
        let world = World::new("text.jsonl");
        let mut app = world.app();
        app.paste("one\ntwo\nthree");
        let rows = screen(&app, 40, 10);
        assert_eq!(rows[6].trim_end(), "› one");
        assert_eq!(rows[7].trim_end(), "  two");
        assert_eq!(rows[8].trim_end(), "  three");
    }

    #[test]
    fn an_approval_card_sits_above_the_input() {
        let world = World::new("approval_allow.jsonl");
        let mut app = world.app();
        type_text(&mut app, "create a file");
        app.key(key(KeyCode::Enter));
        wait_for(&mut app, |a| !a.cards.is_empty());
        let all = screen(&app, 80, 24).join("\n");
        assert!(
            all.contains("Allow Write?  REDACTED_PATH\\probe.txt"),
            "{all}"
        );
        assert!(all.contains("y allow · n deny · e edit input"), "{all}");
    }

    #[test]
    fn the_menu_and_the_picker_are_drawn() {
        let world = World::new("text.jsonl");
        world.stored_chat("chat-1", "Earlier question");
        let mut app = world.app();
        type_text(&mut app, "/res");
        let all = screen(&app, 80, 16).join("\n");
        assert!(all.contains("/resume"), "{all}");
        assert!(all.contains("Open another chat"), "{all}");
        app.composer.clear();
        app.key(ctrl('r'));
        let all = screen(&app, 80, 16).join("\n");
        assert!(all.contains("here         Earlier question"), "{all}");
    }

    #[test]
    fn token_counts_are_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(41_642), "41k");
        assert_eq!(tokens(1_000_000), "1M");
        assert_eq!(tokens(1_250_000), "1.2M");
    }
}
