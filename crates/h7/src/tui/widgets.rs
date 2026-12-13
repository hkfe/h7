//! The core widgets plugins describe, drawn with the TUI's own styles.
//!
//! A sidebar panel has a `│` rule down its left edge and a title row; a bottom
//! panel starts with a titled rule; an overlay is a rounded card. Lists in an
//! overlay go through the one shared list (`popup::draw_list`). Nothing sets a
//! background: cards clear the cells they cover.

use h7_protocol::event::NoticeLevel;
use h7_protocol::ui::{
    Align, Column, ListItem, Paint, PanelSpec, Region, Segment, Span, StyleToken, TableRow, Widget,
};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};

use super::diff;
use super::glyphs::{Glyphs, UNICODE};
use super::popup::{self, Entry, Lead, LeadStyle, ListView};
use super::rows::{Row, Seg};
use super::theme::{Theme, Tone};
use super::transcript::{display_width, plugin_diff_rows, truncate};
use super::ui::{ShownSegment, ShownToast};
use super::view::{cells, centered, one_line, put};

pub const PICKER_ROWS: u16 = 12;

/// The widest an overlay grows, borders included.
const OVERLAY_WIDTH: u16 = 80;

/// The widest a diff overlay grows: code wants the room.
const DIFF_OVERLAY_WIDTH: u16 = 124;

/// The most toasts shown at once.
const MAX_TOASTS: usize = 3;

/// The share of the width a toast may take, in percent.
const TOAST_PERCENT: u16 = 40;

/// The least a toast may be cut to.
const TOAST_MIN: u16 = 12;

/// Cells in a progress bar.
const BAR_CELLS: usize = 10;

/// One panel as the view draws it.
pub struct PanelView<'a> {
    pub spec: &'a PanelSpec,
    pub selected: usize,
    pub focused: bool,
    /// A picker's query (empty for panels), or what is typed in its
    /// free-text line while `typing`.
    pub query: &'a str,
    /// A picker's free-text line has the keys: `query` is the text.
    pub typing: bool,
    /// The glyphs of the terminal: the selection marker.
    pub g: &'static Glyphs,
}

/// The tone a plugin's style token maps to (`Title` is bold text; the bold
/// part is lost where only a tone fits).
fn tone_of(token: StyleToken) -> Tone {
    match token {
        StyleToken::Text | StyleToken::Title => Tone::Text,
        StyleToken::Dim => Tone::Dim,
        StyleToken::Accent => Tone::Accent,
        StyleToken::Code => Tone::Code,
        StyleToken::Ok => Tone::Ok,
        StyleToken::Warn => Tone::Warn,
        StyleToken::Error => Tone::Err,
    }
}

/// Writes spans from (x, y), each in its token's style, cut at `max` cells;
/// returns the cells used.
#[allow(clippy::too_many_arguments)]
fn put_spans(
    buf: &mut Buffer,
    area: Rect,
    x: u16,
    y: u16,
    spans: &[Span],
    max: usize,
    theme: &Theme,
    g: &Glyphs,
) -> usize {
    let mut used = 0;
    for span in spans {
        if used >= max {
            break;
        }
        let text = truncate(&one_line(&span.text), max - used, g);
        put(
            buf,
            area,
            x.saturating_add(cells(used)),
            y,
            &text,
            theme.token(span.style),
        );
        used += display_width(&text);
    }
    used
}

fn spans_width(spans: &[Span]) -> usize {
    spans
        .iter()
        .map(|s| display_width(&one_line(&s.text)))
        .sum()
}

fn clear(buf: &mut Buffer, area: Rect) {
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            buf[(x, y)].reset();
        }
    }
}

/// `plugin · Title`, or just the plugin when it has no title.
fn label(spec: &PanelSpec, g: &Glyphs) -> String {
    let plugin = one_line(&spec.plugin);
    if spec.title.is_empty() {
        plugin
    } else {
        format!("{plugin} {} {}", g.sep, one_line(&spec.title))
    }
}

/// A sidebar or bottom panel in `area`.
pub fn draw_panel(buf: &mut Buffer, area: Rect, view: &PanelView, theme: &Theme) {
    let area = area.intersection(buf.area);
    let g = view.g;
    if area.width < 4 || area.height < 2 {
        return;
    }
    clear(buf, area);
    let title = label(view.spec, g);
    let hint = if view.focused { "esc back" } else { "" };
    let inner = if view.spec.region == Region::Sidebar {
        let edge = if view.focused {
            theme.fg(Tone::Accent)
        } else {
            theme.rule()
        };
        for y in area.y..area.bottom() {
            put(buf, area, area.x, y, g.v, edge);
        }
        let room = usize::from(area.width.saturating_sub(3));
        let shown = truncate(&title, room, g);
        put(
            buf,
            area,
            area.x + 2,
            area.y,
            &shown,
            theme.fg(Tone::Muted).add_modifier(Modifier::BOLD),
        );
        let used = display_width(&shown);
        if !hint.is_empty() && used + display_width(hint) + 2 < room {
            let x = area.right().saturating_sub(cells(display_width(hint)) + 1);
            put(buf, area, x, area.y, hint, theme.fg(Tone::Dim));
        }
        Rect::new(
            area.x + 2,
            area.y + 1,
            area.width - 2,
            area.height.saturating_sub(1),
        )
    } else {
        for x in area.x..area.right() {
            put(buf, area, x, area.y, g.h, theme.rule());
        }
        let text = format!(
            " {} ",
            truncate(&title, usize::from(area.width).saturating_sub(6), g)
        );
        put(
            buf,
            area,
            area.x + 2,
            area.y,
            &text,
            theme.fg(Tone::Muted).add_modifier(Modifier::BOLD),
        );
        if !hint.is_empty() {
            let text = format!(" {hint} ");
            let w = cells(display_width(&text));
            let x = area.right().saturating_sub(w + 2);
            if x > area.x + 2 + cells(display_width(&title)) + 3 {
                put(buf, area, x, area.y, &text, theme.fg(Tone::Dim));
            }
        }
        Rect::new(
            area.x + 1,
            area.y + 1,
            area.width - 2,
            area.height.saturating_sub(1),
        )
    };
    if inner.is_empty() {
        return;
    }
    draw_widget(buf, inner, view, theme);
}

