//! Styled transcript rows: a gutter glyph, content in semantic tones and an
//! optional right-aligned meta, drawn on the terminal's own background
//! (spec §3).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::theme::{Theme, Tone};
use super::transcript::{display_width, truncate, wrap_text};

/// A run of text in one tone and one set of modifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub tone: Tone,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Seg {
    pub fn new(text: impl Into<String>, tone: Tone) -> Seg {
        Seg {
            text: text.into(),
            tone,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        }
    }

    pub fn bold(self) -> Seg {
        Seg { bold: true, ..self }
    }

    #[allow(dead_code)] // markdown emphasis
    pub fn italic(self) -> Seg {
        Seg {
            italic: true,
            ..self
        }
    }

    #[allow(dead_code)] // markdown links
    pub fn underline(self) -> Seg {
        Seg {
            underline: true,
            ..self
        }
    }

    #[allow(dead_code)] // markdown strike-through
    pub fn strike(self) -> Seg {
        Seg {
            strike: true,
            ..self
        }
    }

    /// The style this seg is drawn in: its tone's colour and its modifiers.
    fn style(&self, theme: &Theme) -> Style {
        // Without colour the tone is plain; modifiers stay (they are not
        // colours).
        let style = theme.fg(self.tone);
        let mut modifiers = Modifier::empty();
        if self.bold {
            modifiers |= Modifier::BOLD;
        }
        if self.italic {
            modifiers |= Modifier::ITALIC;
        }
        if self.underline {
            modifiers |= Modifier::UNDERLINED;
        }
        if self.strike {
            modifiers |= Modifier::CROSSED_OUT;
        }
        style.add_modifier(modifiers)
    }
}

/// The transcript's reading width on wide terminals (spec §3).
pub const READ_WIDTH: usize = 120;

/// One screen row of the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The glyph in column 1 (None: blank gutter).
    pub gutter: Option<Seg>,
    /// Content from column 3 (indent already included as leading spaces).
    pub segs: Vec<Seg>,
    /// Right-aligned meta on this row (a duration, `turn 3 · pinned`); cut
    /// first when narrow.
    pub meta: Option<Seg>,
    /// The browse cursor `›` in column 0 (the inset), when this row's item
    /// is selected.
    pub mark: Option<Seg>,
    /// Which transcript item this row belongs to (browse mode, expansion).
    pub item: usize,
}

impl Row {
    pub fn blank(item: usize) -> Row {
        Row {
            gutter: None,
            segs: Vec::new(),
            meta: None,
            mark: None,
            item,
        }
    }

    /// A row of `segs` behind `gutter`.
    pub fn new(item: usize, gutter: Option<Seg>, segs: Vec<Seg>) -> Row {
        Row {
            gutter,
            segs,
            meta: None,
            mark: None,
            item,
        }
    }

    /// What the row reads as plain text: the gutter (or a space), a space,
    /// the segs, and the meta two spaces after, without trailing spaces.
    /// Tests assert on this.
    #[cfg_attr(not(test), allow(dead_code))] // tests, browse mode
    pub fn text(&self) -> String {
        let mut out = String::new();
        out.push_str(self.gutter.as_ref().map_or(" ", |g| g.text.as_str()));
        out.push(' ');
        for seg in &self.segs {
            out.push_str(&seg.text);
        }
        if let Some(meta) = &self.meta {
            out.push_str("  ");
            out.push_str(&meta.text);
        }
        out.trim_end().to_owned()
    }

    /// Cells the row's content takes (without gutter or meta).
    #[cfg_attr(not(test), allow(dead_code))] // tests, browse mode
    pub fn width(&self) -> usize {
        self.segs.iter().map(|s| display_width(&s.text)).sum()
    }
}

/// Content width for a terminal of `columns`: columns - 1 inset - 2 gutter
/// - 1 right inset, at least 1, at most `READ_WIDTH`.
pub fn content_width(columns: u16) -> usize {
    usize::from(columns).saturating_sub(4).clamp(1, READ_WIDTH)
}

/// Draws `row` on line `y` of `area`, with `mark` in column 0, the gutter in
/// column 1, content from column 3, and the meta right-aligned to the end of
/// the reading column (`3 + content_width`), dropped when it would come
/// within two cells of the content. Never sets a background.
pub fn draw_row(buf: &mut Buffer, area: Rect, y: u16, row: &Row, theme: &Theme) {
    let area = area.intersection(buf.area);
    if area.is_empty() || y < area.y || y >= area.bottom() {
        return;
    }
    for x in area.x..area.right() {
        buf[(x, y)].reset();
    }
    let right = area.right();
    let put = |buf: &mut Buffer, x: u16, text: &str, style: Style| {
        if x < right {
            let _ = buf.set_stringn(x, y, text, usize::from(right - x), style);
        }
    };
    if let Some(mark) = &row.mark {
        put(buf, area.x, &mark.text, mark.style(theme));
    }
    if let Some(gutter) = &row.gutter {
        put(
            buf,
            area.x.saturating_add(1),
            &gutter.text,
            gutter.style(theme),
        );
    }
    let width = content_width(area.width);
    let start = area.x.saturating_add(3);
    let mut x = start;
    let mut left = width;
    for seg in &row.segs {
        if left == 0 {
            break;
        }
        let text = truncate(&seg.text, left);
        let w = display_width(&text);
        put(buf, x, &text, seg.style(theme));
        x = x.saturating_add(u16::try_from(w).unwrap_or(u16::MAX));
        left = left.saturating_sub(w);
        if text != seg.text {
            break;
        }
    }
    if let Some(meta) = &row.meta {
        let used = width - left;
        let meta_width = display_width(&meta.text);
        if used + 2 + meta_width <= width {
            let end = usize::from(start) + width;
            let at = u16::try_from(end - meta_width).unwrap_or(u16::MAX);
            put(buf, at, &meta.text, meta.style(theme));
        }
    }
}

