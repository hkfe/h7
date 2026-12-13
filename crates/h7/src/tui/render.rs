//! The viewport at the bottom of the terminal: live cells, the working
//! line, then the composer and the footer, or in their place an approval
//! or question card or the chat picker. History is not drawn here: it is
//! in the terminal's scrollback.

use std::time::Duration;

use ratatui::layout::Position;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::app::App;
use super::cards::{Card, Questions};
use super::menu::Origin;
use super::picker::{Picker, age};
use super::theme::Theme;
use super::transcript::tool_summary;
use super::wrap::{wrap, wrap_hanging};

/// The most rows the composer grows to.
const MAX_INPUT_ROWS: usize = 8;
/// Rows of the `/` menu.
const MENU_ROWS: usize = 8;
/// Rows of the chat picker.
const PICKER_ROWS: usize = 10;
/// How long one step of the working line's shimmer takes.
const SHIMMER_STEP: Duration = Duration::from_millis(80);

/// What the viewport shows: its lines and where the cursor goes
/// (relative to the viewport; `None` hides it).
pub struct View {
    pub lines: Vec<Line<'static>>,
    pub cursor: Option<Position>,
}

pub fn view(app: &App, width: u16, max_height: u16) -> View {
    let theme = &app.theme;
    let w = width as usize;
    let mut bottom = vec![Line::default()];
    let mut cursor = None;
    let editing = app.editing.is_some();
    match (&app.picker, app.cards.front()) {
        (Some(picker), _) => {
            let (lines, at) = picker_lines(picker, theme, w);
            cursor = at.map(|(x, y)| (x, y + bottom.len()));
            bottom.extend(lines);
        }
        (None, Some(Card::Approval { tool, input, .. })) if !editing => {
            bottom.extend(approval_lines(tool, input, app.card_choice, theme, w));
        }
        (None, Some(Card::Questions(q))) if !editing => bottom.extend(question_lines(q, theme, w)),
        _ => {
            let (lines, at) = composer_lines(app, theme, w);
            cursor = Some((at.0, at.1 + bottom.len()));
            bottom.extend(lines);
            match app.menu() {
                Some(entries) => bottom.extend(menu_lines(&entries, app.menu_selected, theme, w)),
                None if editing => bottom.push(hint(
                    "editing the tool input · ⏎ allow with it · esc back",
                    theme,
                )),
                None => bottom.push(footer(app, w)),
            }
        }
    }
    let mut top: Vec<Line<'static>> = app
        .transcript
        .live_lines(theme)
        .iter()
        .flat_map(|line| wrap_hanging(line, w))
        .collect();
    if let Some(elapsed) = app.working_for() {
        if !top.is_empty() {
            top.push(Line::default());
        }
        let label = if app.transcript.thinking() {
            "Thinking"
        } else {
            "Working"
        };
        top.push(working_line(label, elapsed, theme));
    }
    // The bottom always shows; live cells keep their last rows.
    let room = (max_height as usize).saturating_sub(bottom.len());
    let skip = top.len().saturating_sub(room);
    let shift = top.len() - skip;
    let mut lines: Vec<Line<'static>> = top.into_iter().skip(skip).collect();
    lines.extend(bottom);
    let lines: Vec<Line<'static>> = lines.into_iter().take(max_height as usize).collect();
    let cursor = cursor
        .map(|(x, y): (usize, usize)| (x, y + shift))
        .filter(|&(_, y)| y < lines.len())
        .map(|(x, y)| Position::new(x as u16, y as u16));
    View { lines, cursor }
}

/// `• Working (12s • esc to interrupt)`, with a shimmer running over the
/// label.
pub fn working_line(label: &str, elapsed: Duration, theme: &Theme) -> Line<'static> {
    let mut spans = vec![Span::styled("• ", theme.dim())];
    spans.extend(shimmer(label, elapsed));
    spans.push(Span::styled(
        format!(" ({} • esc to interrupt)", duration(elapsed)),
        theme.dim(),
    ));
    Line::from(spans)
}