/// An entry for the shared list: the item's spans as styled lead pieces
/// (cut so they leave room for the hint), its hint as the tag.
fn entry(item: &ListItem, room: usize, g: &Glyphs) -> Entry {
    let hint_width = spans_width(&item.hint).min(room / 3);
    let mut budget = room.saturating_sub(hint_width + if hint_width > 0 { 2 } else { 0 });
    let mut lead = Vec::new();
    for span in &item.text {
        if budget == 0 {
            break;
        }
        let text = truncate(&one_line(&span.text), budget, g);
        budget -= display_width(&text).min(budget);
        lead.push(Lead {
            text,
            style: if span.style == StyleToken::Title {
                LeadStyle::Strong(Tone::Text)
            } else {
                LeadStyle::Tone(tone_of(span.style))
            },
        });
    }
    let tag = item
        .hint
        .iter()
        .map(|s| one_line(&s.text))
        .collect::<String>();
    let tag_tone = item
        .hint
        .first()
        .map(|s| tone_of(s.style))
        .filter(|t| *t != Tone::Dim);
    Entry {
        label: String::new(),
        detail: String::new(),
        tag: truncate(&tag, hint_width, g),
        current: false,
        disabled: None,
        danger: false,
        lead,
        tag_tone,
    }
}

/// The title of a card, written over its top border.
fn title_on_border(buf: &mut Buffer, card: Rect, title: &str, theme: &Theme, g: &Glyphs) {
    let room = usize::from(card.width.saturating_sub(6));
    let text = format!(" {} ", truncate(title, room, g));
    put(
        buf,
        card,
        card.x + 1,
        card.y,
        &text,
        theme.fg(Tone::Muted).add_modifier(Modifier::BOLD),
    );
}

/// Dim keys on the bottom border of a card, where they fit.
fn keys_on_border(buf: &mut Buffer, card: Rect, keys: &str, theme: &Theme) {
    if card.height < 2 || usize::from(card.width) < display_width(keys) + 24 {
        return;
    }
    put(
        buf,
        card,
        card.x + 2,
        card.bottom() - 1,
        keys,
        theme.fg(Tone::Dim),
    );
}

/// Centred over `area`; returns where the picker's query cursor goes, if it
/// is a picker.
pub fn draw_overlay(
    buf: &mut Buffer,
    area: Rect,
    view: &PanelView,
    theme: &Theme,
) -> Option<Position> {
    let g = view.g;
    let is_diff = matches!(view.spec.widget, Widget::Diff { .. });
    let widest = if is_diff {
        DIFF_OVERLAY_WIDTH
    } else {
        OVERLAY_WIDTH
    };
    let width = area.width.saturating_sub(4).min(widest);
    let title = label(view.spec, g);
    let (items, shown, picker, empty): (&[ListItem], Vec<usize>, Option<&str>, &str) =
        match &view.spec.widget {
            Widget::List { items, empty } => (items, (0..items.len()).collect(), None, empty),
            Widget::Picker {
                placeholder, items, ..
            } => (items, filter(items, view.query), Some(placeholder), ""),
            _ => {
                let rows = natural_rows(&view.spec.widget).max(1);
                let card = centered(area, width, rows.saturating_add(2));
                if card.width < 6 || card.height < 3 {
                    return None;
                }
                popup::draw_card_frame(buf, card, theme, g);
                title_on_border(buf, card, &title, theme, g);
                let keys = if is_diff && natural_rows(&view.spec.widget) > card.height - 2 {
                    format!(" {} scroll {} esc close ", g.updown, g.sep)
                } else {
                    " esc close ".to_owned()
                };
                keys_on_border(buf, card, &keys, theme);
                let inner = Rect::new(
                    card.x + 2,
                    card.y + 1,
                    card.width - 4,
                    card.height.saturating_sub(2),
                );
                draw_widget(buf, inner, view, theme);
                return None;
            }
        };
    let room = usize::from(width).saturating_sub(8);
    let entries: Vec<Entry> = items.iter().map(|i| entry(i, room, g)).collect();
    let ranked: Vec<(usize, Vec<usize>)> = shown.iter().map(|&i| (i, Vec::new())).collect();
    let fit = usize::from(area.height.saturating_sub(4)).max(1);
    let max_rows = items
        .len()
        .min(usize::from(PICKER_ROWS))
        .min(fit)
        .max(usize::from(ranked.is_empty()));
    let list = ListView {
        entries: &entries,
        ranked: &ranked,
        selected: view.selected,
        max_rows,
        show_detail: false,
        note: None,
        min_rows: max_rows,
    };
    let seg = [Seg::new(title.clone(), Tone::Muted).bold()];
    let card = if ranked.is_empty() {
        let card = centered(area, width, 5);
        popup::draw_card_frame(buf, card, theme, g);
        title_on_border(buf, card, &title, theme, g);
        let text = if picker.is_some() {
            "no match"
        } else {
            &one_line(empty)
        };
        put(buf, card, card.x + 2, card.y + 3, text, theme.fg(Tone::Dim));
        card
    } else {
        let card = centered(area, width, list.height());
        popup::draw_list(buf, card, &seg, &list, theme, g);
        card
    };
    let keys = if picker.is_some() {
        format!(" enter choose {} esc close ", g.sep)
    } else {
        " esc close ".to_owned()
    };
    keys_on_border(buf, card, &keys, theme);
    let placeholder = picker?;
    let y = card.y + 1;
    let query = one_line(view.query);
    put(buf, card, card.x + 2, y, "/", theme.fg(Tone::Accent));
    if query.is_empty() {
        put(
            buf,
            card,
            card.x + 4,
            y,
            &truncate(
                &one_line(placeholder),
                usize::from(card.width.saturating_sub(7)),
                g,
            ),
            theme.fg(Tone::Dim),
        );
    } else {
        put(buf, card, card.x + 4, y, &query, theme.fg(Tone::Text));
        put(
            buf,
            card,
            card.x + 4 + cells(display_width(&query)),
            y,
            g.cursor,
            theme.fg(Tone::Accent),
        );
    }
    let x = card
        .x
        .saturating_add(4)
        .saturating_add(cells(display_width(&query)))
        .min(card.right().saturating_sub(3));
    Some(Position::new(x, y))
}

