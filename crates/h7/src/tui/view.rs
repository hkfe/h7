//! Draws the TUI model into a ratatui frame.
//!
//! The view holds no state and decides no layout arithmetic of its own: the
//! heights of the regions, the wrapping of the transcript and the rows and
//! cursor of the input all come from the model (`app`, `transcript`), so what
//! is drawn always agrees with what the model scrolls and pages by.

use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Clear, Widget};
use unicode_segmentation::UnicodeSegmentation;

use super::app::{
    App, ApprovalPrompt, INPUT_PROMPT_WIDTH, Mode, NO_MATCH, Phase, StatusFacts, input_width,
    transcript_width,
};
use super::widgets::{self, PanelView};
use h7_protocol::methods::ROLE_LABEL;
use h7_protocol::plugin::{BUILTIN_PLUGIN, CommandInfo, KeyBinding};

use super::bottom::{self, RuleLabel};
use super::card;
use super::glyphs::Glyphs;
use super::keys;
use super::layout::Layout;
use super::popup;
use super::rows::{self, READ_WIDTH, Row, Seg};
use super::theme::{Theme, Tone};
use super::tools;
use super::transcript::{self, Item, display_width, truncate, wrap_text};
use h7_protocol::event::SessionState;

/// Below this many columns or rows only `TOO_SMALL` is drawn.
pub const MIN_COLUMNS: u16 = 40;
pub const MIN_ROWS: u16 = 8;

/// All a terminal smaller than `MIN_COLUMNS` x `MIN_ROWS` shows.
pub const TOO_SMALL: &str = "terminal too small";

/// What the first-run card says typing does, before the directory.
#[cfg_attr(not(test), allow(dead_code))] // the end-to-end tests wait for it
pub const EMPTY_HINT: &str = "Type a message below to start a session in";

/// The most cells of a session id the status line and the switcher show.
const ID_WIDTH: usize = 12;

/// The widest the overlays grow, borders included.
const HELP_WIDTH: u16 = 90;
/// The help card from `PREVIEW_MIN_COLUMNS` columns: room for two columns.
const HELP_WIDE_WIDTH: u16 = 200;

/// Draws the whole screen for `app` in the colours of `theme`.
pub fn draw(frame: &mut Frame, app: &App, theme: &Theme) {
    let g = app.glyphs();
    let area = frame.area();
    let buf = frame.buffer_mut();
    if too_small(area) {
        put(buf, area, area.x, area.y, TOO_SMALL, Style::new());
        return;
    }

    let approval = app.pending_approval();
    let plugin = app.plugin_prompt();
    let layout = app.layout_in(area);
    let ui = app.ui();
    let session = app.active_session().map(|s| s.id.as_str());

    draw_transcript(buf, layout.transcript, app, theme, g);
    if let Some(prompt) = approval.as_ref().filter(|p| p.show_full) {
        draw_approval_details(buf, layout.transcript, prompt, theme, app.glyphs());
    }
    for (id, rect) in layout.bottom.iter().chain(&layout.sidebar) {
        if let Some(spec) = ui.panel(id) {
            let view = PanelView {
                spec,
                selected: ui.selected(id),
                focused: ui.focus() == Some(id.as_str()),
                query: "",
                g: app.glyphs(),
            };
            widgets::draw_panel(buf, *rect, &view, theme);
        }
    }
    if let (Some(area), Some(prompt)) = (layout.card, &approval) {
        card::draw_card(buf, area, prompt, theme, g);
    }
    if let (Some(area), Some(prompt)) = (layout.card, &plugin) {
        card::draw_plugin_card(buf, area, prompt, theme, g);
    }
    let phase = app.phase();
    let searching = app.history_search().filter(|_| *app.mode() == Mode::Normal);
    let label = if let Some((query, _)) = searching {
        RuleLabel::Search {
            query: one_line(query),
        }
    } else if phase != Phase::Idle && app.scroll_offset() == 0 && !app.exact_command() {
        RuleLabel::Working {
            phase,
            tick: app.spin_frame(),
            elapsed: app.turn_elapsed(),
            caps: app.caps(),
        }
    } else if app.scroll_offset() > 0 {
        RuleLabel::Scrolled {
            below: app.scroll_offset(),
        }
    } else if app.exact_command() {
        RuleLabel::Command
    } else {
        RuleLabel::None
    };
    let position = session_position(&app.status_facts(), g);
    if let Some(area) = layout.queued {
        bottom::draw_queued(buf, area, app, theme, g);
    }
    bottom::draw_rule(buf, layout.rule, &label, position.as_deref(), theme, g);
    bottom::draw_input(buf, layout.input, app, theme, g);
    bottom::draw_footer(buf, layout.footer, app, theme, g);
    draw_popup(buf, &layout, app, theme);
    draw_no_match(buf, &layout, app, theme);
    widgets::draw_toasts(buf, layout.transcript, ui.toasts(), theme, g);
    if let Some(spec) = ui.top_overlay(session) {
        let view = PanelView {
            spec,
            selected: ui.selected(&spec.id),
            focused: true,
            query: ui.query(),
            g: app.glyphs(),
        };
        widgets::draw_overlay(buf, area, &view, theme);
    }

    match app.mode() {
        Mode::Switcher { selected, filter } => {
            draw_switcher(buf, area, app, *selected, filter.as_deref(), theme);
        }
        Mode::Permissions {
            entries, selected, ..
        } => {
            draw_permissions(buf, &layout, app, entries, *selected, theme);
        }
        Mode::Help => draw_help(buf, area, theme, app.glyphs(), app.commands(), app.keys()),
        // The screensaver itself is the runtime's; under it the screen stays
        // as it was.
        Mode::Normal | Mode::Approval { .. } | Mode::Browse { .. } | Mode::Screensaver => {}
    }

    if let Some(position) = cursor_position(app, area) {
        frame.set_cursor_position(position);
    }
}

/// The completion popup, over the transcript and just above the rule.
fn draw_popup(buf: &mut Buffer, layout: &Layout, app: &App, theme: &Theme) {
    let Some(model) = app.popup() else {
        return;
    };
    let transcript = layout.transcript;
    if model.is_hint() {
        // One dim row: what the argument is, no keys of its own.
        let hint = model
            .entries
            .iter()
            .map(|e| format!("{} {}", e.label, e.detail));
        let text = hint.collect::<Vec<_>>().join("  ");
        if layout.rule.y > transcript.y {
            for x in transcript.x..transcript.right() {
                buf[(x, layout.rule.y - 1)].reset();
            }
            put(
                buf,
                transcript,
                transcript.x + 2,
                layout.rule.y - 1,
                &truncate(
                    &one_line(&text),
                    usize::from(transcript.width.saturating_sub(4)),
                    app.glyphs(),
                ),
                theme.fg(Tone::Dim),
            );
        }
        return;
    }
    let room = usize::from(layout.rule.y.saturating_sub(transcript.y)).saturating_sub(4);
    let list = popup::ListView {
        entries: &model.entries,
        ranked: &model.ranked,
        selected: model.selected,
        max_rows: popup::POPUP_ROWS.min(room),
        show_detail: transcript.width >= popup::DETAIL_MIN_COLUMNS,
        note: None,
        min_rows: 0,
    };
    let height = list.height();
    let width = transcript
        .width
        .saturating_sub(2)
        .min(cells(READ_WIDTH + 3));
    if height == 0 || width == 0 {
        return;
    }
    let area = Rect::new(transcript.x + 1, layout.rule.y - height, width, height);
    let title = [Seg::new(model.title.as_str(), Tone::Muted).bold()];
    popup::draw_list(buf, area, &title, &list, theme, app.glyphs());
}

/// The `/permissions` picker: the shared list card above the rule, with
/// the backend's modes and a note on switching.
fn draw_permissions(
    buf: &mut Buffer,
    layout: &Layout,
    app: &App,
    entries: &[popup::Entry],
    selected: usize,
    theme: &Theme,
) {
    let g = app.glyphs();
    let transcript = layout.transcript;
    let ranked: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    let note = format!(
        "switches at once, no confirmation {} shift+tab cycles without opening this list",
        g.sep
    );
    let room = usize::from(layout.rule.y.saturating_sub(transcript.y)).saturating_sub(6);
    let list = popup::ListView {
        entries,
        ranked: &ranked,
        selected,
        max_rows: room.min(entries.len()),
        show_detail: transcript.width >= popup::DETAIL_MIN_COLUMNS,
        note: Some(&note),
        min_rows: 0,
    };
    let height = list.height();
    let width = transcript
        .width
        .saturating_sub(2)
        .min(cells(READ_WIDTH + 3));
    if height == 0 || width == 0 || layout.rule.y < transcript.y + height {
        return;
    }
    let backend = app.status_facts().backend.map(one_line).unwrap_or_default();
    let title = [
        Seg::new(format!("Permissions {} ", g.sep), Tone::Muted).bold(),
        Seg::new(backend, Tone::Dim),
    ];
    let area = Rect::new(transcript.x + 1, layout.rule.y - height, width, height);
    popup::draw_list(buf, area, &title, &list, theme, g);
}

/// One dim row above the rule (above the queued preview, if shown) when
/// `/word` matches no command: Enter sends it as a message.
fn draw_no_match(buf: &mut Buffer, layout: &Layout, app: &App, theme: &Theme) {
    if !app.no_command_match() {
        return;
    }
    let transcript = layout.transcript;
    let top = layout.queued.map_or(layout.rule.y, |q| q.y);
    if top <= transcript.y {
        return;
    }
    let y = top - 1;
    for x in transcript.x..transcript.right() {
        buf[(x, y)].reset();
    }
    let x = transcript.x + 2;
    let room = usize::from(transcript.width.saturating_sub(4));
    let text = truncate(&app.glyphs().text(NO_MATCH), room, app.glyphs());
    // `enter` is the key: Muted bold; the rest is Dim.
    let (before, key, after) = match text.split_once("enter") {
        Some((before, after)) => (before, "enter", after),
        None => (text.as_str(), "", ""),
    };
    let mut at = x;
    for (part, style) in [
        (before, theme.fg(Tone::Dim)),
        (key, theme.fg(Tone::Muted).bold()),
        (after, theme.fg(Tone::Dim)),
    ] {
        put(buf, transcript, at, y, part, style);
        at = at.saturating_add(u16::try_from(display_width(part)).unwrap_or(0));
    }
}

fn too_small(area: Rect) -> bool {
    area.width < MIN_COLUMNS || area.height < MIN_ROWS
}

/// Where the terminal cursor goes: in a picker's query while an overlay is
/// up, nowhere while an overlay or a focused panel has the keys, otherwise in
/// the input while it takes typing.
fn cursor_position(app: &App, area: Rect) -> Option<Position> {
    if too_small(area) || *app.mode() != Mode::Normal || app.disconnected() {
        return None;
    }
    let ui = app.ui();
    let session = app.active_session().map(|s| s.id.as_str());
    if let Some(spec) = ui.top_overlay(session) {
        // Drawn once more off screen: the widget alone knows where its
        // query ends.
        let view = PanelView {
            spec,
            selected: ui.selected(&spec.id),
            focused: true,
            query: ui.query(),
            g: app.glyphs(),
        };
        let mut scratch = Buffer::empty(area);
        return widgets::draw_overlay(&mut scratch, area, &view, &Theme::for_hour(12.0, true));
    }
    if ui.focus().is_some() {
        return None;
    }
    let (_, cursor_row, cursor_column) = app.input_layout(input_width(area.width));
    let input = app.layout_in(area).input;
    if input.is_empty() {
        return None;
    }
    let row = cursor_row.saturating_sub(bottom::input_skip(cursor_row, input.height));
    let x = input
        .x
        .saturating_add(INPUT_PROMPT_WIDTH)
        .saturating_add(cursor_column)
        .min(input.right() - 1);
    let y = input.y.saturating_add(row).min(input.bottom() - 1);
    Some(Position::new(x, y))
}

fn draw_transcript(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    if area.is_empty() {
        return;
    }
    if app.active_session().is_none() {
        draw_first_run(buf, area, app, theme, g);
        return;
    }
    let g = app.glyphs();
    let height = usize::from(area.height);
    // The lines down from the top of the view, which is all the view needs:
    // the whole transcript is wrapped only when it is scrolled to the top.
    let shown = app.scroll_offset().saturating_add(height);
    let width = transcript_width(area.width);
    let live = transcript::Live {
        now: Some(app.now()),
        tick: app.spin_frame(),
        reduced: app.reduced_motion(),
    };
    let mut lines =
        transcript::wrap_tail_live(app.transcript(), width, shown, &app.expansion(), g, &live);
    // Fewer lines than asked for are the whole transcript: the session card
    // goes above it (and a blank row between them), and counts as rows.
    if lines.len() < shown {
        let facts = app.status_facts();
        let cwd = tilde(app.cwd());
        let mut top = session_card(
            env!("CARGO_PKG_VERSION"),
            &facts,
            &cwd,
            usize::from(width),
            g,
        );
        if !lines.is_empty() {
            top.push(rows::Row::blank(usize::MAX));
        }
        top.append(&mut lines);
        lines = top;
    }
    // The model does not promise an offset within the transcript.
    let offset = app.scroll_offset().min(lines.len().saturating_sub(height));
    let end = lines.len() - offset;
    let start = end.saturating_sub(height);
    let visible = &lines[start..end];
    // A short transcript sits at the bottom, one blank row above the rule.
    let top = if visible.len() < height {
        area.bottom() - cells(visible.len()) - 1
    } else {
        area.y
    };
    for (y, row) in (top..area.bottom()).zip(visible) {
        rows::draw_row(buf, area, y, row, theme, g);
    }
    // Scrolled up past the prompt of the turn on screen, its first row stays
    // on the top row, with a blank row under it.
    if app.scroll_offset() > 0
        && height >= 3
        && visible.len() == height
        && let Some((turn, text)) = sticky_prompt(app.transcript(), &lines, start)
    {
        let bar = Seg::new(g.bar, Tone::Accent);
        let label = match turn {
            Some(turn) => format!("turn {turn} {} pinned", g.sep),
            None => "pinned".to_owned(),
        };
        // The text gives way so the label always fits.
        let room = usize::from(width).saturating_sub(display_width(&label) + 2);
        let first = truncate(&wrap_text(text, usize::from(width)).swap_remove(0), room, g);
        let mut row = Row::new(usize::MAX, Some(bar), vec![Seg::new(first, Tone::Text)]);
        row.meta = Some(Seg::new(label, Tone::Dim));
        rows::draw_row(buf, area, area.y, &row, theme, g);
        rows::draw_row(buf, area, area.y + 1, &Row::blank(usize::MAX), theme, g);
    }
}

/// The prompt to pin: the last user message at or above the top visible row
/// (`lines[start]`) whose own first row is out of view, with its turn.
fn sticky_prompt<'a>(
    items: &'a [Item],
    lines: &[Row],
    start: usize,
) -> Option<(Option<u64>, &'a str)> {
    let at = lines.get(start)?.item;
    // The session card belongs to no item.
    let upto = items.get(..=at)?;
    let user = upto
        .iter()
        .rposition(|item| matches!(item, Item::User { .. }))?;
    // A prompt whose text row is on screen, or above the top row but still
    // wrapped here, is out of view only if some row of it comes before `start`.
    let out_of_view = user < at
        || lines[..start]
            .iter()
            .any(|row| row.item == user && row.gutter.is_some());
    match (out_of_view, &items[user]) {
        (true, Item::User { text, turn }) => Some((*turn, text.as_str())),
        _ => None,
    }
}

/// The widest the session card grows, borders included.
const CARD_WIDTH: usize = 64;

/// The session card (spec §4.12): one line inside a rounded border at the
/// top of the transcript, `width` being the content width the rows are
/// drawn at. Its rows belong to no item (`usize::MAX`).
pub fn session_card(
    version: &str,
    facts: &StatusFacts,
    cwd: &str,
    width: usize,
    g: &Glyphs,
) -> Vec<rows::Row> {
    use super::theme::Tone;
    use rows::{Row, Seg};
    // The box starts in the gutter column and takes two more than the rows.
    let total = (width + 2).clamp(6, CARD_WIDTH);
    let inner = total - 4;
    let border = |left: &str, right: &str| {
        let corner = format!("{left}{}", g.h);
        let rest = format!("{}{right}", g.h.repeat(total - 3));
        Row::new(
            usize::MAX,
            Some(Seg::new(corner, Tone::Dim)),
            vec![Seg::new(rest, Tone::Dim)],
        )
    };

    let backend = facts.backend.map(one_line).filter(|b| !b.is_empty());
    let model = facts.model.map(one_line).filter(|m| !m.is_empty());
    let agent = match (backend, model) {
        (Some(backend), Some(model)) => format!("{backend} {} {model}", g.sep),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => String::new(),
    };
    let mut segs = vec![
        Seg::new("H7", Tone::Accent).bold(),
        Seg::new("  ", Tone::Text),
        Seg::new(version, Tone::Dim),
    ];
    let mut used = display_width(version) + 4;
    if !agent.is_empty() && used + 3 < inner {
        let agent = truncate(&agent, inner - used - 3, g);
        used += 3 + display_width(&agent);
        segs.push(Seg::new(format!("   {agent}"), Tone::Text));
    }
    // The directory takes what is left, at least two cells away.
    let room = inner.saturating_sub(used + 2);
    let cwd = one_line(cwd);
    if room >= 8 && !cwd.is_empty() {
        let cwd = truncate(&cwd, room, g);
        let gap = inner - used - display_width(&cwd);
        segs.push(Seg::new(" ".repeat(gap), Tone::Text));
        segs.push(Seg::new(cwd, Tone::Dim));
    } else {
        segs.push(Seg::new(" ".repeat(inner.saturating_sub(used)), Tone::Text));
    }
    segs.push(Seg::new(" ", Tone::Text));
    segs.push(Seg::new(g.v, Tone::Dim));
    vec![
        border(g.tl, g.tr),
        Row::new(usize::MAX, Some(Seg::new(g.v, Tone::Dim)), segs),
        border(g.bl, g.br),
    ]
}

/// What the first-run screen shows under "Three things to try": the key, the
/// example, and a note.
const STARTER_HINTS: [(&str, &str, &str); 3] = [
    ("›", "explain how this repository is organised", "just ask"),
    ("/", "commands", "/model, /permissions, /help"),
    ("f1", "every key", "ctrl+s switches sessions"),
];