/// A bright band sweeping over `text`: bold at its centre, normal near it,
/// faint elsewhere. Modifiers only, so it works in every colour scheme.
fn shimmer(text: &str, elapsed: Duration) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let period = chars.len() as i64 + 8;
    let step = (elapsed.as_millis() / SHIMMER_STEP.as_millis()) as i64;
    let band = step % period - 4;
    chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let style = match (i as i64 - band).abs() {
                0 => Style::new().add_modifier(Modifier::BOLD),
                1 | 2 => Style::new(),
                _ => Style::new().add_modifier(Modifier::DIM),
            };
            Span::styled(c.to_string(), style)
        })
        .collect()
}

/// 12s, 3m 05s, 1h 02m 03s.
pub fn duration(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!(
            "{}h {:02}m {:02}s",
            secs / 3600,
            secs % 3600 / 60,
            secs % 60
        ),
    }
}

/// The composer's rows (`›` on the first) and the cursor in them.
fn composer_lines(app: &App, theme: &Theme, width: usize) -> (Vec<Line<'static>>, (usize, usize)) {
    let (rows, cursor) = app.composer.layout(width.saturating_sub(2));
    let first = cursor.0.saturating_sub(MAX_INPUT_ROWS - 1);
    let prompt = Style::new().add_modifier(Modifier::BOLD);
    if app.composer.is_empty() {
        let placeholder = if app.editing.is_some() {
            ""
        } else {
            "Ask anything, or type / for commands"
        };
        let line = Line::from(vec![
            Span::styled("› ", prompt),
            Span::styled(placeholder, theme.dim()),
        ]);
        return (vec![line], (2, 0));
    }
    let lines = rows
        .iter()
        .enumerate()
        .skip(first)
        .take(MAX_INPUT_ROWS)
        .map(|(i, row)| {
            let mark = if i == 0 { "› " } else { "  " };
            Line::from(vec![Span::styled(mark, prompt), Span::raw(row.clone())])
        })
        .collect();
    (lines, (cursor.1 + 2, cursor.0 - first))
}

/// One dim line: key hints on the left; model, permission mode, context
/// left and script segments on the right. Hints go first when it is narrow.
pub fn footer(app: &App, width: usize) -> Line<'static> {
    let theme = &app.theme;
    let status = app.session.status();
    let mut right = vec![
        status
            .model
            .clone()
            .unwrap_or_else(|| "default model".into()),
        status.mode.clone(),
    ];
    if status.context_window > 0 {
        let used = status.context_tokens.min(status.context_window);
        let left = 100 - used * 100 / status.context_window;
        right.push(format!("{left}% context left"));
    }
    right.extend(app.scripts.status_segments());
    let right = right.join(" · ");
    let all = [
        "⏎ send",
        "⇧⏎ newline",
        "/ commands",
        "ctrl+r chats",
        "ctrl+c quit",
    ];
    let used = 2 + right.width();
    // As many hints as fit, from the first.
    let hints = (0..=all.len())
        .rev()
        .map(|n| all[..n].join(" · "))
        .find(|h| h.is_empty() || used + h.width() + 3 <= width)
        .unwrap_or_default();
    let mut spans = vec![Span::raw("  ")];
    if !hints.is_empty() {
        let pad = width - used - hints.width();
        spans.push(Span::raw(hints));
        spans.push(Span::raw(" ".repeat(pad)));
    }
    spans.push(Span::raw(right));
    Line::from(spans).style(theme.dim())
}

fn hint(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(vec![Span::raw("  "), Span::raw(text.to_string())]).style(theme.dim())
}