/// The newest toast at the top, each on one row at the top right of `area`:
/// a thin bar in the level's tone, then `plugin · text`. At most three, cut
/// to 40 % of the width.
pub fn draw_toasts(buf: &mut Buffer, area: Rect, toasts: &[ShownToast], theme: &Theme, g: &Glyphs) {
    let area = area.intersection(buf.area);
    let percent = usize::from(area.width) * usize::from(TOAST_PERCENT) / 100;
    let max = percent
        .max(usize::from(TOAST_MIN))
        .min(usize::from(area.width));
    if max < 4 {
        return;
    }
    for (y, toast) in (area.y..area.bottom()).zip(toasts.iter().rev().take(MAX_TOASTS)) {
        let tone = match toast.level {
            NoticeLevel::Warn => Tone::Warn,
            NoticeLevel::Error => Tone::Err,
            NoticeLevel::Info => Tone::Accent,
        };
        let plugin = one_line(&toast.plugin);
        let body = truncate(
            &format!("{plugin} {} {}", g.sep, one_line(&toast.text)),
            max - 2,
            g,
        );
        let width = cells(display_width(&body) + 2);
        let row = Rect::new(area.right() - width, y, width, 1);
        clear(buf, row);
        put(buf, row, row.x, y, g.thin_bar, theme.fg(tone));
        put(
            buf,
            row,
            row.x + 1,
            y,
            &format!(" {body}"),
            theme.fg(Tone::Text),
        );
    }
}

fn draw_widget(buf: &mut Buffer, inner: Rect, view: &PanelView, theme: &Theme) {
    let g = view.g;
    match &view.spec.widget {
        Widget::Text { lines } => {
            let fits = lines.len() <= usize::from(inner.height);
            for (y, line) in (inner.y..inner.bottom()).zip(lines) {
                if y + 1 == inner.bottom() && !fits {
                    put(buf, inner, inner.x, y, g.fold, theme.fg(Tone::Dim));
                } else {
                    put_spans(
                        buf,
                        inner,
                        inner.x,
                        y,
                        line,
                        usize::from(inner.width),
                        theme,
                        g,
                    );
                }
            }
        }
        Widget::List { items, empty } => {
            if items.is_empty() {
                put(
                    buf,
                    inner,
                    inner.x,
                    inner.y,
                    &one_line(empty),
                    theme.fg(Tone::Dim),
                );
            } else {
                let entries: Vec<Entry> = items
                    .iter()
                    .map(|i| entry(i, usize::from(inner.width).saturating_sub(4), g))
                    .collect();
                let ranked: Vec<(usize, Vec<usize>)> =
                    (0..items.len()).map(|i| (i, Vec::new())).collect();
                let list = ListView {
                    entries: &entries,
                    ranked: &ranked,
                    selected: view.selected,
                    max_rows: usize::from(inner.height),
                    show_detail: false,
                    note: None,
                    min_rows: 0,
                };
                popup::draw_rows(buf, inner, &list, view.focused, theme, g);
            }
        }
        Widget::Diff { text } => draw_diff(buf, inner, text, view.selected, theme, g),
        // Drawn by `draw_overlay` (or `draw_bar`) only.
        Widget::Picker { .. } | Widget::Bar { .. } | Widget::Unknown => {}
        Widget::Table { columns, rows } => draw_table(buf, inner, columns, rows, view, theme, g),
        Widget::Progress { value, label } => {
            let label = one_line(label);
            let accent = theme.fg(Tone::Accent);
            match value {
                Some(value) => {
                    let value = if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    // `value` is in 0..=1 and the counts are tiny.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let step = |n: usize| ((n as f64) * value).round() as usize;
                    if inner.width == 1 {
                        let level = g.level.get(step(g.level.len() - 1)).copied();
                        put(buf, inner, inner.x, inner.y, level.unwrap_or(" "), accent);
                        return;
                    }
                    let filled = step(BAR_CELLS).min(BAR_CELLS);
                    let mut text = format!(
                        "{}{} {:.0}%",
                        g.guard_on.repeat(filled),
                        g.guard_off.repeat(BAR_CELLS - filled),
                        value * 100.0
                    );
                    if !label.is_empty() {
                        text = format!("{text} {label}");
                    }
                    put(buf, inner, inner.x, inner.y, &text, accent);
                }
                None => put(
                    buf,
                    inner,
                    inner.x,
                    inner.y,
                    &format!("{} {label}", g.fold),
                    theme.fg(Tone::Dim),
                ),
            }
        }
    }
}