/// The first-run card (no session): the mark and version, what typing does
/// and where, the agent and permissions a session will get, and three
/// starter hints. Rows are plain text from column 3, left aligned; the view
/// centres them.
pub fn first_run_card(version: &str, facts: &StatusFacts, cwd: &str, g: &Glyphs) -> Vec<rows::Row> {
    use super::modes;
    use super::theme::Tone;
    use rows::{Row, Seg};
    let row = |segs: Vec<Seg>| Row::new(usize::MAX, None, segs);
    let blank = || Row::blank(usize::MAX);
    let agent = match (facts.backend, facts.model) {
        (Some(backend), Some(model)) => {
            format!("{} {} {}", one_line(backend), g.sep, one_line(model))
        }
        (Some(only), None) | (None, Some(only)) => one_line(only),
        (None, None) => "your default agent".to_owned(),
    };
    let mode = modes::label(facts.mode.unwrap_or("default")).to_owned();
    let text_width = STARTER_HINTS
        .iter()
        .map(|(_, text, _)| display_width(text))
        .max()
        .unwrap_or(0);
    let mut out = vec![
        row(vec![
            Seg::new("H7", Tone::Accent).bold(),
            Seg::new("  ", Tone::Text),
            Seg::new(version, Tone::Dim),
        ]),
        blank(),
        row(vec![Seg::new(
            "Type a message below to start a session in",
            Tone::Text,
        )]),
        row(vec![Seg::new(one_line(cwd), Tone::Text).bold()]),
        row(vec![
            Seg::new(agent, Tone::Muted),
            Seg::new(format!("  {}  ", g.sep), Tone::Dim),
            Seg::new("permissions: ", Tone::Dim),
            Seg::new(mode, Tone::Muted),
        ]),
        blank(),
        row(vec![Seg::new("Three things to try", Tone::Text).bold()]),
        blank(),
    ];
    for (key, text, note) in STARTER_HINTS {
        let key = if key == "›" { g.prompt } else { key };
        out.push(row(vec![
            Seg::new(format!("{key:<3}"), Tone::Accent),
            Seg::new(format!("{text:<text_width$}     "), Tone::Text),
            Seg::new(note, Tone::Dim),
        ]));
    }
    out
}

/// The first-run card, centred in the transcript area.
fn draw_first_run(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    let facts = app.status_facts();
    let cwd = tilde(app.cwd());
    let card = first_run_card(env!("CARGO_PKG_VERSION"), &facts, &cwd, app.glyphs());
    let widest = card.iter().map(rows::Row::width).max().unwrap_or(0);
    // Rows are drawn from column 3 of a rectangle with 4 columns to spare.
    let wide = cells(widest.saturating_add(4)).min(area.width);
    let left = area.x + (area.width - wide) / 2;
    let high = cells(card.len()).min(area.height);
    let top = area.y + (area.height - high) / 2;
    for (y, row) in (top..).zip(card.iter().take(usize::from(high))) {
        rows::draw_row(
            buf,
            Rect::new(left, area.y, wide, area.height),
            y,
            row,
            theme,
            g,
        );
    }
}

/// `path` with the home directory written as `~`.
fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        None => path.to_string_lossy().into_owned(),
    }
}

/// The whole input of the pending approval (`v`), in a box at the bottom of
/// the transcript, right above the approval card.
fn draw_approval_details(
    buf: &mut Buffer,
    area: Rect,
    prompt: &ApprovalPrompt,
    theme: &Theme,
    g: &Glyphs,
) {
    if area.height < 3 || area.width < 5 {
        return;
    }
    let text = transcript::sanitize(&prompt.full_input);
    let lines = wrap_text(&text, usize::from(area.width - 4));
    let height = cells(lines.len()).saturating_add(2).min(area.height);
    let frame = Rect::new(area.x, area.bottom() - height, area.width, height);
    let title = format!(" {} ", one_line(prompt.tool));
    let inner = draw_box(buf, frame, &title, " v closes ", theme, g);
    draw_lines(buf, inner, &lines, theme.assistant, g);
}

/// Which session of how many is on screen, and the messages queued behind
/// its turn: `2/3 sessions · 2 queued`. Nothing without sessions.
fn session_position(facts: &StatusFacts, g: &Glyphs) -> Option<String> {
    let count = facts.session_count;
    if count == 0 {
        return None;
    }
    let mut text = match facts.active_index {
        Some(index) => format!("{}/{count} sessions", index.saturating_add(1)),
        None => format!("{count} sessions"),
    };
    if facts.queued > 0 {
        text.push_str(&format!(" {} {} queued", g.sep, facts.queued));
    }
    Some(text)
}

/// A count in at most a few cells: `999`, `1.2k`, `3.4M`. Rounded down.
fn compact(count: u64) -> String {
    const UNITS: [(u64, &str); 4] = [
        (1_000_000_000_000, "T"),
        (1_000_000_000, "B"),
        (1_000_000, "M"),
        (1_000, "k"),
    ];
    for (unit, suffix) in UNITS {
        if count >= unit {
            let tenths = count / (unit / 10);
            return format!("{}.{}{suffix}", tenths / 10, tenths % 10);
        }
    }
    count.to_string()
}

/// The most cells of a role the switcher shows.
const ROLE_WIDTH: usize = 16;

/// The widest the switcher card grows, borders included.
const SWITCHER_MAX_WIDTH: u16 = 150;

/// From this many columns the switcher has a preview pane.
const PREVIEW_MIN_COLUMNS: u16 = 100;

/// Cells of the preview pane, its divider included.
const PREVIEW_WIDTH: u16 = 34;

/// The most transcript rows the preview shows.
const PREVIEW_ROWS: usize = 8;

/// The widest the `backend · model` column of a switcher row grows.
const IDENTITY_WIDTH: usize = 24;

/// The state of a session as the switcher says it: the word, its tone and
/// the glyph. A session waiting for an approval "needs you".
fn session_state(
    info: &h7_protocol::methods::SessionInfo,
    app: &App,
) -> (&'static str, Tone, String) {
    let g = app.glyphs();
    if info.pending_approvals > 0 && info.state != SessionState::Exited {
        return ("needs you", Tone::Warn, g.pending.to_owned());
    }
    match info.state {
        SessionState::Running => (
            "running",
            Tone::Accent,
            g.spin(app.spin_frame(), app.reduced_motion()).to_owned(),
        ),
        SessionState::Idle => ("idle", Tone::Ok, g.dot_on.to_owned()),
        SessionState::Starting => ("starting", Tone::Dim, g.dot_start.to_owned()),
        SessionState::Exited => ("exited", Tone::Dim, g.dot_off.to_owned()),
    }
}

/// One list entry per session, in the server's order: the bar, state glyph
/// and id as the label, `backend · model` and the cwd as the detail and the
/// state word as the tag.
fn switcher_entries(app: &App) -> Vec<popup::Entry> {
    let g = app.glyphs();
    let sessions = app.sessions();
    let identities: Vec<String> = sessions
        .iter()
        .map(|info| {
            let mut text = one_line(&info.backend);
            if let Some(model) = &info.model {
                text.push_str(&format!(" {} {}", g.sep, one_line(model)));
            }
            if let Some(role) = info.labels.get(ROLE_LABEL) {
                text.push_str(&format!(
                    " {} {}",
                    g.sep,
                    truncate(&one_line(role), ROLE_WIDTH, g)
                ));
            }
            truncate(&text, IDENTITY_WIDTH, g)
        })
        .collect();
    let width = identities
        .iter()
        .map(|text| display_width(text))
        .max()
        .unwrap_or(0);
    sessions
        .iter()
        .zip(&identities)
        .map(|(info, identity)| {
            let (word, tone, glyph) = session_state(info, app);
            let cwd =
                tools::shorten_middle(&one_line(&info.cwd.display().to_string()), 24, g.ellipsis);
            popup::Entry {
                label: truncate(&one_line(&info.id), ID_WIDTH, g),
                detail: format!("{}  {cwd}", pad(identity, width, g)),
                tag: word.to_owned(),
                current: false,
                disabled: None,
                danger: false,
                lead: vec![
                    popup::Lead {
                        text: format!("{} ", g.bar),
                        style: popup::LeadStyle::Swatch(info.id.clone()),
                    },
                    popup::Lead {
                        text: format!("{glyph} "),
                        style: popup::LeadStyle::Tone(tone),
                    },
                ],
                tag_tone: Some(tone),
            }
        })
        .collect()
}

fn draw_switcher(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    selected: usize,
    filter: Option<&str>,
    theme: &Theme,
) {
    let g = app.glyphs();
    let sessions = app.sessions();
    let entries = switcher_entries(app);
    let order = app.switcher_ranked(filter);
    let ranked: Vec<(usize, Vec<usize>)> = order.iter().map(|&i| (i, Vec::new())).collect();
    let wide = area.width >= PREVIEW_MIN_COLUMNS;

    let width = area.width.saturating_sub(4).min(SWITCHER_MAX_WIDTH);
    let tallest = area.height.saturating_sub(4).max(5).min(area.height);
    let max_rows = usize::from(tallest.saturating_sub(4)).max(1);
    let list_width = if wide {
        width.saturating_sub(PREVIEW_WIDTH)
    } else {
        width
    };
    let list = popup::ListView {
        entries: &entries,
        ranked: &ranked,
        selected,
        max_rows,
        show_detail: true,
        note: None,
        min_rows: if wide { 6 } else { 0 },
    };
    let height = match list.height() {
        0 => 5.min(tallest),
        n => n,
    };
    let card = centered(area, width, height);
    if card.width < 12 || card.height < 5 {
        return;
    }

    // Cleared margin, so a wide character under the edge is not left in half.
    let margin = Rect::new(
        card.x.saturating_sub(1),
        card.y.saturating_sub(1),
        card.width + 2,
        card.height + 2,
    )
    .intersection(buf.area);
    if margin.x > buf.area.x {
        for y in margin.y..margin.bottom() {
            let cell = &mut buf[(margin.x - 1, y)];
            if display_width(cell.symbol()) > 1 {
                cell.reset();
            }
        }
    }
    for y in margin.y..margin.bottom() {
        for x in margin.x..margin.right() {
            buf[(x, y)].reset();
        }
    }
    popup::draw_card_frame(buf, card, theme, g);

    let count = sessions.len();
    let title = [
        Seg::new("Sessions", Tone::Text).bold(),
        Seg::new(format!(" {} {count}", g.sep), Tone::Dim),
    ];
    let list_area = Rect::new(card.x, card.y, list_width, card.height);
    if list.height() > 0 {
        popup::draw_list(buf, list_area, &title, &list, theme, g);
    } else {
        let mut x = card.x + 2;
        put(buf, card, card.x + 1, card.y, " ", theme.rule());
        for seg in &title {
            put(buf, card, x, card.y, &seg.text, seg.style(theme));
            x = x.saturating_add(cells(display_width(&seg.text)));
        }
        put(buf, card, x, card.y, " ", theme.rule());
        let none = if sessions.is_empty() {
            "no sessions"
        } else {
            "no session matches"
        };
        put(buf, card, card.x + 4, card.y + 2, none, theme.fg(Tone::Dim));
    }
    let border = theme.rule();
    if wide && list.height() > 0 {
        // The list card's right edge is the divider; its corners join the
        // card's own top and bottom lines.
        put(buf, card, list_area.right() - 1, card.y, g.h, border);
        put(
            buf,
            card,
            list_area.right() - 1,
            card.bottom() - 1,
            g.h,
            border,
        );
    }

    // The filter, on the blank row under the top border.
    let filter_area = Rect::new(card.x + 2, card.y + 1, list_width.saturating_sub(4), 1);
    let slash = theme.fg(Tone::Dim);
    put(buf, filter_area, filter_area.x, filter_area.y, "/", slash);
    match filter {
        None => put(
            buf,
            filter_area,
            filter_area.x + 2,
            filter_area.y,
            "type to filter",
            theme.fg(Tone::Dim).add_modifier(Modifier::ITALIC),
        ),
        Some(query) => {
            let text = one_line(query);
            let room = usize::from(filter_area.width).saturating_sub(4);
            let text = keep_end(&text, room, g);
            put(
                buf,
                filter_area,
                filter_area.x + 2,
                filter_area.y,
                &text,
                theme.fg(Tone::Text),
            );
            put(
                buf,
                filter_area,
                filter_area.x + 2 + cells(display_width(&text)),
                filter_area.y,
                g.cursor,
                theme.fg(Tone::Accent),
            );
        }
    }

    // The right title: how many sessions wait for an answer.
    let waiting = sessions
        .iter()
        .filter(|s| s.pending_approvals > 0 && s.state != SessionState::Exited)
        .count();
    if waiting > 0 {
        let text = format!(
            " {waiting} {} you ",
            if waiting == 1 { "needs" } else { "need" }
        );
        let x = card.right().saturating_sub(cells(display_width(&text)) + 2);
        if x > card.x + 14 {
            put(buf, card, x, card.y, &text, theme.fg(Tone::Warn));
        }
    }

    // What the keys on the bottom border do.
    let keys = " enter open   n new   x close ";
    let keys_width = cells(display_width(keys));
    let hint_x = card.right().saturating_sub(keys_width + 2);
    let counter = ranked.len() > max_rows && !wide;
    if !counter && hint_x > card.x + 2 {
        put(
            buf,
            card,
            hint_x,
            card.bottom() - 1,
            keys,
            theme.fg(Tone::Dim),
        );
    }

    if wide && list.height() > 0 {
        let pane = Rect::new(
            list_area.right() + 1,
            card.y + 1,
            card.width.saturating_sub(list_width + 3),
            card.height.saturating_sub(2),
        );
        let current = ranked
            .get(selected.min(ranked.len() - 1))
            .map(|(i, _)| sessions[*i]);
        if let Some(info) = current {
            draw_preview(buf, pane, app, info, theme);
        }
    }
}

/// The preview pane: the session id, the last rows of its transcript (when
/// this client holds it) and its tokens and cost.
fn draw_preview(
    buf: &mut Buffer,
    pane: Rect,
    app: &App,
    info: &h7_protocol::methods::SessionInfo,
    theme: &Theme,
) {
    if pane.width < 8 || pane.height < 3 {
        return;
    }
    let g = app.glyphs();
    let id = truncate(&one_line(&info.id), ID_WIDTH, g);
    put(
        buf,
        pane,
        pane.x,
        pane.y,
        &id,
        theme.swatch(&info.id).add_modifier(Modifier::BOLD),
    );
    put(
        buf,
        pane,
        pane.x + cells(display_width(&id)),
        pane.y,
        &format!(" {} last lines", g.sep),
        theme.fg(Tone::Dim),
    );
    let Some((items, tokens, cost)) = app.session_preview(&info.id) else {
        return;
    };
    let room = usize::from(pane.height.saturating_sub(3)).min(PREVIEW_ROWS);
    if items.is_empty() {
        put(
            buf,
            pane,
            pane.x,
            pane.y + 2,
            "open to load",
            theme.fg(Tone::Dim),
        );
    } else {
        let live = transcript::Live {
            now: Some(app.now()),
            tick: app.spin_frame(),
            reduced: app.reduced_motion(),
        };
        let rows = transcript::wrap_tail_live(
            items,
            pane.width.saturating_sub(3).max(1),
            room,
            &transcript::Expansion::none(),
            g,
            &live,
        );
        let skip = rows.len().saturating_sub(room);
        for (y, row) in (pane.y + 2..).zip(rows.iter().skip(skip)) {
            rows::draw_row(buf, pane, y, row, theme, g);
        }
    }
    let mut usage = format!("{} tokens", compact(tokens));
    if let Some(cost) = cost {
        usage.push_str(&format!(" {} ${cost:.2}", g.sep));
    }
    put(
        buf,
        pane,
        pane.x,
        pane.bottom() - 1,
        &usage,
        theme.fg(Tone::Dim),
    );
}

fn draw_help(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    g: &Glyphs,
    commands: &[CommandInfo],
    keys: &[KeyBinding],
) {
    // The wide card only when two columns fit whole in it.
    let wide = area.width.min(HELP_WIDE_WIDTH);
    let two = area.width >= PREVIEW_MIN_COLUMNS
        && two_columns_fit(
            usize::from(wide.saturating_sub(4)),
            &help_sections(g, commands, keys),
        );
    let width = if two {
        wide
    } else {
        area.width.min(HELP_WIDTH)
    };
    let lines = help_layout(
        usize::from(width.saturating_sub(4)),
        usize::from(area.height.saturating_sub(2)),
        g,
        commands,
        keys,
    );
    let height = cells(lines.len()).saturating_add(2).min(area.height);
    let inner = draw_box(
        buf,
        centered(area, width, height),
        " Keys ",
        " any key closes ",
        theme,
        g,
    );
    for (y, line) in (inner.y..inner.bottom()).zip(&lines) {
        let style = if line.title {
            theme.fg(Tone::Text).add_modifier(Modifier::BOLD)
        } else {
            theme.fg(Tone::Text)
        };
        put(buf, inner, inner.x, y, &line.text, style);
        // The keys, over the description: accent and bold. Ranges are in
        // cells.
        for (start, end) in &line.keys {
            let text = slice_cells(&line.text, *start, *end);
            put(
                buf,
                inner,
                inner.x + cells(*start),
                y,
                text.trim_end(),
                theme.fg(Tone::Accent).add_modifier(Modifier::BOLD),
            );
        }
    }
}

/// The graphemes of `text` that lie between cells `start` and `end`.
fn slice_cells(text: &str, start: usize, end: usize) -> String {
    let mut at = 0;
    let mut out = String::new();
    for grapheme in text.graphemes(true) {
        let w = display_width(grapheme);
        if at >= start && at + w <= end {
            out.push_str(grapheme);
        }
        at += w;
        if at >= end {
            break;
        }
    }
    out
}

/// One line of the help: its text and the (start, end) char columns of the
/// keys in it.
#[derive(Debug, Clone, Default)]
struct HelpLine {
    title: bool,
    text: String,
    keys: Vec<(usize, usize)>,
}

/// Below this many cells inside the card the help is one column.
const HELP_TWO_COLUMNS: usize = 96;

type HelpSection = (String, Vec<(String, String)>);

