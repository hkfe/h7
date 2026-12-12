//! The core widgets plugins describe, drawn with the TUI's own styles.

use h7_protocol::event::NoticeLevel;
use h7_protocol::ui::{Column, ListItem, PanelSpec, Span, StyleToken, TableRow, Widget};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::widgets::{Clear, Widget as _};

use super::glyphs::Glyphs;
use super::theme::Theme;
use super::transcript::{display_width, truncate};
use super::ui::ShownToast;
use super::view::{cells, centered, draw_box, one_line, put};

pub const PICKER_ROWS: u16 = 12;

/// The widest an overlay grows, borders included.
const OVERLAY_WIDTH: u16 = 80;

/// The most cells a toast takes.
const TOAST_WIDTH: u16 = 60;

/// One panel as the view draws it.
pub struct PanelView<'a> {
    pub spec: &'a PanelSpec,
    pub selected: usize,
    pub focused: bool,
    /// A picker's query (empty for panels).
    pub query: &'a str,
    /// The glyphs of the terminal: the selection marker.
    pub g: &'static Glyphs,
}

/// Writes spans from (x, y), each in its token's style, cut at `max` cells;
/// returns the cells used.
fn put_spans(
    buf: &mut Buffer,
    area: Rect,
    x: u16,
    y: u16,
    spans: &[Span],
    max: usize,
    theme: &Theme,
) -> usize {
    let mut used = 0;
    for span in spans {
        if used >= max {
            break;
        }
        let text = truncate(&one_line(&span.text), max - used);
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

pub fn draw_panel(buf: &mut Buffer, area: Rect, view: &PanelView, theme: &Theme) {
    let title = if view.spec.title.is_empty() {
        format!(" {} ", one_line(&view.spec.plugin))
    } else {
        format!(
            " {}: {} ",
            one_line(&view.spec.plugin),
            one_line(&view.spec.title)
        )
    };
    let hint = if view.focused { " Esc back " } else { "" };
    let inner = draw_box(buf, area, &title, hint, theme);
    if inner.is_empty() {
        return;
    }
    draw_widget(buf, inner, view, theme);
}

/// Centred over `area`; returns where the picker's query cursor goes, if it
/// is a picker.
pub fn draw_overlay(
    buf: &mut Buffer,
    area: Rect,
    view: &PanelView,
    theme: &Theme,
) -> Option<Position> {
    let rows = natural_rows(&view.spec.widget).max(1);
    let width = area.width.saturating_sub(4).min(OVERLAY_WIDTH);
    let frame = centered(area, width, rows.saturating_add(2));
    let title = format!(
        " {}: {} ",
        one_line(&view.spec.plugin),
        one_line(&view.spec.title)
    );
    let inner = draw_box(buf, frame, &title, " Enter choose · Esc close ", theme);
    if inner.is_empty() {
        return None;
    }
    let Widget::Picker { placeholder, items } = &view.spec.widget else {
        draw_widget(buf, inner, view, theme);
        return None;
    };
    let query = one_line(view.query);
    put(
        buf,
        inner,
        inner.x,
        inner.y,
        &format!("{} ", view.g.prompt),
        theme.token(StyleToken::Accent),
    );
    if query.is_empty() {
        put(
            buf,
            inner,
            inner.x + 2,
            inner.y,
            &one_line(placeholder),
            theme.dim,
        );
    } else {
        put(buf, inner, inner.x + 2, inner.y, &query, theme.assistant);
    }
    let list = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let shown = filter(items, view.query);
    draw_rows(
        buf,
        list,
        items,
        &shown,
        view.selected,
        Some(view.g.prompt),
        theme,
    );
    let x = inner
        .x
        .saturating_add(2)
        .saturating_add(cells(display_width(&query)))
        .min(inner.right().saturating_sub(1));
    Some(Position::new(x, inner.y))
}

/// The newest toast at the top, each on one row at the top right of `area`.
pub fn draw_toasts(buf: &mut Buffer, area: Rect, toasts: &[ShownToast], theme: &Theme) {
    let area = area.intersection(buf.area);
    let max = usize::from(TOAST_WIDTH.min(area.width.saturating_sub(2)));
    if max == 0 {
        return;
    }
    for (y, toast) in (area.y..area.bottom()).zip(toasts.iter().rev()) {
        let style = match toast.level {
            NoticeLevel::Warn => theme.approval_pending,
            NoticeLevel::Error => theme.error,
            _ => theme.message,
        };
        let text = truncate(
            &format!(" ● {}: {} ", one_line(&toast.plugin), one_line(&toast.text)),
            max,
        );
        let width = cells(display_width(&text));
        let row = Rect::new(area.right() - width, y, width, 1);
        Clear.render(row, buf);
        put(buf, row, row.x, y, &text, style);
    }
}

fn draw_widget(buf: &mut Buffer, inner: Rect, view: &PanelView, theme: &Theme) {
    match &view.spec.widget {
        Widget::Text { lines } => {
            let fits = lines.len() <= usize::from(inner.height);
            for (y, line) in (inner.y..inner.bottom()).zip(lines) {
                if y + 1 == inner.bottom() && !fits {
                    put(buf, inner, inner.x, y, "…", theme.dim);
                } else {
                    put_spans(
                        buf,
                        inner,
                        inner.x,
                        y,
                        line,
                        usize::from(inner.width),
                        theme,
                    );
                }
            }
        }
        Widget::List { items, empty } => {
            if items.is_empty() {
                put(buf, inner, inner.x, inner.y, &one_line(empty), theme.dim);
            } else {
                let all: Vec<usize> = (0..items.len()).collect();
                draw_rows(
                    buf,
                    inner,
                    items,
                    &all,
                    view.selected,
                    view.focused.then_some(view.g.prompt),
                    theme,
                );
            }
        }
        // Drawn by `draw_overlay` only.
        Widget::Picker { .. } | Widget::Unknown => {}
        Widget::Table { columns, rows } => draw_table(buf, inner, columns, rows, view, theme),
        Widget::Progress { value, label } => {
            let label = one_line(label);
            match value {
                Some(value) => {
                    let value = if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let percent = format!(" {:>3.0}% ", value * 100.0);
                    let room = usize::from(inner.width)
                        .saturating_sub(display_width(&percent) + display_width(&label));
                    // `value` is in 0..=1 and `room` a cell count.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        clippy::cast_precision_loss
                    )]
                    let filled = (((room as f64) * value).round() as usize).min(room);
                    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(room - filled));
                    put(
                        buf,
                        inner,
                        inner.x,
                        inner.y,
                        &format!("{bar}{percent}{label}"),
                        theme.token(StyleToken::Accent),
                    );
                }
                None => put(
                    buf,
                    inner,
                    inner.x,
                    inner.y,
                    &format!("… {label}"),
                    theme.dim,
                ),
            }
        }
    }
}

