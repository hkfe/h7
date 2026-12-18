//! The `.snap` format (version 1): one TUI frame as a grid of cells.
//!
//! ```text
//! h7-snap 1
//! scene chat
//! size 128x38
//! cursor 36 4            (or: cursor none)
//! mask 0 110 1 18        (zero or more: row col rows cols)
//! palette
//!   0 fg=#cccccc bg=- a=
//!   1 fg=#ff8f40 bg=#1a1410 a=bs
//! text
//! |<one grapheme per cell; a wide grapheme's second cell is written as nothing>|
//! ... one line per row ...
//! wide
//!   12: 5 9
//! style
//!   0: 1*2 0*126
//! ```
//!
//! - `a=` holds attribute letters in alphabetical order: `b` bold, `d`
//!   dim, `h` hidden, `i` italic, `k` blink, `r` reverse, `s`
//!   strikethrough, `u` underline.
//! - `wide` lists, for each row that has any, the columns holding a wide
//!   grapheme (its next column is the continuation), so a reader needs no
//!   width table. Rows without wide graphemes are left out.
//! - `style` gives each row as runs `<palette index>*<count>`.
//! - The palette is numbered in first-seen order, row by row, so the same
//!   frame is always the same bytes.
//! - Normalized before writing: a space without underline, reverse or
//!   strikethrough has the default foreground ([`DEFAULT_FG`]), and a
//!   masked cell is a space in the default style.
//!
//! The TUI writes these files (`clients/tui/snap/grid.ts`) and this crate
//! reads and writes them byte for byte the same.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};

use unicode_segmentation::UnicodeSegmentation;

/// The foreground a cell has when the theme gives none (the terminal's).
pub const DEFAULT_FG: Rgb = Rgb(0xcc, 0xcc, 0xcc);

/// The largest grid this format takes, either way.
pub const MAX_SIDE: u16 = 1000;
/// The most cells a grid may have (a 300x200 window; its pictures stay
/// near 10 million pixels).
pub const MAX_CELLS: u32 = 60_000;
/// The largest `.snap` file read, in bytes.
pub const MAX_FILE: u64 = 4 << 20;
/// The most masks and palette entries a file may list.
pub const MAX_MASKS: usize = 64;
pub const MAX_PALETTE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn parse(text: &str) -> Option<Rgb> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// Cell attributes, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Attrs(pub u8);

impl Attrs {
    pub const BOLD: u8 = 1;
    pub const DIM: u8 = 2;
    pub const ITALIC: u8 = 4;
    pub const UNDERLINE: u8 = 8;
    pub const BLINK: u8 = 16;
    pub const REVERSE: u8 = 32;
    pub const HIDDEN: u8 = 64;
    pub const STRIKE: u8 = 128;

    /// Letters and bits, in the order the letters are written.
    const LETTERS: [(char, u8); 8] = [
        ('b', Attrs::BOLD),
        ('d', Attrs::DIM),
        ('h', Attrs::HIDDEN),
        ('i', Attrs::ITALIC),
        ('k', Attrs::BLINK),
        ('r', Attrs::REVERSE),
        ('s', Attrs::STRIKE),
        ('u', Attrs::UNDERLINE),
    ];

    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    pub fn letters(self) -> String {
        (Attrs::LETTERS.iter())
            .filter(|(_, bit)| self.has(*bit))
            .map(|(c, _)| *c)
            .collect()
    }