fn menu_lines(
    entries: &[super::menu::Entry],
    selected: usize,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let selected = selected.min(entries.len().saturating_sub(1));
    let first = selected.saturating_sub(MENU_ROWS - 1);
    let name_width = entries
        .iter()
        .map(|e| e.name.width() + 1)
        .max()
        .unwrap_or(0)
        .clamp(12, 28);
    entries
        .iter()
        .enumerate()
        .skip(first)
        .take(MENU_ROWS)
        .map(|(i, entry)| {
            let name = format!("/{}", entry.name);
            let style = if i == selected {
                theme.accent().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let pad = name_width.saturating_sub(name.width()) + 2;
            let tag = entry.tag();
            let tag_style = if entry.origin == Origin::H7 {
                theme.accent()
            } else {
                theme.dim()
            };
            let room = width.saturating_sub(2 + name.width() + pad + tag.width() + 3);
            let description = cut_to(&entry.description, room);
            let gap = width
                .saturating_sub(2 + name.width() + pad + description.width() + tag.width())
                .max(1);
            Line::from(vec![
                Span::raw("  "),
                Span::styled(name, style),
                Span::raw(" ".repeat(pad)),
                Span::styled(description, theme.dim()),
                Span::raw(" ".repeat(gap)),
                Span::styled(tag, tag_style),
            ])
        })
        .collect()
}

fn approval_lines(
    tool: &str,
    input: &serde_json::Value,
    choice: usize,
    theme: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let title = match tool {
        "Bash" | "PowerShell" => "Allow command?".to_string(),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => format!("Allow {tool}?"),
        _ => format!("Allow {tool}?"),
    };
    let mut lines = vec![Line::from(vec![
        Span::styled("• ", theme.accent()),
        Span::styled(title, theme.bold()),
    ])];
    let detail = match tool {
        "Bash" | "PowerShell" => input["command"].as_str().map(|c| format!("$ {c}")),
        _ => None,
    }
    .unwrap_or_else(|| tool_summary(tool, input));
    for row in detail.lines().take(6) {
        lines.extend(wrap_hanging(
            &Line::from(vec![Span::raw("  "), Span::raw(row.to_string())]),
            width,
        ));
    }
    let options = [
        ("y", "Yes, allow"),
        ("e", "Edit the input first"),
        ("n", "No, deny"),
    ];
    for (i, (key, label)) in options.iter().enumerate() {
        let (mark, style) = if i == choice {
            ("› ", theme.accent().add_modifier(Modifier::BOLD))
        } else {
            ("  ", Style::new())
        };
        lines.push(Line::from(vec![
            Span::styled(format!("  {mark}"), style),
            Span::styled(format!("{label} "), style),
            Span::styled(format!("({key})"), theme.dim()),
        ]));
    }
    lines.push(hint("↑↓ select · ⏎ confirm · esc stop the turn", theme));
    lines
}

fn question_lines(q: &Questions, theme: &Theme, width: usize) -> Vec<Line<'static>> {
    let Some(question) = q.current() else {
        return Vec::new();
    };
    let count = q.questions.len();
    let mut lines = vec![Line::from(vec![
        Span::styled("• ", theme.accent()),
        Span::styled(question.question.clone(), theme.bold()),
        Span::styled(
            format!("  {} ({}/{count})", question.header, q.index + 1),
            theme.dim(),
        ),
    ])];
    for (i, option) in question.options.iter().enumerate() {
        let pointer = if i == q.cursor { "› " } else { "  " };
        let tick = match (question.multi_select, q.ticked.contains(&i)) {
            (false, _) => "",
            (true, true) => "[x] ",
            (true, false) => "[ ] ",
        };
        let style = if i == q.cursor {
            theme.accent().add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        let line = Line::from(vec![
            Span::styled(format!("  {pointer}"), style),
            Span::styled(format!("{tick}{}", option.label), style),
            Span::styled(format!("  {}", option.description), theme.dim()),
        ]);
        lines.extend(wrap(&line, width));
    }
    let keys = if question.multi_select {
        "space tick · "
    } else {
        ""
    };
    lines.push(hint(
        &format!("↑↓ select · {keys}⏎ answer · esc dismiss"),
        theme,
    ));
    lines
}

/// The chat picker and the cursor in its filter.
fn picker_lines(
    picker: &Picker,
    theme: &Theme,
    width: usize,
) -> (Vec<Line<'static>>, Option<(usize, usize)>) {
    let mut lines = vec![Line::from(vec![
        Span::styled("• ", theme.accent()),
        Span::styled("Resume a chat", theme.bold()),
    ])];
    let filter = Line::from(vec![
        Span::styled("› ", Style::new().add_modifier(Modifier::BOLD)),
        if picker.filter.is_empty() {
            Span::styled("type to filter", theme.dim())
        } else {
            Span::raw(picker.filter.clone())
        },
    ]);
    let cursor = (2 + picker.filter.width(), lines.len());
    lines.push(filter);
    let visible = picker.visible();
    let first = picker.selected.saturating_sub(PICKER_ROWS - 1);
    for (i, chat) in visible.iter().enumerate().skip(first).take(PICKER_ROWS) {
        let selected = i == picker.selected;
        let style = if selected {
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
        let lead = format!("{:>4}  {folder:<12} ", age(chat.modified));
        let room = width.saturating_sub(4 + lead.width());
        lines.push(Line::from(vec![
            Span::styled(if selected { "  › " } else { "    " }, style),
            Span::styled(lead, theme.dim()),
            Span::styled(cut_to(&chat.title, room), style),
        ]));
    }
    if visible.is_empty() {
        lines.push(hint("no chats", theme));
    }
    lines.push(hint("↑↓ select · ⏎ open · esc close", theme));
    (lines, Some(cursor))
}

/// `text` cut to `width` columns, with `…` when cut.
fn cut_to(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use crossterm::event::KeyCode;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::super::app::tests::{World, ctrl, has_text, key, type_text, wait_for};
    use super::*;

    /// The viewport as text, one string per row, with the history written
    /// so far above it.
    pub fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut rows: Vec<String> = app
            .transcript
            .take_history(&app.theme)
            .iter()
            .flat_map(|l| wrap_hanging(l, width as usize))
            .map(|l| l.to_string().trim_end().to_string())
            .collect();
        rows.extend(viewport(app, width, height));
        rows
    }

    /// Only the viewport.
    pub fn viewport(app: &App, width: u16, height: u16) -> Vec<String> {
        let view = view(app, width, height);
        let area = Rect::new(0, 0, width, view.lines.len() as u16);
        let mut buffer = Buffer::empty(area);
        for (i, line) in view.lines.iter().enumerate() {
            buffer.set_line(0, i as u16, line, width);
        }
        (0..area.height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn a_finished_turn_goes_to_history_and_the_footer_shows_the_status() {
        let world = World::new("text.jsonl");
        let mut app = world.app();
        type_text(&mut app, "Reply with exactly: pong");
        app.key(key(KeyCode::Enter));
        wait_for(&mut app, |a| {
            has_text(a, "pong") && !a.session.status().busy
        });
        let rows = screen(&mut app, 120, 12);
        assert_eq!(rows[..4], ["", "› Reply with exactly: pong", "", "• pong"]);
        // Nothing of the turn is left in the viewport.
        let view = viewport(&app, 120, 12);
        assert_eq!(view[0], "");
        assert_eq!(view[1], "› Ask anything, or type / for commands");
        let footer = &view[2];
        assert!(footer.starts_with("  ⏎ send · ⇧⏎ newline"), "{footer}");
        assert!(
            footer.ends_with("claude-fable-5-2 · default · 96% context left"),
            "{footer}"
        );
    }

    #[test]
    fn a_narrow_footer_keeps_the_status_and_drops_the_hints() {
        let world = World::new("text.jsonl");
        let app = world.app();
        assert_eq!(footer(&app, 30).to_string(), "  default model · default");
        let footer = footer(&app, 60).to_string();
        assert_eq!(
            footer,
            "  ⏎ send · ⇧⏎ newline · / commands   default model · default"
        );
    }

    #[test]
    fn the_working_line_counts_seconds_and_says_how_to_interrupt() {
        let line = working_line("Working", Duration::from_millis(12_400), &Theme::DARK);
        assert_eq!(line.to_string(), "• Working (12s • esc to interrupt)");
        assert_eq!(duration(Duration::from_secs(185)), "3m 05s");
        assert_eq!(duration(Duration::from_secs(3723)), "1h 02m 03s");
    }

    #[test]
    fn the_shimmer_moves_over_the_label() {
        let bold_at = |ms: u64| {
            shimmer("Working", Duration::from_millis(ms))
                .iter()
                .position(|s| s.style.add_modifier.contains(Modifier::BOLD))
        };
        assert_eq!(bold_at(4 * 80), Some(0));
        assert_eq!(bold_at(6 * 80), Some(2));
        assert_eq!(bold_at(0), None);
    }

    #[test]
    fn the_viewport_shows_the_working_line_while_a_turn_runs() {
        let world = World::new("approval_allow.jsonl");
        let mut app = world.app();
        type_text(&mut app, "create a file");
        app.key(key(KeyCode::Enter));
        wait_for(&mut app, |a| !a.cards.is_empty());
        let rows = viewport(&app, 80, 24);
        let all = rows.join("\n");
        assert!(all.contains("• Working ("), "{all}");
        assert!(all.contains("esc to interrupt)"), "{all}");
    }

    #[test]
    fn the_composer_grows_with_its_lines() {
        let world = World::new("text.jsonl");
        let mut app = world.app();
        app.paste("one\ntwo\nthree");
        let rows = viewport(&app, 40, 10);
        assert_eq!(rows[1..4], ["› one", "  two", "  three"]);
        let view = view(&app, 40, 10);
        assert_eq!(view.cursor, Some(Position::new(7, 3)));
    }

    #[test]
    fn an_approval_card_takes_the_composer_place() {
        let world = World::new("approval_allow.jsonl");
        let mut app = world.app();
        type_text(&mut app, "create a file");
        app.key(key(KeyCode::Enter));
        wait_for(&mut app, |a| !a.cards.is_empty());
        let all = viewport(&app, 80, 24).join("\n");
        assert!(all.contains("• Allow Write?"), "{all}");
        assert!(all.contains("  REDACTED_PATH\\probe.txt"), "{all}");
        assert!(all.contains("› Yes, allow (y)"), "{all}");
        assert!(all.contains("No, deny (n)"), "{all}");
        assert!(!all.contains("Ask anything"), "{all}");
    }

    #[test]
    fn the_menu_and_the_picker_are_drawn_inline() {
        let world = World::new("text.jsonl");
        world.stored_chat("chat-1", "Earlier question");
        let mut app = world.app();
        type_text(&mut app, "/res");
        let all = viewport(&app, 80, 16).join("\n");
        assert!(all.contains("/resume"), "{all}");
        assert!(all.contains("Open another chat"), "{all}");
        app.composer.clear();
        app.key(ctrl('r'));
        let rows = viewport(&app, 80, 16);
        let all = rows.join("\n");
        assert!(all.contains("• Resume a chat"), "{all}");
        assert!(all.contains("  › "), "{all}");
        assert!(all.contains("here         Earlier question"), "{all}");
    }

    #[test]
    fn live_cells_keep_their_last_rows_when_the_viewport_is_short() {
        let world = World::new("text.jsonl");
        let mut app = world.app();
        app.transcript.apply(&h7_core::Event::TextDelta {
            text: "partial answer".into(),
        });
        let rows = viewport(&app, 40, 3);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], "");
        assert!(rows[1].starts_with("› "), "{rows:?}");
        let rows = viewport(&app, 40, 10);
        assert_eq!(rows[0], "• partial answer");
    }

    /// Runs `prompt` against `fixture` on an 80x16 vt100 terminal, frame by
    /// frame as the TUI would, and returns the scrollback and screen.
    pub fn terminal_session(fixture: &str, prompt: &str) -> Vec<String> {
        use std::cell::RefCell;
        use std::io::{self, Write};
        use std::rc::Rc;

        use ratatui::layout::Size;

        use super::super::term::Term;

        #[derive(Clone, Default)]
        struct Shared(Rc<RefCell<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let (width, height) = (80, 16);
        let world = World::new(fixture);
        let mut app = world.app();
        let out = Shared::default();
        let mut term = Term::new(out.clone(), Size::new(width, height), Position::new(0, 0));
        let mut parser = vt100::Parser::new(height, width, 500);
        let mut frame = |app: &mut App| {
            let history = app.transcript.take_history(&app.theme);
            let view = view(app, term.width(), term.max_height());
            term.draw(&history, &view.lines, view.cursor).unwrap();
            parser.process(&std::mem::take(&mut *out.0.borrow_mut()));
        };
        frame(&mut app);
        type_text(&mut app, prompt);
        app.key(key(KeyCode::Enter));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            app.tick();
            frame(&mut app);
            if !app.session.status().busy && app.working_for().is_none() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the turn did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        frame(&mut app);
        parser.screen_mut().set_scrollback(usize::MAX);
        let back = parser.screen().scrollback();
        let mut rows = Vec::new();
        for offset in (1..=back).rev() {
            parser.screen_mut().set_scrollback(offset);
            rows.push(parser.screen().rows(0, width).next().unwrap_or_default());
        }
        parser.screen_mut().set_scrollback(0);
        rows.extend(parser.screen().rows(0, width));
        let mut rows: Vec<String> = rows.iter().map(|r| r.trim_end().to_string()).collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    #[test]
    fn a_turn_with_thinking_and_a_tool_reads_well_on_a_terminal() {
        let rows = terminal_session("partial_thinking_tool.jsonl", "Read the file");
        println!("{}", rows.join("\n"));
        let all = rows.join("\n");
        assert!(all.contains("› Read the file"), "{all}");
        assert!(all.contains("• Ran echo hello\n  └ hello"), "{all}");
        assert!(rows.last().unwrap().ends_with("· default"), "{all}");
    }

    /// A world with a project command, a user skill and a script.
    fn world_with_commands() -> World {
        let world = World::new("text.jsonl");
        let commands = world.dir.join(".claude/commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(commands.join("deploy.md"), "Deploy to staging\n").unwrap();
        std::fs::write(commands.join("clear.md"), "Clear the caches\n").unwrap();
        let skill = world.temp.path().join("claude/skills/tidy");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: tidy\ndescription: Tidy up imports\n---\n",
        )
        .unwrap();
        let scripts = world.temp.path().join("h7/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            scripts.join("hello.luau"),
            r#"h7.command("hello", "Say hello", function() end)"#,
        )
        .unwrap();
        world
    }

    #[test]
    fn menu_rows_say_where_each_command_comes_from_on_the_right() {
        let world = world_with_commands();
        let mut app = world.app();
        type_text(&mut app, "/");
        let rows = viewport(&app, 80, 30);
        println!("{}", rows.join("\n"));
        let row = |name: &str| {
            rows.iter()
                .find(|r| r.starts_with(&format!("  /{name} ")))
                .cloned()
                .unwrap_or_default()
        };
        assert!(row("clear").ends_with("h7 · runs"), "{rows:?}");
        assert_eq!(row("clear").width(), 80, "{rows:?}");
        type_text(&mut app, "d");
        let rows = viewport(&app, 80, 30);
        assert!(rows[2].starts_with("  /deploy"), "{rows:?}");
        assert!(rows[2].ends_with("   project"), "{rows:?}");
        app.composer.set("/");
        app.key(key(KeyCode::Char('h')));
        let rows = viewport(&app, 80, 30);
        assert!(
            rows.iter()
                .any(|r| r.contains("/hello") && r.ends_with("script · hello.luau")),
            "{rows:?}"
        );
    }

    #[test]
    fn help_lists_commands_grouped_by_where_they_come_from() {
        let world = world_with_commands();
        let mut app = world.app();
        type_text(&mut app, "/help");
        app.key(key(KeyCode::Enter));
        let rows = screen(&mut app, 80, 30);
        println!("{}", rows.join("\n"));
        let at = |text: &str| rows.iter().position(|r| r == text).unwrap_or(usize::MAX);
        assert!(at("  h7") < at("  script"), "{rows:?}");
        assert!(at("  script") < at("  skill"), "{rows:?}");
        assert!(at("  skill") < at("  project"), "{rows:?}");
        assert!(
            rows.iter()
                .any(|r| r.starts_with("    /clear") && r.ends_with("Clear the caches (shadowed)")),
            "{rows:?}"
        );
        assert!(rows.iter().any(|r| r.contains("Say hello (hello.luau)")));
    }
}