/// Every group of the help, from `keys::HELP`, the plugin keys and the
/// commands with their tags. `↑↓` is spelled as the glyph set has it.
fn help_sections(g: &Glyphs, commands: &[CommandInfo], keys: &[KeyBinding]) -> Vec<HelpSection> {
    let mut sections: Vec<HelpSection> = keys::HELP
        .iter()
        .map(|(title, rows)| {
            let rows = rows
                .iter()
                .map(|(keys, what)| (keys.replace("↑↓", g.updown), (*what).to_owned()))
                .collect();
            ((*title).to_owned(), rows)
        })
        .collect();
    // `/help` is in the Input group already. The tag is where a command
    // comes from.
    let rows: Vec<(String, String)> = commands
        .iter()
        .map(|command| {
            let description = one_line(&command.description);
            let description = if description.trim().is_empty() {
                "(no description)".to_owned()
            } else {
                description
            };
            let tag = if command.plugin == BUILTIN_PLUGIN {
                popup::BUILTIN_TAG.to_owned()
            } else {
                one_line(&command.plugin)
            };
            (
                format!("/{}", one_line(&command.name)),
                format!("{description}  ({tag})"),
            )
        })
        .collect();
    if !keys.is_empty() {
        let rows = keys
            .iter()
            .map(|binding| {
                let args = one_line(&binding.args);
                let args = if args.is_empty() {
                    String::new()
                } else {
                    format!(" {args}")
                };
                let shadowed = if keys::BUILTIN_KEYS.contains(&binding.key.as_str()) {
                    " (shadowed)"
                } else {
                    ""
                };
                (
                    one_line(&binding.key),
                    format!(
                        "/{}{args}  ({}){shadowed}",
                        one_line(&binding.command),
                        one_line(&binding.plugin)
                    ),
                )
            })
            .collect();
        sections.push(("Plugin keys".to_owned(), rows));
    }
    // Last: in a small terminal the keys matter more, and a long list of
    // plugin commands is what ends in the `…`.
    sections.push(("Commands".to_owned(), rows));
    sections
}

/// Whether every row of every group fits whole in a column of the half of
/// `width` cells.
fn two_columns_fit(width: usize, sections: &[HelpSection]) -> bool {
    let half = width.saturating_sub(2) / 2;
    width >= HELP_TWO_COLUMNS
        && sections.iter().all(|(title, rows)| {
            let keys = rows
                .iter()
                .map(|(k, _)| display_width(k))
                .max()
                .unwrap_or(0);
            display_width(title) <= half
                && rows
                    .iter()
                    .all(|(_, what)| 2 + keys + 2 + display_width(what) <= half)
        })
}

/// `help_layout` as plain text, for the tests: (is a title line, the line).
#[cfg(test)]
fn help_lines(
    width: usize,
    height: usize,
    commands: &[CommandInfo],
    keys: &[KeyBinding],
) -> Vec<(bool, String)> {
    help_layout(width, height, &super::glyphs::UNICODE, commands, keys)
        .into_iter()
        .map(|line| (line.title, line.text))
        .collect()
}

/// The help laid out in `width` cells and at most `height` lines. In two
/// columns when they fit whole (`two_columns_fit`); otherwise one group
/// under another, and when that is too tall, the groups after the first go
/// side by side in pairs; what still does not fit ends in a `…` line.
fn help_layout(
    width: usize,
    height: usize,
    g: &Glyphs,
    commands: &[CommandInfo],
    keys: &[KeyBinding],
) -> Vec<HelpLine> {
    fn section(entry: &HelpSection, width: usize, g: &Glyphs) -> Vec<HelpLine> {
        let (title, rows) = entry;
        let keys_width = rows
            .iter()
            .map(|(keys, _)| display_width(keys))
            .max()
            .unwrap_or(0)
            .min(width / 2);
        let mut lines = vec![HelpLine {
            title: true,
            text: truncate(title, width, g),
            keys: Vec::new(),
        }];
        lines.extend(rows.iter().map(|(keys, what)| {
            let line = format!("  {}  {what}", pad(keys, keys_width, g));
            HelpLine {
                title: false,
                text: truncate(&line, width, g),
                keys: vec![(2, (2 + keys_width).min(width))],
            }
        }));
        lines
    }

    /// Two columns of lines side by side, `half` cells each; key ranges are
    /// in cells, so the right column's move by the left one's width.
    fn side_by_side(
        left: &[HelpLine],
        right: &[HelpLine],
        half: usize,
        g: &Glyphs,
    ) -> Vec<HelpLine> {
        (0..left.len().max(right.len()))
            .map(|row| {
                let blank = HelpLine::default();
                let l = left.get(row).unwrap_or(&blank);
                let r = right.get(row).unwrap_or(&blank);
                let text = format!("{}  {}", pad(&l.text, half, g), r.text);
                let shift = half + 2;
                let mut keys = l.keys.clone();
                keys.extend(r.keys.iter().map(|(a, b)| (a + shift, b + shift)));
                HelpLine {
                    title: l.title || r.title,
                    text: text.trim_end().to_owned(),
                    keys,
                }
            })
            .collect()
    }

    let sections = help_sections(g, commands, keys);
    let half = width.saturating_sub(2) / 2;
    let mut lines: Vec<HelpLine> = Vec::new();
    if two_columns_fit(width, &sections) {
        // Groups go to the shorter column.
        let (mut left, mut right): (Vec<HelpLine>, Vec<HelpLine>) = (Vec::new(), Vec::new());
        for entry in &sections {
            let target = if left.len() <= right.len() {
                &mut left
            } else {
                &mut right
            };
            if !target.is_empty() {
                target.push(HelpLine::default());
            }
            target.extend(section(entry, half, g));
        }
        lines = side_by_side(&left, &right, half, g);
    } else {
        for entry in &sections {
            if !lines.is_empty() {
                lines.push(HelpLine::default());
            }
            lines.extend(section(entry, width, g));
        }
    }

    if lines.len() > height {
        lines = sections
            .first()
            .map_or_else(Vec::new, |e| section(e, width, g));
        for pair in sections.get(1..).unwrap_or(&[]).chunks(2) {
            // A group with no partner keeps the whole width.
            if pair.len() == 1 {
                lines.extend(section(&pair[0], width, g));
                continue;
            }
            lines.extend(side_by_side(
                &section(&pair[0], half, g),
                &section(&pair[1], half, g),
                half,
                g,
            ));
        }
    }

    if lines.len() > height {
        lines.truncate(height.saturating_sub(1));
        if height > 0 {
            lines.push(HelpLine {
                text: g.ellipsis.to_owned(),
                ..HelpLine::default()
            });
        }
    }
    lines
}

/// Clears `frame` and draws a thin border with a title above and a hint
/// below. Returns the area inside, one cell clear of the side borders.
pub(super) fn draw_box(
    buf: &mut Buffer,
    frame: Rect,
    title: &str,
    hint: &str,
    theme: &Theme,
    g: &Glyphs,
) -> Rect {
    let frame = frame.intersection(buf.area);
    if frame.width < 2 || frame.height < 2 {
        return Rect::default();
    }
    // A wide character whose right half the box covers would be drawn over
    // the border: it goes.
    if frame.x > buf.area.x {
        for y in frame.y..frame.bottom() {
            let cell = &mut buf[(frame.x - 1, y)];
            if display_width(cell.symbol()) > 1 {
                cell.reset();
            }
        }
    }
    Clear.render(frame, buf);
    let block = Block::bordered()
        .border_style(theme.border)
        .title_style(theme.title)
        .title(title)
        .title_bottom(hint);
    // The Unicode box keeps ratatui's plain frame; the ASCII set draws its own.
    let block = if g.is_ascii() {
        block.border_set(ratatui::symbols::border::Set {
            top_left: g.tl,
            top_right: g.tr,
            bottom_left: g.bl,
            bottom_right: g.br,
            vertical_left: g.v,
            vertical_right: g.v,
            horizontal_top: g.h,
            horizontal_bottom: g.h,
        })
    } else {
        block
    };
    block.render(frame, buf);
    Rect::new(
        frame.x + 2,
        frame.y + 1,
        frame.width.saturating_sub(4),
        frame.height - 2,
    )
}

/// Draws `lines` from the top of `area`; when there are more than fit, the
/// last row says so with a `…`.
fn draw_lines(buf: &mut Buffer, area: Rect, lines: &[String], style: Style, g: &Glyphs) {
    let fits = lines.len() <= usize::from(area.height);
    for (y, line) in (area.y..area.bottom()).zip(lines) {
        let last = y + 1 == area.bottom();
        let text = if last && !fits {
            g.ellipsis
        } else {
            line.as_str()
        };
        put(buf, area, area.x, y, text, style);
    }
}

/// Writes `text` at (`x`, `y`), cut at the right edge of `area`; nothing when
/// the position is outside `area` or the buffer.
pub(super) fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) {
    let area = area.intersection(buf.area);
    if !area.contains(Position::new(x, y)) {
        return;
    }
    let _ = buf.set_stringn(x, y, text, usize::from(area.right() - x), style);
}

/// A `width` x `height` rectangle in the middle of `area`, no larger than it.
pub(super) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// A cell count as the terminal counts them.
pub(super) fn cells(count: usize) -> u16 {
    u16::try_from(count).unwrap_or(u16::MAX)
}

/// Text from outside (ids, backend and model names, paths, messages) made
/// safe for a single row: control characters replaced, line breaks turned
/// into spaces.
pub(super) fn one_line(text: &str) -> String {
    transcript::sanitize(text).replace('\n', " ")
}

/// `text` cut or padded with spaces to exactly `width` cells (one less when
/// a wide character would straddle the edge).
pub(super) fn pad(text: &str, width: usize, g: &Glyphs) -> String {
    let mut out = truncate(text, width, g);
    let used = display_width(&out);
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(used)));
    out
}