/// Rows `shown` (indices into `items`), the selected one kept in view; `›`
/// and the selection style (bold) when focused.
fn draw_rows(
    buf: &mut Buffer,
    inner: Rect,
    items: &[ListItem],
    shown: &[usize],
    selected: usize,
    marker: Option<&str>,
    theme: &Theme,
) {
    let height = usize::from(inner.height);
    let selected = selected.min(shown.len().saturating_sub(1));
    let top = selected.saturating_sub(height.saturating_sub(1));
    let width = usize::from(inner.width);
    for (y, (row, &index)) in (inner.y..inner.bottom()).zip(shown.iter().enumerate().skip(top)) {
        let item = &items[index];
        if let Some(marker) = marker.filter(|_| row == selected) {
            buf.set_style(Rect::new(inner.x, y, inner.width, 1), theme.selection);
            // The marker says it without colour too (NO_COLOR).
            put(
                buf,
                inner,
                inner.x,
                y,
                &format!("{marker} "),
                theme.selection,
            );
        }
        let hint_width = spans_width(&item.hint).min(width / 2);
        let text_room = width.saturating_sub(2 + hint_width + usize::from(hint_width > 0));
        put_spans(buf, inner, inner.x + 2, y, &item.text, text_room, theme);
        if hint_width > 0 {
            put_spans(
                buf,
                inner,
                inner.right().saturating_sub(cells(hint_width)),
                y,
                &item.hint,
                hint_width,
                theme,
            );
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
            &truncate(&one_line(&column.title), *width),
            theme.title,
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
            buf.set_style(Rect::new(body.x, y, body.width, 1), theme.selection);
            put(
                buf,
                body,
                body.x,
                y,
                &format!("{} ", view.g.prompt),
                theme.selection,
            );
        }
        let mut x = body.x + 2;
        for (cell, width) in row.cells.iter().zip(&widths) {
            put_spans(buf, body, x, y, std::slice::from_ref(cell), *width, theme);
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

/// Rows a widget's content wants (no border).
pub fn natural_rows(widget: &Widget) -> u16 {
    let n = match widget {
        Widget::Text { lines } => lines.len(),
        Widget::List { items, .. } => items.len().max(1),
        Widget::Table { rows, .. } => rows.len() + 1,
        Widget::Progress { .. } => 1,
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
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let s = spec(widget);
        draw_panel(
            &mut buf,
            area,
            &PanelView {
                spec: &s,
                selected,
                focused,
                query: "",
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, true),
        );
        rows(&buf)
    }

    #[test]
    fn the_border_title_names_the_plugin() {
        let r = draw(
            Widget::Text {
                lines: vec![vec![Span::plain("hello")]],
            },
            30,
            4,
            0,
            false,
        );
        assert!(r[0].starts_with("┌ sp: Sessions "), "{r:?}");
        assert!(r[1].contains("hello"));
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
        // 4 inner rows: the selection (item 10) is the last of them.
        assert!(r[4].contains("› item 10"), "{r:?}");
        // `draw_box` leaves one blank cell inside each side border.
        assert!(r[4].trim_end().ends_with("idle │"), "{r:?}");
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
        assert!(r[1].contains("no sessions"));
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
            r[1].contains("50%") && r[1].contains("build") && r[1].contains('█'),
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
                g: &crate::tui::glyphs::UNICODE,
            },
            &Theme::for_hour(12.0, true),
        );
        let r = rows(&buf);
        assert!(r.iter().any(|l| l.contains("› 3")));
        assert!(r.iter().any(|l| l.contains("› item 3")));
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
        );
        let r = rows(&buf);
        assert!(r[0].trim_end().ends_with("● sp: new"), "{r:?}");
        assert!(r[1].trim_end().ends_with("● sp: old"), "{r:?}");
    }

    #[test]
    fn filter_matches_every_word() {
        let list = items(12);
        assert_eq!(filter(&list, ""), (0..12).collect::<Vec<_>>());
        assert_eq!(filter(&list, "ITEM 1"), vec![1, 10, 11]);
        assert_eq!(filter(&list, "idle 11"), vec![11]);
        assert!(filter(&list, "nope").is_empty());
    }
}