fn draw_table(
    buf: &mut Buffer,
    inner: Rect,
    columns: &[Column],
    rows: &[TableRow],
    view: &PanelView,
    theme: &Theme,
    g: &Glyphs,
) {
    if columns.is_empty() {
        return;
    }
    // Two cells for the selection marker, two between columns.
    let mut remaining = usize::from(inner.width).saturating_sub(2);
    let mut widths = Vec::with_capacity(columns.len());
    for (index, column) in columns.iter().enumerate() {
        let width = if index + 1 == columns.len() {
            remaining
        } else {
            let natural = column.width.map(usize::from).unwrap_or_else(|| {
                rows.iter()
                    .filter_map(|r| r.cells.get(index))
                    .map(|c| display_width(&one_line(&c.text)))
                    .chain([display_width(&one_line(&column.title))])
                    .max()
                    .unwrap_or(0)
            });
            natural.min(remaining)
        };
        remaining = remaining.saturating_sub(width + 2);
        widths.push(width);
    }
    let mut x = inner.x + 2;
    for (column, width) in columns.iter().zip(&widths) {
        put(
            buf,
            inner,
            x,
            inner.y,
            &truncate(&one_line(&column.title), *width, g),
            theme.fg(Tone::Muted).add_modifier(Modifier::BOLD),
        );
        x = x.saturating_add(cells(width + 2));
    }
    let body = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let height = usize::from(body.height);
    let selected = view.selected.min(rows.len().saturating_sub(1));
    let top = selected.saturating_sub(height.saturating_sub(1));
    for (y, (index, row)) in (body.y..body.bottom()).zip(rows.iter().enumerate().skip(top)) {
        if view.focused && index == selected {
            let mut x = body.x + 2;
            for (cell, width) in row.cells.iter().zip(&widths) {
                put_spans(
                    buf,
                    body,
                    x,
                    y,
                    std::slice::from_ref(cell),
                    *width,
                    theme,
                    g,
                );
                x = x.saturating_add(cells(width + 2));
            }
            buf.set_style(
                Rect::new(body.x, y, body.width, 1),
                Style::new().add_modifier(Modifier::BOLD),
            );
            put(buf, body, body.x, y, view.g.prompt, theme.selection);
            continue;
        }
        let mut x = body.x + 2;
        for (cell, width) in row.cells.iter().zip(&widths) {
            put_spans(
                buf,
                body,
                x,
                y,
                std::slice::from_ref(cell),
                *width,
                theme,
                g,
            );
            x = x.saturating_add(cells(width + 2));
        }
    }
}

