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
    App, ApprovalPrompt, INPUT_PROMPT_WIDTH, Mode, NO_MATCH, Phase, StatusFacts, transcript_width,
};
use super::widgets::{self, PanelView};
use h7_protocol::methods::ROLE_LABEL;
use h7_protocol::plugin::{BUILTIN_PLUGIN, CommandInfo, KeyBinding};

use super::bottom::{self, RuleLabel};
use super::card;
use super::glyphs::Glyphs;
use super::jobs::{self, JobsView};
use super::keys;
use super::layout::Layout;
use super::plugins::{PluginsView, Tab};
use super::popup;
use super::question::QuestionFlow;
use super::rows::{self, READ_WIDTH, Row, Seg};
use super::theme::{Surface, Theme, Tone};
use super::tools;
use super::transcript::{self, Item, display_width, truncate, wrap_text};
use h7_protocol::event::SessionState;
use h7_protocol::ui::Region;

/// Below this many columns or rows only `TOO_SMALL` is drawn.
pub const MIN_COLUMNS: u16 = 40;
pub const MIN_ROWS: u16 = 8;

/// All a terminal smaller than `MIN_COLUMNS` x `MIN_ROWS` shows.
pub const TOO_SMALL: &str = "terminal too small";

/// The first key of the intro screen: typing starts a session.
pub const EMPTY_HINT: &str = "type a message";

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
                typing: false,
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
    if let Some(area) = layout.queued {
        bottom::draw_queued(buf, area, app, theme, g);
    }
    bottom::draw_rule(
        buf,
        layout.rule,
        &label,
        rule_right(app).as_deref(),
        theme,
        g,
    );
    bottom::draw_input(buf, layout.input, app, theme, g);
    // The bars are the plugins': nothing of H7's own is drawn there.
    widgets::draw_bar(buf, layout.header, &app.bar(Region::Header), theme, g);
    widgets::draw_bar(
        buf,
        layout.statusline,
        &app.bar(Region::Statusline),
        theme,
        g,
    );
    draw_popup(buf, &layout, app, theme);
    draw_no_match(buf, &layout, app, theme);
    widgets::draw_toasts(buf, layout.transcript, ui.toasts(), theme, g);
    if let Some(spec) = ui.top_overlay(session) {
        let view = PanelView {
            spec,
            selected: ui.selected(&spec.id),
            focused: true,
            query: ui.query(),
            typing: ui.typing(),
            g: app.glyphs(),
        };
        if spec.region == Region::Inline {
            widgets::draw_inline_picker(buf, layout.transcript, layout.rule.y, &view, theme);
        } else {
            widgets::draw_overlay(buf, area, &view, theme);
        }
    }

    match app.mode() {
        Mode::Switcher { selected, filter } => {
            draw_switcher(buf, area, app, *selected, filter.as_deref(), theme);
        }
        Mode::Pick {
            command,
            entries,
            selected,
            ..
        } => {
            draw_pick(buf, &layout, app, command, entries, *selected, theme);
        }
        Mode::Question(flow) => draw_question(buf, &layout, app, flow, theme),
        Mode::Jobs(view) => draw_jobs(buf, &layout, app, view, theme),
        Mode::Plugins(view) => draw_plugins(buf, &layout, app, view, theme),
        Mode::Help => draw_help(
            buf,
            area,
            theme,
            app.glyphs(),
            app.commands(),
            app.keys(),
            app.keymap(),
        ),
        Mode::Tunnel { lines } => draw_tunnel(buf, area, theme, app.glyphs(), lines),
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

/// The `/permissions` and `/model` pickers: the shared inline list, with the
/// backend's modes (or models) and a note on switching.
fn draw_pick(
    buf: &mut Buffer,
    layout: &Layout,
    app: &App,
    command: &str,
    entries: &[popup::Entry],
    selected: usize,
    theme: &Theme,
) {
    let g = app.glyphs();
    let ranked: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    let (name, note) = if command == "inbox" {
        (
            "Inbox",
            format!(
                "enter opens the session that sent it {} /tell <session> <text> answers",
                g.sep
            ),
        )
    } else if command == "model" {
        (
            "Model",
            format!(
                "switches at once {} /model <name> switches without this list",
                g.sep
            ),
        )
    } else {
        (
            "Permissions",
            format!(
                "switches at once, no confirmation {} shift+tab cycles without opening this list",
                g.sep
            ),
        )
    };
    let backend = app.status_facts().backend.map(one_line).unwrap_or_default();
    let title = [
        Seg::new(format!("{name} {} ", g.sep), Tone::Muted).bold(),
        Seg::new(backend, Tone::Dim),
    ];
    popup::draw_inline(
        buf,
        layout.transcript,
        layout.rule.y,
        &title,
        entries,
        &ranked,
        selected,
        Some(&note),
        theme,
        g,
    );
}

/// `/jobs`: the plugins' durable jobs in the shared inline list, or one
/// job's details (unmarked rows) after Enter.
fn draw_jobs(buf: &mut Buffer, layout: &Layout, app: &App, view: &JobsView, theme: &Theme) {
    let g = app.glyphs();
    let now = jobs::now_ms();
    let note = view.note(g);
    if !view.detail {
        let mut entries = view.entries(now, g);
        if entries.is_empty() {
            let text = if view.loaded {
                "no jobs"
            } else {
                "listing jobs..."
            };
            entries.push(popup::Entry {
                label: text.to_owned(),
                detail: String::new(),
                tag: String::new(),
                current: false,
                disabled: Some(String::new()),
                danger: false,
                lead: Vec::new(),
                tag_tone: None,
            });
        }
        let ranked: Vec<(usize, Vec<usize>)> =
            (0..entries.len()).map(|i| (i, Vec::new())).collect();
        let title = [Seg::new("Jobs", Tone::Muted).bold()];
        popup::draw_inline(
            buf,
            layout.transcript,
            layout.rule.y,
            &title,
            &entries,
            &ranked,
            view.selected,
            Some(&note),
            theme,
            g,
        );
        return;
    }
    let entries = view.detail_entries(now);
    let name = view
        .selected_job()
        .map(|j| one_line(&j.name))
        .unwrap_or_default();
    let title = format!("Job {} {name}", g.sep);
    draw_detail_card(buf, layout, &title, &entries, 0, &note, theme, g);
}

/// A card of unmarked rows over the bottom of the transcript (a job's or a
/// plugin's details, the approve question): its title in the border, the
/// rows from `scroll` on, and the note. Nothing when it does not fit.
#[allow(clippy::too_many_arguments)]
fn draw_detail_card(
    buf: &mut Buffer,
    layout: &Layout,
    title: &str,
    entries: &[popup::Entry],
    scroll: usize,
    note: &str,
    theme: &Theme,
    g: &Glyphs,
) {
    let entries = &entries[scroll.min(entries.len())..];
    let ranked: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    let transcript = layout.transcript;
    let room = usize::from(layout.rule.y.saturating_sub(transcript.y)).saturating_sub(6);
    let list = popup::ListView {
        entries,
        ranked: &ranked,
        selected: 0,
        max_rows: room.min(ranked.len()),
        show_detail: false,
        note: Some(note),
        min_rows: 0,
    };
    let height = list.height();
    let width = popup::inline_width(transcript);
    if height == 0 || width < 12 || layout.rule.y < transcript.y + height {
        return;
    }
    let card = Rect::new(transcript.x + 1, layout.rule.y - height, width, height);
    popup::draw_card_frame(buf, card, theme, g);
    let title = format!(" {title} ");
    put(
        buf,
        card,
        card.x + 1,
        card.y,
        &truncate(&title, usize::from(card.width.saturating_sub(3)), g),
        theme.fg(Tone::Muted).add_modifier(Modifier::BOLD),
    );
    let rows = Rect::new(
        card.x + 2,
        card.y + 2,
        card.width.saturating_sub(5),
        height.saturating_sub(6),
    );
    popup::draw_rows(buf, rows, &list, false, theme, g);
    put(
        buf,
        card,
        card.x + 2,
        card.bottom() - 2,
        &truncate(note, usize::from(card.width.saturating_sub(6)), g),
        theme.fg(Tone::Dim),
    );
}

/// The columns a detail card's rows have inside `layout`'s transcript.
fn detail_card_columns(layout: &Layout) -> usize {
    usize::from(popup::inline_width(layout.transcript).saturating_sub(7))
}

/// A plain row of a detail card.
fn plain_entry(label: String) -> popup::Entry {
    popup::Entry {
        label,
        detail: String::new(),
        tag: String::new(),
        current: false,
        disabled: None,
        danger: false,
        lead: Vec::new(),
        tag_tone: None,
    }
}

/// `/plugins`: the Installed or Browse tab in the shared inline list, or a
/// plugin's details, or the approve question with every permission.
fn draw_plugins(buf: &mut Buffer, layout: &Layout, app: &App, view: &PluginsView, theme: &Theme) {
    let g = app.glyphs();
    let note = view.note(g);
    if view.shows_card() {
        let lines = view.card_lines(detail_card_columns(layout));
        let room = usize::from(layout.rule.y.saturating_sub(layout.transcript.y)).saturating_sub(6);
        let scroll = view.scroll.min(lines.len().saturating_sub(room));
        let entries: Vec<popup::Entry> = lines.into_iter().map(plain_entry).collect();
        let note = if scroll > 0 || entries.len() > room + scroll {
            format!("{} {} more", note, g.updown)
        } else {
            note
        };
        draw_detail_card(
            buf,
            layout,
            &view.detail_title(),
            &entries,
            scroll,
            &note,
            theme,
            g,
        );
        return;
    }
    let (mut entries, selected) = match view.tab {
        Tab::Installed => (view.installed_entries(g), view.selected),
        Tab::Browse => (view.browse_entries(g), view.browse_selected),
    };
    if entries.is_empty() {
        let text = match view.tab {
            Tab::Installed if view.loaded => "no plugins installed (tab browses the registries)",
            Tab::Browse if view.catalog_loaded && !view.filter.is_empty() => "no plugin matches",
            Tab::Browse if view.catalog_loaded => "no plugins in the registries",
            _ => "listing plugins...",
        };
        let mut entry = plain_entry(text.to_owned());
        entry.disabled = Some(String::new());
        entries.push(entry);
    }
    let ranked: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    let tab = |name: &str, on: bool| {
        if on {
            Seg::new(name, Tone::Accent).bold()
        } else {
            Seg::new(name, Tone::Dim)
        }
    };
    let mut title = vec![
        Seg::new("Plugins", Tone::Muted).bold(),
        Seg::new("  ", Tone::Dim),
        tab("Installed", view.tab == Tab::Installed),
        Seg::new(format!(" {} ", g.sep), Tone::Dim),
        tab("Browse", view.tab == Tab::Browse),
    ];
    if view.tab == Tab::Browse && (view.filtering || !view.filter.is_empty()) {
        title.push(Seg::new(format!("  /{}", view.filter), Tone::Accent));
    }
    popup::draw_inline(
        buf,
        layout.transcript,
        layout.rule.y,
        &title,
        &entries,
        &ranked,
        selected,
        Some(&note),
        theme,
        g,
    );
}

/// The agent's question on screen, in the shared inline list: its header
/// as a small label, the question as the title, the options with their
/// descriptions and `Other…` last.
fn draw_question(buf: &mut Buffer, layout: &Layout, app: &App, flow: &QuestionFlow, theme: &Theme) {
    let g = app.glyphs();
    let question = flow.current();
    let entries = flow.entries(g);
    let ranked: Vec<(usize, Vec<usize>)> = (0..entries.len()).map(|i| (i, Vec::new())).collect();
    let mut title = Vec::new();
    if !question.header.is_empty() {
        title.push(Seg::new(format!("{} ", one_line(&question.header)), Tone::Accent).bold());
    }
    title.push(Seg::new(one_line(&question.text), Tone::Text).bold());
    if flow.questions.len() > 1 {
        title.push(Seg::new(
            format!("  {}/{}", flow.at + 1, flow.questions.len()),
            Tone::Dim,
        ));
    }
    let note = flow.note(g);
    popup::draw_inline(
        buf,
        layout.transcript,
        layout.rule.y,
        &title,
        &entries,
        &ranked,
        flow.selected,
        Some(&note),
        theme,
        g,
    );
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
        // An inline picker shows its query in its note: no cursor.
        if spec.region == Region::Inline {
            return None;
        }
        // Drawn once more off screen: the widget alone knows where its
        // query ends.
        let view = PanelView {
            spec,
            selected: ui.selected(&spec.id),
            focused: true,
            query: ui.query(),
            typing: ui.typing(),
            g: app.glyphs(),
        };
        let mut scratch = Buffer::empty(area);
        return widgets::draw_overlay(&mut scratch, area, &view, &Theme::for_hour(12.0, true));
    }
    if ui.focus().is_some() {
        return None;
    }
    let (_, cursor_row, cursor_column) = app.input_layout(app.input_cols(area.width));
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

/// The transcript as it is on screen: its rows, the visible ones
/// `start..end`, the screen row the first of them is on, and whether the
/// pinned prompt covers the top two rows.
struct OnScreen {
    lines: Vec<Row>,
    start: usize,
    end: usize,
    top: u16,
    pinned: Option<(Option<u64>, String)>,
}

fn on_screen(area: Rect, app: &App) -> OnScreen {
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
    let lines =
        transcript::wrap_tail_live(app.transcript(), width, shown, &app.expansion(), g, &live);
    // The model does not promise an offset within the transcript.
    let offset = app.scroll_offset().min(lines.len().saturating_sub(height));
    let end = lines.len() - offset;
    let start = end.saturating_sub(height);
    let visible = end - start;
    // A short transcript sits at the bottom, one blank row above the rule.
    let top = if visible < height {
        area.bottom() - cells(visible) - 1
    } else {
        area.y
    };
    // Scrolled up past the prompt of the turn on screen, its first row stays
    // on the top row, with a blank row under it.
    let pinned = if app.scroll_offset() > 0 && height >= 3 && visible == height {
        sticky_prompt(app.transcript(), &lines, start).map(|(turn, text)| (turn, text.to_owned()))
    } else {
        None
    };
    OnScreen {
        lines,
        start,
        end,
        top,
        pinned,
    }
}

/// What a click on screen row `y` of the transcript `area` opens or
/// closes: the target of the row there, if it has one.
pub fn target_at(app: &App, area: Rect, y: u16) -> Option<usize> {
    if area.is_empty() || app.active_session().is_none() || y < area.y || y >= area.bottom() {
        return None;
    }
    let shown = on_screen(area, app);
    if shown.pinned.is_some() && y < area.y + 2 {
        return None;
    }
    let at = shown.start + usize::from(y.checked_sub(shown.top)?);
    if at >= shown.end {
        return None;
    }
    shown.lines[at].target
}

fn draw_transcript(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    if area.is_empty() {
        return;
    }
    if app.active_session().is_none() {
        draw_intro(buf, area, app, theme, g);
        return;
    }
    let g = app.glyphs();
    let width = transcript_width(area.width);
    let shown = on_screen(area, app);
    for (y, row) in (shown.top..area.bottom()).zip(&shown.lines[shown.start..shown.end]) {
        rows::draw_row(buf, area, y, row, theme, g);
    }
    if let Some((turn, text)) = &shown.pinned {
        // Your message's band, its first row, with where it is on the right.
        let marker = Seg::new(rows::marks(g).user, Tone::Marker);
        let label = match turn {
            Some(turn) => format!("turn {turn} {} pinned", g.sep),
            None => "pinned".to_owned(),
        };
        // The text gives way so the label always fits.
        let room = usize::from(width).saturating_sub(display_width(&label) + 2);
        let first = truncate(&wrap_text(text, usize::from(width)).swap_remove(0), room, g);
        let mut row = Row::new(
            usize::MAX,
            Some(marker),
            vec![Seg::new(first, Tone::User).bold()],
        );
        row.meta = vec![Seg::new(label, Tone::Dim)];
        row.bg = Some(Surface::User);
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
    // Rows of no item (`usize::MAX`) find none.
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

/// The H7 mark of the intro screen, in box-drawing blocks.
const LOGO: [&str; 6] = [
    "██╗  ██╗███████╗",
    "██║  ██║╚════██║",
    "███████║    ██╔╝",
    "██╔══██║   ██╔╝",
    "██║  ██║   ██║",
    "╚═╝  ╚═╝   ╚═╝",
];

/// The H7 mark for terminals without Unicode.
const ASCII_LOGO: [&str; 5] = [
    " _   _ _____ ",
    "| | | |___  |",
    "| |_| |  / / ",
    "|  _  | / /  ",
    "|_| |_|/_/   ",
];

/// The intro's keys and what they do.
const INTRO_KEYS: [(&str, &str); 4] = [
    (EMPTY_HINT, "to start"),
    ("/", "commands"),
    ("shift+tab", "permission mode"),
    ("F1", "help"),
];

/// The intro screen (no session): the H7 mark when `logo`, then the
/// version, agent and directory, then the keys to start with. Rows are left
/// aligned from column 3; the view centres them as a block.
pub fn intro_rows(
    version: &str,
    facts: &StatusFacts,
    cwd: &str,
    g: &Glyphs,
    logo: bool,
) -> Vec<rows::Row> {
    use super::theme::Tone;
    use rows::{Row, Seg};
    let row = |segs: Vec<Seg>| Row::new(usize::MAX, None, segs);
    let blank = || Row::blank(usize::MAX);
    let mut out = Vec::new();
    if logo {
        let lines: &[&str] = if g.is_ascii() { &ASCII_LOGO } else { &LOGO };
        for line in lines {
            out.push(row(vec![Seg::new(*line, Tone::Accent)]));
        }
        out.push(blank());
    }
    let mut facts_line = vec![format!("h7 v{version}")];
    facts_line.extend(facts.backend.map(one_line));
    facts_line.extend(facts.model.map(one_line));
    facts_line.push(one_line(cwd));
    let sep = format!(" {} ", g.sep);
    out.push(row(vec![Seg::new(facts_line.join(&sep), Tone::Dim)]));
    out.push(blank());
    for (key, what) in INTRO_KEYS {
        out.push(row(vec![
            Seg::new(format!("{key:<16} "), Tone::Text),
            Seg::new(what, Tone::Dim),
        ]));
    }
    out
}

/// The intro screen, centred both ways in the transcript area; without room
/// for the mark, only its text.
fn draw_intro(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme, g: &Glyphs) {
    let facts = app.status_facts();
    let cwd = tilde(app.cwd());
    let version = env!("CARGO_PKG_VERSION");
    let mut card = intro_rows(version, &facts, &cwd, app.glyphs(), true);
    if card.len() > usize::from(area.height) {
        card = intro_rows(version, &facts, &cwd, app.glyphs(), false);
    }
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

/// What the rule says on its right: H7's message (a question, an error) when
/// there is one, else the second Ctrl+C warning, else the session position.
/// The status line is the plugins', so these are said here.
fn rule_right(app: &App) -> Option<String> {
    if let Some(message) = app.status_message() {
        return Some(one_line(message));
    }
    if app.quit_armed() {
        return Some("ctrl+c again to quit".to_owned());
    }
    session_position(&app.status_facts(), app.glyphs())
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
    if info.suspended && info.state != SessionState::Exited {
        return ("suspended", Tone::Dim, g.paused.to_owned());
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
                // Unread messages and the session it waits on come first.
                tag: format!("{}{word}", app.tunnel_badges(&info.id)),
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
/// this client holds it) and its tokens.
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
    let Some((items, tokens)) = app.session_preview(&info.id) else {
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
    let usage = format!("{} tokens", compact(tokens));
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
    keymap: &keys::Keymap,
) {
    // The wide card only when two columns fit whole in it.
    let wide = area.width.min(HELP_WIDE_WIDTH);
    let two = area.width >= PREVIEW_MIN_COLUMNS
        && two_columns_fit(
            usize::from(wide.saturating_sub(4)),
            &help_sections(g, commands, keys, keymap),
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
        keymap,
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

/// `/tunnel`: the last messages between sessions in a box, newest first.
fn draw_tunnel(buf: &mut Buffer, area: Rect, theme: &Theme, g: &Glyphs, lines: &[String]) {
    let longest = lines.iter().map(|l| display_width(l)).max().unwrap_or(0);
    let width = cells(longest.max(30))
        .saturating_add(4)
        .min(area.width.saturating_sub(2));
    let shown = if lines.is_empty() { 1 } else { lines.len() };
    let height = cells(shown)
        .saturating_add(2)
        .min(area.height.saturating_sub(2));
    let inner = draw_box(
        buf,
        centered(area, width, height),
        " Tunnel ",
        " any key closes ",
        theme,
        g,
    );
    if lines.is_empty() {
        put(
            buf,
            inner,
            inner.x,
            inner.y,
            "no messages yet",
            theme.fg(Tone::Dim),
        );
        return;
    }
    let room = usize::from(inner.width);
    for (y, line) in (inner.y..inner.bottom()).zip(lines) {
        put(
            buf,
            inner,
            inner.x,
            y,
            &truncate(line, room, g),
            theme.fg(Tone::Text),
        );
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

/// Every group of the help, from `keys::help` (the fixed keys and the
/// bound ones), the plugin keys and the commands with their tags. `↑↓` is
/// spelled as the glyph set has it.
fn help_sections(
    g: &Glyphs,
    commands: &[CommandInfo],
    keys: &[KeyBinding],
    keymap: &keys::Keymap,
) -> Vec<HelpSection> {
    let mut sections: Vec<HelpSection> = keys::help(keymap)
        .into_iter()
        .map(|(title, rows)| {
            let rows = rows
                .into_iter()
                .map(|(keys, what)| (keys.replace("↑↓", g.updown), what))
                .collect();
            (title, rows)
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
                let shadowed = if keymap.get(&binding.key).is_some() {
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
    help_layout(
        width,
        height,
        &super::glyphs::UNICODE,
        commands,
        keys,
        &keys::Keymap::default(),
    )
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
    keymap: &keys::Keymap,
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

    let sections = help_sections(g, commands, keys, keymap);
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

    /// `row` with each run of three spaces or more after its indent made
    /// two: a right-aligned meta or fold mark, without the gap's width.
    fn squeeze(row: &str) -> String {
        let indent = row.len() - row.trim_start().len();
        let mut out = row[..indent].to_owned();
        let mut spaces = 0;
        for c in row[indent..].chars() {
            if c == ' ' {
                spaces += 1;
                continue;
            }
            out.push_str(&" ".repeat(if spaces >= 3 { 2 } else { spaces }));
            spaces = 0;
            out.push(c);
        }
        out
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
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        }
    }

    fn app() -> App {
        let capabilities = ["turns", "approvals", "unsubscribe"].map(str::to_owned);
        let mut app = App::new(
            PathBuf::from(CWD),
            capabilities.to_vec(),
            None,
            Instant::now(),
        );
        app.set_keymap(keys::Keymap::classic());
        app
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
                text: None,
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
            mentions: Vec::new(),
        });
        app.set_caps(ascii);
        app.update(Action::Resize(100, 30));
        type_text(&mut app, "/permissions plan");
        app.update(key(KeyCode::Enter));
        let screen = draw_plain(&app, 100, 30);
        assert!(
            screen.has("no session - start one first (/new)"),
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
    fn with_colour_only_your_band_and_diff_lines_have_a_background() {
        let mut app = sweep_app(Default::default());
        let mut coloured = false;
        let theme = Theme::for_hour(12.0, false);
        let surfaces: Vec<Color> = [Surface::User, Surface::Add, Surface::Del]
            .iter()
            .filter_map(|s| theme.surface(*s).bg)
            .collect();
        for s in every_state(&mut app, &draw_coloured) {
            assert!(
                s.buffer
                    .content()
                    .iter()
                    .all(|c| c.bg == Color::Reset || surfaces.contains(&c.bg)),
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
    fn every_state_fits_and_ends_on_the_input() {
        for ascii in [false, true] {
            let caps = crate::tui::glyphs::Caps {
                ascii,
                ..Default::default()
            };
            let mut app = sweep_app(caps);
            for s in every_state(&mut app, &draw_plain) {
                let columns = s.buffer.area.width as usize;
                assert!(s.rows.iter().all(|r| display_width(r) <= columns));
                // No status line of H7's own: the last row is the input's.
                let last = s.last().trim_start();
                let prompt = last.chars().next().unwrap_or(' ');
                assert!(['\u{203a}', '>'].contains(&prompt), "{last:?}");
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
                screens[13].last().ends_with(" bypass"),
                "the bypass tag: {}",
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
                screens[17].has(&format!("session has exited {dash} /new")),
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

    /// Puts one plugin bar in `region` (`p/<region>`), as a plugin's
    /// `h7.ui.header` or `h7.ui.statusline` would.
    fn with_bar(app: &mut App, region: Region, segments: Vec<h7_protocol::ui::Segment>) {
        let local = if region == Region::Header {
            "header"
        } else {
            "statusline"
        };
        app.update(Action::UiSnapshot(h7_protocol::ui::UiSnapshot {
            rev: 1,
            panels: vec![h7_protocol::ui::PanelSpec {
                id: format!("p/{local}"),
                plugin: "p".into(),
                region,
                title: String::new(),
                order: 0,
                width: None,
                height: None,
                session: None,
                client: None,
                events: vec![],
                widget: h7_protocol::ui::Widget::Bar { segments },
            }],
        }));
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
    fn idle_screen_has_the_rule_and_the_input_and_nothing_else() {
        let mut app = attached();
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[0].is_empty(), "no header: {:?}", s.rows[0]);
        assert!(s.rows[28].starts_with("────"), "rule: {:?}", s.rows[28]);
        assert!(s.rows[28].ends_with(" 2/3 sessions ──"), "{:?}", s.rows[28]);
        assert!(
            s.rows[29].starts_with(" › ask anything, or type / for commands"),
            "{:?}",
            s.rows[29]
        );
        for gone in ["● idle", "permissions", "ask first", "f1 help"] {
            assert!(!s.has(gone), "{gone:?} in:\n{}", s.text());
        }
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
        assert!(
            s.last().starts_with(" ›"),
            "the input stays: {:?}",
            s.last()
        );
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
    fn the_input_row_always_carries_a_red_bypass_tag_in_bypass() {
        let mut app = attached_in_mode("bypassPermissions");
        app.update(Action::Resize(100, 30));
        let theme = Theme::for_hour(12.0, false);
        let s = render_with(&app, 100, 30, &theme);
        let row = s.last();
        assert!(row.starts_with(" ›") && row.ends_with(" bypass"), "{row:?}");
        let x = cells(display_width(&row[..row.rfind("bypass").unwrap()]));
        let cell = &s.buffer[(x, 29)];
        assert_eq!(cell.fg, theme.fg(Tone::Err).fg.unwrap());
        assert!(cell.modifier.contains(Modifier::BOLD));
        assert_eq!(x, 100 - 7, "one column in from the edge");
        assert!(
            resized(&mut app, 60, 24).last().ends_with(" bypass"),
            "the tag never drops"
        );
        // Without colour it is reversed, so it still stands out.
        let plain = render_with(&app, 60, 24, &Theme::for_hour(12.0, true));
        let x = 60 - 7;
        assert!(plain.buffer[(x, 23)].modifier.contains(Modifier::REVERSED));
        // Typed text stops before the tag.
        type_text(&mut app, &"x".repeat(80));
        let s = resized(&mut app, 60, 24);
        let first = s.row_with(" › x");
        assert!(s.rows[first].ends_with("x bypass"), "{:?}", s.rows[first]);
        assert_eq!(app.input_cols(60), 60 - 3 - 8);
        assert!(!attached_in_mode("default").bypass());
        let s = resized(&mut attached_in_mode("acceptEdits"), 60, 24);
        assert!(!s.has("bypass"), "{}", s.text());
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
        assert!(!resized(&mut app, 100, 30).rows[28].contains("command"));
        type_text(&mut app, "p");
        let rule = render(&app, 100, 30).rows[28].clone();
        assert!(rule.starts_with("── command ─"), "{rule:?}");
    }

    #[test]
    fn status_segments_show_only_where_a_plugin_puts_them() {
        let mut app = attached_with_segment("notes:3");
        let s = resized(&mut app, 100, 30);
        assert!(!s.has("notes:3"), "{}", s.text());
        let mut status = h7_protocol::ui::Segment::live(h7_protocol::ui::LiveValue::Status);
        status.align = h7_protocol::ui::Align::Right;
        with_bar(&mut app, Region::Statusline, vec![status]);
        let s = resized(&mut app, 100, 30);
        assert!(s.last().ends_with("notes:3"), "{:?}", s.last());
        assert!(s.rows[28].starts_with(" ›"), "the input above it");
    }

    #[test]
    fn a_message_takes_the_right_of_the_rule() {
        let mut app = attached();
        app.update(Action::Resize(100, 30));
        app.update(ctrl('w'));
        let s = render(&app, 100, 30);
        let message = app.status_message().expect("the y/n question").to_owned();
        assert!(s.rows[28].contains(&message), "{:?}", s.rows[28]);
        assert!(!s.rows[28].contains("sessions"), "{:?}", s.rows[28]);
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
        assert!(s.has("30 lines  ▸") && !s.has("line 1"), "{}", s.text());
        app.update(ctrl('o'));
        let s = render(&app, 100, 40);
        assert!(
            s.has("line 1") && s.has("line 30") && s.has("▾"),
            "{}",
            s.text()
        );
        app.update(ctrl('o'));
        assert!(render(&app, 100, 40).has("30 lines  ▸"));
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
        assert_eq!(
            expanded - collapsed,
            31,
            "the row, its result line and 30 rows instead of one"
        );
        assert!(
            render(&app, 100, 14).has("seq 30"),
            "the top of the transcript is reachable"
        );
    }

    #[test]
    fn browse_mode_toggles_one_item() {
        let mut app = attached();
        long_shell_output(&mut app, 30);
        user_turn_with_long_reply(&mut app, 1, 1);
        long_shell_output(&mut app, 30);
        // The agent writes: the newest call closes.
        events(&mut app, vec![assistant("done")]);
        app.update(press(KeyCode::Up, KeyModifiers::CONTROL)); // newest selected
        app.update(key(KeyCode::Enter));
        let s = resized(&mut app, 100, 60);
        assert_eq!(s.text().matches("30 lines  ▸").count(), 1, "{}", s.text());
        assert_eq!(
            s.text().matches("line 30").count(),
            1,
            "only the newest opened"
        );
        let sel = s.row_with("›");
        assert!(
            s.rows[sel].starts_with("›"),
            "the browse cursor sits in column 0"
        );
        assert!(s.rows[sel].contains("Run seq 30"));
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
        assert!(s.rows[0].starts_with(" ▌ "), "{:?}", s.rows[0]);
        assert!(s.rows[0].contains("turn 7 · pinned"));
        assert!(s.rows[1].is_empty(), "one blank row under it");
        assert!(s.rows[28].contains("lines below"));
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
        assert!(s.rows[0].starts_with(" ▌ word"), "{:?}", s.rows[0]);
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
        assert!(s.rows[0].starts_with(" ▌ "), "{:?}", s.rows[0]);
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
        let at = screen.row_with("Read src/main.rs");
        assert_eq!(
            [
                &screen.rows[at],
                &screen.rows[at + 1],
                &screen.rows[at + 2],
                &screen.rows[at + 3],
                &screen.rows[at + 4],
            ],
            [
                " ⠋ Read src/main.rs",
                " ⠋ Frobnicate x",
                "",
                " ! plugin slow",
                "",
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
        let at = screen.row_with("▌ hello");
        let rows: Vec<String> = screen.rows[at..at + 11]
            .iter()
            .map(|r| squeeze(r))
            .collect();
        assert_eq!(
            rows,
            [
                " ▌ hello",
                "",
                " • hi there",
                "",
                " ⠋ shell ls -la",
                " ● read missing.txt  ▾",
                "   ⎿ second line",
                "     no such file",
                "     second line",
                "",
                " ✗ backend fell over",
            ]
        );
        // In colour, your message is a band across the whole width.
        let coloured = draw_coloured(&app, 80, 24);
        let band = Theme::for_hour(12.0, false).surface(Surface::User).bg;
        let y = u16::try_from(at).unwrap();
        assert!((0..80).all(|x| Some(coloured.buffer[(x, y)].bg) == band));
        assert_eq!(
            coloured.buffer[(0, y + 2)].bg,
            Color::Reset,
            "the agent's is not"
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
            let first = screen.row_with("▌ the quick");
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
        assert_eq!(height, 22);
        assert_eq!(screen.rows[0], "   line 29");
        assert_eq!(screen.rows[height - 1], "   line 50");
        assert!(screen.rows[height].starts_with("──"), "the rule");
        assert!(screen.rows[height + 1].starts_with(" › "), "the input");

        events(&mut app, vec![assistant("the newest line")]);
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[height - 1], " • the newest line");
        assert_eq!(screen.rows[height - 2], "");
    }

    #[test]
    fn the_transcript_honours_the_scroll_offset() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        app.update(Action::Resize(80, 24));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.scroll_offset(), 22);
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[0], "   line 7");
        assert_eq!(screen.rows[21], "   line 28");
        assert!(
            screen.rows[22].starts_with("── ↓ 22 lines below ─"),
            "{:?}",
            screen.rows[22]
        );

        app.update(key(KeyCode::PageUp));
        // The top of the 50 lines: nothing is drawn above them.
        assert_eq!(app.scroll_offset(), 28);
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[0], " • line 1");
        assert_eq!(screen.rows[21], "   line 22");
    }

    #[test]
    fn a_scroll_offset_beyond_the_transcript_is_clamped() {
        let mut app = attached();
        events(&mut app, vec![assistant(&numbered(50))]);
        app.update(Action::Resize(80, 24));
        app.update(key(KeyCode::PageUp));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.scroll_offset(), 28);
        // A taller screen than the model was told of: 38 transcript rows, so
        // the furthest 50 lines scroll is 12.
        let screen = render(&app, 80, 40);
        assert_eq!(screen.rows[0], " • line 1");
        assert_eq!(screen.rows[37], "   line 38");
        // And one that holds the whole transcript, a blank row above the rule.
        let screen = render(&app, 80, 60);
        assert_eq!(screen.rows[6], "");
        assert_eq!(screen.rows[7], " • line 1");
        assert_eq!(screen.rows[56], "   line 50");
        assert_eq!(screen.rows[57], "");
    }

    // ----- input -----

    #[test]
    fn the_input_grows_from_one_to_eight_lines_and_then_scrolls() {
        for lines in 1..=8u16 {
            let mut app = attached();
            events(&mut app, vec![assistant(&numbered(50))]);
            type_lines(&mut app, &numbered(usize::from(lines)));
            let screen = resized(&mut app, 80, 24);
            let top = usize::from(24 - lines);
            assert_eq!(app.transcript_height(), 24 - 1 - lines);
            assert!(screen.rows[top - 1].starts_with("──"), "the rule");
            assert_eq!(screen.rows[top - 2], "   line 50");
            assert_eq!(screen.rows[top], " › line 1");
            for line in 1..usize::from(lines) {
                assert_eq!(screen.rows[top + line], format!("   line {}", line + 1));
            }
            // "line N" is six cells, after the three of the prompt.
            assert_eq!(screen.cursor, Position::new(9, 23));
        }

        let mut app = attached();
        type_lines(&mut app, &numbered(11));
        let screen = resized(&mut app, 80, 24);
        assert_eq!(app.transcript_height(), 15);
        assert_eq!(screen.rows[14], "");
        assert_eq!(screen.rows[16], " › line 4");
        assert_eq!(screen.rows[23], "   line 11");
        assert_eq!(screen.cursor, Position::new(10, 23));

        // Moving up scrolls the input back.
        for _ in 0..9 {
            app.update(key(KeyCode::Up));
        }
        let screen = render(&app, 80, 24);
        assert_eq!(screen.rows[16], " › line 1");
        assert_eq!(screen.rows[23], "   line 8");
        assert_eq!(screen.cursor, Position::new(9, 17));
    }

    #[test]
    fn the_cursor_is_placed_after_wide_characters() {
        let mut app = attached();
        app.update(Action::Paste("你好a".into()));
        let screen = resized(&mut app, 80, 24);
        assert_eq!(screen.rows[23], " › 你好a");
        assert_eq!(screen.cursor, Position::new(8, 23));
        app.update(key(KeyCode::Left));
        app.update(key(KeyCode::Left));
        let screen = render(&app, 80, 24);
        assert_eq!(screen.cursor, Position::new(5, 23));
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(cursor_position(&app, area), Some(Position::new(5, 23)));
    }

    #[test]
    fn a_long_input_line_wraps_and_the_cursor_follows() {
        let mut app = attached();
        // 40 columns leave 37 for the text.
        app.update(Action::Paste("x".repeat(37)));
        let screen = resized(&mut app, 40, 12);
        assert_eq!(screen.rows[10], format!(" › {}", "x".repeat(37)));
        assert_eq!(screen.rows[11], "");
        assert_eq!(screen.cursor, Position::new(3, 11));

        app.update(Action::Paste("好好".into()));
        let screen = render(&app, 40, 12);
        assert_eq!(screen.rows[11], "   好好");
        assert_eq!(screen.cursor, Position::new(7, 11));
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
        // Eight input rows and the rule do not fit in eight rows.
        let screen = resized(&mut app, 40, 8);
        assert_eq!(screen.rows[0], " › line 2");
        assert_eq!(screen.rows[7], "   line 9");
        assert_eq!(screen.cursor, Position::new(9, 7));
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
            s.rows[27].starts_with(" \u{21b3} queued \u{b7} then bump the changelog"),
            "{}",
            s.rows[27]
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
        assert!(s.rows[25].starts_with(" \u{21b3} queued \u{b7} one"));
        assert!(s.rows[26].starts_with(" \u{21b3} queued \u{b7} two"));
        assert!(s.rows[27].starts_with(" +2 more"), "{}", s.rows[27]);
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
            s.rows[28].contains("history \u{203a} car"),
            "{}",
            s.rows[28]
        );
    }

    // ----- no footer: the rule's right -----

    #[test]
    fn the_rule_shows_the_sessions_and_nothing_names_the_agent() {
        let mut app = app();
        let mut active = info("a1b2c3", CWD, 2, SessionState::Running);
        active.queued = 2;
        app.update(Action::Sessions(vec![
            info("s0", "/elsewhere", 1, SessionState::Idle),
            active,
            info("s2", "/elsewhere", 3, SessionState::Idle),
        ]));
        let screen = resized(&mut app, 100, 24);
        assert!(screen.last().starts_with(" ›"), "{}", screen.last());
        assert!(
            screen.rows[22].ends_with(" 2/3 sessions · 2 queued ──"),
            "{}",
            screen.rows[22]
        );
        for gone in ["working", "permissions:", "esc stop", "a1b2c3"] {
            assert!(!screen.has(gone), "{gone:?} in:\n{}", screen.text());
        }
    }

    #[test]
    fn with_no_session_the_rule_says_nothing() {
        let empty = app();
        let screen = render(&empty, 80, 24);
        assert!(!screen.rows[22].contains("sessions"), "{}", screen.rows[22]);
        assert!(!screen.has("no session"), "{}", screen.text());
    }

    #[test]
    fn the_last_row_is_the_input_with_its_accent_prompt() {
        let theme = Theme::for_hour(12.0, false);
        let screen = render_with(&attached(), 80, 24, &theme);
        assert_eq!(screen.buffer[(1, 23)].symbol(), "›");
        assert_eq!(
            screen.buffer[(1, 23)].fg,
            theme.fg(Tone::Accent).fg.unwrap()
        );
    }

    #[test]
    fn a_status_message_takes_the_right_of_the_rule_cut_to_fit() {
        let mut app = attached();
        app.update(ctrl('c'));
        let message = app.status_message().unwrap().to_owned();
        let screen = resized(&mut app, 80, 24);
        assert!(
            screen.rows[22].contains(&format!(" {message} ")),
            "{}",
            screen.rows[22]
        );

        // A message too long for the rule is cut.
        app.update(Action::Disconnected);
        let screen = resized(&mut app, 50, 24);
        assert!(
            screen.rows[22].contains("server conn"),
            "{}",
            screen.rows[22]
        );
        assert!(screen.rows[22].contains('…'), "{}", screen.rows[22]);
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
        assert!(app.hints().is_empty(), "the card lists the keys; no hints");
        assert!(s.rows[28].contains("waiting for you"), "{}", s.text());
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
            24 - top <= 8 + 2,
            "card at most a third, then rule and input"
        );
        assert!(s.rows[23].contains("›"), "{}", s.text());
        assert!(s.has("y allow"), "the keys stay on a clamped card");
    }

    #[test]
    fn a_plugin_approval_uses_the_same_card_with_its_own_keys() {
        use h7_protocol::plugin::{PermissionSet, PluginInfo, PluginState};
        let mut app = attached();
        app.update(Action::PluginApprovalNeeded(Box::new(PluginInfo {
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
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        })));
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
        // blank, border; then the rule and the input.
        assert_eq!(app.transcript_height(), 14);
        assert!(screen.rows[14].starts_with(" ╭ Permission needed"));
        assert!(screen.rows[16].contains("Allow Claude to use shell?"));
        assert!(screen.rows[17].contains("echo hi"));
        assert!(
            screen.rows[19].contains("y allow") && screen.rows[19].contains("v show full input")
        );
        assert!(screen.rows[21].starts_with(" ╰─"));
        assert!(screen.rows[22].starts_with("─"), "the rule");
        assert!(screen.rows[23].starts_with(" › "));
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
        assert_eq!(screen.rows[21], " ✓ You allowed using shell");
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
        // A four-row input leaves two transcript rows even beside a
        // one-row card: no box, so the subject stays on screen.
        app.update(Action::Paste("a\nb\nc\nd".into()));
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
            screen.rows[15].starts_with("┌ shell ─"),
            "{}",
            screen.text()
        );
        let inside = |text: &str| format!("│ {} │", pad(text, 76, &crate::tui::glyphs::UNICODE));
        assert_eq!(screen.rows[16], inside("{"));
        assert_eq!(screen.rows[17], inside("  \"command\": \"echo hi\","));
        assert_eq!(screen.rows[18], inside("  \"timeout\": 5"));
        assert_eq!(screen.rows[19], inside("}"));
        assert!(screen.rows[20].starts_with("└ v closes ─"));
        assert!(
            screen.rows[21].contains("y allow") && screen.rows[21].contains("v hide full input")
        );
        assert_eq!(screen.rows[14], "   line 44");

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
        // Five transcript rows: the borders and three rows inside; the card
        // is its key row alone.
        assert!(screen.rows[0].starts_with("┌ shell ─"));
        let inside = |text: &str| format!("│ {} │", pad(text, 36, &crate::tui::glyphs::UNICODE));
        assert_eq!(screen.rows[1], inside("{"));
        assert_eq!(screen.rows[2], inside("  \"key00\": 0,"));
        assert_eq!(screen.rows[3], inside("…"));
        assert!(screen.rows[4].starts_with("└ v closes ─"));
        assert!(screen.rows[5].contains("y allow"), "{}", screen.text());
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
    fn a_suspended_session_says_so_in_the_switcher() {
        let mut session = info("s9", "/x", 9, SessionState::Idle);
        session.suspended = true;
        let mut app = attached_with(vec![session]);
        app.update(ctrl('s'));
        let s = resized(&mut app, 100, 30);
        assert!(s.has("▎ ⏸ s9") && s.has("suspended"), "{}", s.text());
    }

    #[test]
    fn the_rule_says_reconnecting() {
        let mut app = attached();
        app.update(Action::Reconnecting);
        let s = resized(&mut app, 80, 20);
        assert!(s.has("reconnecting"), "{}", s.text());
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
                    context_tokens: None,
                    context_window: None,
                },
            ],
        );
        app.update(ctrl('s'));
        let s = resized(&mut app, 120, 30);
        assert!(s.has("forty-two") && !s.has("open to load"), "{}", s.text());
        assert!(s.has("1.5k tokens"), "{}", s.text());
        assert!(!s.has("$"), "no cost anywhere: {}", s.text());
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
        app.set_keymap(keys::Keymap::default());
        app.update(key(KeyCode::F(1)));
        let s = resized(&mut app, 100, 44);
        assert!(!s.text().contains('…'), "{}", s.text());
        assert!(!s.rows[s.row_with("Transcript")].contains("Input"));
        for group in ["Input", "Transcript", "Sessions", "Approval", "Panels"] {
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
                &keys::Keymap::default(),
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
        let keymap = keys::Keymap::default();
        let lines = help_layout(86, 80, ascii, &[], &[], &keymap);
        assert!(
            lines
                .iter()
                .any(|l| l.text.contains("up/down") && l.text.contains("input history"))
        );
        assert!(lines.iter().all(|l| !l.text.contains('↑')));
        let unicode = &super::super::glyphs::UNICODE;
        let lines = help_layout(86, 80, unicode, &[], &[], &keymap);
        assert!(
            lines
                .iter()
                .any(|l| l.text.contains("↑↓") && l.text.contains("input history"))
        );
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
        use h7_protocol::ui::{LiveValue, Segment};
        with_bar(
            &mut app,
            Region::Statusline,
            vec![
                Segment::live(LiveValue::Backend),
                Segment::text(" · "),
                Segment::live(LiveValue::Model),
            ],
        );
        let screen = resized(&mut app, 80, 24);
        clean(&screen);
        assert!(
            screen.last().starts_with("cl\u{fffd}aude x · op\u{fffd}us"),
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
        app.set_keymap(keys::Keymap::default());
        app.update(key(KeyCode::F(1)));
        assert_eq!(*app.mode(), Mode::Help);
        let screen = resized(&mut app, 80, 30);
        assert!(screen.has("┌ Keys ─"));
        assert!(screen.has("any key closes"));
        for (title, rows) in keys::help(&keys::Keymap::default()) {
            assert!(screen.has(&title), "no {title:?} in:\n{}", screen.text());
            for (keys, _) in rows {
                // Sections side by side truncate a long key list (with `…`).
                let probe: String = keys.chars().take(16).collect();
                assert!(screen.has(&probe), "no {keys:?} in:\n{}", screen.text());
            }
        }
        assert!(screen.has(&format!("│ Input{}│", " ".repeat(72))));
        assert!(screen.has(&format!(
            "  {}  send (starts a",
            pad("enter", 22, &crate::tui::glyphs::UNICODE)
        )));
        // Nothing is left out.
        assert!(!screen.has("│ … "), "{}", screen.text());
        // The input is still there under the overlay.
        assert!(screen.last().starts_with(" ›"), "{}", screen.last());
    }

    #[test]
    fn help_is_one_column_where_that_fits() {
        let lines = help_lines(86, 60, &[], &[]);
        // The sections, their titles, the blank lines between them and the
        // Commands section (its title; no command is listed).
        let help = keys::help(&keys::Keymap::default());
        let rows: usize = help.iter().map(|(_, rows)| rows.len() + 1).sum();
        assert_eq!(lines.len(), rows + help.len() + 1);
        for (_, section) in &help {
            for (keys, what) in section {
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
        assert!(resized(&mut fixtures[0], 40, 8).last().starts_with(" ›"));
        assert_eq!(resized(&mut fixtures[0], 7, 1).rows, ["termina"]);
    }

    // ----- the intro screen -----

    #[test]
    fn a_short_transcript_sits_against_the_rule() {
        let mut app = attached();
        events(&mut app, vec![assistant("hello")]);
        let s = resized(&mut app, 100, 30);
        assert!(!s.has("╭"), "{}", s.text());
        assert_eq!(
            s.row_with("• hello"),
            26,
            "right above the blank row over the rule"
        );
    }

    #[test]
    fn questions_show_in_the_inline_picker() {
        let capabilities = ["turns", "approvals", "unsubscribe", "questions"].map(str::to_owned);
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
            SessionState::Running,
        )]));
        events(
            &mut app,
            vec![AgentEvent::ApprovalRequested {
                id: "q1".into(),
                tool: "AskUserQuestion".into(),
                kind: ToolKind::Other,
                input: json!({"questions": [{
                    "question": "Which tools?",
                    "header": "Stack",
                    "multiSelect": true,
                    "options": [
                        {"label": "plain JS", "description": "No build step"},
                        {"label": "TypeScript", "description": "Types and a compiler"},
                    ],
                }]}),
            }],
        );
        let s = resized(&mut app, 100, 30);
        let title = s.row_with("Which tools?");
        assert!(s.rows[title].contains("Stack"), "{}", s.text());
        assert!(
            s.has("[ ] plain JS") && s.has("No build step"),
            "{}",
            s.text()
        );
        assert!(s.has("Other…") && s.has("space ticks"), "{}", s.text());
        assert!(!s.has("AskUserQuestion"), "no approval card: {}", s.text());
    }

    #[test]
    fn with_no_session_the_intro_is_centred_both_ways() {
        let mut a = app();
        let s = resized(&mut a, 80, 30);
        let version = format!("h7 v{}", env!("CARGO_PKG_VERSION"));
        assert!(s.has(&version), "{}", s.text());
        assert!(s.has("██╗  ██╗███████╗"));
        for (key, what) in INTRO_KEYS {
            let pair = format!("{key:<16} {what}");
            assert!(s.has(&pair), "{pair}");
        }
        assert!(!s.has("Three things to try"));
        // Centred: the logo's first row starts left of the middle, the block
        // has room on both sides, and blank rows above and below.
        let top = s.row_with("██╗  ██╗");
        let logo = &s.rows[top];
        let left = logo.len() - logo.trim_start().len();
        assert!(left > 20 && left < 40, "{left}");
        let bottom = s.row_with("permission mode") + 1;
        let above = top;
        assert!(s.rows[0].trim().is_empty() && above > 3, "{above}");
        assert!(bottom < s.rows.len(), "{bottom}");
    }

    #[test]
    fn a_short_area_drops_the_logo_and_keeps_the_text() {
        let mut a = app();
        let s = resized(&mut a, 80, 12);
        assert!(!s.has("██"), "{}", s.text());
        assert!(s.has("h7 v") && s.has("permission mode") && s.has("commands"));
    }

    #[test]
    fn the_intro_names_the_agent_and_has_an_ascii_logo() {
        let a = app();
        let rows = intro_rows("0.5.0", &a.status_facts(), "~/p", &ASCII, true);
        let text: Vec<String> = rows.iter().map(rows::Row::text).collect();
        assert!(text.iter().all(|t| t.is_ascii()), "{text:?}");
        assert!(text[0].contains("_   _"), "{text:?}");
        let facts = text.iter().find(|t| t.contains("h7 v0.5.0")).unwrap();
        assert!(facts.ends_with("~/p"), "{facts}");
        let key = text.iter().find(|t| t.contains("to start")).unwrap();
        assert!(key.contains("type a message   to start"), "{key}");
        let bare = intro_rows("0.5.0", &a.status_facts(), "~/p", &ASCII, false);
        assert_eq!(bare.len(), 6);
    }

    #[test]
    fn a_session_with_an_empty_transcript_shows_no_hint() {
        let mut app = attached();
        let screen = resized(&mut app, 80, 24);
        assert!(!screen.has(EMPTY_HINT));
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
                    context_tokens: None,
                    context_window: None,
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
        assert!(s.rows[27].contains(NO_MATCH), "{}", s.text());
        assert!(
            !s.rows[28].contains("command"),
            "the rule says command only for an exact match"
        );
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
            binding("ctrl+o", "notes", "", "p"),
            binding("ctrl+n", "new", "", "p"),
        ];
        let lines = help_lines(86, 60, &[], &keys);
        let texts: Vec<&str> = lines.iter().map(|(_, l)| l.trim()).collect();
        assert!(texts.contains(&"Plugin keys"), "{texts:?}");
        assert!(
            texts.contains(&"ctrl+g  /review README.md bugs  (review)"),
            "{texts:?}"
        );
        assert!(
            texts.contains(&"ctrl+o  /notes  (p) (shadowed)"),
            "{texts:?}"
        );
        assert!(texts.contains(&"ctrl+n  /new  (p)"), "{texts:?}");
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
            app.set_keymap(keys::Keymap::classic());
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
                    text: None,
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
    fn the_rule_carries_spinner_and_phase_but_no_time() {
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
        let rule = &s.rows[28];
        assert!(rule.starts_with("─ ⠋ Running cargo test ─"), "{rule}");
        assert!(
            !rule.contains("esc") && !rule.contains("↑") && !rule.contains("12s"),
            "no keys, tokens or time in the rule"
        );
        // The running tool row shows its own clock.
        let row = &s.rows[s.row_with("Run cargo test")];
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
        assert!(s.rows[28].starts_with("─ ◌ thinking"), "{}", s.rows[28]);
        assert!(s.rows[29].contains("type to queue a message for after this turn"));
    }

    #[test]
    fn waiting_says_so_in_the_rule() {
        let mut app = attached();
        start_turn(&mut app);
        events(&mut app, vec![request()]);
        let s = resized(&mut app, 100, 30);
        assert!(s.rows[28].contains("waiting for you"), "{}", s.rows[28]);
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
        assert!(!s.rows[28].contains("thinking"));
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
            mentions: Vec::new(),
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
        assert!(s.last().starts_with(" › /m"), "{:?}", s.last());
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
        // The highlighted row is not run: Enter runs what is typed, and a
        // bare `/model` asks for the models of its picker.
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            effects.iter().any(|e| matches!(
                e,
                crate::tui::app::Effect::Complete { name, .. } if name == "model"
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
        type_text(&mut app, "/cm");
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

    // ----- the header, the status line and inline pickers -----

    #[test]
    fn a_header_and_a_status_line_take_one_row_each_and_align_their_segments() {
        use h7_protocol::ui::{Align, LiveValue, Segment};
        let mut app = attached();
        let mut model = Segment::live(LiveValue::Model);
        model.align = Align::Right;
        let mut name = Segment::text("h7.dev");
        name.bold = true;
        with_bar(&mut app, Region::Header, vec![name, model]);
        let s = resized(&mut app, 80, 24);
        assert!(s.rows[0].starts_with("h7.dev"), "{:?}", s.rows[0]);
        assert!(s.rows[0].ends_with("opus"), "{:?}", s.rows[0]);
        assert_eq!(display_width(&s.rows[0]), 80, "right against the edge");
        assert!(s.buffer[(0, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(app.transcript_height(), 21, "the header's row comes off it");
        assert!(s.last().starts_with(" ›"), "no status line yet");

        let mut mode = Segment::live(LiveValue::Mode);
        mode.align = Align::Center;
        with_bar(&mut app, Region::Statusline, vec![mode]);
        let s = resized(&mut app, 80, 24);
        assert!(s.rows[0].is_empty(), "the snapshot replaced the header");
        let last = s.last();
        assert_eq!(last.trim(), "ask first", "{last:?}");
        let at = cells(display_width(&last[..last.find("ask").unwrap()]));
        assert_eq!(at, (80 - 9) / 2, "centred");
        assert!(s.rows[22].starts_with(" ›"), "the input above it");
    }

    #[test]
    fn the_bypass_tag_stays_on_the_input_row_whatever_plugins_draw() {
        use h7_protocol::ui::{Align, Segment};
        let mut app = attached_in_mode("bypassPermissions");
        let mut wide = Segment::text("x".repeat(200));
        wide.align = Align::Right;
        with_bar(&mut app, Region::Statusline, vec![wide.clone()]);
        let s = resized(&mut app, 80, 24);
        assert!(s.rows[22].starts_with(" ›") && s.rows[22].ends_with(" bypass"));
        assert!(s.last().starts_with("xxx"), "{:?}", s.last());
    }

    #[test]
    fn a_plugin_s_inline_picker_takes_over_the_input_area_labelled_plugin() {
        use h7_protocol::ui::{ListItem, PanelSpec, Span, UiEventKind, UiSnapshot, Widget};
        let mut app = attached();
        let items = ["Red", "Green", "Blue"]
            .iter()
            .enumerate()
            .map(|(i, text)| ListItem {
                id: (i + 1).to_string(),
                text: vec![Span::plain(*text)],
                hint: vec![Span::plain("colour")],
            })
            .collect();
        app.update(Action::UiSnapshot(UiSnapshot {
            rev: 1,
            panels: vec![PanelSpec {
                id: "p/pick".into(),
                plugin: "p".into(),
                region: Region::Inline,
                title: "Colour".into(),
                order: 0,
                width: None,
                height: None,
                session: None,
                client: None,
                events: vec![UiEventKind::Submit],
                widget: Widget::Picker {
                    placeholder: "type to filter".into(),
                    items,
                    text: None,
                },
            }],
        }));
        let s = resized(&mut app, 100, 30);
        let title = s.row_with("[plugin] Colour");
        assert!(
            s.rows[title].contains("[plugin] Colour · p"),
            "{}",
            s.text()
        );
        let red = s.row_with("Red");
        assert!(s.rows[red].contains('›'), "the first row is selected");
        assert!(title < red && red < 28, "above the rule: {}", s.text());
        assert!(s.has("type to filter"));
        assert!(s.rows[28].starts_with("──") && s.last().starts_with(" ›"));
        // The same card as /permissions: its left edge and width.
        let card = &s.rows[title];
        assert!(card.starts_with(" ╭"), "{card:?}");

        assert_eq!(cursor_position(&app, Rect::new(0, 0, 100, 30)), None);
        type_text(&mut app, "bl");
        let s = render(&app, 100, 30);
        assert!(
            s.has("› bl") && s.has("Blue") && !s.has("Red"),
            "{}",
            s.text()
        );
        type_text(&mut app, "zz");
        let s = render(&app, 100, 30);
        assert!(s.has("no match"), "the picker stays: {}", s.text());
    }

    #[test]
    fn model_opens_the_same_inline_picker_and_enter_switches() {
        let mut app = attached_with_model_arg(&["opus", "sonnet"], "opus");
        type_text(&mut app, "/model");
        app.update(key(KeyCode::Enter));
        assert!(
            matches!(app.mode(), Mode::Pick { command, selected: 0, .. } if command == "model"),
            "{:?}",
            app.mode()
        );
        let s = resized(&mut app, 100, 30);
        assert!(s.has("Model · claude"), "{}", s.text());
        let opus = s.row_with("opus");
        assert!(s.rows[opus].contains("current") && s.rows[opus].contains('›'));
        assert!(s.has("sonnet"));
        assert!(s.rows[28].starts_with("──") && s.last().starts_with(" ›"));
        app.update(key(KeyCode::Down));
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            effects.iter().any(|e| matches!(
                e,
                crate::tui::app::Effect::RunCommand { name, args, .. }
                    if name == "model" && args == "sonnet"
            )),
            "{effects:?}"
        );
        assert_eq!(*app.mode(), Mode::Normal);
    }
}
