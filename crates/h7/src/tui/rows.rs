//! Styled transcript rows: a gutter glyph, content in semantic tones, an
//! optional right-aligned meta and fold mark, on the terminal's own
//! background or on a full-width surface (your message's band, a diff line).

use super::glyphs::Glyphs;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::theme::{Surface, Theme, Tone};
use super::transcript::{display_width, truncate};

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

    pub fn italic(self) -> Seg {
        Seg {
            italic: true,
            ..self
        }
    }

    /// The style this seg is drawn in: its tone's colour and its modifiers.
    pub(super) fn style(&self, theme: &Theme) -> Style {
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

/// The marks of the transcript's look, in the glyph set's spelling.
#[derive(Debug, PartialEq, Eq)]
pub struct Marks {
    /// Before each row of your message.
    pub user: &'static str,
    /// Before the agent's text.
    pub agent: &'static str,
    /// A tool call, a `Worked` line.
    pub dot: &'static str,
    /// A closed row that opens.
    pub closed: &'static str,
    /// An open row.
    pub open: &'static str,
    /// Before the first row under an open call.
    pub child: &'static str,
}

const UNICODE_MARKS: Marks = Marks {
    user: "\u{258c}",
    agent: "\u{2022}",
    dot: "\u{25cf}",
    closed: "\u{25b8}",
    open: "\u{25be}",
    child: "\u{23bf}",
};

const ASCII_MARKS: Marks = Marks {
    user: "|",
    agent: "*",
    dot: "*",
    closed: ">",
    open: "v",
    child: "`",
};

/// The marks for the glyph set `g`.
pub fn marks(g: &Glyphs) -> &'static Marks {
    if g.is_ascii() {
        &ASCII_MARKS
    } else {
        &UNICODE_MARKS
    }
}

/// One screen row of the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The glyph in column 1 (None: blank gutter).
    pub gutter: Option<Seg>,
    /// Content from column 3 (indent already included as leading spaces).
    pub segs: Vec<Seg>,
    /// Right-aligned meta on this row (a result, a duration); dropped first
    /// when narrow.
    pub meta: Vec<Seg>,
    /// The fold mark at the very end (`▸` closed, `▾` open); kept as long
    /// as anything of the content is.
    pub fold: Option<Seg>,
    /// The browse cursor `›` in column 0 (the inset), when this row's item
    /// is selected.
    pub mark: Option<Seg>,
    /// The background the whole row is drawn on (None: the terminal's).
    pub bg: Option<Surface>,
    /// Which transcript item this row belongs to (scrolling, the pinned
    /// prompt).
    pub item: usize,
    /// What a click on the row, or Enter on it in browse mode, opens or
    /// closes (`transcript::WORKED` marks a `Worked` line).
    pub target: Option<usize>,
}

impl Row {
    pub fn blank(item: usize) -> Row {
        Row::new(item, None, Vec::new())
    }

    /// A row of `segs` behind `gutter`.
    pub fn new(item: usize, gutter: Option<Seg>, segs: Vec<Seg>) -> Row {
        Row {
            gutter,
            segs,
            meta: Vec::new(),
            fold: None,
            mark: None,
            bg: None,
            item,
            target: None,
        }
    }