    /// Letters in any order, each at most once.
    pub fn from_letters(text: &str) -> Option<Attrs> {
        let mut bits = 0u8;
        for c in text.chars() {
            let (_, bit) = Attrs::LETTERS.iter().find(|(l, _)| *l == c)?;
            if bits & bit != 0 {
                return None;
            }
            bits |= bit;
        }
        Some(Attrs(bits))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub attrs: Attrs,
}

impl Default for Style {
    fn default() -> Style {
        Style {
            fg: DEFAULT_FG,
            bg: None,
            attrs: Attrs::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// One grapheme; `""` for the second cell of a wide one.
    pub text: String,
    pub style: Style,
}

impl Cell {
    pub fn blank() -> Cell {
        Cell {
            text: " ".into(),
            style: Style::default(),
        }
    }

    /// Draws nothing: a space (or a continuation) with no background and
    /// nothing that draws on a space.
    pub fn is_blank(&self) -> bool {
        (self.text == " " || self.text.is_empty())
            && self.style.bg.is_none()
            && !self
                .style
                .attrs
                .has(Attrs::REVERSE | Attrs::UNDERLINE | Attrs::STRIKE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect {
    pub row: u16,
    pub col: u16,
    pub rows: u16,
    pub cols: u16,
}

impl Rect {
    pub fn contains(&self, row: u16, col: u16) -> bool {
        row >= self.row
            && col >= self.col
            && u32::from(row) < u32::from(self.row) + u32::from(self.rows)
            && u32::from(col) < u32::from(self.col) + u32::from(self.cols)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    pub scene: String,
    pub cols: u16,
    pub rows: u16,
    /// `(row, col)`, if shown.
    pub cursor: Option<(u16, u16)>,
    pub masks: Vec<Rect>,
    /// Row by row: `rows * cols` cells.
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapError {
    pub line: usize,
    pub what: String,
}

impl fmt::Display for SnapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.what)
    }
}

impl std::error::Error for SnapError {}

fn err<T>(line: usize, what: impl Into<String>) -> Result<T, SnapError> {
    Err(SnapError {
        line,
        what: what.into(),
    })
}

/// True for a scene name the tools accept (also a folder and file name).
pub fn valid_scene(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Grid {
    /// A grid of blanks.
    pub fn blank(scene: &str, cols: u16, rows: u16) -> Grid {
        Grid {
            scene: scene.into(),
            cols,
            rows,
            cursor: None,
            masks: Vec::new(),
            cells: vec![Cell::blank(); usize::from(cols) * usize::from(rows)],
        }
    }

    pub fn at(&self, row: u16, col: u16) -> &Cell {
        &self.cells[usize::from(row) * usize::from(self.cols) + usize::from(col)]
    }

    pub fn at_mut(&mut self, row: u16, col: u16) -> &mut Cell {
        let cols = usize::from(self.cols);
        &mut self.cells[usize::from(row) * cols + usize::from(col)]
    }

    /// Puts `text` at `(row, col)` in `style`, one grapheme a cell; a
    /// grapheme in `wide` takes two. For tests and tools.
    pub fn put(&mut self, row: u16, col: u16, text: &str, style: Style, wide: &[&str]) {
        if row >= self.rows {
            return;
        }
        let mut col = col;
        for g in text.graphemes(true) {
            if col >= self.cols {
                return;
            }
            *self.at_mut(row, col) = Cell {
                text: g.into(),
                style,
            };
            col += 1;
            if wide.contains(&g) && col < self.cols {
                *self.at_mut(row, col) = Cell {
                    text: String::new(),
                    style,
                };
                col += 1;
            }
        }
    }

    /// Masks and normalization applied: what is written and compared.
    /// A masked cell is a blank; a continuation cell whose wide grapheme
    /// is masked or missing is a blank; a space that draws nothing has the
    /// default foreground.
    pub fn normalize(&mut self) {
        let before = self.cells.clone();
        let cols = usize::from(self.cols);
        let masked = |i: usize| {
            let (row, col) = ((i / cols) as u16, (i % cols) as u16);
            self.masks.iter().any(|m| m.contains(row, col))
        };
        let out: Vec<Cell> = (before.iter().enumerate())
            .map(|(i, cell)| {
                if masked(i) {
                    return Cell::blank();
                }
                if cell.text.is_empty() {
                    let lead_ok = i % cols != 0 && !before[i - 1].text.is_empty() && !masked(i - 1);
                    return if lead_ok { cell.clone() } else { Cell::blank() };
                }
                let mut cell = cell.clone();
                if cell.text == " "
                    && !(cell.style.attrs).has(Attrs::UNDERLINE | Attrs::REVERSE | Attrs::STRIKE)
                {
                    cell.style.fg = DEFAULT_FG;
                }
                cell
            })
            .collect();
        self.cells = out;
    }

    /// The text of row `row`, columns `col..col+cols`, trailing spaces cut.
    pub fn row_text(&self, row: u16, col: u16, cols: u16) -> String {
        let mut out = String::new();
        for c in col..col.saturating_add(cols).min(self.cols) {
            out.push_str(&self.at(row, c).text);
        }
        out.trim_end().to_string()
    }
}

/// Reads a `.snap` file.
pub fn parse(text: &str) -> Result<Grid, SnapError> {
    if text.len() as u64 > MAX_FILE {
        return err(0, format!("larger than {MAX_FILE} bytes"));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut n = 0usize;
    let mut next = |what: &str| -> Result<(usize, &str), SnapError> {
        let line = lines.get(n).copied();
        n += 1;
        match line {
            Some(l) => Ok((n, l)),
            None => err(n, format!("ends before {what}")),
        }
    };
    let (ln, l) = next("the header")?;
    if l != "h7-snap 1" {
        return err(ln, "not an h7-snap 1 file");
    }
    let (ln, l) = next("the scene")?;
    let scene = l.strip_prefix("scene ").unwrap_or("");
    if !valid_scene(scene) {
        return err(ln, "bad scene name");
    }
    let (ln, l) = next("the size")?;
    let (cols, rows) = (l.strip_prefix("size "))
        .and_then(|s| s.split_once('x'))
        .and_then(|(c, r)| Some((c.parse::<u16>().ok()?, r.parse::<u16>().ok()?)))
        .filter(|&(c, r)| (1..=MAX_SIDE).contains(&c) && (1..=MAX_SIDE).contains(&r))
        .filter(|&(c, r)| u32::from(c) * u32::from(r) <= MAX_CELLS)
        .map_or_else(|| err(ln, "bad size"), Ok)?;
    let (ln, l) = next("the cursor")?;
    let cursor = match l.strip_prefix("cursor ") {
        Some("none") => None,
        Some(rest) => {
            let parts: Vec<&str> = rest.split(' ').collect();
            match parts[..] {
                [r, c] => match (r.parse::<u16>(), c.parse::<u16>()) {
                    (Ok(r), Ok(c)) if r < rows && c < cols => Some((r, c)),
                    _ => return err(ln, "bad cursor"),
                },
                _ => return err(ln, "bad cursor"),
            }
        }
        None => return err(ln, "expected cursor"),
    };
    let mut masks = Vec::new();
    let (mut ln, mut l) = next("the palette")?;
    while let Some(rest) = l.strip_prefix("mask ") {
        let nums: Vec<u16> = rest
            .split(' ')
            .map(|p| p.parse::<u16>())
            .collect::<Result<_, _>>()
            .or_else(|_| err(ln, "bad mask"))?;
        let [row, col, mrows, mcols] = nums[..] else {
            return err(ln, "bad mask");
        };
        let fits = u32::from(row) + u32::from(mrows) <= u32::from(rows)
            && u32::from(col) + u32::from(mcols) <= u32::from(cols);
        if mrows == 0 || mcols == 0 || !fits {
            return err(ln, "mask outside the grid");
        }
        if masks.len() == MAX_MASKS {
            return err(ln, format!("more than {MAX_MASKS} masks"));
        }
        masks.push(Rect {
            row,
            col,
            rows: mrows,
            cols: mcols,
        });
        (ln, l) = next("the palette")?;
    }
    if l != "palette" {
        return err(ln, "expected palette");
    }
    let mut palette: Vec<Style> = Vec::new();
    let (mut ln, mut l) = next("the text")?;
    while let Some(rest) = l.strip_prefix("  ") {
        let parts: Vec<&str> = rest.split(' ').collect();
        let [index, fg, bg, a] = parts[..] else {
            return err(ln, "bad palette entry");
        };
        if index.parse::<usize>().ok() != Some(palette.len()) {
            return err(ln, "palette entries out of order");
        }
        if palette.len() == MAX_PALETTE {
            return err(ln, format!("more than {MAX_PALETTE} palette entries"));
        }
        let fg = fg.strip_prefix("fg=").and_then(Rgb::parse);
        let bg = match bg.strip_prefix("bg=") {
            Some("-") => Some(None),
            Some(c) => Rgb::parse(c).map(Some),
            None => None,
        };
        let attrs = a.strip_prefix("a=").and_then(Attrs::from_letters);
        let (Some(fg), Some(bg), Some(attrs)) = (fg, bg, attrs) else {
            return err(ln, "bad palette entry");
        };
        palette.push(Style { fg, bg, attrs });
        (ln, l) = next("the text")?;
    }
    if l != "text" {
        return err(ln, "expected text");
    }
    let mut texts: Vec<(usize, &str)> = Vec::new();
    for _ in 0..rows {
        let (ln, l) = next("a text row")?;
        let Some(inner) = l.strip_prefix('|').and_then(|s| s.strip_suffix('|')) else {
            return err(ln, "a text row is not between | |");
        };
        // Printed by `check`: nothing that would move a terminal's cursor.
        if inner.chars().any(char::is_control) {
            return err(ln, "a control character in a text row");
        }
        texts.push((ln, inner));
    }
    let (ln, l) = next("wide")?;
    if l != "wide" {
        return err(ln, "expected wide");
    }
    let mut wide: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
    let (mut ln, mut l) = next("style")?;
    while let Some(rest) = l.strip_prefix("  ") {
        let Some((row, list)) = rest.split_once(": ") else {
            return err(ln, "bad wide entry");
        };
        let row = row.parse::<u16>().ok().filter(|&r| r < rows);
        let list: Option<Vec<u16>> = list
            .split(' ')
            .map(|c| (c.parse::<u16>().ok()).filter(|&c| u32::from(c) + 1 < u32::from(cols)))
            .collect();
        let (Some(row), Some(list)) = (row, list) else {
            return err(ln, "bad wide entry");
        };
        // Each a lead whose second half is not another's lead, in order.
        if list.windows(2).any(|w| w[1] < w[0] + 2) {
            return err(ln, "wide columns overlap or are out of order");
        }
        if wide.insert(row, list).is_some() {
            return err(ln, "a row is listed twice in wide");
        }
        (ln, l) = next("style")?;
    }
    if l != "style" {
        return err(ln, "expected style");
    }
    let mut styles: Vec<Vec<Style>> = Vec::with_capacity(usize::from(rows));
    for row in 0..rows {
        let (ln, l) = next("a style row")?;
        let Some(runs) = l.strip_prefix(&format!("  {row}: ")) else {
            return err(ln, format!("expected style row {row}"));
        };
        let mut out = Vec::with_capacity(usize::from(cols));
        for run in runs.split(' ') {
            let parsed = run
                .split_once('*')
                .and_then(|(i, k)| Some((i.parse::<usize>().ok()?, k.parse::<usize>().ok()?)));
            let Some((i, k)) = parsed else {
                return err(ln, "bad style run");
            };
            let Some(style) = palette.get(i) else {
                return err(ln, "style index past the palette");
            };
            if k == 0 || k > usize::from(cols) - out.len() {
                return err(ln, "style runs do not fill the row");
            }
            out.extend(std::iter::repeat_n(*style, k));
        }
        if out.len() != usize::from(cols) {
            return err(ln, "style runs do not fill the row");
        }
        styles.push(out);
    }
    match lines.get(n..) {
        Some([""]) | Some([]) => {}
        _ => return err(n + 1, "text after the style rows"),
    }
    let mut cells = Vec::with_capacity(usize::from(rows) * usize::from(cols));
    for (row, (ln, inner)) in texts.into_iter().enumerate() {
        let wide_here = wide.get(&(row as u16)).map(Vec::as_slice).unwrap_or(&[]);
        let mut col: u16 = 0;
        for g in inner.graphemes(true) {
            if col >= cols {
                return err(ln, "a text row is too long");
            }
            let style = styles[row][usize::from(col)];
            cells.push(Cell {
                text: g.into(),
                style,
            });
            col += 1;
            if wide_here.contains(&(col - 1)) {
                cells.push(Cell {
                    text: String::new(),
                    style: styles[row][usize::from(col)],
                });
                col += 1;
            }
        }
        if col != cols {
            return err(ln, "a text row does not fill the row");
        }
    }
    Ok(Grid {
        scene: scene.into(),
        cols,
        rows,
        cursor,
        masks,
        cells,
    })
}

/// Writes a `.snap` file. The grid is normalized first.
pub fn write(grid: &Grid) -> String {
    let mut grid = grid.clone();
    grid.normalize();
    let mut out = String::new();
    let _ = writeln!(out, "h7-snap 1");
    let _ = writeln!(out, "scene {}", grid.scene);
    let _ = writeln!(out, "size {}x{}", grid.cols, grid.rows);
    match grid.cursor {
        Some((r, c)) => {
            let _ = writeln!(out, "cursor {r} {c}");
        }
        None => {
            let _ = writeln!(out, "cursor none");
        }
    }
    for m in &grid.masks {
        let _ = writeln!(out, "mask {} {} {} {}", m.row, m.col, m.rows, m.cols);
    }
    let mut palette: Vec<Style> = Vec::new();
    let mut index: HashMap<Style, usize> = HashMap::new();
    for cell in &grid.cells {
        index.entry(cell.style).or_insert_with(|| {
            palette.push(cell.style);
            palette.len() - 1
        });
    }
    let _ = writeln!(out, "palette");
    for (i, s) in palette.iter().enumerate() {
        let bg = s.bg.map_or_else(|| "-".to_string(), |c| c.to_string());
        let _ = writeln!(out, "  {i} fg={} bg={bg} a={}", s.fg, s.attrs.letters());
    }
    let _ = writeln!(out, "text");
    let mut wide: Vec<(u16, Vec<u16>)> = Vec::new();
    for row in 0..grid.rows {
        out.push('|');
        let mut here = Vec::new();
        for col in 0..grid.cols {
            let cell = grid.at(row, col);
            out.push_str(&cell.text);
            if col + 1 < grid.cols && !cell.text.is_empty() && grid.at(row, col + 1).text.is_empty()
            {
                here.push(col);
            }
        }
        out.push_str("|\n");
        if !here.is_empty() {
            wide.push((row, here));
        }
    }
    let _ = writeln!(out, "wide");
    for (row, cols) in wide {
        let list: Vec<String> = cols.iter().map(u16::to_string).collect();
        let _ = writeln!(out, "  {row}: {}", list.join(" "));
    }
    let _ = writeln!(out, "style");
    for row in 0..grid.rows {
        let _ = write!(out, "  {row}:");
        let mut col = 0;
        while col < grid.cols {
            let style = grid.at(row, col).style;
            let mut end = col + 1;
            while end < grid.cols && grid.at(row, end).style == style {
                end += 1;
            }
            let _ = write!(out, " {}*{}", index[&style], end - col);
            col = end;
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample() -> Grid {
        let mut g = Grid::blank("sample", 8, 3);
        let orange = Style {
            fg: Rgb(0xff, 0x8f, 0x40),
            bg: None,
            attrs: Attrs(Attrs::BOLD),
        };
        g.put(0, 0, "hi 世界", orange, &["世", "界"]);
        g.put(1, 1, "é|x", Style::default(), &[]);
        g.cursor = Some((2, 3));
        g
    }

    #[test]
    fn a_grid_round_trips() {
        let g = sample();
        let text = write(&g);
        let back = parse(&text).unwrap();
        assert_eq!(write(&back), text);
        assert_eq!(back.at(0, 3).text, "世");
        assert_eq!(back.at(0, 4).text, "");
        assert_eq!(back.at(0, 5).text, "界");
        assert_eq!(back.at(1, 2).text, "|");
        assert_eq!(back.cursor, Some((2, 3)));
    }

    #[test]
    fn spaces_lose_their_colour_and_masks_blank_out() {
        let mut g = sample();
        // The space between "hi" and the wide text is orange and bold.
        g.masks.push(Rect {
            row: 0,
            col: 4,
            rows: 1,
            cols: 1,
        });
        let back = parse(&write(&g)).unwrap();
        assert_eq!(back.at(0, 2).style.fg, DEFAULT_FG);
        assert!(back.at(0, 2).style.attrs.has(Attrs::BOLD));
        // The continuation of 世 was masked: its lead stays, it is a blank.
        assert_eq!(back.at(0, 3).text, "世");
        assert_eq!(back.at(0, 4), &Cell::blank());
    }

    #[test]
    fn bad_files_are_refused() {
        let good = write(&sample());
        for (from, to) in [
            ("h7-snap 1", "h7-snap 2"),
            ("scene sample", "scene ../x"),
            ("size 8x3", "size 0x3"),
            ("cursor 2 3", "cursor 9 9"),
            ("style\n  0: 0*2", "style\n  0: 9*2"),
            ("0*2 1*1", "0*2 0*18446744073709551615 1*1"),
            ("0*2 1*1", "0*1 1*1"),
            ("wide\n  0: 3 5", "wide\n  0: 3 4"),
            ("wide\n  0: 3 5", "wide\n  0: 5 3"),
            ("|hi ", "|hi  "),
            ("|hi ", "|h\u{1b} "),
            ("size 8x3", "size 301x200"),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good, "{from}");
            assert!(parse(&bad).is_err(), "{to}");
        }
        assert!(parse(&format!("{good}extra\n")).is_err());
    }

    #[test]
    fn a_file_past_the_limit_is_refused_unread() {
        let big = "h7-snap 1\n".to_string() + &"\n".repeat(MAX_FILE as usize);
        assert_eq!(parse(&big).unwrap_err().line, 0);
    }

    #[test]
    fn put_and_row_text_stay_inside_the_grid() {
        let mut g = sample();
        let before = g.clone();
        g.put(3, 0, "x", Style::default(), &[]);
        assert_eq!(g, before);
        assert_eq!(g.row_text(0, 1, u16::MAX), "i 世界");
    }

    #[test]
    fn attribute_letters_are_alphabetical() {
        let a = Attrs(Attrs::UNDERLINE | Attrs::BOLD | Attrs::STRIKE);
        assert_eq!(a.letters(), "bsu");
        assert_eq!(Attrs::from_letters("usb"), Some(a));
        assert_eq!(Attrs::from_letters("bb"), None);
        assert_eq!(Attrs::from_letters("z"), None);
    }
}