/// The end of `text` that fits `width` cells, after a `…` when cut: the end
/// of a path says more than its start.
fn keep_end(text: &str, width: usize, g: &Glyphs) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    let mark = g.ellipsis;
    let mark_width = display_width(mark);
    if width < mark_width {
        return String::new();
    }
    let mut start = text.len();
    let mut used = 0;
    for (offset, grapheme) in text.grapheme_indices(true).rev() {
        let w = display_width(grapheme);
        if used + w > width - mark_width {
            break;
        }
        used += w;
        start = offset;
    }
    format!("{mark}{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use crate::tui::glyphs::ASCII;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState, ToolKind};
    use h7_protocol::methods::{ROLE_LABEL, SessionInfo};
    use h7_protocol::plugin::StatusSegment;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::{Color, Modifier};

    use super::super::app::{Hint, MAX_HINTS};
    use super::super::theme::Tone;
    use serde_json::json;

    use super::super::app::Action;
    use super::*;

    const CWD: &str = "/work/project";

    struct Screen {
        rows: Vec<String>,
        buffer: Buffer,
        /// Where the backend's cursor was left.
        cursor: Position,
    }

    impl Screen {
        fn text(&self) -> String {
            self.rows.join("\n")
        }

        fn has(&self, needle: &str) -> bool {
            self.rows.iter().any(|row| row.contains(needle))
        }

        fn row_with(&self, needle: &str) -> usize {
            self.rows
                .iter()
                .position(|row| row.contains(needle))
                .unwrap_or_else(|| panic!("no row has {needle:?} in:\n{}", self.text()))
        }

        fn last(&self) -> &str {
            self.rows.last().unwrap()
        }
    }

    /// Draws `app` on a `columns` x `rows` terminal, without telling the
    /// model about the size.
    fn render_with(app: &App, columns: u16, rows: u16, theme: &Theme) -> Screen {
        let mut terminal = Terminal::new(TestBackend::new(columns, rows)).unwrap();
        terminal.draw(|frame| draw(frame, app, theme)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = (0..rows)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < columns {
                    let symbol = buffer[(x, y)].symbol();
                    row.push_str(symbol);
                    x += cells(display_width(symbol)).max(1);
                }
                row.trim_end().to_owned()
            })
            .collect();
        Screen {
            rows: text,
            buffer,
            cursor: terminal.backend().cursor_position(),
        }
    }

    fn render(app: &App, columns: u16, rows: u16) -> Screen {
        render_with(app, columns, rows, &Theme::for_hour(12.0, true))
    }

    /// Resizes the model to `columns` x `rows`, then draws it.
    fn resized(app: &mut App, columns: u16, rows: u16) -> Screen {
        app.update(Action::Resize(columns, rows));
        render(app, columns, rows)
    }

    fn info(id: &str, cwd: &str, created_at_ms: u64, state: SessionState) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            backend: "claude".into(),
            cwd: PathBuf::from(cwd),
            state,
            created_at_ms,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: Some("opus".into()),
            mode: None,
            labels: Default::default(),
        }
    }

    fn app() -> App {
        let capabilities = ["turns", "approvals", "unsubscribe"].map(str::to_owned);
        App::new(
            PathBuf::from(CWD),
            capabilities.to_vec(),
            None,
            Instant::now(),
        )
    }

    /// An app attached to "s1" (idle, this cwd), the second of three sessions.
    fn attached() -> App {
        let mut app = app();
        app.update(Action::Sessions(vec![
            info("s0", "/elsewhere", 1, SessionState::Running),
            info("s1", CWD, 2, SessionState::Idle),
            info("s2", "/somewhere/else", 3, SessionState::Exited),
        ]));
        assert_eq!(app.status_facts().session_id, Some("s1"));
        app
    }

    /// Moves the model's clock past the second during which a new
    /// approval's keys are ignored. (Its clock started at `Instant::now()`
    /// when it was made, so two seconds after now is past that.)
    fn past_guard(app: &mut App) {
        app.update(Action::Tick(Instant::now() + Duration::from_secs(2)));
    }

    /// Feeds `events` to session "s1", each with a seq greater than any
    /// used before.
    fn events(app: &mut App, events: Vec<AgentEvent>) {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        for event in events {
            app.update(Action::Event {
                session_id: "s1".into(),
                seq: SEQ.fetch_add(1, Ordering::Relaxed),
                event,
            });
        }
    }

    fn user(text: &str) -> AgentEvent {
        AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        }
    }

    fn assistant(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: false,
        }
    }

    fn request() -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "shell".into(),
            kind: ToolKind::Other,
            input: json!({"command": "echo hi", "timeout": 5}),
        }
    }

    fn numbered(count: usize) -> String {
        (1..=count)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn key(code: KeyCode) -> Action {
        Action::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(c: char) -> Action {
        Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    // ----- screen sweeps -----

    /// An app with a `/permissions` command, attached to "s1", drawing with `caps`.
    fn sweep_app(caps: crate::tui::glyphs::Caps) -> App {
        let mut app = attached_with_permissions(&["default", "acceptEdits", "plan"], "default");
        app.set_caps(caps);
        app
    }

    /// Every state a mockup shows, drawn on one app in turn by `draw`.
    fn every_state(app: &mut App, draw: &dyn Fn(&App, u16, u16) -> Screen) -> Vec<Screen> {
        let mut screens = Vec::new();
        app.update(Action::Resize(80, 24));
        screens.push(draw(app, 80, 24));
        type_text(app, "go");
        app.update(key(KeyCode::Enter));
        events(
            app,
            vec![
                user("go"),
                assistant("Running the tests, then **editing** `a.rs`."),
                AgentEvent::ToolCall {
                    id: "t1".into(),
                    name: "Bash".into(),
                    kind: ToolKind::Shell,
                    input: json!({"command": "cargo test"}),
                },
            ],
        );
        screens.push(draw(app, 80, 24));
        events(
            app,
            vec![AgentEvent::ToolCall {
                id: "t2".into(),
                name: "Edit".into(),
                kind: ToolKind::Edit,
                input: json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"}),
            }],
        );
        approval(app, "a1", "Bash", ToolKind::Shell, json!({"command": "ls"}));
        screens.push(draw(app, 80, 24));
        past_guard(app);
        app.update(key(KeyCode::Char('v')));
        screens.push(draw(app, 80, 24));
        app.update(key(KeyCode::Char('n')));
        type_text(app, "/");
        screens.push(draw(app, 80, 24));
        app.update(key(KeyCode::Backspace));
        type_text(app, "/permissions");
        app.update(key(KeyCode::Enter)); // the picker
        screens.push(draw(app, 80, 24));
        app.update(key(KeyCode::Esc));
        app.update(ctrl('s'));
        app.update(Action::Resize(100, 30));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::F(1)));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Esc));
        app.update(press(KeyCode::Up, KeyModifiers::CONTROL));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Esc));
        app.update(Action::Resize(213, 60));
        screens.push(draw(app, 213, 60));
        // Screens the mockups do not cover: the rest of the glyph users.
        app.update(Action::Resize(100, 30));
        events(
            app,
            vec![AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("opus".into()),
                backend_session_id: None,
            }],
        );
        let patch = "*** Begin Patch\n*** Update File: old.rs\n*** Move to: new.rs\n@@\n x\n-y\n+z\n*** End Patch";
        events(
            app,
            vec![AgentEvent::ToolCall {
                id: "t3".into(),
                name: "apply_patch".into(),
                kind: ToolKind::Edit,
                input: json!({"input": patch}),
            }],
        );
        screens.push(draw(app, 100, 30));
        approval(
            app,
            "a2",
            "apply_patch",
            ToolKind::Edit,
            json!({"input": patch}),
        );
        screens.push(draw(app, 100, 30));
        app.update(Action::Tick(app.now() + Duration::from_secs(2)));
        app.update(key(KeyCode::Char('v')));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Char('n')));
        // Bypass, and a message queued behind a turn.
        let mut running = info("s1", CWD, 2, SessionState::Running);
        running.mode = Some("bypassPermissions".into());
        running.queued = 1;
        app.update(Action::Sessions(vec![running]));
        type_text(app, "later");
        app.update(key(KeyCode::Enter));
        screens.push(draw(app, 100, 30));
        // A paste token, and a command that matches nothing.
        app.update(Action::Paste("x\n".repeat(30)));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Backspace));
        type_text(app, "/zz");
        screens.push(draw(app, 100, 30));
        for _ in 0..3 {
            app.update(key(KeyCode::Backspace));
        }
        // A plugin's picker.
        let picker = h7_protocol::ui::PanelSpec {
            id: h7_protocol::ui::panel_id("p", "pick", Some(1)),
            plugin: "p".into(),
            region: h7_protocol::ui::Region::Overlay,
            title: "Pick".into(),
            order: 0,
            width: Some(30),
            height: None,
            session: None,
            client: Some(1),
            events: vec![h7_protocol::ui::UiEventKind::Submit],
            widget: h7_protocol::ui::Widget::Picker {
                placeholder: String::new(),
                items: vec![h7_protocol::ui::ListItem {
                    id: "a1".into(),
                    text: vec![h7_protocol::ui::Span::plain("alpha")],
                    hint: vec![],
                }],
            },
        };
        app.update(Action::UiSnapshot(h7_protocol::ui::UiSnapshot {
            rev: 1,
            panels: vec![picker],
        }));
        screens.push(draw(app, 100, 30));
        app.update(key(KeyCode::Esc));
        // An exited session: Enter says so.
        events(app, vec![AgentEvent::SessionExited { code: Some(1) }]);
        type_text(app, "again");
        app.update(key(KeyCode::Enter));
        screens.push(draw(app, 100, 30));
        screens
    }

    fn draw_plain(app: &App, columns: u16, rows: u16) -> Screen {
        render(app, columns, rows)
    }

    fn draw_coloured(app: &App, columns: u16, rows: u16) -> Screen {
        render_with(app, columns, rows, &Theme::for_hour(12.0, false))
    }

    #[test]
    fn ascii_mode_draws_only_printable_ascii() {
        let caps = crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        };
        let mut app = sweep_app(caps);
        for s in every_state(&mut app, &draw_plain) {
            for row in &s.rows {
                assert!(
                    row.bytes().all(|b| (0x20..=0x7e).contains(&b)),
                    "{row:?} in:\n{}",
                    s.text()
                );
            }
        }
    }

    #[test]
    fn ascii_status_messages_with_no_session_or_no_server_are_ascii() {
        let ascii = crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        };
        let mut app = App::new(
            PathBuf::from(CWD),
            ["turns", "commands"].map(str::to_owned).to_vec(),
            None,
            Instant::now(),
        );
        app.update(Action::Commands {
            commands: vec![command("permissions", "choose", "h7")],
            keys: Vec::new(),
        });
        app.set_caps(ascii);
        app.update(Action::Resize(100, 30));
        type_text(&mut app, "/permissions plan");
        app.update(key(KeyCode::Enter));
        let screen = draw_plain(&app, 100, 30);
        assert!(
            screen.has("no session - start one first (ctrl+n)"),
            "{}",
            screen.text()
        );
        app.update(Action::Disconnected);
        let screen = draw_plain(&app, 100, 30);
        assert!(
            screen.has("server connection closed - press any key"),
            "{}",
            screen.text()
        );
        for row in &screen.rows {
            assert!(row.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{row:?}");
        }
    }

    #[test]
    fn ascii_mode_shows_agent_content_as_given() {
        let ascii = crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        };
        let mut app = attached();
        app.set_caps(ascii);
        app.update(Action::Resize(100, 30));
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "echo a\u{2192}b"}),
        );
        let screen = draw_plain(&app, 100, 30);
        assert!(screen.has("echo a\u{2192}b"), "{}", screen.text());
        assert!(!screen.has("a->b"), "{}", screen.text());
    }

    #[test]
    fn without_colour_no_cell_has_a_colour() {
        let mut app = sweep_app(Default::default());
        for s in every_state(&mut app, &draw_plain) {
            for cell in s.buffer.content() {
                assert_eq!(cell.fg, Color::Reset, "{}", s.text());
                assert_eq!(cell.bg, Color::Reset, "{}", s.text());
            }
        }
    }

    #[test]
    fn with_colour_no_cell_has_a_background() {
        let mut app = sweep_app(Default::default());
        let mut coloured = false;
        for s in every_state(&mut app, &draw_coloured) {
            assert!(
                s.buffer.content().iter().all(|c| c.bg == Color::Reset),
                "{}",
                s.text()
            );
            coloured |= s.buffer.content().iter().any(|c| c.fg != Color::Reset);
        }
        assert!(
            coloured,
            "the walk has text colours, or this test checks nothing"
        );
    }

    #[test]
    fn every_state_fits_and_ends_on_the_footer() {
        for ascii in [false, true] {
            let caps = crate::tui::glyphs::Caps {
                ascii,
                ..Default::default()
            };
            let mut app = sweep_app(caps);
            for s in every_state(&mut app, &draw_plain) {
                let columns = s.buffer.area.width as usize;
                assert!(s.rows.iter().all(|r| display_width(r) <= columns));
                // The footer starts with the state's dot, or `?` while a
                // request waits.
                let last = s.last().trim_start();
                let dot = last.chars().next().unwrap_or(' ');
                assert!(
                    ['\u{25cf}', '*', '?', '\u{25cc}', '.', '\u{25cb}', 'o'].contains(&dot),
                    "{last:?}"
                );
            }
            // The walk draws what it claims to.
            let screens = every_state(&mut sweep_app(caps), &draw_plain);
            assert!(screens[2].has("Permission needed"), "{}", screens[2].text());
            assert!(screens[3].has(" Bash "), "{}", screens[3].text());
            assert!(screens[5].has("Permissions"), "{}", screens[5].text());
            // The screens the mockups do not cover are on the walk too.
            let (sep, arrow, dash) = if ascii {
                ("|", "->", "-")
            } else {
                ("\u{b7}", "\u{2192}", "\u{2014}")
            };
            let moved = format!("old.rs {arrow} new.rs");
            assert!(
                screens[10].has(&format!("claude {sep} opus")),
                "{}",
                screens[10].text()
            );
            assert!(screens[10].has(&moved), "{}", screens[10].text());
            assert!(screens[11].has(&moved), "{}", screens[11].text());
            assert!(
                screens[13].has(&format!("bypass {dash} never asks")),
                "{}",
                screens[13].text()
            );
            assert!(
                screens[13].has(&format!("{sep} 1 queued")),
                "{}",
                screens[13].text()
            );
            assert!(
                screens[14].has(&format!("[paste 1 {sep} 30 lines]")),
                "{}",
                screens[14].text()
            );
            assert!(
                screens[15].has(&format!("no matching command {sep} enter sends")),
                "{}",
                screens[15].text()
            );
            assert!(
                screens[16].has(&format!("enter choose {sep} esc close")),
                "{}",
                screens[16].text()
            );
            assert!(
                screens[17].has(&format!("session has exited {dash} ctrl+n")),
                "{}",
                screens[17].text()
            );
        }
    }

    // ----- bottom stack -----

    /// Types `text`, its line breaks as Shift+Enter (a long paste becomes a
    /// token, which this does not want).
    fn type_lines(app: &mut App, text: &str) {
        for c in text.chars() {
            if c == '\n' {
                app.update(press(KeyCode::Enter, KeyModifiers::SHIFT));
            } else {
                app.update(key(KeyCode::Char(c)));
            }
        }
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            app.update(key(KeyCode::Char(c)));
        }
    }

    fn attached_in_mode(mode: &str) -> App {
        let mut app = app();
        let mut s1 = info("s1", CWD, 2, SessionState::Idle);
        s1.mode = Some(mode.into());
        app.update(Action::Sessions(vec![s1]));
        app
    }

    fn attached_with_segment(text: &str) -> App {
        let mut app = attached();
        app.update(Action::Status {
            session_id: "s1".into(),
            segments: vec![StatusSegment {
                plugin: "p".into(),
                text: text.into(),
            }],
        });
        app
    }

    #[test]
    fn idle_screen_has_rule_input_and_footer_hints() {
        let mut app = attached();
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[27].starts_with("────"), "rule: {:?}", s.rows[27]);
        assert!(s.rows[27].ends_with(" 2/3 sessions ──"), "{:?}", s.rows[27]);
        assert!(
            s.rows[28].starts_with(" › ask anything, or type / for commands"),
            "{:?}",
            s.rows[28]
        );
        assert!(
            s.last()
                .starts_with(" ● idle   claude · opus   permissions: ask first"),
            "{:?}",
            s.last()
        );
        assert!(
            s.last().ends_with("/ commands   ctrl+s sessions   f1 help"),
            "{:?}",
            s.last()
        );
        let coloured = render_with(&app, 100, 30, &Theme::for_hour(12.0, false));
        assert!(
            coloured
                .buffer
                .content()
                .iter()
                .all(|c| c.bg == Color::Reset),
            "one background"
        );
    }

    fn attached_with_permissions(modes: &[&str], current: &str) -> App {
        let mut permissions = command("permissions", "choose when the agent asks", "h7");
        permissions.args = vec![h7_protocol::plugin::ArgSpec {
            name: "mode".into(),
            kind: h7_protocol::plugin::ArgKind::Enum,
            description: "a mode of this agent".into(),
            values: modes.iter().map(|v| (*v).to_owned()).collect(),
            optional: true,
        }];
        let mut app = with_commands(vec![permissions]);
        let mut s1 = info("s1", CWD, 2, SessionState::Idle);
        s1.mode = Some(current.into());
        app.update(Action::Sessions(vec![s1]));
        app
    }

    #[test]
    fn the_picker_shows_labels_descriptions_names_current_and_bypass_in_red() {
        let mut app = attached_with_permissions(
            &[
                "default",
                "acceptEdits",
                "plan",
                "auto",
                "bypassPermissions",
            ],
            "default",
        );
        type_text(&mut app, "/permissions");
        app.update(key(KeyCode::Enter));
        app.update(Action::Resize(120, 30));
        let theme = Theme::for_hour(12.0, false);
        let s = render_with(&app, 120, 30, &theme);
        assert!(s.has("Permissions · claude"), "{}", s.text());
        let first = s.row_with("ask first");
        assert!(
            s.rows[first].contains("asks before every edit and command")
                && s.rows[first].contains("current"),
            "{}",
            s.rows[first]
        );
        assert!(
            s.rows[first].contains('›'),
            "the selection is on the current mode"
        );
        assert!(s.has("Claude decides when to ask") && s.has("acceptEdits"));
        assert!(
            s.has("switches at once, no confirmation · shift+tab cycles without opening this list")
        );
        let bypass = s.row_with("bypassPermissions");
        let at = s.rows[bypass].find("bypass").unwrap();
        let x = cells(display_width(&s.rows[bypass][..at]));
        assert_eq!(
            s.buffer[(x, bypass as u16)].fg,
            theme.fg(Tone::Err).fg.unwrap()
        );
        assert!(s.last().ends_with("↑↓ choose   enter switch   esc cancel"));
        assert!(s.buffer.content().iter().all(|c| c.bg == Color::Reset));
        // ASCII: the selection is `>`.
        let mut ascii = attached_with_permissions(&["default", "plan"], "default");
        ascii.set_caps(crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        });
        type_text(&mut ascii, "/permissions");
        ascii.update(key(KeyCode::Enter));
        let s = resized(&mut ascii, 100, 30);
        assert!(s.has("> ask first"), "{}", s.text());
        assert!(s.buffer.content().iter().all(|c| c.symbol().is_ascii()));
    }

    #[test]
    fn the_footer_always_shows_the_mode_and_bypass_in_the_error_colour() {
        let mut app = attached_in_mode("bypassPermissions");
        app.update(Action::Resize(100, 30));
        let theme = Theme::for_hour(12.0, false);
        let s = render_with(&app, 100, 30, &theme);
        let row = s.last();
        let at = row
            .find("permissions: bypass — never asks")
            .expect("mode shown");
        let x = cells(display_width(&row[..at])) + 14;
        let cell = &s.buffer[(x, 29)];
        assert_eq!(cell.fg, theme.fg(Tone::Err).fg.unwrap());
        assert!(cell.modifier.contains(Modifier::BOLD));
        assert!(
            resized(&mut app, 60, 24)
                .last()
                .contains("bypass — never asks"),
            "the label never drops"
        );
    }

    #[test]
    fn never_more_than_three_hints() {
        let mut app = attached();
        let mut seen = vec![("idle", app.hints())];
        type_text(&mut app, "hi");
        seen.push(("typing", app.hints()));
        app.update(key(KeyCode::Backspace));
        app.update(key(KeyCode::Backspace));
        app.update(ctrl('s'));
        seen.push(("switcher", app.hints()));
        app.update(key(KeyCode::Esc));
        app.update(key(KeyCode::F(1)));
        seen.push(("help", app.hints()));
        for (state, hints) in seen {
            assert!(hints.len() <= MAX_HINTS, "{state}: {hints:?}");
        }
    }

    #[test]
    fn hints_follow_the_state() {
        let mut app = attached();
        assert_eq!(
            app.hints()[0],
            Hint {
                key: "/",
                word: "commands"
            }
        );
        type_text(&mut app, "hi");
        assert_eq!(
            app.hints()[0],
            Hint {
                key: "enter",
                word: "send"
            }
        );
        app.update(key(KeyCode::Backspace));
        app.update(key(KeyCode::Backspace));
        app.update(Action::Sessions(vec![info(
            "s1",
            CWD,
            2,
            SessionState::Running,
        )]));
        assert_eq!(
            app.hints()[0],
            Hint {
                key: "esc",
                word: "stop"
            }
        );
        app.update(Action::Sessions(vec![info(
            "s1",
            CWD,
            2,
            SessionState::Idle,
        )]));
        app.update(ctrl('c'));
        assert!(app.quit_armed());
        assert_eq!(
            app.hints(),
            [Hint {
                key: "ctrl+c",
                word: "again to quit"
            }]
        );
    }

    #[test]
    fn only_an_exact_command_labels_the_rule() {
        let mut app = attached_with_commands(&[]);
        type_text(&mut app, "/hel");
        assert!(!resized(&mut app, 100, 30).rows[27].contains("command"));
        type_text(&mut app, "p");
        let rule = render(&app, 100, 30).rows[27].clone();
        assert!(rule.starts_with("── command ─"), "{rule:?}");
    }

    #[test]
    fn the_footer_drops_hints_then_segments_but_keeps_the_mode() {
        let mut app = attached_with_segment("notes:3");
        let wide = resized(&mut app, 100, 30);
        assert!(
            wide.last().contains("permissions: ask first   notes:3"),
            "{:?}",
            wide.last()
        );
        let medium = resized(&mut app, 80, 24);
        assert!(medium.last().contains("notes:3"), "{:?}", medium.last());
        assert!(
            !medium.last().contains("permissions:"),
            "{:?}",
            medium.last()
        );
        assert!(
            medium.last().ends_with("ctrl+s sessions"),
            "{:?}",
            medium.last()
        );
        let narrow = resized(&mut app, 50, 24);
        assert!(!narrow.last().contains("notes:3"), "{:?}", narrow.last());
        assert!(narrow.last().contains("ask first"));
        assert!(
            !narrow.last().contains("s1"),
            "the session id is not in the footer"
        );
    }

    #[test]
    fn a_message_replaces_the_hints_but_never_the_mode() {
        let mut app = attached();
        app.update(Action::Resize(100, 30));
        app.update(ctrl('w'));
        let s = render(&app, 100, 30);
        assert!(s.last().contains("ask first"), "{:?}", s.last());
        assert!(!s.last().contains("f1 help"), "{:?}", s.last());
    }

    // ----- transcript -----

    // ----- expanding, browsing, the sticky prompt -----

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Action {
        Action::Key(KeyEvent::new(code, modifiers))
    }

    /// A finished shell call that printed `count` numbered lines.
    fn long_shell_output(app: &mut App, count: usize) {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let id = format!("sh{}", IDS.fetch_add(1, Ordering::Relaxed));
        events(
            app,
            vec![
                AgentEvent::ToolCall {
                    id: id.clone(),
                    name: "Bash".into(),
                    kind: ToolKind::Shell,
                    input: json!({"command": "seq 30"}),
                },
                AgentEvent::ToolResult {
                    id,
                    output: json!(numbered(count)),
                    is_error: false,
                },
            ],
        );
    }

    /// A user message of turn `turn`, then `rows` one-row paragraphs of
    /// reply.
    fn user_turn_with_long_reply(app: &mut App, turn: u64, rows: usize) {
        let reply = (1..=rows)
            .map(|n| format!("reply {n}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        events(
            app,
            vec![
                AgentEvent::UserMessage {
                    text: "please refactor the parser".into(),
                    turn: Some(turn),
                },
                assistant(&reply),
            ],
        );
    }

    #[test]
    fn ctrl_o_expands_hidden_output_and_back() {
        let mut app = attached();
        long_shell_output(&mut app, 30);
        let s = resized(&mut app, 100, 40);
        assert!(s.has("⋯ 29 more lines"));
        app.update(ctrl('o'));
        let s = render(&app, 100, 40);
        assert!(s.has("line 1") && !s.has("29 more lines"));
        app.update(ctrl('o'));
        assert!(render(&app, 100, 40).has("29 more lines"));
    }

    #[test]
    fn expanding_widens_the_scroll_range_by_the_rows_it_shows() {
        let mut app = attached();
        long_shell_output(&mut app, 30);
        user_turn_with_long_reply(&mut app, 1, 10);
        resized(&mut app, 100, 14);
        let to_the_top = |app: &mut App| {
            for _ in 0..40 {
                app.update(key(KeyCode::PageUp));
            }
            app.scroll_offset()
        };
        let collapsed = to_the_top(&mut app);
        app.update(key(KeyCode::End));
        app.update(ctrl('o'));
        let expanded = to_the_top(&mut app);
        assert_eq!(expanded - collapsed, 29, "30 rows instead of 1");
        assert!(render(&app, 100, 14).has("H7"), "the card is reachable");
    }

    #[test]
    fn browse_mode_toggles_one_item() {
        let mut app = attached();
        long_shell_output(&mut app, 30);
        long_shell_output(&mut app, 30);
        app.update(press(KeyCode::Up, KeyModifiers::CONTROL)); // newest selected
        app.update(key(KeyCode::Enter));
        let s = resized(&mut app, 100, 60);
        assert_eq!(
            s.text().matches("29 more lines").count(),
            1,
            "only the newest opened"
        );
        let sel = s.row_with("›");
        assert!(
            s.rows[sel].starts_with("›"),
            "the browse cursor sits in column 0"
        );
        assert!(s.rows[sel].contains("Ran"));
        app.update(key(KeyCode::Esc));
        assert_eq!(*app.mode(), Mode::Normal);
        assert!(
            !render(&app, 100, 60).rows[..56]
                .iter()
                .any(|r| r.starts_with('›'))
        );
    }

    #[test]
    fn browse_moves_between_collapsible_items_and_typing_leaves() {
        let mut app = attached();
        long_shell_output(&mut app, 30);
        user_turn_with_long_reply(&mut app, 1, 2);
        long_shell_output(&mut app, 30);
        resized(&mut app, 100, 60);
        app.update(press(KeyCode::Up, KeyModifiers::CONTROL));
        assert!(
            matches!(app.mode(), Mode::Browse { item: 3 }),
            "{:?}",
            app.mode()
        );
        app.update(key(KeyCode::Up));
        assert!(
            matches!(app.mode(), Mode::Browse { item: 0 }),
            "{:?}",
            app.mode()
        );
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        assert!(
            matches!(app.mode(), Mode::Browse { item: 3 }),
            "stays on the newest"
        );
        app.update(key(KeyCode::Char('h')));
        assert_eq!(*app.mode(), Mode::Normal);
        assert_eq!(app.input_text(), "h");
    }

    #[test]
    fn the_prompt_of_the_turn_on_screen_sticks_to_the_top() {
        let mut app = attached();
        user_turn_with_long_reply(&mut app, 7, 80); // turn 7, 80 rows of reply
        app.update(Action::Resize(100, 30));
        app.update(key(KeyCode::PageUp));
        let s = render(&app, 100, 30);
        assert!(s.rows[0].starts_with(" ▎ "), "{:?}", s.rows[0]);
        assert!(s.rows[0].contains("turn 7 · pinned"));
        assert!(s.rows[1].is_empty(), "one blank row under it");
        assert!(s.rows[27].contains("lines below"));
        assert!(s.last().contains("end jump to latest"));
        // Back at the bottom the prompt is far above the view, still pinned.
        app.update(key(KeyCode::End));
        let s = render(&app, 100, 30);
        assert!(!s.has("pinned"), "not scrolled: nothing pinned");
    }

    #[test]
    fn a_long_pinned_prompt_gives_way_to_its_label() {
        let mut app = attached();
        events(
            &mut app,
            vec![AgentEvent::UserMessage {
                text: "word ".repeat(60),
                turn: Some(12),
            }],
        );
        events(&mut app, vec![assistant(&numbered(80))]);
        app.update(Action::Resize(60, 20));
        app.update(key(KeyCode::PageUp));
        let s = render(&app, 60, 20);
        assert!(s.rows[0].starts_with(" ▎ word"), "{:?}", s.rows[0]);
        assert!(s.rows[0].ends_with("turn 12 · pinned"), "{:?}", s.rows[0]);
        assert!(s.rows[0].contains('…'));
    }

    #[test]
    fn a_prompt_in_view_is_not_pinned() {
        let mut app = attached();
        user_turn_with_long_reply(&mut app, 2, 3);
        resized(&mut app, 100, 30);
        app.update(key(KeyCode::PageUp));
        assert!(!render(&app, 100, 30).has("pinned"));
    }

    #[test]
    fn alt_arrows_jump_between_prompts() {
        let mut app = attached();
        user_turn_with_long_reply(&mut app, 1, 40);
        user_turn_with_long_reply(&mut app, 2, 40);
        resized(&mut app, 100, 30);
        app.update(press(KeyCode::Up, KeyModifiers::ALT));
        let s = render(&app, 100, 30);
        assert!(s.rows[0].starts_with(" ▎ "), "{:?}", s.rows[0]);
        assert!(s.rows[0].contains("please refactor"));
        assert!(!s.has("pinned"), "it is the top row itself");
        app.update(press(KeyCode::Up, KeyModifiers::ALT));
        let s = render(&app, 100, 30);
        assert!(s.rows[0].contains("please refactor"));
        assert!(!s.has("pinned"));
        app.update(press(KeyCode::Down, KeyModifiers::ALT));
        app.update(press(KeyCode::Down, KeyModifiers::ALT));
        assert_eq!(app.scroll_offset(), 0, "past the last prompt: the bottom");
    }

    #[test]
    fn a_tool_call_shows_its_kind_and_a_notice_its_level() {
        let mut app = attached();
        events(
            &mut app,
            vec![
                AgentEvent::ToolCall {
                    id: "t1".into(),
                    name: "Read".into(),
                    kind: ToolKind::Read,
                    input: json!({"file_path": "src/main.rs"}),
                },
                AgentEvent::ToolCall {
                    id: "t2".into(),
                    name: "Frobnicate".into(),
                    kind: ToolKind::Other,
                    input: json!({"path": "x"}),
                },
                AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "plugin slow".into(),
                },
            ],
        );
        let screen = resized(&mut app, 80, 24);
        let at = screen.row_with("Reading src/main.rs");
        assert_eq!(
            [
                &screen.rows[at],
                &screen.rows[at + 1],
                &screen.rows[at + 2],
                &screen.rows[at + 3],
                &screen.rows[at + 4],
            ],
            [
                " ⠋ Reading src/main.rs",
                "",
                " ⠋ Frobnicate x",
                "",
                " ! plugin slow",
            ]
        );
    }

    #[test]
    fn the_transcript_shows_items_with_their_markers() {
        let mut app = attached();
        events(
            &mut app,
            vec![
                user("hello"),
                assistant("hi there"),
                AgentEvent::ToolCall {
                    id: "t1".into(),
                    name: "shell".into(),
                    kind: ToolKind::Other,
                    input: json!({"command": "ls -la"}),
                },
                AgentEvent::ToolCall {
                    id: "t2".into(),
                    name: "read".into(),
                    kind: ToolKind::Other,
                    input: json!({"file_path": "missing.txt"}),
                },
                AgentEvent::ToolResult {
                    id: "t2".into(),
                    output: json!("no such file\nsecond line"),
                    is_error: true,
                },
                AgentEvent::BackendError {
                    message: "backend fell over".into(),
                },
            ],
        );
        let screen = resized(&mut app, 80, 24);
        let at = screen.row_with("▎ hello");
        assert_eq!(
            screen.rows[at..at + 11],
            [
                " ▎ hello",
                "",
                " ◆ hi there",
                "",
                " ⠋ shell ls -la",
                "",
                " ✗ read missing.txt",
                "   ╰ second line",
                "",
                " ✗ backend fell over",
                "",
            ]
        );
    }

    #[test]
    fn the_transcript_wraps_to_the_width_the_model_counts_lines_at() {
        let mut app = attached();
        let prose = "the quick brown fox jumps over the lazy dog ".repeat(6);
        events(&mut app, vec![user(&prose), assistant(&prose)]);
        for columns in [40, 57, 80, 133] {
            let screen = resized(&mut app, columns, 24);
            let lines = transcript::wrap(app.transcript(), transcript_width(columns));
            assert!(lines.len() >= 4 && lines.len() < 22);
            // The card is above the first item; the rows from there on are the
            // wrapped items.
            let first = screen.row_with("▎ the quick");
            for (row, line) in screen.rows[first..].iter().zip(&lines) {
                let text = line.text();
                let drawn = if text.is_empty() {
                    text
                } else {
                    format!(" {text}")
                };
                assert_eq!(*row, drawn);
                assert!(display_width(row) <= usize::from(columns));
            }
        }
    }

    #[test]
    fn the_transcript_follows_the_bottom() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        let screen = resized(&mut app, 80, 24);
        let height = usize::from(app.transcript_height());
        assert_eq!(height, 21);
        assert_eq!(screen.rows[0], "   line 30");
        assert_eq!(screen.rows[height - 1], "   line 50");
        assert!(screen.rows[height].starts_with("──"), "the rule");
        assert!(screen.rows[height + 1].starts_with(" › "), "the input");

        events(&mut app, vec![assistant("the newest line")]);
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[height - 1], " ◆ the newest line");
        assert_eq!(screen.rows[height - 2], "");
    }

    #[test]
    fn the_transcript_honours_the_scroll_offset() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        app.update(Action::Resize(80, 24));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.scroll_offset(), 21);
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[0], "   line 9");
        assert_eq!(screen.rows[20], "   line 29");
        assert!(
            screen.rows[21].starts_with("── ↓ 21 lines below ─"),
            "{:?}",
            screen.rows[21]
        );

        app.update(key(KeyCode::PageUp));
        // The 50 lines and the 4 rows of the card above them.
        assert_eq!(app.scroll_offset(), 33);
        let screen = render(&app, 80, 24);
        assert!(screen.rows[0].starts_with(" ╭"), "the card");
        assert_eq!(screen.rows[3], "");
        assert_eq!(screen.rows[4], " ◆ line 1");
        assert_eq!(screen.rows[20], "   line 17");
    }

    #[test]
    fn a_scroll_offset_beyond_the_transcript_is_clamped() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        app.update(Action::Resize(80, 24));
        app.update(key(KeyCode::PageUp));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.scroll_offset(), 33);
        // A taller screen than the model was told of: 37 transcript rows, so
        // the furthest the card and 50 lines scroll is 17.
        let screen = render(&app, 80, 40);
        assert!(screen.rows[0].starts_with(" ╭"), "the card");
        assert_eq!(screen.rows[4], " ◆ line 1");
        assert_eq!(screen.rows[36], "   line 33");
        // And one that holds the whole transcript, a blank row above the rule.
        let screen = render(&app, 80, 60);
        assert!(screen.rows[2].starts_with(" ╭"), "the card");
        assert_eq!(screen.rows[6], " ◆ line 1");
        assert_eq!(screen.rows[55], "   line 50");
        assert_eq!(screen.rows[56], "");
    }

    // ----- input -----

    #[test]
    fn the_input_grows_from_one_to_eight_lines_and_then_scrolls() {
        for lines in 1..=8u16 {
            let mut app = attached();
            events(&mut app, vec![assistant(&numbered(50))]);
            type_lines(&mut app, &numbered(usize::from(lines)));
            let screen = resized(&mut app, 80, 24);
            let top = usize::from(24 - 1 - lines);
            assert_eq!(app.transcript_height(), 24 - 2 - lines);
            assert!(screen.rows[top - 1].starts_with("──"), "the rule");
            assert_eq!(screen.rows[top - 2], "   line 50");
            assert_eq!(screen.rows[top], " › line 1");
            for line in 1..usize::from(lines) {
                assert_eq!(screen.rows[top + line], format!("   line {}", line + 1));
            }
            assert!(screen.rows[23].starts_with(" ● idle"));
            // "line N" is six cells, after the three of the prompt.
            assert_eq!(screen.cursor, Position::new(9, 22));
        }

        let mut app = attached();
        type_lines(&mut app, &numbered(11));
        let screen = resized(&mut app, 80, 24);
        assert_eq!(app.transcript_height(), 14);
        assert_eq!(screen.rows[13], "");
        assert_eq!(screen.rows[15], " › line 4");
        assert_eq!(screen.rows[22], "   line 11");
        assert_eq!(screen.cursor, Position::new(10, 22));

        // Moving up scrolls the input back.
        for _ in 0..9 {
            app.update(key(KeyCode::Up));
        }
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[15], " › line 1");
        assert_eq!(screen.rows[22], "   line 8");
        assert_eq!(screen.cursor, Position::new(9, 16));
    }

    #[test]
    fn the_cursor_is_placed_after_wide_characters() {
        let mut app = attached();
        app.update(Action::Paste("你好a".into()));
        let screen = resized(&mut app, 80, 24);
        assert_eq!(screen.rows[22], " › 你好a");
        assert_eq!(screen.cursor, Position::new(8, 22));
        app.update(key(KeyCode::Left));
        app.update(key(KeyCode::Left));
        let screen = render(&app, 80, 24);
        assert_eq!(screen.cursor, Position::new(5, 22));
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(cursor_position(&app, area), Some(Position::new(5, 22)));
    }

    #[test]
    fn a_long_input_line_wraps_and_the_cursor_follows() {
        let mut app = attached();
        // 40 columns leave 37 for the text.
        app.update(Action::Paste("x".repeat(37)));
        let screen = resized(&mut app, 40, 12);
        assert_eq!(screen.rows[9], format!(" › {}", "x".repeat(37)));
        assert_eq!(screen.rows[10], "");
        assert_eq!(screen.cursor, Position::new(3, 10));

        app.update(Action::Paste("好好".into()));
        let screen = render(&app, 40, 12);
        assert_eq!(screen.rows[10], "   好好");
        assert_eq!(screen.cursor, Position::new(7, 10));
    }

    #[test]
    fn the_prompt_is_as_wide_as_the_model_says() {
        // The inset, the one-cell prompt glyph and a space.
        let app = attached();
        assert_eq!(
            1 + display_width(app.glyphs().prompt) + 1,
            usize::from(INPUT_PROMPT_WIDTH)
        );
    }

    #[test]
    fn the_cursor_is_hidden_outside_normal_mode() {
        let area = Rect::new(0, 0, 80, 24);
        let mut app = attached();
        assert!(cursor_position(&app, area).is_some());
        assert_eq!(cursor_position(&app, Rect::new(0, 0, 39, 24)), None);
        app.update(key(KeyCode::F(1)));
        assert_eq!(cursor_position(&app, area), None);
        app.update(key(KeyCode::Esc));
        app.update(ctrl('s'));
        assert_eq!(cursor_position(&app, area), None);
        app.update(key(KeyCode::Esc));
        events(&mut app, vec![request()]);
        assert_eq!(cursor_position(&app, area), None);
        past_guard(&mut app);
        app.update(key(KeyCode::Char('y')));
        assert!(cursor_position(&app, area).is_some());
        app.update(Action::Disconnected);
        assert_eq!(cursor_position(&app, area), None);
    }

    #[test]
    fn a_screen_too_short_for_the_input_keeps_the_cursor_row() {
        let mut app = attached();
        type_lines(&mut app, &numbered(9));
        // Eight input rows and the footer do not fit in eight rows.
        let screen = resized(&mut app, 40, 8);
        assert_eq!(screen.rows[0], " › line 3");
        assert_eq!(screen.rows[6], "   line 9");
        assert!(screen.rows[7].starts_with(" ● idle"));
        assert_eq!(screen.cursor, Position::new(9, 6));
    }

    #[test]
    fn queued_messages_show_above_the_rule() {
        let mut app = attached();
        type_text(&mut app, "first");
        app.update(key(KeyCode::Enter));
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        type_text(&mut app, "then bump the changelog");
        app.update(key(KeyCode::Enter));
        let s = resized(&mut app, 100, 30);
        assert!(
            s.rows[26].starts_with(" \u{21b3} queued \u{b7} then bump the changelog"),
            "{}",
            s.rows[26]
        );
    }

    #[test]
    fn more_than_two_queued_messages_end_in_a_count() {
        let mut app = attached();
        type_text(&mut app, "go");
        app.update(key(KeyCode::Enter));
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        for m in ["one", "two", "three", "four"] {
            type_text(&mut app, m);
            app.update(key(KeyCode::Enter));
        }
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[24].starts_with(" \u{21b3} queued \u{b7} one"));
        assert!(s.rows[25].starts_with(" \u{21b3} queued \u{b7} two"));
        assert!(s.rows[26].starts_with(" +2 more"), "{}", s.rows[26]);
    }

    #[test]
    fn the_rule_says_history_while_searching() {
        let mut app = attached();
        type_text(&mut app, "cargo test");
        app.update(key(KeyCode::Enter));
        app.update(ctrl('r'));
        type_text(&mut app, "car");
        let s = resized(&mut app, 100, 30);
        assert!(
            s.rows[27].contains("history \u{203a} car"),
            "{}",
            s.rows[27]
        );
    }

    // ----- footer -----

    #[test]
    fn the_footer_shows_state_agent_and_mode_and_the_rule_the_sessions() {
        let mut app = app();
        let mut active = info("a1b2c3", CWD, 2, SessionState::Running);
        active.queued = 2;
        app.update(Action::Sessions(vec![
            info("s0", "/elsewhere", 1, SessionState::Idle),
            active,
            info("s2", "/elsewhere", 3, SessionState::Idle),
        ]));
        let screen = resized(&mut app, 100, 24);
        assert!(
            screen
                .last()
                .starts_with(" ◌ working   claude · opus   permissions: ask first"),
            "{}",
            screen.last()
        );
        assert!(
            screen.last().ends_with("esc stop   ctrl+o show details"),
            "{}",
            screen.last()
        );
        assert!(
            screen.rows[21].ends_with(" 2/3 sessions · 2 queued ──"),
            "{}",
            screen.rows[21]
        );
        assert!(!screen.has("a1b2c3"), "no session id on screen");
    }

    #[test]
    fn the_footer_leaves_out_what_is_not_known() {
        let empty = app();
        let screen = render(&empty, 80, 24);
        assert!(
            screen.last().starts_with(" ○ no session"),
            "{}",
            screen.last()
        );
        assert!(!screen.rows[21].contains("sessions"), "{}", screen.rows[21]);
    }

    #[test]
    fn the_dot_takes_the_colour_of_the_state() {
        let theme = Theme::for_hour(12.0, false);
        let screen = render_with(&attached(), 80, 24, &theme);
        assert_eq!(screen.buffer[(1, 23)].symbol(), "●");
        assert_eq!(screen.buffer[(1, 23)].fg, theme.fg(Tone::Ok).fg.unwrap());
        assert_eq!(
            screen.buffer[(10, 23)].fg,
            theme.fg(Tone::Muted).fg.unwrap()
        );
    }

    #[test]
    fn a_status_message_replaces_the_hints_not_the_facts() {
        let mut app = attached();
        app.update(ctrl('c'));
        let message = app.status_message().unwrap().to_owned();
        let screen = resized(&mut app, 80, 24);
        assert!(screen.last().starts_with(" ● idle"), "{}", screen.last());
        assert!(screen.last().ends_with(&message), "{}", screen.last());

        // A message too long for what is left is cut; the mode stays.
        app.update(Action::Disconnected);
        let screen = resized(&mut app, 50, 24);
        assert!(screen.last().contains("ask first"), "{}", screen.last());
        assert!(screen.last().contains("server conn"), "{}", screen.last());
        assert!(screen.last().ends_with('…'), "{}", screen.last());
    }

    #[test]
    fn counts_are_shortened() {
        let cases = [
            (0, "0"),
            (999, "999"),
            (1_000, "1.0k"),
            (1_234, "1.2k"),
            (999_999, "999.9k"),
            (1_000_000, "1.0M"),
            (3_456_789_012, "3.4B"),
            (u64::MAX, "18446744.0T"),
        ];
        for (count, expected) in cases {
            assert_eq!(compact(count), expected);
        }
    }

    // ----- approval -----

    fn approval(app: &mut App, id: &str, tool: &str, kind: ToolKind, input: serde_json::Value) {
        events(
            app,
            vec![AgentEvent::ApprovalRequested {
                id: id.into(),
                tool: tool.into(),
                kind,
                input,
            }],
        );
    }

    fn app_now(app: &App) -> Instant {
        app.now()
    }

    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn the_card_asks_one_question_and_lists_its_keys() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "cargo test --workspace"}),
        );
        past_guard(&mut app);
        let s = resized(&mut app, 100, 30);
        let top = s.row_with("Permission needed");
        assert!(
            s.rows[top].starts_with(" ╭ Permission needed"),
            "{}",
            s.text()
        );
        assert!(s.rows[top + 2].contains("Allow Claude to run cargo test --workspace?"));
        let keys = s.row_with("y allow");
        assert!(s.rows[keys].contains("n deny") && s.rows[keys].contains("v show full input"));
        assert!(s.rows[keys].contains("enter never allows"));
        assert!(
            !s.has("Waiting for you"),
            "no pending row while the card is up"
        );
        assert!(
            app.hints().is_empty(),
            "the card lists the keys; the footer shows none"
        );
        assert!(s.rows[27].contains("waiting for you"), "{}", s.text());
    }

    #[test]
    fn during_the_guard_the_keys_are_dim_and_a_bar_fills() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        app.update(Action::Tick(app_now(&app) + Duration::from_millis(400)));
        let s = resized(&mut app, 100, 30);
        assert!(s.has("keys unlock ▰▰▱▱▱"), "{}", s.text());
        past_guard(&mut app);
        assert!(!render(&app, 100, 30).has("keys unlock"));
    }

    #[test]
    fn an_edit_approval_names_the_file_and_previews_its_diff() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Edit",
            ToolKind::Edit,
            json!({"file_path": "/work/project/a.rs", "old_string": "x = 1", "new_string": "x = 2"}),
        );
        let s = resized(&mut app, 100, 30);
        assert!(s.has("Allow Claude to edit a.rs?"), "{}", s.text());
        assert!(s.has("− x = 1") && s.has("+ x = 2"), "{}", s.text());
    }

    #[test]
    fn a_long_subject_moves_to_its_own_row() {
        let long = format!("cargo test {}", "--flag ".repeat(20));
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": long}),
        );
        let s = resized(&mut app, 80, 24);
        let q = s.row_with("Allow Claude to run this command?");
        assert!(s.rows[q + 1].contains("cargo test --flag"), "{}", s.text());
    }

    #[test]
    fn several_pending_say_which_one() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        approval(
            &mut app,
            "a2",
            "Bash",
            ToolKind::Shell,
            json!({"command": "pwd"}),
        );
        assert!(resized(&mut app, 100, 30).has("1 of 2"));
    }

    #[test]
    fn answered_approvals_leave_receipts() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        past_guard(&mut app);
        app.update(Action::Key(plain(KeyCode::Char('y'))));
        events(
            &mut app,
            vec![AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            }],
        );
        assert!(resized(&mut app, 100, 30).has("✓ You allowed running ls"));
        approval(
            &mut app,
            "a2",
            "Bash",
            ToolKind::Shell,
            json!({"command": "rm -rf target"}),
        );
        past_guard(&mut app);
        app.update(Action::Key(plain(KeyCode::Char('n'))));
        events(
            &mut app,
            vec![AgentEvent::ApprovalResolved {
                id: "a2".into(),
                approved: false,
            }],
        );
        assert!(render(&app, 100, 30).has("✗ You denied running rm -rf target"));
    }

    #[test]
    fn the_card_fits_80x24_and_the_input_stays_visible() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Edit",
            ToolKind::Edit,
            json!({"file_path": "a.rs", "old_string": "a\nb\nc\nd\ne\nf\ng\nh\ni", "new_string": "A\nB\nC\nD\nE\nF\nG\nH\nI"}),
        );
        let s = resized(&mut app, 80, 24);
        let top = s.row_with("Permission needed");
        assert!(
            24 - top <= 8 + 3,
            "card at most a third, then rule, input, footer"
        );
        assert!(s.rows[22].contains("›"), "{}", s.text());
        assert!(s.has("y allow"), "the keys stay on a clamped card");
    }

    #[test]
    fn a_plugin_approval_uses_the_same_card_with_its_own_keys() {
        use h7_protocol::plugin::{PermissionSet, PluginInfo, PluginState};
        let mut app = attached();
        app.update(Action::PluginApprovalNeeded(PluginInfo {
            name: "g".into(),
            state: PluginState::NeedsApproval,
            detail: None,
            commands: vec![],
            tools: vec![],
            status: false,
            permissions: Some(PermissionSet {
                exec: vec!["git".into()],
                ..PermissionSet::default()
            }),
        }));
        past_guard(&mut app);
        let s = resized(&mut app, 100, 30);
        assert!(s.has("Permission needed"), "{}", s.text());
        assert!(s.has("Allow plugin g these permissions?"));
        assert!(s.has("run git"));
        let keys = s.row_with("a approve");
        assert!(s.rows[keys].contains("d deny"));
        assert!(!s.rows[keys].contains("y allow"));
    }

    #[test]
    fn the_guard_shows_without_colour_even_in_a_narrow_card() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        app.update(Action::Tick(app_now(&app) + Duration::from_millis(400)));
        app.update(Action::Resize(50, 24));
        let s = render_with(
            &app,
            50,
            24,
            &Theme::new(12.0, super::super::theme::Variant::Dark, true),
        );
        assert!(s.has("keys unlock ▰▰▱▱▱"), "{}", s.text());
    }

    #[test]
    fn an_approval_left_open_when_the_session_exits_leaves_a_trace() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        events(&mut app, vec![AgentEvent::SessionExited { code: Some(1) }]);
        assert!(resized(&mut app, 100, 30).has("No answer to running ls"));
    }

    #[test]
    fn the_card_never_sets_a_background() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        for _ in 0..2 {
            let s = resized(&mut app, 100, 30);
            for y in 0..30 {
                for x in 0..100 {
                    assert_eq!(s.buffer[(x, y)].bg, Color::Reset, "{x},{y}");
                }
            }
            past_guard(&mut app);
        }
    }

    #[test]
    fn the_card_appears_only_while_one_is_pending() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        let screen = resized(&mut app, 80, 24);
        assert!(!screen.has("y allow") && !screen.has("Permission needed"));

        events(&mut app, vec![request()]);
        let screen = render(&app, 80, 24);
        // Eight rows of card: border, blank, question, summary, blank, keys,
        // blank, border; then the rule, the input and the footer.
        assert_eq!(app.transcript_height(), 13);
        assert!(screen.rows[13].starts_with(" ╭ Permission needed"));
        assert!(screen.rows[15].contains("Allow Claude to use shell?"));
        assert!(screen.rows[16].contains("echo hi"));
        assert!(
            screen.rows[18].contains("y allow") && screen.rows[18].contains("v show full input")
        );
        assert!(screen.rows[20].starts_with(" ╰─"));
        assert!(screen.rows[21].starts_with("─"), "the rule");
        assert!(screen.rows[22].starts_with(" › "));
        assert!(!screen.last().contains("help"), "no hints under a card");
        assert!(!screen.has("timeout"));
        assert!(
            !screen.has("Allow shell"),
            "no pending row in the transcript"
        );

        events(
            &mut app,
            vec![AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            }],
        );
        let screen = render(&app, 80, 24);
        assert!(!screen.has("y allow") && !screen.has("Permission needed"));
        assert_eq!(screen.rows[20], " ✓ You allowed using shell");
    }

    #[test]
    fn a_long_approval_summary_leaves_the_keys_on_screen() {
        let mut app = attached();
        events(
            &mut app,
            vec![AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "shell".into(),
                kind: ToolKind::Other,
                input: json!({"command": "cargo ".repeat(40)}),
            }],
        );
        // Guarded: the key words give way to the guard bar.
        let screen = resized(&mut app, 60, 24);
        let keys = screen.row_with("keys unlock");
        assert!(screen.rows[keys].contains("y  n  v"), "{}", screen.text());
        // Narrower still, the bar and the keys stay.
        let screen = resized(&mut app, 40, 24);
        let keys = screen.row_with("keys unlock");
        assert!(screen.rows[keys].contains("y  n  v"), "{}", screen.text());
        assert!(display_width(&screen.rows[keys]) <= 39);
    }

    #[test]
    fn unguarded_keys_keep_their_words_in_a_narrow_card() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "shell",
            ToolKind::Other,
            json!({"command": "cargo ".repeat(40)}),
        );
        past_guard(&mut app);
        let screen = resized(&mut app, 60, 24);
        let keys = screen.row_with("y allow");
        assert!(screen.rows[keys].contains("n deny"));
        assert!(screen.rows[keys].contains("v show full input"));
        assert_eq!(display_width(&screen.rows[keys]), 59, "inside the card");
        let screen = resized(&mut app, 40, 24);
        let keys = screen.row_with("y allow");
        assert!(screen.rows[keys].contains("n deny"), "{}", screen.text());
        assert!(display_width(&screen.rows[keys]) <= 39);
    }

    #[test]
    fn the_full_card_stays_when_the_details_box_would_not_fit() {
        let mut app = attached();
        approval(
            &mut app,
            "a1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "ls"}),
        );
        past_guard(&mut app);
        app.update(key(KeyCode::Char('v')));
        // A three-row input leaves two transcript rows even beside a
        // one-row card: no box, so the subject stays on screen.
        app.update(Action::Paste("a\nb\nc".into()));
        let screen = resized(&mut app, 40, 8);
        assert!(
            screen.has("Allow Claude to run ls?") && screen.has("y allow"),
            "{}",
            screen.text()
        );
    }

    #[test]
    fn v_shows_the_full_input_above_the_keys() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50)), request()]);
        past_guard(&mut app);
        app.update(key(KeyCode::Char('v')));
        let screen = resized(&mut app, 80, 24);
        // The card shrinks to its key row; a box of the four lines of JSON
        // ends right above it.
        assert!(
            screen.rows[14].starts_with("┌ shell ─"),
            "{}",
            screen.text()
        );
        let inside = |text: &str| format!("│ {} │", pad(text, 76, &crate::tui::glyphs::UNICODE));
        assert_eq!(screen.rows[15], inside("{"));
        assert_eq!(screen.rows[16], inside("  \"command\": \"echo hi\","));
        assert_eq!(screen.rows[17], inside("  \"timeout\": 5"));
        assert_eq!(screen.rows[18], inside("}"));
        assert!(screen.rows[19].starts_with("└ v closes ─"));
        assert!(
            screen.rows[20].contains("y allow") && screen.rows[20].contains("v hide full input")
        );
        assert_eq!(screen.rows[13], "   line 44");

        app.update(key(KeyCode::Char('v')));
        let screen = render(&app, 80, 24);
        assert!(!screen.has("timeout"));
        assert!(screen.has("v show full input") && screen.has("Permission needed"));
    }

    #[test]
    fn a_full_input_taller_than_the_transcript_is_cut() {
        let mut app = attached();
        let input: serde_json::Map<String, serde_json::Value> =
            (0..30).map(|n| (format!("key{n:02}"), json!(n))).collect();
        events(
            &mut app,
            vec![AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "shell".into(),
                kind: ToolKind::Other,
                input: input.into(),
            }],
        );
        past_guard(&mut app);
        app.update(key(KeyCode::Char('v')));
        let screen = resized(&mut app, 40, 8);
        // Four transcript rows: the borders and two rows inside; the card
        // is its key row alone.
        assert!(screen.rows[0].starts_with("┌ shell ─"));
        let inside = |text: &str| format!("│ {} │", pad(text, 36, &crate::tui::glyphs::UNICODE));
        assert_eq!(screen.rows[1], inside("{"));
        assert_eq!(screen.rows[2], inside("…"));
        assert!(screen.rows[3].starts_with("└ v closes ─"));
        assert!(screen.rows[4].contains("y allow"), "{}", screen.text());
    }

    // ----- overlays -----

    fn attached_with(sessions: Vec<SessionInfo>) -> App {
        let mut app = app();
        app.update(Action::Sessions(sessions));
        app
    }

    fn info_with_pending(id: &str, cwd: &str, pending: u32) -> SessionInfo {
        let mut session = info(id, cwd, 9, SessionState::Idle);
        session.pending_approvals = pending;
        session
    }

    #[test]
    fn switcher_rows_have_swatch_state_id_backend_cwd_and_state() {
        let mut app = attached();
        app.update(ctrl('s'));
        let s = resized(&mut app, 100, 30);
        assert!(s.has("Sessions · 3"), "{}", s.text());
        // (The preview header, on the filter row, also names the id.)
        let row = s.row_with("▎ ● s1");
        assert!(
            s.rows[row].contains("▎ ● s1")
                && s.rows[row].contains("claude · opus")
                && s.rows[row].contains("idle"),
            "{}",
            s.rows[row]
        );
        assert!(s.has("▎ ○ s2") && s.has("exited"), "{}", s.text());
        assert!(
            s.last().ends_with("↑↓ choose   / filter   esc back"),
            "{}",
            s.last()
        );
        assert!(s.has("enter open   n new   x close"));
    }

    #[test]
    fn a_session_waiting_for_approval_says_needs_you() {
        let mut app = attached_with(vec![info_with_pending("s9", "/x", 1)]);
        app.update(ctrl('s'));
        let s = resized(&mut app, 100, 30);
        assert!(
            s.has("▎ ? s9") && s.has("needs you") && s.has("1 needs you"),
            "{}",
            s.text()
        );
    }

    #[test]
    fn slash_filters_and_single_keys_still_work() {
        let mut app = attached();
        app.update(ctrl('s'));
        assert!(resized(&mut app, 100, 30).has("/ type to filter"));
        app.update(key(KeyCode::Char('/')));
        type_text(&mut app, "else");
        let s = resized(&mut app, 100, 30);
        assert!(
            s.has("s0") && s.has("s2") && !s.has("▎ ● s1") && s.has("/ else▍"),
            "{}",
            s.text()
        );
        app.update(key(KeyCode::Esc)); // clears the filter
        app.update(key(KeyCode::Char('j')));
        assert!(matches!(
            app.mode(),
            Mode::Switcher {
                selected: 1,
                filter: None
            }
        ));
    }

    #[test]
    fn the_preview_pane_shows_only_from_100_columns() {
        let mut app = attached();
        app.update(ctrl('s'));
        let wide = resized(&mut app, 100, 30);
        assert!(wide.has("last lines") && wide.has("open to load"));
        assert!(!resized(&mut app, 99, 30).has("last lines"));
    }

    #[test]
    fn the_preview_shows_the_last_rows_and_the_usage_of_a_loaded_session() {
        let mut app = attached();
        events(
            &mut app,
            vec![
                assistant("the answer is forty-two"),
                AgentEvent::Usage {
                    input_tokens: 1200,
                    output_tokens: 300,
                    cost_usd: Some(0.5),
                },
            ],
        );
        app.update(ctrl('s'));
        let s = resized(&mut app, 120, 30);
        assert!(s.has("forty-two") && !s.has("open to load"), "{}", s.text());
        assert!(s.has("1.5k tokens · $0.50"), "{}", s.text());
    }

    #[test]
    fn the_switcher_in_ascii_has_only_ascii_cells() {
        let mut app = attached();
        app.set_caps(crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        });
        app.update(ctrl('s'));
        let s = resized(&mut app, 100, 30);
        assert!(s.has("Sessions | 3") && s.has("> | * s1"), "{}", s.text());
        assert!(s.buffer.content().iter().all(|c| c.symbol().is_ascii()));
    }

    #[test]
    fn help_is_two_columns_where_they_fit_whole_with_keys_in_accent_bold() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        let theme = Theme::for_hour(12.0, false);
        app.update(Action::Resize(213, 60));
        let s = render_with(&app, 213, 60, &theme);
        assert!(!s.text().contains('…'), "{}", s.text());
        let row = s.row_with("Transcript");
        assert!(s.rows[row].contains("Input"), "{}", s.rows[row]);
        let accent = theme.fg(Tone::Accent).fg.unwrap();
        for key in ["enter", "pageup, pagedown, wheel"] {
            let y = cells(s.row_with(key));
            let x = cells(s.rows[usize::from(y)].find(key).unwrap());
            // Rows are plain ASCII up to the key, so byte and cell agree.
            let cell = &s.buffer[(x, y)];
            assert_eq!(cell.fg, accent, "{key}");
            assert!(cell.modifier.contains(Modifier::BOLD), "{key}");
        }
        // The descriptions are plain text.
        let y = cells(s.row_with("new line"));
        let x = cells(s.rows[usize::from(y)].find("new line").unwrap());
        assert_ne!(s.buffer[(x, y)].fg, accent);
    }

    #[test]
    fn help_at_100_columns_is_one_column_and_cuts_nothing() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        let s = resized(&mut app, 100, 44);
        assert!(!s.text().contains('…'), "{}", s.text());
        assert!(!s.rows[s.row_with("Transcript")].contains("Input"));
        for group in [
            "Input",
            "Transcript",
            "Sessions",
            "Approval",
            "Browse",
            "Panels",
        ] {
            assert!(s.has(group), "{group}");
        }
    }

    #[test]
    fn help_highlights_wide_character_keys_exactly() {
        let command = CommandInfo {
            name: "好x".into(),
            description: "wide".into(),
            plugin: "p".into(),
            args: vec![],
        };
        let binding = KeyBinding {
            key: "ctrl+好".into(),
            command: "好x".into(),
            args: String::new(),
            plugin: "p".into(),
        };
        let glyphs = &super::super::glyphs::UNICODE;
        for width in [80, 190] {
            let lines = help_layout(
                width,
                80,
                glyphs,
                std::slice::from_ref(&command),
                std::slice::from_ref(&binding),
            );
            let mut found = Vec::new();
            for line in &lines {
                for (a, b) in &line.keys {
                    found.push(slice_cells(&line.text, *a, *b).trim_end().to_owned());
                }
            }
            assert!(found.contains(&"ctrl+好".to_owned()), "{width}: {found:?}");
            assert!(found.contains(&"/好x".to_owned()), "{width}: {found:?}");
            assert!(found.iter().all(|k| !k.contains("  ")), "{found:?}");
        }
    }

    #[test]
    fn help_spells_up_down_with_the_glyph_set() {
        let ascii = &super::super::glyphs::ASCII;
        let lines = help_layout(86, 80, ascii, &[], &[]);
        assert!(lines.iter().any(|l| l.text.contains("up/down, ctrl+r")));
        assert!(lines.iter().all(|l| !l.text.contains('↑')));
        let lines = help_layout(86, 80, &super::super::glyphs::UNICODE, &[], &[]);
        assert!(lines.iter().any(|l| l.text.contains("↑↓, ctrl+r")));
    }

    #[test]
    fn help_fits_80x24_and_lists_every_group() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        let s = resized(&mut app, 80, 24);
        for group in ["Input", "Transcript", "Sessions", "Approval", "Browse"] {
            assert!(s.has(group), "{group} in:\n{}", s.text());
        }
    }

    #[test]
    fn the_switcher_shows_a_session_role() {
        let mut app = app();
        let mut reviewer = info("s1", CWD, 2, SessionState::Idle);
        reviewer.labels.insert(ROLE_LABEL.into(), "reviewer".into());
        let mut long = info("s2", "/somewhere/else", 3, SessionState::Running);
        long.labels
            .insert(ROLE_LABEL.into(), "a-role-name-longer-than-sixteen".into());
        app.update(Action::Sessions(vec![
            info("s0", "/elsewhere", 1, SessionState::Running),
            reviewer,
            long,
        ]));
        app.update(Action::Resize(120, 24));
        app.update(ctrl('s'));
        let screen = render(&app, 120, 24);
        let first = screen.row_with("s0");
        let row = |n: usize| screen.rows[first + n].clone();
        assert!(row(0).contains("claude · opus ") && row(0).contains("/elsewhere"));
        assert!(row(0).contains("running"), "{}", row(0));
        assert!(
            row(1).contains("claude · opus · reviewer  /work/project"),
            "{}",
            row(1)
        );
        // The role is cut with the rest of the identity, so a long role
        // cannot push the cwd out.
        assert!(
            row(2).contains("claude · opus · a-role-…  /somewhere/else"),
            "{}",
            row(2)
        );
    }

    #[test]
    fn the_switcher_lists_sessions_with_state_and_cwd() {
        let mut app = attached();
        app.update(ctrl('s'));
        let Mode::Switcher { selected, .. } = *app.mode() else {
            panic!("not in the switcher");
        };
        let theme = Theme::for_hour(12.0, false);
        app.update(Action::Resize(80, 24));
        let screen = render_with(&app, 80, 24, &theme);
        assert!(screen.has("╭ Sessions · 3 ─"));
        assert!(screen.has("enter open   n new   x close"));
        let first = screen.row_with("▎ ⠋ s0");
        assert!(screen.rows[first].contains("claude · opus  /elsewhere"));
        assert!(screen.rows[first + 1].contains("claude · opus  /work/project"));
        assert!(screen.rows[first + 2].contains("claude · opus  /somewhere/else"));
        // The selected row has the accent `›` and is bold, with no fill.
        let row = first + selected;
        assert!(screen.rows[row].contains('›'));
        assert_eq!(screen.text().matches('›').count(), 2, "one is the input's");
        let y = cells(row);
        let x = (0..80)
            .find(|x| screen.buffer[(*x, y)].symbol() == "›")
            .unwrap();
        let accent = theme.fg(Tone::Accent).fg.unwrap();
        assert_eq!(screen.buffer[(x, y)].fg, accent);
        assert!(screen.buffer[(x, y)].modifier.contains(Modifier::BOLD));
        assert_eq!(screen.buffer[(x, y)].bg, Color::Reset);
        assert!(screen.buffer[(x + 4, y)].modifier.contains(Modifier::BOLD));
        assert!(
            !screen.buffer[(x + 4, y - 1)]
                .modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            !screen.buffer[(x + 4, y + 1)]
                .modifier
                .contains(Modifier::BOLD)
        );
        // The identity bar is the session's own colour.
        let bar = |y: u16| screen.buffer[(x + 2, y)].fg;
        assert_eq!(bar(y), theme.swatch("s1").fg.unwrap());
        assert_eq!(bar(y - 1), theme.swatch("s0").fg.unwrap());

        app.update(key(KeyCode::Down));
        let screen = render(&app, 80, 24);
        assert!(screen.rows[first + selected + 1].contains('›'));
        assert_eq!(screen.text().matches('›').count(), 2);
    }

    #[test]
    fn an_overlay_does_not_cut_a_wide_character_in_half() {
        let mut app = attached();
        events(&mut app, vec![assistant(&"好".repeat(40 * 30))]);
        let before = resized(&mut app, 80, 24);
        assert_eq!(before.buffer[(3, 10)].symbol(), "好");
        app.update(ctrl('s'));
        let screen = render(&app, 80, 24);
        let top = cells(screen.row_with("╭ Sessions ·"));
        // The card starts in the third column; the cleared margin takes the
        // column before it, with whatever wide character it cut.
        assert_eq!(screen.buffer[(2, top)].symbol(), "╭");
        for y in top - 1..top + 8 {
            assert_eq!(screen.buffer[(0, y)].symbol(), " ", "row {y}");
            assert_eq!(screen.buffer[(1, y)].symbol(), " ", "row {y}");
        }
        assert_eq!(screen.buffer[(3, top - 2)].symbol(), "好");
        assert_eq!(screen.buffer[(3, top + 8)].symbol(), "好");
    }

    #[test]
    fn the_switcher_keeps_the_selection_in_view() {
        let mut app = app();
        let sessions = (0..30)
            .map(|n| info(&format!("id{n:02}"), CWD, n, SessionState::Idle))
            .collect();
        app.update(Action::Sessions(sessions));
        app.update(ctrl('s'));
        for _ in 0..40 {
            app.update(key(KeyCode::Down));
        }
        let Mode::Switcher { selected, .. } = *app.mode() else {
            panic!("not in the switcher");
        };
        for (columns, rows) in [(80, 24), (40, 8)] {
            let screen = resized(&mut app, columns, rows);
            let row = screen.row_with("› ▎");
            assert!(screen.rows[row].contains(&format!("id{selected:02}")));
            assert!(screen.has("Sessions"));
        }
    }

    #[test]
    fn the_switcher_says_when_there_are_no_sessions() {
        let mut app = app();
        app.update(ctrl('s'));
        assert!(matches!(app.mode(), Mode::Switcher { .. }));
        let screen = resized(&mut app, 40, 8);
        assert!(screen.has("╭ Sessions · 0 ─"));
        assert!(screen.has("│   no sessions"));
    }

    #[test]
    fn control_characters_in_session_strings_never_reach_the_screen() {
        let mut app = app();
        let mut evil = info("s\u{1b}[2J1", CWD, 2, SessionState::Idle);
        evil.backend = "cl\u{7}aude\nx".into();
        evil.model = Some("op\u{9b}us\r".into());
        evil.cwd = PathBuf::from("/work/project");
        let mut other = info("s2", "/tmp/\u{1b}]0;title\u{7}/x\ny", 1, SessionState::Idle);
        other.backend = "\u{0}".into();
        app.update(Action::Sessions(vec![evil, other]));
        assert!(app.active_session().is_some());

        let clean = |screen: &Screen| {
            for y in 0..24 {
                for x in 0..80 {
                    let symbol = screen.buffer[(x, y)].symbol();
                    assert!(!symbol.contains(char::is_control), "{symbol:?} at {x},{y}");
                }
            }
        };
        let screen = resized(&mut app, 80, 24);
        clean(&screen);
        assert!(
            screen
                .last()
                .starts_with(" ● idle   cl\u{fffd}aude x · op\u{fffd}us"),
            "{}",
            screen.last()
        );

        app.update(ctrl('s'));
        let screen = render(&app, 80, 24);
        clean(&screen);
        assert!(screen.has("/tmp/\u{fffd}]0;title\u{fffd}/x y"));
        assert!(screen.has("s\u{fffd}[2J1"));
    }

    #[test]
    fn help_lists_every_key_at_80_by_30() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        assert_eq!(*app.mode(), Mode::Help);
        let screen = resized(&mut app, 80, 30);
        assert!(screen.has("┌ Keys ─"));
        assert!(screen.has("any key closes"));
        for (title, rows) in keys::HELP {
            assert!(screen.has(title), "no {title:?} in:\n{}", screen.text());
            for (keys, _) in *rows {
                // Sections side by side truncate a long key list (with `…`).
                let probe: String = keys.chars().take(16).collect();
                assert!(screen.has(&probe), "no {keys:?} in:\n{}", screen.text());
            }
        }
        assert!(screen.has(&format!("│ Input{}│", " ".repeat(72))));
        assert!(screen.has(&format!(
            "  {}  send (starts a",
            pad("enter", 30, &crate::tui::glyphs::UNICODE)
        )));
        // Nothing is left out.
        assert!(!screen.has("│ … "), "{}", screen.text());
        // The footer is still there under the overlay.
        assert!(screen.last().starts_with(" ● idle"), "{}", screen.last());
    }

    #[test]
    fn help_is_one_column_where_that_fits() {
        let lines = help_lines(86, 60, &[], &[]);
        // The sections, their titles, the blank lines between them and the
        // Commands section (its title; no command is listed).
        let rows: usize = keys::HELP.iter().map(|(_, rows)| rows.len() + 1).sum();
        assert_eq!(lines.len(), rows + keys::HELP.len() + 1);
        for (_, section) in keys::HELP {
            for (keys, what) in *section {
                let found = lines
                    .iter()
                    .any(|(_, line)| line.contains(keys) && line.ends_with(what));
                assert!(found, "{keys}: {what}");
            }
        }
        let titles: Vec<&str> = lines
            .iter()
            .filter(|(title, _)| *title)
            .map(|(_, line)| line.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "Input",
                "Transcript",
                "Sessions",
                "Approval",
                "Browse",
                "Panels",
                "Commands"
            ]
        );
    }

    #[test]
    fn help_at_40_by_8_shows_what_fits() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        let screen = resized(&mut app, 40, 8);
        assert!(screen.rows[0].starts_with("┌ Keys ─"));
        let inside = |text: &str| format!("│ {} │", pad(text, 36, &crate::tui::glyphs::UNICODE));
        assert_eq!(screen.rows[1], inside("Input"));
        assert!(screen.rows[2].starts_with("│   enter"));
        assert_eq!(screen.rows[6], inside("…"));
        assert!(screen.rows[7].starts_with("└ any key closes ─"));
        for row in &screen.rows {
            assert_eq!(display_width(row), 40);
        }
    }

    #[test]
    fn a_terminal_below_40_by_8_shows_only_that_it_is_too_small() {
        let mut fixtures = vec![attached(), app()];
        let mut help = attached();
        help.update(key(KeyCode::F(1)));
        fixtures.push(help);
        let mut switcher = attached();
        switcher.update(ctrl('s'));
        fixtures.push(switcher);

        for app in &mut fixtures {
            for (columns, rows) in [(39, 8), (40, 7), (39, 24), (200, 7)] {
                let screen = resized(app, columns, rows);
                assert_eq!(screen.rows[0], TOO_SMALL);
                assert!(screen.rows[1..].iter().all(String::is_empty));
            }
            let screen = resized(app, 40, 8);
            assert!(!screen.has(TOO_SMALL));
        }
        assert!(
            resized(&mut fixtures[0], 40, 8)
                .last()
                .contains("ask first")
        );
        assert_eq!(resized(&mut fixtures[0], 7, 1).rows, ["termina"]);
    }

    // ----- session card and first-run screen -----

    #[test]
    fn a_short_transcript_starts_with_the_card_and_sits_against_the_rule() {
        let mut app = attached();
        let s = resized(&mut app, 100, 30);
        let top = s.row_with("H7  ");
        assert!(s.rows[top - 1].starts_with(" ╭") && s.rows[top + 1].starts_with(" ╰"));
        assert!(s.rows[top].contains("claude"), "{}", s.rows[top]);
        assert!(s.rows[top].contains("/work/project"), "{}", s.rows[top]);
        assert_eq!(
            top + 1,
            25,
            "the card's last row is right above the blank row over the rule"
        );
    }

    #[test]
    fn the_card_is_one_box_of_equal_rows_and_at_most_64_columns() {
        let mut app = attached();
        app.update(Action::Event {
            session_id: "s1".into(),
            seq: 1,
            event: AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("opus".into()),
                backend_session_id: None,
            },
        });
        let s = resized(&mut app, 100, 30);
        let top = s.row_with("H7  ");
        assert!(s.rows[top].contains("claude · opus"), "{}", s.rows[top]);
        let widths: Vec<usize> = s.rows[top - 1..=top + 1]
            .iter()
            .map(|r| display_width(r))
            .collect();
        assert_eq!(widths, [65, 65, 65], "64 and the inset");
        assert!(s.rows[top].ends_with(" │") && s.rows[top - 1].ends_with('╮'));
        // At 80 columns it is as wide as the transcript allows.
        let s = resized(&mut app, 80, 24);
        let top = s.row_with("H7  ");
        assert_eq!(display_width(&s.rows[top]), 65);
    }

    #[test]
    fn the_card_scrolls_away_with_the_transcript() {
        let mut app = attached();
        events(
            &mut app,
            (0..30).map(|n| assistant(&format!("line {n}"))).collect(),
        );
        let s = resized(&mut app, 100, 30);
        assert!(!s.has("H7  "));
        app.update(Action::Key(KeyEvent::new(
            KeyCode::End,
            KeyModifiers::CONTROL,
        )));
        app.update(Action::Key(KeyEvent::new(
            KeyCode::PageUp,
            KeyModifiers::NONE,
        )));
        for _ in 0..10 {
            app.update(Action::Key(KeyEvent::new(
                KeyCode::PageUp,
                KeyModifiers::NONE,
            )));
        }
        let s = render(&app, 100, 30);
        assert!(s.has("H7  "), "{}", s.text());
    }

    #[test]
    fn with_no_session_the_card_is_centred_with_three_starter_hints() {
        let mut a = app();
        let s = resized(&mut a, 80, 24);
        assert!(s.has("Type a message below to start a session in"));
        assert!(s.has("Three things to try"));
        for hint in [
            "explain how this repository is organised",
            "/model, /permissions, /help",
            "every key",
        ] {
            assert!(s.has(hint), "{hint}");
        }
        // Centred: the same room on both sides of the widest row.
        let widest = s.rows.iter().map(|r| display_width(r)).max().unwrap();
        let hint = &s.rows[s.row_with("explain how")];
        let left = hint.len() - hint.trim_start().len();
        assert!(left > 0 && widest <= 80, "{left} {widest}");
        // Vertically too: blank rows above and below the card.
        assert!(s.rows[0].is_empty() && s.rows[1].is_empty());
    }

    #[test]
    fn first_run_says_the_agent_and_permissions_and_ascii_keys() {
        let a = app();
        let rows = first_run_card("0.5.0", &a.status_facts(), "~/p", &ASCII);
        let text: Vec<String> = rows.iter().map(rows::Row::text).collect();
        assert!(
            text.iter().any(|t| t.contains("permissions: ask first")),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|t| t.contains("> ") && t.contains("just ask"))
        );
        assert!(text.iter().all(|t| t.is_ascii()), "{text:?}");
    }

    #[test]
    fn a_session_with_an_empty_transcript_shows_no_hint() {
        let mut app = attached();
        let screen = resized(&mut app, 80, 24);
        assert!(!screen.has("Type a message"));
    }

    // ----- any size -----

    /// States that exercise every region and overlay.
    fn fixtures() -> Vec<App> {
        let mut busy = attached();
        events(
            &mut busy,
            vec![
                user("你好, please run the tests 👍🏽 e\u{301}"),
                assistant(&format!("{}\n```\n{}\n```", numbered(40), "x".repeat(300))),
                AgentEvent::ToolCall {
                    id: "t1".into(),
                    name: "shell".into(),
                    kind: ToolKind::Other,
                    input: json!({"command": "cargo test ".repeat(30)}),
                },
                AgentEvent::ToolResult {
                    id: "t1".into(),
                    output: json!("failed: 好好好"),
                    is_error: true,
                },
                AgentEvent::Usage {
                    input_tokens: u64::MAX,
                    output_tokens: 12_345,
                    cost_usd: Some(1234.5),
                },
                AgentEvent::SessionExited { code: Some(1) },
            ],
        );
        busy.update(Action::Paste(format!(
            "{}\n好{}",
            numbered(12),
            "好".repeat(120)
        )));

        let mut scrolled = busy.clone();
        for _ in 0..3 {
            scrolled.update(key(KeyCode::PageUp));
        }

        let mut approval = attached();
        events(&mut approval, vec![assistant(&numbered(30)), request()]);
        let mut details = approval.clone();
        details.update(key(KeyCode::Char('v')));

        let mut switcher = busy.clone();
        switcher.update(ctrl('s'));
        switcher.update(key(KeyCode::Down));

        let mut crowded = app();
        let sessions = (0..70)
            .map(|n| {
                let cwd = format!("/work/{}", "深い/".repeat(n));
                info(&format!("session-{n}"), &cwd, n as u64, SessionState::Idle)
            })
            .collect();
        crowded.update(Action::Sessions(sessions));
        crowded.update(ctrl('s'));
        for _ in 0..65 {
            crowded.update(key(KeyCode::Down));
        }

        let mut help = busy.clone();
        help.update(key(KeyCode::F(1)));

        let mut closing = attached();
        closing.update(ctrl('w'));

        let mut gone = busy.clone();
        gone.update(Action::Disconnected);

        vec![
            app(),
            attached(),
            busy,
            scrolled,
            approval,
            details,
            switcher,
            crowded,
            help,
            closing,
            gone,
        ]
    }

    #[test]
    fn drawing_never_panics_at_any_size() {
        let fixtures = fixtures();
        assert!(matches!(fixtures[4].mode(), Mode::Approval { .. }));
        assert!(matches!(fixtures[7].mode(), Mode::Switcher { .. }));
        assert_eq!(*fixtures[8].mode(), Mode::Help);
        assert!(fixtures[9].confirming_close());

        // A fixed-seed linear congruential generator: the same 200 sizes
        // every run.
        let mut seed: u64 = 0x4837_2026;
        let mut next = |below: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            u16::try_from((seed >> 33) % below).unwrap() + 1
        };
        let mut sizes = vec![
            (1, 1),
            (200, 60),
            (40, 8),
            (39, 8),
            (40, 7),
            (1, 60),
            (200, 1),
        ];
        while sizes.len() < 200 {
            sizes.push((next(200), next(60)));
        }

        let themes = [Theme::for_hour(12.0, true), Theme::for_hour(21.5, false)];
        for (&(columns, rows), theme) in sizes.iter().zip(themes.iter().cycle()) {
            for fixture in &fixtures {
                // Once with the model still at its own size, once resized.
                let screen = render_with(fixture, columns, rows, theme);
                assert_eq!(screen.rows.len(), usize::from(rows));
                let mut app = fixture.clone();
                app.update(Action::Resize(columns, rows));
                let screen = render_with(&app, columns, rows, theme);
                for row in &screen.rows {
                    assert!(display_width(row) <= usize::from(columns));
                }
            }
        }
    }

    #[test]
    fn help_lists_plugin_commands() {
        let command = |name: &str, description: &str| CommandInfo {
            name: name.into(),
            description: description.into(),
            plugin: "p".into(),
            args: vec![],
        };
        let commands = [command("notes", "List saved notes"), command("bare", "")];
        let lines = help_lines(86, 60, &commands, &[]);
        assert!(
            lines
                .iter()
                .any(|(title, line)| *title && line == "Commands")
        );
        // Names are padded to one column, so the gap is at least two spaces.
        let row = |name: &str, what: &str| {
            lines.iter().any(|(_, line)| {
                line.trim_start().starts_with(name)
                    && line.ends_with("(p)")
                    && line.contains(what)
                    && line.len() >= name.len() + 2 + what.len() + 2
            })
        };
        assert!(row("/notes", "List saved notes"), "{lines:?}");
        assert!(row("/bare", "(no description)"), "{lines:?}");
    }

    #[test]
    fn a_slash_word_that_matches_nothing_says_enter_sends_it() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        type_text(&mut app, "/usr");
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[26].contains(NO_MATCH), "{}", s.text());
        assert!(
            !s.rows[27].contains("command"),
            "the rule says command only for an exact match"
        );
        assert!(s.last().ends_with("enter send   shift+enter new line"));
    }

    #[test]
    fn the_no_match_row_sits_above_the_queued_preview() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        type_text(&mut app, "hello");
        app.update(key(KeyCode::Enter));
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        type_text(&mut app, "later");
        app.update(key(KeyCode::Enter));
        type_text(&mut app, "/usr");
        let s = resized(&mut app, 100, 30);
        let row = s.rows.iter().position(|r| r.contains(NO_MATCH));
        let queued = s.rows.iter().position(|r| r.contains("queued"));
        assert!(
            matches!((row, queued), (Some(r), Some(q)) if r + 1 == q),
            "{}",
            s.text()
        );
    }

    #[test]
    fn help_no_longer_mentions_the_double_slash() {
        let mut app = attached();
        app.update(key(KeyCode::F(1)));
        assert!(!resized(&mut app, 100, 30).has("//text"));
        let lines = help_lines(86, 60, &[], &[]);
        assert!(lines.iter().all(|(_, l)| !l.contains("//")), "{lines:?}");
    }

    #[test]
    fn help_lists_plugin_keys_and_marks_shadowed_ones() {
        let binding = |key: &str, command: &str, args: &str, plugin: &str| KeyBinding {
            key: key.into(),
            command: command.into(),
            args: args.into(),
            plugin: plugin.into(),
        };
        let keys = [
            binding("ctrl+g", "review", "README.md bugs", "review"),
            binding("ctrl+n", "notes", "", "p"),
        ];
        let lines = help_lines(86, 60, &[], &keys);
        let texts: Vec<&str> = lines.iter().map(|(_, l)| l.trim()).collect();
        assert!(texts.contains(&"Plugin keys"), "{texts:?}");
        assert!(
            texts.contains(&"ctrl+g  /review README.md bugs  (review)"),
            "{texts:?}"
        );
        assert!(
            texts.contains(&"ctrl+n  /notes  (p) (shadowed)"),
            "{texts:?}"
        );
    }

    mod panels {
        use super::*;
        use h7_protocol::ui::{
            ListItem, PanelSpec, Region, Span, Toast, UiEventKind, UiOp, UiPatchParams, UiSnapshot,
            Widget, panel_id,
        };

        fn ui_app() -> App {
            let capabilities = ["turns", "approvals", "unsubscribe", "ui"].map(str::to_owned);
            let mut app = App::new(
                PathBuf::from(CWD),
                capabilities.to_vec(),
                None,
                Instant::now(),
            );
            app.update(Action::Sessions(vec![info(
                "s1",
                CWD,
                2,
                SessionState::Idle,
            )]));
            events(
                &mut app,
                vec![AgentEvent::AssistantText {
                    text: "hello".into(),
                    partial: false,
                }],
            );
            app
        }

        fn items(ids: &[(&str, &str)]) -> Vec<ListItem> {
            ids.iter()
                .map(|(id, text)| ListItem {
                    id: (*id).into(),
                    text: vec![Span::plain(*text)],
                    hint: vec![],
                })
                .collect()
        }

        fn spec(region: Region, local: &str, title: &str, widget: Widget) -> PanelSpec {
            let client = (region == Region::Overlay).then_some(1);
            PanelSpec {
                id: panel_id("p", local, client),
                plugin: "p".into(),
                region,
                title: title.into(),
                order: 0,
                width: Some(30),
                height: None,
                session: None,
                client,
                events: vec![UiEventKind::Submit],
                widget,
            }
        }

        fn sidebar() -> PanelSpec {
            spec(
                Region::Sidebar,
                "s",
                "Sessions",
                Widget::List {
                    items: items(&[("a1", "idle")]),
                    empty: String::new(),
                },
            )
        }

        fn show(app: &mut App, panels: Vec<PanelSpec>) {
            app.update(Action::UiSnapshot(UiSnapshot { rev: 1, panels }));
        }

        #[test]
        fn a_sidebar_panel_is_drawn_beside_the_transcript() {
            let mut app = ui_app();
            show(&mut app, vec![sidebar()]);
            resized(&mut app, 100, 30);
            let screen = render(&app, 100, 30);
            let top: String = screen.rows[0].chars().skip(70).collect();
            assert!(top.starts_with("│ p · Sessions"), "{top:?}");
            let row = &screen.rows[screen.row_with("hello")];
            let at = row.find("hello").unwrap_or(usize::MAX);
            assert!(row[..at].chars().count() < 70, "{row:?}");
            let status = screen.rows.iter().rposition(|r| !r.is_empty()).unwrap_or(0);
            assert!(
                !screen.rows[status].contains('│'),
                "{:?}",
                screen.rows[status]
            );
        }

        #[test]
        fn a_bottom_panel_has_a_rule_and_no_spare_row() {
            let mut app = ui_app();
            let text = Widget::Text {
                lines: vec![vec![Span::plain("green")], vec![Span::plain("red")]],
            };
            show(&mut app, vec![spec(Region::Bottom, "b", "Build", text)]);
            resized(&mut app, 100, 30);
            let rect = app.layout_in(Rect::new(0, 0, 100, 30)).bottom[0].1;
            // The rule and two lines (the layout's minimum is three rows).
            assert_eq!(rect.height, 3);
            let screen = render(&app, 100, 30);
            let row = screen.row_with("── p · Build");
            assert!(screen.rows[row + 1].contains("green"), "{}", screen.text());
            assert!(screen.rows[row + 2].contains("red"), "{}", screen.text());
        }

        #[test]
        fn a_focused_panel_takes_the_cursor_away_and_shows_its_marker() {
            let mut app = ui_app();
            show(&mut app, vec![sidebar()]);
            resized(&mut app, 100, 30);
            assert!(cursor_position(&app, Rect::new(0, 0, 100, 30)).is_some());
            app.update(key(KeyCode::F(2)));
            assert_eq!(cursor_position(&app, Rect::new(0, 0, 100, 30)), None);
            assert!(render(&app, 100, 30).has("›"));
        }

        #[test]
        fn an_overlay_is_drawn_above_panels_and_holds_the_cursor() {
            let mut app = ui_app();
            let picker = spec(
                Region::Overlay,
                "pick",
                "Pick",
                Widget::Picker {
                    placeholder: String::new(),
                    items: items(&[("a1", "alpha"), ("b1", "beta")]),
                },
            );
            show(&mut app, vec![sidebar(), picker]);
            resized(&mut app, 100, 30);
            for c in ['a', '1'] {
                app.update(key(KeyCode::Char(c)));
            }
            let screen = render(&app, 100, 30);
            let row = screen.row_with("/ a1");
            let col = screen.rows[row].find("/ a1").unwrap_or(0);
            let col = screen.rows[row][..col].chars().count() + 4;
            assert_eq!(
                cursor_position(&app, Rect::new(0, 0, 100, 30)),
                Some(Position::new(
                    u16::try_from(col).unwrap_or(0),
                    u16::try_from(row).unwrap_or(0)
                ))
            );
            assert_eq!(
                screen.cursor,
                cursor_position(&app, Rect::new(0, 0, 100, 30)).unwrap()
            );
        }

        #[test]
        fn toasts_show_top_right_and_expire() {
            let mut app = ui_app();
            let t0 = Instant::now();
            app.update(Action::UiPatch(UiPatchParams {
                rev: 1,
                ops: vec![UiOp::Toast {
                    toast: Toast {
                        plugin: "p".into(),
                        text: "saved".into(),
                        level: NoticeLevel::Info,
                        timeout_ms: 1_000,
                    },
                }],
            }));
            let screen = render(&app, 100, 30);
            assert!(
                screen.rows[0].ends_with(" p · saved"),
                "{:?}",
                screen.rows[0]
            );
            app.update(Action::Tick(t0 + Duration::from_secs(60)));
            assert!(!render(&app, 100, 30).has("saved"));
        }

        #[test]
        fn panels_never_draw_into_a_terminal_too_small() {
            let mut app = ui_app();
            show(&mut app, vec![sidebar()]);
            let screen = render(&app, 30, 6);
            assert_eq!(screen.rows[0], TOO_SMALL);
            assert!(screen.rows[1..].iter().all(String::is_empty));
        }

        #[test]
        fn without_colour_selection_is_still_visible() {
            let mut app = ui_app();
            show(&mut app, vec![sidebar()]);
            resized(&mut app, 100, 30);
            app.update(key(KeyCode::F(2)));
            let screen = render_with(&app, 100, 30, &Theme::for_hour(12.0, true));
            let row = screen.row_with("›");
            let x = screen.rows[row]
                .find('›')
                .map(|i| screen.rows[row][..i].chars().count());
            let cell = &screen.buffer[(
                u16::try_from(x.unwrap_or(0)).unwrap_or(0),
                u16::try_from(row).unwrap_or(0),
            )];
            assert_eq!(cell.fg, ratatui::style::Color::Reset);
            assert_eq!(cell.bg, ratatui::style::Color::Reset);
            // Bold stays without colour; the marker carries the selection.
            assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
        }
    }

    // ----- the working indicator -----

    fn start_turn(app: &mut App) {
        events(app, vec![user("go")]);
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
    }

    #[test]
    fn the_rule_carries_spinner_phase_and_time_and_the_footer_the_keys() {
        let mut app = attached();
        start_turn(&mut app);
        events(
            &mut app,
            vec![AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({"command": "cargo test"}),
            }],
        );
        let at = app.now() + Duration::from_secs(12);
        app.update(Action::Tick(at));
        let s = resized(&mut app, 100, 30);
        let rule = &s.rows[27];
        assert!(rule.starts_with("─ ⠋ Running cargo test  12s"), "{rule}");
        assert!(
            !rule.contains("esc") && !rule.contains("↑"),
            "no keys or tokens in the rule"
        );
        assert!(s.last().contains("esc stop"));
        // The running tool row shows the same clock.
        let row = &s.rows[s.row_with("Running cargo test")];
        assert!(row.contains("12s"), "{row}");
    }

    #[test]
    fn reduced_motion_shows_a_still_glyph() {
        let mut app = attached();
        app.set_caps(crate::tui::glyphs::Caps {
            reduced_motion: true,
            ..Default::default()
        });
        start_turn(&mut app);
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[27].starts_with("─ ◌ thinking"), "{}", s.rows[27]);
        assert!(s.rows[28].contains("type to queue a message for after this turn"));
    }

    #[test]
    fn waiting_says_so_in_the_rule() {
        let mut app = attached();
        start_turn(&mut app);
        events(&mut app, vec![request()]);
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[27].contains("waiting for you"), "{}", s.rows[27]);
    }

    #[test]
    fn the_shimmer_needs_colour_and_motion() {
        let mut app = attached();
        start_turn(&mut app);
        let white = |app: &App, truecolor: bool| {
            let mut app = app.clone();
            app.set_caps(crate::tui::glyphs::Caps {
                truecolor,
                ..Default::default()
            });
            app.update(Action::Resize(100, 30));
            let s = render_with(&app, 100, 30, &Theme::for_hour(12.0, false));
            s.buffer
                .content()
                .iter()
                .filter(|c| c.fg == ratatui::style::Color::Rgb(255, 255, 255))
                .count()
        };
        // 1 s into the sweep the band sits inside the text.
        let at = app.now() + Duration::from_millis(1000);
        app.update(Action::Tick(at));
        assert!(white(&app, true) > 0);
        assert_eq!(white(&app, false), 0);
    }

    #[test]
    fn an_idle_rule_has_no_indicator() {
        let mut app = attached();
        let s = resized(&mut app, 100, 30);
        assert!(!s.rows[27].contains("thinking"));
    }

    // ----- slash popup -----

    fn command(name: &str, description: &str, plugin: &str) -> h7_protocol::plugin::CommandInfo {
        h7_protocol::plugin::CommandInfo {
            name: name.into(),
            description: description.into(),
            plugin: plugin.into(),
            args: Vec::new(),
        }
    }

    fn with_commands(list: Vec<h7_protocol::plugin::CommandInfo>) -> App {
        let capabilities = [
            "turns",
            "approvals",
            "unsubscribe",
            "commands",
            "completion",
        ];
        let mut app = App::new(
            PathBuf::from(CWD),
            capabilities.map(str::to_owned).to_vec(),
            None,
            Instant::now(),
        );
        app.update(Action::Sessions(vec![info(
            "s1",
            CWD,
            2,
            SessionState::Idle,
        )]));
        app.update(Action::Commands {
            commands: list,
            keys: Vec::new(),
        });
        app
    }

    fn attached_with_commands(list: &[(&str, &str, &str)]) -> App {
        with_commands(
            list.iter()
                .map(|(name, description, plugin)| {
                    // The server calls the built-ins by this plugin name.
                    let plugin = if *plugin == "core" { "h7" } else { plugin };
                    command(name, description, plugin)
                })
                .collect(),
        )
    }

    fn attached_with_model_arg(values: &[&str], current: &str) -> App {
        let mut model = command("model", "switch the model", "h7");
        model.args = vec![h7_protocol::plugin::ArgSpec {
            name: "model".into(),
            kind: h7_protocol::plugin::ArgKind::Enum,
            description: "a model of this agent".into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            optional: true,
        }];
        let mut app = with_commands(vec![model]);
        let mut s1 = info("s1", CWD, 2, SessionState::Idle);
        s1.model = Some(current.into());
        app.update(Action::Sessions(vec![s1]));
        app
    }

    #[test]
    fn typing_a_slash_opens_the_popup_above_the_rule() {
        let mut app = attached_with_commands(&[
            ("model", "switch the model", "core"),
            (
                "permissions",
                "choose when Claude asks before acting",
                "core",
            ),
            ("notes", "list saved notes", "notes"),
        ]);
        type_text(&mut app, "/m");
        let s = resized(&mut app, 100, 30);
        let first = s.row_with("› /model");
        assert!(
            first < 26 && s.rows[first - 2].contains("╭ Commands"),
            "{}",
            s.text()
        );
        assert!(
            s.rows[first].contains("switch the model")
                && s.rows[first].trim_end().ends_with("built-in  │"),
            "{}",
            s.text()
        );
        assert!(s.has("/permissions") && !s.has("/notes"));
        assert!(
            s.last().ends_with("tab complete   enter send   esc close"),
            "{:?}",
            s.last()
        );
        assert!(
            s.buffer.content().iter().all(|c| c.bg == Color::Reset),
            "no popup fill"
        );
    }

    #[test]
    fn tab_completes_and_enum_arguments_list_their_values() {
        let mut app = attached_with_model_arg(&["opus", "sonnet", "haiku"], "opus");
        type_text(&mut app, "/mod");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/model ");
        let s = resized(&mut app, 100, 30);
        assert!(
            s.has("opus") && s.has("(current)") && s.has("sonnet"),
            "{}",
            s.text()
        );
    }

    #[test]
    fn esc_closes_the_popup_until_the_input_changes() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        type_text(&mut app, "/m");
        app.update(key(KeyCode::Esc));
        assert!(!resized(&mut app, 100, 30).has("switch the model"));
        assert_eq!(
            app.input_text(),
            "/m",
            "esc closed the popup, it did not clear the input"
        );
        type_text(&mut app, "o");
        assert!(render(&app, 100, 30).has("switch the model"));
    }

    #[test]
    fn descriptions_hide_under_sixty_columns() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        type_text(&mut app, "/m");
        assert!(!resized(&mut app, 59, 24).has("switch the model"));
        assert!(resized(&mut app, 60, 24).has("switch the model"));
    }

    #[test]
    fn the_selection_moves_and_tab_completes_the_highlighted_command() {
        let mut app = attached_with_commands(&[
            ("model", "switch the model", "core"),
            ("memo", "save a note", "notes"),
        ]);
        type_text(&mut app, "/m");
        // Equal prefix matches go by name: memo, then model.
        assert!(render(&app, 100, 30).has("› /memo"));
        app.update(key(KeyCode::Down));
        let s = resized(&mut app, 100, 30);
        assert!(s.has("› /model") && !s.has("› /memo"), "{}", s.text());
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/model ");
        // The highlighted row is not run: Enter runs what is typed.
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            effects.iter().any(|e| matches!(
                e,
                crate::tui::app::Effect::RunCommand { name, .. } if name == "model"
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn enter_on_a_prefix_sends_it_as_text() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        type_text(&mut app, "/mo");
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            matches!(&effects[..], [crate::tui::app::Effect::Send { text, .. }] if text == "/mo"),
            "{effects:?}"
        );
    }

    #[test]
    fn more_matches_than_rows_say_which_one_is_selected() {
        let list: Vec<(String, String, String)> = (0..9)
            .map(|n| (format!("cmd{n}"), "does it".to_owned(), "p".to_owned()))
            .collect();
        let refs: Vec<(&str, &str, &str)> = list
            .iter()
            .map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str()))
            .collect();
        let mut app = attached_with_commands(&refs);
        type_text(&mut app, "/c");
        let s = resized(&mut app, 100, 30);
        assert!(s.has("1 of 9"), "{}", s.text());
        assert!(s.has("/cmd5") && !s.has("/cmd6"));
    }

    #[test]
    fn the_ascii_popup_selects_with_a_greater_than() {
        let mut app = attached_with_commands(&[("model", "switch the model", "core")]);
        app.set_caps(crate::tui::glyphs::Caps {
            ascii: true,
            ..Default::default()
        });
        type_text(&mut app, "/m");
        let s = resized(&mut app, 100, 30);
        assert!(s.has("> /model"), "{}", s.text());
        assert!(s.buffer.content().iter().all(|c| c.symbol().is_ascii()));
    }
}