    /// What the row reads as plain text: the gutter (or a space), a space,
    /// the segs, the meta two spaces after and the fold mark two after
    /// that, without trailing spaces. Tests assert on this.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let mut out = String::new();
        out.push_str(self.gutter.as_ref().map_or(" ", |g| g.text.as_str()));
        out.push(' ');
        for seg in &self.segs {
            out.push_str(&seg.text);
        }
        if !self.meta.is_empty() {
            out.push_str("  ");
            for seg in &self.meta {
                out.push_str(&seg.text);
            }
        }
        if let Some(fold) = &self.fold {
            out.push_str("  ");
            out.push_str(&fold.text);
        }
        out.trim_end().to_owned()
    }

    /// Cells the row's content takes (without gutter or meta).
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
/// column 1, content from column 3, and the fold mark then the meta
/// right-aligned to the end of the reading column (`3 + content_width`).
/// The content gives way to the fold mark; the meta is dropped when it
/// would come within two cells of the content. A row with a surface is
/// drawn on it across the whole of `area`; any other row on the terminal's
/// own background.
pub fn draw_row(buf: &mut Buffer, area: Rect, y: u16, row: &Row, theme: &Theme, g: &Glyphs) {
    let area = area.intersection(buf.area);
    if area.is_empty() || y < area.y || y >= area.bottom() {
        return;
    }
    for x in area.x..area.right() {
        buf[(x, y)].reset();
    }
    if let Some(surface) = row.bg {
        buf.set_style(Rect::new(area.x, y, area.width, 1), theme.surface(surface));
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
    let end = usize::from(start) + width;
    let fold_width = row.fold.as_ref().map_or(0, |f| display_width(&f.text));
    // The fold mark keeps its place while two cells of content are left.
    let fold_room = if fold_width > 0 && fold_width + 2 + 2 <= width {
        fold_width + 2
    } else {
        0
    };
    let mut x = start;
    let room = width - fold_room;
    let mut left = room;
    for seg in &row.segs {
        if left == 0 {
            break;
        }
        let text = truncate(&seg.text, left, g);
        let w = display_width(&text);
        put(buf, x, &text, seg.style(theme));
        x = x.saturating_add(u16::try_from(w).unwrap_or(u16::MAX));
        left = left.saturating_sub(w);
        if text != seg.text {
            break;
        }
    }
    let used = room - left;
    let mut meta_end = end;
    if let (Some(fold), true) = (&row.fold, fold_room > 0) {
        let at = u16::try_from(end - fold_width).unwrap_or(u16::MAX);
        put(buf, at, &fold.text, fold.style(theme));
        meta_end = end - fold_room;
    }
    let meta_width: usize = row.meta.iter().map(|s| display_width(&s.text)).sum();
    if meta_width > 0 && usize::from(start) + used + 2 + meta_width <= meta_end {
        let mut at = u16::try_from(meta_end - meta_width).unwrap_or(u16::MAX);
        for seg in &row.meta {
            put(buf, at, &seg.text, seg.style(theme));
            at = at.saturating_add(u16::try_from(display_width(&seg.text)).unwrap_or(u16::MAX));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::theme::Theme;
    use ratatui::{buffer::Buffer, layout::Rect};

    fn row(gutter: &str, text: &str) -> Row {
        Row {
            meta: vec![Seg::new("4.2s", Tone::Dim)],
            ..Row::new(
                0,
                Some(Seg::new(gutter, Tone::Ok)),
                vec![Seg::new(text, Tone::Text)],
            )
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
            &row("●", "Run cargo test"),
            &Theme::for_hour(12.0, true),
            &crate::tui::glyphs::UNICODE,
        );
        // Content from column 3; the meta ends at 3 + 36.
        let expected = format!(" ● Run cargo test{}4.2s", " ".repeat(39 - 17 - 4));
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
            &row("●", "Run cargo test --all"),
            &Theme::for_hour(12.0, true),
            &crate::tui::glyphs::UNICODE,
        );
        assert_eq!(line(&buf, 0), " ● Run cargo test…");
    }

    #[test]
    fn a_plain_row_gets_no_background_and_the_mark_sits_in_the_inset() {
        let theme = Theme::for_hour(12.0, false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let r = Row {
            mark: Some(Seg::new("›", Tone::Accent)),
            ..row("●", "Run cargo test")
        };
        let area = buf.area;
        draw_row(&mut buf, area, 0, &r, &theme, &crate::tui::glyphs::UNICODE);
        assert!(line(&buf, 0).starts_with("›● Run cargo test "));
        for x in 0..40 {
            assert_eq!(buf[(x, 0)].bg, ratatui::style::Color::Reset);
        }
    }

    #[test]
    fn a_surface_row_is_drawn_on_its_background_across_the_area() {
        let theme = Theme::for_hour(12.0, false);
        let mut buf = Buffer::empty(Rect::new(0, 0, 30, 1));
        let r = Row {
            bg: Some(Surface::User),
            ..Row::new(
                0,
                Some(Seg::new("▌", Tone::Marker)),
                vec![Seg::new("hi", Tone::User).bold()],
            )
        };
        let area = buf.area;
        draw_row(&mut buf, area, 0, &r, &theme, &crate::tui::glyphs::UNICODE);
        let bg = theme.surface(Surface::User).bg;
        assert!(bg.is_some());
        for x in 0..30 {
            assert_eq!(buf[(x, 0)].bg, bg.unwrap(), "column {x}");
        }
        assert_eq!(buf[(1, 0)].fg, theme.fg(Tone::Marker).fg.unwrap());
        assert!(buf[(3, 0)].modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn the_fold_mark_ends_the_row_and_the_content_gives_way_to_it() {
        let theme = Theme::for_hour(12.0, true);
        let mut buf = Buffer::empty(Rect::new(0, 0, 30, 1));
        let r = Row {
            fold: Some(Seg::new("▸", Tone::Dim)),
            meta: vec![Seg::new("3 hits", Tone::Dim)],
            ..Row::new(
                0,
                Some(Seg::new("●", Tone::Marker)),
                vec![Seg::new("Search x", Tone::Text)],
            )
        };
        let area = buf.area;
        draw_row(&mut buf, area, 0, &r, &theme, &crate::tui::glyphs::UNICODE);
        // Reading column ends at 3 + 26 = 29.
        assert_eq!(line(&buf, 0), " ● Search x         3 hits  ▸");
        let long = Row {
            segs: vec![Seg::new("Run a very long command line here", Tone::Text)],
            ..r
        };
        draw_row(
            &mut buf,
            area,
            0,
            &long,
            &theme,
            &crate::tui::glyphs::UNICODE,
        );
        assert_eq!(line(&buf, 0), " ● Run a very long comman…  ▸");
        assert_eq!(
            long.text(),
            "● Run a very long command line here  3 hits  ▸"
        );
    }

    #[test]
    fn meta_aligns_to_the_reading_column_on_wide_terminals() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 213, 1));
        let area = buf.area;
        draw_row(
            &mut buf,
            area,
            0,
            &row("●", "Run cargo test"),
            &Theme::for_hour(12.0, true),
            &crate::tui::glyphs::UNICODE,
        );
        assert_eq!(line(&buf, 0).chars().count(), 3 + READ_WIDTH);
    }

    #[test]
    fn content_width_leaves_the_insets_and_gutter_and_caps_at_the_reading_width() {
        assert_eq!(content_width(80), 76);
        assert_eq!(content_width(3), 1);
        assert_eq!(content_width(213), READ_WIDTH);
    }

    #[test]
    fn text_reads_gutter_content_and_meta() {
        assert_eq!(row("●", "Run").text(), "● Run  4.2s");
        assert_eq!(Row::blank(0).text(), "");
        let plain = Row::new(0, None, vec![Seg::new("hi", Tone::Text)]);
        assert_eq!(plain.text(), "  hi");
    }

    #[test]
    fn marks_are_one_cell_and_ascii_in_the_ascii_set() {
        use unicode_width::UnicodeWidthStr;
        for g in [&crate::tui::glyphs::UNICODE, &crate::tui::glyphs::ASCII] {
            let m = marks(g);
            for mark in [m.user, m.agent, m.dot, m.closed, m.open, m.child] {
                assert_eq!(mark.width(), 1, "{mark:?}");
                assert_eq!(mark.is_ascii(), g.is_ascii(), "{mark:?}");
            }
        }
    }

    #[test]
    fn without_colour_modifiers_stay() {
        let theme = Theme::for_hour(12.0, true);
        let style = Seg::new("x", Tone::Accent).bold().style(&theme);
        assert_eq!(style, Style::new().add_modifier(Modifier::BOLD));
    }
}