/// Indices of `items` matching every whitespace-separated word of `query`
/// (case-insensitive, in text or hint).
pub fn filter(items: &[ListItem], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            let hay = item
                .text
                .iter()
                .chain(&item.hint)
                .map(|s| s.text.to_lowercase())
                .collect::<Vec<_>>()
                .join(" ");
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

/// The colour a segment asks for, as this theme can show it: none without
/// colour.
fn paint(paint: Option<&str>, theme: &Theme) -> Option<Color> {
    if !theme.color() {
        return None;
    }
    match Paint::parse(paint?)? {
        Paint::Token(token) => theme.token(token).fg,
        Paint::Rgb(r, g, b) => Some(Color::Rgb(r, g, b)),
    }
}

/// How a bar segment is drawn: its tone, then `fg`, `bg` and the modifiers.
pub fn segment_style(segment: &Segment, theme: &Theme) -> Style {
    let mut style = theme.token(segment.tone);
    if let Some(fg) = paint(segment.fg.as_deref(), theme) {
        style = style.fg(fg);
    }
    if let Some(bg) = paint(segment.bg.as_deref(), theme) {
        style = style.bg(bg);
    }
    for (on, modifier) in [
        (segment.bold, Modifier::BOLD),
        (segment.italic, Modifier::ITALIC),
        (segment.underline, Modifier::UNDERLINED),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    style
}

/// The segments that fit in `width` cells: while they are too wide, the one
/// of lowest priority goes (the later one of equal priority first). One
/// left over that is still too wide is cut.
pub fn fit_segments(segments: &[ShownSegment], width: usize, g: &Glyphs) -> Vec<ShownSegment> {
    let mut kept: Vec<ShownSegment> = segments
        .iter()
        .map(|s| ShownSegment {
            text: one_line(&s.text),
            ..s.clone()
        })
        .collect();
    let total = |kept: &[ShownSegment]| kept.iter().map(|s| display_width(&s.text)).sum::<usize>();
    while kept.len() > 1 && total(&kept) > width {
        let lowest = kept
            .iter()
            .enumerate()
            .min_by(|(i, a), (j, b)| a.priority.cmp(&b.priority).then(j.cmp(i)))
            .map_or(0, |(i, _)| i);
        kept.remove(lowest);
    }
    if let [only] = kept.as_mut_slice()
        && display_width(&only.text) > width
    {
        only.text = truncate(&only.text, width, g);
    }
    kept
}

/// Where each segment that fits goes in a bar of one `row`: left segments
/// from the left edge, right ones ending at the right edge, centred ones in
/// the middle (never over the others), as (x, segment).
fn bar_places(row: Rect, segments: &[ShownSegment], g: &Glyphs) -> Vec<(u16, ShownSegment)> {
    let kept = fit_segments(segments, usize::from(row.width), g);
    let width_of = |align: Align| -> u16 {
        cells(
            kept.iter()
                .filter(|s| s.segment.align == align)
                .map(|s| display_width(&s.text))
                .sum(),
        )
    };
    let (left, center, right) = (
        width_of(Align::Left),
        width_of(Align::Center),
        width_of(Align::Right),
    );
    let right_x = row.right().saturating_sub(right);
    let center_x = (row.x + row.width.saturating_sub(center) / 2)
        .max(row.x + left)
        .min(right_x.saturating_sub(center));
    let mut at = [row.x, center_x, right_x];
    kept.into_iter()
        .map(|segment| {
            let slot = match segment.segment.align {
                Align::Left => 0,
                Align::Center => 1,
                Align::Right => 2,
            };
            let x = at[slot];
            at[slot] = x.saturating_add(cells(display_width(&segment.text)));
            (x, segment)
        })
        .collect()
}

/// A bar (header, status line) in the first row of `area` (see
/// `bar_places`). Nothing between segments but what they say: plugins
/// choose their own spacing.
pub fn draw_bar(
    buf: &mut Buffer,
    area: Rect,
    segments: &[ShownSegment],
    theme: &Theme,
    g: &Glyphs,
) {
    let area = area.intersection(buf.area);
    if area.is_empty() {
        return;
    }
    let row = Rect::new(area.x, area.y, area.width, 1);
    clear(buf, row);
    for (x, segment) in bar_places(row, segments, g) {
        put(
            buf,
            row,
            x,
            row.y,
            &segment.text,
            segment_style(&segment.segment, theme),
        );
    }
}

/// The segment drawn at column `x` of the bar in `area`'s first row, as
/// `draw_bar` places it.
pub fn segment_at(
    area: Rect,
    segments: &[ShownSegment],
    x: u16,
    g: &Glyphs,
) -> Option<ShownSegment> {
    let row = Rect::new(area.x, area.y, area.width, area.height.min(1));
    bar_places(row, segments, g)
        .into_iter()
        .find(|(at, s)| x >= *at && x < at.saturating_add(cells(display_width(&s.text))))
        .map(|(_, s)| s)
}

/// A plugin's inline picker as the shared inline list: its items as rows,
/// filtered by the query typed, under a `[plugin]` title.
pub fn draw_inline_picker(
    buf: &mut Buffer,
    transcript: Rect,
    rule_y: u16,
    view: &PanelView,
    theme: &Theme,
) {
    let g = view.g;
    let Widget::Picker {
        placeholder,
        items,
        text,
    } = &view.spec.widget
    else {
        return;
    };
    let width = popup::inline_width(transcript);
    let room = usize::from(width).saturating_sub(8);
    let blank = |label: String| Entry {
        label,
        detail: String::new(),
        tag: String::new(),
        current: false,
        disabled: None,
        danger: false,
        lead: Vec::new(),
        tag_tone: None,
    };
    let mut entries: Vec<Entry> = items.iter().map(|i| entry(i, room, g)).collect();
    let mut ranked: Vec<(usize, Vec<usize>)> = filter(items, view.query)
        .into_iter()
        .map(|i| (i, Vec::new()))
        .collect();
    if let Some(text) = text {
        if view.typing {
            // The input line in place of the list: what is typed, or the
            // placeholder while nothing is.
            let line = if view.query.is_empty() {
                one_line(&text.placeholder)
            } else {
                one_line(view.query)
            };
            entries = vec![blank(format!("{} {line}{}", g.prompt, g.cursor))];
            ranked = vec![(0, Vec::new())];
        } else {
            // The row that starts typing ends the list, whatever the query.
            entries.push(blank(one_line(text.row_label())));
            ranked.push((entries.len() - 1, Vec::new()));
        }
    }
    if ranked.is_empty() {
        // One row that says so: the picker stays on screen while the query
        // matches nothing.
        entries = vec![Entry {
            label: if items.is_empty() {
                "nothing to pick"
            } else {
                "no match"
            }
            .to_owned(),
            detail: String::new(),
            tag: String::new(),
            current: false,
            disabled: Some(String::new()),
            danger: false,
            lead: Vec::new(),
            tag_tone: None,
        }];
        ranked = vec![(0, Vec::new())];
    }
    let note = if view.typing {
        "enter to send · esc to cancel".to_owned()
    } else if view.query.is_empty() {
        one_line(placeholder)
    } else {
        format!("{} {}", g.prompt, one_line(view.query))
    };
    let mut title = vec![
        Seg::new(popup::PLUGIN_TAG, Tone::Dim).bold(),
        Seg::new(" ", Tone::Dim),
    ];
    if !view.spec.title.is_empty() {
        title.push(Seg::new(format!("{} ", one_line(&view.spec.title)), Tone::Muted).bold());
        title.push(Seg::new(format!("{} ", g.sep), Tone::Dim));
    }
    title.push(Seg::new(one_line(&view.spec.plugin), Tone::Dim));
    popup::draw_inline(
        buf,
        transcript,
        rule_y,
        &title,
        &entries,
        &ranked,
        view.selected,
        (!note.is_empty()).then_some(note.as_str()),
        theme,
        g,
    );
}

/// The rows of a diff widget: what `plugin_diff_rows` makes of it, full.
fn diff_rows(text: &str, width: usize, g: &Glyphs) -> Vec<Row> {
    plugin_diff_rows(&diff::parse(text), width, None, 0, g)
}

/// Rows of a diff widget (the glyphs and the width change no count).
pub fn diff_height(text: &str) -> usize {
    diff_rows(text, 80, &UNICODE).len()
}

/// A diff from row `top` (clamped so the end stays in view), each row on its
/// add or del surface across the area; a dim count of the rows past the
/// bottom on the last line when they do not fit.
fn draw_diff(buf: &mut Buffer, area: Rect, text: &str, top: usize, theme: &Theme, g: &Glyphs) {
    let rows = diff_rows(text, usize::from(area.width), g);
    if rows.is_empty() {
        put(buf, area, area.x, area.y, "no changes", theme.fg(Tone::Dim));
        return;
    }
    let height = usize::from(area.height);
    let top = top.min(rows.len().saturating_sub(height));
    let below = rows.len().saturating_sub(top + height);
    let width = usize::from(area.width);
    for (i, (y, row)) in (area.y..area.bottom()).zip(&rows[top..]).enumerate() {
        if below > 0 && i + 1 == height {
            let text = format!("{} {} more", g.fold, below + 1);
            put(buf, area, area.x, y, &text, theme.fg(Tone::Dim));
            break;
        }
        if let Some(surface) = row.bg {
            buf.set_style(Rect::new(area.x, y, area.width, 1), theme.surface(surface));
        }
        let mut x = area.x;
        let mut left = width;
        for seg in &row.segs {
            if left == 0 {
                break;
            }
            let text = truncate(&seg.text, left, g);
            let w = display_width(&text);
            put(buf, area, x, y, &text, seg.style(theme));
            x = x.saturating_add(cells(w));
            left = left.saturating_sub(w);
        }
    }
}

/// Rows a widget's content wants (no border).
pub fn natural_rows(widget: &Widget) -> u16 {
    let n = match widget {
        Widget::Diff { text } => diff_height(text).max(1),
        Widget::Text { lines } => lines.len(),
        Widget::List { items, .. } => items.len().max(1),
        Widget::Table { rows, .. } => rows.len() + 1,
        Widget::Progress { .. } | Widget::Bar { .. } => 1,
        Widget::Picker { items, .. } => items.len().min(usize::from(PICKER_ROWS)) + 1,
        Widget::Unknown => 0,
    };
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::ui::Region;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier};

    fn rows(buf: &Buffer) -> Vec<String> {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }
    fn spec(widget: Widget) -> PanelSpec {
        PanelSpec {
            id: "sp/s".into(),
            plugin: "sp".into(),
            region: Region::Sidebar,
            title: "Sessions".into(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client: None,
            events: vec![],
            widget,
        }
    }
    fn items(n: usize) -> Vec<ListItem> {
        (0..n)
            .map(|i| ListItem {
                id: format!("i{i}"),
                text: vec![Span::plain(format!("item {i}"))],
                hint: vec![Span::styled("idle", StyleToken::Ok)],
            })
            .collect()
    }
    fn draw(widget: Widget, w: u16, h: u16, selected: usize, focused: bool) -> Vec<String> {
        draw_in(Region::Sidebar, widget, w, h, selected, focused)
    }
    fn draw_in(
        region: Region,
        widget: Widget,
        w: u16,
        h: u16,
        selected: usize,
        focused: bool,
    ) -> Vec<String> {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let mut s = spec(widget);
        s.region = region;
        draw_panel(
            &mut buf,
            area,
            &PanelView {
                spec: &s,
                selected,
                focused,
                query: "",
                typing: false,
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, true),
        );
        rows(&buf)
    }

    #[test]
    fn the_title_names_the_plugin() {
        let r = draw(
            Widget::Text {
                lines: vec![vec![Span::plain("hello")]],
            },
            30,
            4,
            0,
            false,
        );
        assert!(r[0].contains("sp · Sessions"), "{r:?}");
        assert!(r[1].contains("hello"));
    }

    fn text(s: &str) -> Widget {
        Widget::Text {
            lines: vec![vec![Span::plain(s)]],
        }
    }

    #[test]
    fn a_sidebar_panel_has_only_a_left_border_and_a_title_row() {
        let r = draw_in(Region::Sidebar, text("a"), 30, 6, 0, false);
        let col = r[0].find('│').unwrap_or(usize::MAX);
        assert!(r[0].contains("sp · Sessions"), "{r:?}");
        assert!(r[1].starts_with('│') && r[5].starts_with('│'), "{r:?}");
        assert_eq!(col, 0, "{r:?}");
        assert!(r.iter().all(|l| !l.contains('╭') && !l.contains('┌')));
        assert!(r[1].contains("a"));
    }

    #[test]
    fn a_bottom_panel_starts_with_a_titled_rule() {
        let r = draw_in(Region::Bottom, text("green"), 40, 4, 0, false);
        assert!(r[0].starts_with("── sp · Sessions ──"), "{r:?}");
        assert!(r[1].contains("green") && !r[1].starts_with('│'), "{r:?}");
    }

    fn overlay(widget: Widget, w: u16, h: u16, query: &str) -> (Buffer, Option<Position>) {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let mut s = spec(widget);
        s.region = Region::Overlay;
        s.title = "Choose".into();
        let at = draw_overlay(
            &mut buf,
            area,
            &PanelView {
                spec: &s,
                selected: 0,
                focused: true,
                query,
                typing: false,
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, false),
        );
        (buf, at)
    }

    #[test]
    fn overlays_are_unfilled_cards_with_the_shared_list() {
        let w = Widget::List {
            items: items(2),
            empty: String::new(),
        };
        let (buf, _) = overlay(w, 60, 20, "");
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("sp · Choose")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("╭")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("› item 0")), "{r:?}");
        assert!(buf.content().iter().all(|c| c.bg == Color::Reset));
    }

    fn diff_widget(changes: usize) -> Widget {
        let mut text = format!("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,{changes} +1,{changes} @@\n");
        for i in 0..changes {
            text.push_str(&format!("-old {i}\n+new {i}\n"));
        }
        Widget::Diff { text }
    }

    #[test]
    fn a_diff_overlay_tints_its_lines_and_names_the_file() {
        let (buf, at) = overlay(diff_widget(2), 100, 20, "");
        assert!(at.is_none());
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("src/a.rs  +2 −2")), "{r:?}");
        let old = r
            .iter()
            .position(|l| l.contains("old 0"))
            .expect("old line");
        let new = r
            .iter()
            .position(|l| l.contains("new 0"))
            .expect("new line");
        let theme = Theme::for_hour(12.0, false);
        let tinted = |y: usize, surface| {
            let x = r[y].find("old").or(r[y].find("new")).unwrap();
            // Count cells, not bytes: the rows hold multi-byte glyphs.
            let x = r[y][..x].chars().count();
            buf[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())].bg
                == theme.surface(surface).bg.unwrap_or(Color::Reset)
        };
        assert!(tinted(old, crate::tui::theme::Surface::Del), "{r:?}");
        assert!(tinted(new, crate::tui::theme::Surface::Add), "{r:?}");
        assert!(
            !r.iter().any(|l| l.contains("scroll")),
            "it fits: no scroll keys {r:?}"
        );
    }

    #[test]
    fn a_long_diff_scrolls_from_the_selection_and_counts_what_is_below() {
        let w = diff_widget(30);
        let (buf, _) = overlay(w.clone(), 100, 20, "");
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("scroll")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("more")), "{r:?}");
        let panel = draw_in(Region::Bottom, w, 60, 8, 1000, true);
        assert!(
            panel.iter().any(|l| l.contains("new 29")),
            "a selection past the end shows the end {panel:?}"
        );
        assert!(!panel.iter().any(|l| l.contains("more")), "{panel:?}");
    }

    #[test]
    fn a_picker_with_no_match_says_so_and_keeps_its_query_row() {
        let w = Widget::Picker {
            placeholder: "pick".into(),
            items: items(3),
            text: None,
        };
        let (buf, at) = overlay(w, 60, 20, "zzz");
        assert!(buf.content().iter().all(|c| c.bg == Color::Reset));
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("/ zzz")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("no match")), "{r:?}");
        assert!(at.is_some());
    }

    #[test]
    fn a_styled_list_item_keeps_its_token_colour() {
        let w = Widget::List {
            items: vec![ListItem {
                id: "a".into(),
                text: vec![Span::styled("fine", StyleToken::Ok)],
                hint: vec![],
            }],
            empty: String::new(),
        };
        let (buf, _) = overlay(w, 60, 20, "");
        let theme = Theme::for_hour(12.0, false);
        let cell = buf
            .content()
            .iter()
            .find(|c| c.symbol() == "f")
            .map(|c| c.fg);
        assert_eq!(cell, theme.token(StyleToken::Ok).fg);
    }

    #[test]
    fn a_title_token_stays_bold_in_an_overlay_list_and_a_picker_has_no_fill() {
        let w = Widget::Picker {
            placeholder: String::new(),
            text: None,
            items: vec![ListItem {
                id: "a".into(),
                text: vec![Span::styled("Heading", StyleToken::Title)],
                hint: vec![],
            }],
        };
        let (buf, _) = overlay(w, 60, 20, "");
        assert!(buf.content().iter().all(|c| c.bg == Color::Reset));
        let bold = buf
            .content()
            .iter()
            .find(|c| c.symbol() == "H")
            .map(|c| c.modifier.contains(Modifier::BOLD));
        assert_eq!(bold, Some(true));
    }

    #[test]
    fn an_unfocused_panel_list_has_no_marker_and_a_focused_one_is_bold() {
        let list = |focused| {
            let area = Rect::new(0, 0, 30, 5);
            let mut buf = Buffer::empty(area);
            let mut s = spec(Widget::List {
                items: items(3),
                empty: String::new(),
            });
            s.region = Region::Sidebar;
            draw_panel(
                &mut buf,
                area,
                &PanelView {
                    spec: &s,
                    selected: 1,
                    focused,
                    query: "",
                    typing: false,
                    g: &crate::tui::glyphs::UNICODE,
                },
                &Theme::for_hour(12.0, false),
            );
            buf
        };
        assert!(!rows(&list(false)).iter().any(|l| l.contains('›')));
        let buf = list(true);
        let row = rows(&buf).iter().position(|l| l.contains("› item 1"));
        let y = u16::try_from(row.unwrap_or(0)).unwrap_or(0);
        assert!(buf[(4, y)].modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn a_focused_list_marks_and_keeps_its_selection_visible() {
        let r = draw(
            Widget::List {
                items: items(20),
                empty: String::new(),
            },
            30,
            6,
            10,
            true,
        );
        // 5 rows under the title: the selection (item 10) is the last.
        assert!(r[5].contains("› item 10"), "{r:?}");
        assert!(r[5].trim_end().ends_with("idle"), "{r:?}");
        let unfocused = draw(
            Widget::List {
                items: items(3),
                empty: String::new(),
            },
            30,
            6,
            1,
            false,
        );
        assert!(!unfocused.iter().any(|l| l.contains('›')));
    }

    #[test]
    fn an_empty_list_says_so() {
        let r = draw(
            Widget::List {
                items: vec![],
                empty: "no sessions".into(),
            },
            30,
            4,
            0,
            false,
        );
        assert!(r[1].contains("no sessions"), "{r:?}");
    }

    #[test]
    fn a_table_has_a_header_and_fitted_columns() {
        let w = Widget::Table {
            columns: vec![
                Column {
                    title: "id".into(),
                    width: Some(6),
                },
                Column {
                    title: "state".into(),
                    width: None,
                },
            ],
            rows: vec![TableRow {
                id: "a".into(),
                cells: vec![Span::plain("a1b2c3d4"), Span::plain("running")],
            }],
        };
        let r = draw(w, 30, 5, 0, false);
        assert!(r[1].contains("id      state"), "{r:?}");
        assert!(r[2].contains("a1b2c…  running"), "{r:?}");
    }

    #[test]
    fn progress_draws_a_bar_and_a_percentage() {
        let r = draw(
            Widget::Progress {
                value: Some(0.5),
                label: "build".into(),
            },
            30,
            3,
            0,
            false,
        );
        assert!(
            r[1].contains("▰▰▰▰▰▱▱▱▱▱ 50%") && r[1].contains("build"),
            "{r:?}"
        );
        let r = draw(
            Widget::Progress {
                value: None,
                label: "waiting".into(),
            },
            30,
            3,
            0,
            false,
        );
        assert!(r[1].contains("waiting") && !r[1].contains('%'));
    }

    #[test]
    fn progress_in_one_cell_is_a_level_step() {
        let area = Rect::new(0, 0, 1, 1);
        let mut buf = Buffer::empty(area);
        let s = spec(Widget::Progress {
            value: Some(1.0),
            label: String::new(),
        });
        draw_widget(
            &mut buf,
            area,
            &PanelView {
                spec: &s,
                selected: 0,
                focused: false,
                query: "",
                typing: false,
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, false),
        );
        assert_eq!(buf[(0, 0)].symbol(), "█");
    }

    #[test]
    fn text_from_plugins_is_sanitised_and_cut() {
        let r = draw(
            Widget::Text {
                lines: vec![vec![
                    Span::plain("a\x1b[31mb\tc"),
                    Span::plain("x".repeat(100)),
                ]],
            },
            20,
            3,
            0,
            false,
        );
        assert!(!r[1].contains('\x1b'));
        assert_eq!(display_width(&r[1]), 20);
    }

    #[test]
    fn a_picker_overlay_filters_and_places_the_cursor() {
        let area = Rect::new(0, 0, 60, 20);
        let mut buf = Buffer::empty(area);
        let mut s = spec(Widget::Picker {
            placeholder: "session…".into(),
            items: items(5),
            text: None,
        });
        s.region = Region::Overlay;
        s.client = Some(1);
        let at = draw_overlay(
            &mut buf,
            area,
            &PanelView {
                spec: &s,
                selected: 0,
                focused: true,
                query: "3",
                typing: false,
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, true),
        );
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("/ 3")), "{r:?}");
        assert!(r.iter().any(|l| l.contains("› item 3")), "{r:?}");
        assert!(!r.iter().any(|l| l.contains("item 2")));
        assert!(at.is_some());
    }

    #[test]
    fn toasts_stack_newest_first_at_the_top_right() {
        let area = Rect::new(0, 0, 40, 6);
        let mut buf = Buffer::empty(area);
        let now = std::time::Instant::now();
        let toast = |text: &str| ShownToast {
            plugin: "sp".into(),
            text: text.into(),
            level: NoticeLevel::Info,
            until: now,
        };
        draw_toasts(
            &mut buf,
            area,
            &[toast("old"), toast("new")],
            &Theme::for_hour(12.0, true),
            &crate::tui::glyphs::UNICODE,
        );
        let r = rows(&buf);
        assert!(r[0].trim_end().ends_with("sp · new"), "{r:?}");
        assert!(r[1].trim_end().ends_with("sp · old"), "{r:?}");
        assert!(r[0].contains('▏'), "{r:?}");
    }

    #[test]
    fn at_most_three_toasts_stack_and_are_cut_to_forty_percent() {
        let area = Rect::new(0, 0, 100, 8);
        let mut buf = Buffer::empty(area);
        let toast = |text: &str| ShownToast {
            plugin: "sp".into(),
            text: text.into(),
            level: NoticeLevel::Warn,
            until: std::time::Instant::now(),
        };
        let long = "x".repeat(80);
        draw_toasts(
            &mut buf,
            area,
            &[toast("a"), toast("b"), toast("c"), toast(&long)],
            &Theme::for_hour(12.0, false),
            &crate::tui::glyphs::UNICODE,
        );
        let r = rows(&buf);
        assert!(r[3].trim().is_empty(), "{r:?}");
        assert!(display_width(r[0].trim()) <= 40, "{r:?}");
        assert!(buf.content().iter().all(|c| c.bg == Color::Reset));
    }

    #[test]
    fn filter_matches_every_word() {
        let list = items(12);
        assert_eq!(filter(&list, ""), (0..12).collect::<Vec<_>>());
        assert_eq!(filter(&list, "ITEM 1"), vec![1, 10, 11]);
        assert_eq!(filter(&list, "idle 11"), vec![11]);
        assert!(filter(&list, "nope").is_empty());
    }

    fn shown(text: &str, align: Align, priority: i32) -> ShownSegment {
        ShownSegment {
            text: text.into(),
            segment: Segment {
                text: text.into(),
                align,
                ..Segment::default()
            },
            priority,
        }
    }

    fn bar(segments: &[ShownSegment], w: u16) -> (Buffer, String) {
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        let theme = Theme::for_hour(12.0, false);
        draw_bar(
            &mut buf,
            area,
            segments,
            &theme,
            &crate::tui::glyphs::UNICODE,
        );
        let row = rows(&buf).remove(0);
        (buf, row)
    }

    #[test]
    fn bar_segments_sit_left_centre_and_right() {
        let segments = [
            shown("h7.dev", Align::Left, 0),
            shown("|mid|", Align::Center, 0),
            shown("opus", Align::Right, 0),
            shown(" x", Align::Left, 0),
        ];
        let (_, row) = bar(&segments, 30);
        assert_eq!(row, "h7.dev x    |mid|         opus");
        assert_eq!(row.chars().count(), 30, "{row:?}");
        assert!(row.starts_with("h7.dev x") && row.ends_with("opus"));
        assert_eq!(row.find("|mid|"), Some(12), "centred: {row:?}");
    }

    #[test]
    fn a_narrow_bar_drops_the_lowest_priority_first_then_cuts() {
        let segments = [
            shown("aaaa", Align::Left, 5),
            shown("bbbb", Align::Left, 0),
            shown("cccc", Align::Right, 1),
            shown("dddd", Align::Right, 0),
        ];
        let kept = |w| {
            fit_segments(&segments, w, &crate::tui::glyphs::UNICODE)
                .into_iter()
                .map(|s| s.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(16), ["aaaa", "bbbb", "cccc", "dddd"]);
        // Equal priority: the later one goes first.
        assert_eq!(kept(12), ["aaaa", "bbbb", "cccc"]);
        assert_eq!(kept(8), ["aaaa", "cccc"]);
        assert_eq!(kept(4), ["aaaa"]);
        assert_eq!(kept(3), ["aa…"]);
    }

    #[test]
    fn segment_styles_follow_tone_colours_and_modifiers() {
        let theme = Theme::for_hour(12.0, false);
        let mut segment = Segment {
            text: "x".into(),
            tone: StyleToken::Ok,
            bold: true,
            italic: true,
            ..Segment::default()
        };
        let style = segment_style(&segment, &theme);
        assert_eq!(style.fg, theme.token(StyleToken::Ok).fg);
        assert!(
            style
                .add_modifier
                .contains(Modifier::BOLD | Modifier::ITALIC)
        );
        segment.fg = Some("#102030".into());
        segment.bg = Some("warn".into());
        segment.underline = true;
        let style = segment_style(&segment, &theme);
        assert_eq!(style.fg, Some(Color::Rgb(16, 32, 48)));
        assert_eq!(style.bg, theme.token(StyleToken::Warn).fg);
        assert!(style.add_modifier.contains(Modifier::UNDERLINED));
        // Without colour only the modifiers stay.
        let plain = segment_style(&segment, &Theme::for_hour(12.0, true));
        assert_eq!((plain.fg, plain.bg), (None, None));
        assert!(plain.add_modifier.contains(Modifier::BOLD));
        // On screen.
        let (buf, _) = bar(
            &[ShownSegment {
                text: "x".into(),
                segment,
                priority: 0,
            }],
            4,
        );
        assert_eq!(buf[(0, 0)].fg, Color::Rgb(16, 32, 48));
    }

    #[test]
    fn an_empty_bar_clears_its_row_and_draws_nothing() {
        let (_, row) = bar(&[], 10);
        assert_eq!(row.trim(), "");
    }
}