/// `text` word-wrapped to `width` cells as rows of one tone, with a hanging
/// indent of `indent` spaces on every row after the first.
#[cfg_attr(not(test), allow(dead_code))] // tool previews and markdown
pub fn wrapped(text: &str, tone: Tone, width: usize, indent: usize) -> Vec<Vec<Seg>> {
    let width = width.max(1);
    let mut lines = wrap_text(text, width).into_iter();
    let Some(first) = lines.next() else {
        return Vec::new();
    };
    let mut out = vec![vec![Seg::new(first, tone)]];
    let rest: Vec<String> = lines.collect();
    if rest.is_empty() {
        return out;
    }
    // Wrap what follows the first line again at the narrower width.
    let pad = " ".repeat(indent);
    let inner = width.saturating_sub(indent).max(1);
    let remainder = rest.join(" ");
    for line in wrap_text(&remainder, inner) {
        out.push(vec![Seg::new(format!("{pad}{line}"), tone)]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::{buffer::Buffer, layout::Rect};

    fn row(gutter: &str, text: &str) -> Row {
        Row {
            gutter: Some(Seg::new(gutter, Tone::Ok)),
            segs: vec![Seg::new(text, Tone::Text)],
            meta: Some(Seg::new("4.2s", Tone::Dim)),
            mark: None,
            item: 0,
        }
    }

    fn line(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn gutter_content_and_meta_land_on_their_columns() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let area = buf.area;
        draw_row(
            &mut buf,
            area,
            0,
            &row("✓", "Ran cargo test"),
            &Theme::for_hour(12.0, true),
        );
        // Content from column 3; the meta ends at 3 + 36.
        let expected = format!(" ✓ Ran cargo test{}4.2s", " ".repeat(39 - 17 - 4));
        assert_eq!(line(&buf, 0), expected);
    }

    #[test]
    fn meta_is_dropped_before_content_is_cut() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        let area = buf.area;
        draw_row(
            &mut buf,
            area,
            0,
            &row("✓", "Ran cargo test --all"),
            &Theme::for_hour(12.0, true),
        );
        assert_eq!(line(&buf, 0), " ✓ Ran cargo test…");
    }

    #[test]
    fn no_cell_gets_a_background_and_the_mark_sits_in_the_inset() {
        let theme = Theme::for_hour(12.0, false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let r = Row {
            mark: Some(Seg::new("›", Tone::Accent)),
            ..row("✓", "Ran cargo test")
        };
        let area = buf.area;
        draw_row(&mut buf, area, 0, &r, &theme);
        assert!(line(&buf, 0).starts_with("›✓ Ran cargo test "));
        for x in 0..40 {
            assert_eq!(buf[(x, 0)].bg, ratatui::style::Color::Reset);
        }
    }

    #[test]
    fn meta_aligns_to_the_reading_column_on_wide_terminals() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 213, 1));
        let area = buf.area;
        draw_row(
            &mut buf,
            area,
            0,
            &row("✓", "Ran cargo test"),
            &Theme::for_hour(12.0, true),
        );
        assert_eq!(line(&buf, 0).chars().count(), 3 + READ_WIDTH);
    }

    #[test]
    fn wrapped_hangs_continuation_rows() {
        let rows = wrapped("one two three four", Tone::Text, 9, 2);
        let texts: Vec<String> = rows
            .iter()
            .map(|r| r.iter().map(|s| s.text.as_str()).collect())
            .collect();
        assert_eq!(texts, ["one two", "  three", "  four"]);
    }

    #[test]
    fn content_width_leaves_the_insets_and_gutter_and_caps_at_the_reading_width() {
        assert_eq!(content_width(80), 76);
        assert_eq!(content_width(3), 1);
        assert_eq!(content_width(213), READ_WIDTH);
    }

    #[test]
    fn text_reads_gutter_content_and_meta() {
        assert_eq!(row("✓", "Ran").text(), "✓ Ran  4.2s");
        assert_eq!(Row::blank(0).text(), "");
        let plain = Row::new(0, None, vec![Seg::new("hi", Tone::Text)]);
        assert_eq!(plain.text(), "  hi");
    }

    #[test]
    fn without_colour_modifiers_stay() {
        let theme = Theme::for_hour(12.0, true);
        let style = Seg::new("x", Tone::Accent).bold().style(&theme);
        assert_eq!(style, Style::new().add_modifier(Modifier::BOLD));
    }
}
