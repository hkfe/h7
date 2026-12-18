//! Grids drawn as pictures, and pictures of what changed.
//!
//! A picture is a pure function of its grid: the font is bundled
//! (JetBrains Mono, OFL), box drawing, block elements and braille are
//! drawn as shapes, and PNGs carry no time or text chunks. So a pixel
//! changes only when a cell does.

use std::collections::{BTreeSet, HashMap};

use fontdue::{Font, FontSettings, Metrics};

use crate::diff::{RegionKind, SceneDiff};
use crate::grid::{Attrs, Grid, Rect, Rgb, Style};

const REGULAR: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../fonts/JetBrainsMono-Bold.ttf");

pub struct Fonts {
    regular: Font,
    bold: Font,
}

impl Fonts {
    /// The bundled fonts.
    pub fn bundled() -> Result<Fonts, String> {
        let load = |bytes: &[u8]| {
            Font::from_bytes(bytes, FontSettings::default()).map_err(|e| format!("font: {e}"))
        };
        Ok(Fonts {
            regular: load(REGULAR)?,
            bold: load(BOLD)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderOpts {
    /// One cell, in pixels.
    pub cell: (u32, u32),
    /// Around the grid, in pixels.
    pub margin: u32,
    /// The terminal's background.
    pub default_bg: Rgb,
    /// The font size, in pixels.
    pub px: f32,
}

impl Default for RenderOpts {
    fn default() -> RenderOpts {
        RenderOpts {
            cell: (9, 19),
            margin: 12,
            default_bg: Rgb(0x0c, 0x0c, 0x0c),
            px: 15.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    /// Row by row, 4 bytes a pixel.
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(w: u32, h: u32, fill: Rgb) -> Image {
        let pixels = w as usize * h as usize;
        let mut rgba = Vec::with_capacity(pixels * 4);
        for _ in 0..pixels {
            rgba.extend_from_slice(&[fill.0, fill.1, fill.2, 255]);
        }
        Image { w, h, rgba }
    }

    fn get(&self, x: u32, y: u32) -> Rgb {
        let i = (y as usize * self.w as usize + x as usize) * 4;
        Rgb(self.rgba[i], self.rgba[i + 1], self.rgba[i + 2])
    }

    fn set(&mut self, x: u32, y: u32, c: Rgb) {
        if x < self.w && y < self.h {
            let i = (y as usize * self.w as usize + x as usize) * 4;
            self.rgba[i] = c.0;
            self.rgba[i + 1] = c.1;
            self.rgba[i + 2] = c.2;
            self.rgba[i + 3] = 255;
        }
    }

    /// Paints `c` over the pixel with coverage `a` (0 to 1).
    fn blend(&mut self, x: i64, y: i64, c: Rgb, a: f32) {
        if x < 0 || y < 0 || a <= 0.0 {
            return;
        }
        let (x, y) = (x as u32, y as u32);
        if x >= self.w || y >= self.h {
            return;
        }
        let under = self.get(x, y);
        self.set(x, y, mix(under, c, a.min(1.0)));
    }

    fn fill(&mut self, x: i64, y: i64, w: i64, h: i64, c: Rgb, a: f32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.blend(xx, yy, c, a);
            }
        }
    }
}

/// `a` of the way from `from` to `to`.
fn mix(from: Rgb, to: Rgb, a: f32) -> Rgb {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * a).round() as u8;
    Rgb(m(from.0, to.0), m(from.1, to.1), m(from.2, to.2))
}

/// Where cell `(row, col)` starts, in pixels.
fn origin(opts: &RenderOpts, row: u16, col: u16) -> (i64, i64) {
    (
        i64::from(opts.margin) + i64::from(col) * i64::from(opts.cell.0),
        i64::from(opts.margin) + i64::from(row) * i64::from(opts.cell.1),
    )
}

/// The pixel box of a cell rectangle.
fn pixels(opts: &RenderOpts, r: Rect) -> (i64, i64, i64, i64) {
    let (x, y) = origin(opts, r.row, r.col);
    (
        x,
        y,
        i64::from(r.cols) * i64::from(opts.cell.0),
        i64::from(r.rows) * i64::from(opts.cell.1),
    )
}

struct Glyphs<'a> {
    fonts: &'a Fonts,
    px: f32,
    cache: HashMap<(char, bool), (Metrics, Vec<u8>)>,
}

impl Glyphs<'_> {
    /// The glyph of `c`, if the font has it.
    fn get(&mut self, c: char, bold: bool) -> Option<&(Metrics, Vec<u8>)> {
        let fonts: &Fonts = self.fonts;
        let font = if bold { &fonts.bold } else { &fonts.regular };
        if font.lookup_glyph_index(c) == 0 {
            return None;
        }
        let px = self.px;
        Some(
            self.cache
                .entry((c, bold))
                .or_insert_with(|| font.rasterize(c, px)),
        )
    }

    fn baseline(&self, cell_h: u32) -> i64 {
        let ascent = (self.fonts.regular.horizontal_line_metrics(self.px))
            .map_or(self.px * 0.8, |m| m.ascent);
        let descent = (self.fonts.regular.horizontal_line_metrics(self.px))
            .map_or(-self.px * 0.2, |m| m.descent);
        let text_h = ascent - descent;
        ((cell_h as f32 - text_h) / 2.0 + ascent).round() as i64
    }
}

/// Draws `grid`. Graphemes the font lacks are drawn as boxes and listed.
pub fn render(grid: &Grid, fonts: &Fonts, opts: &RenderOpts) -> (Image, Vec<String>) {
    let mut grid = grid.clone();
    grid.normalize();
    let w = u32::from(grid.cols) * opts.cell.0 + 2 * opts.margin;
    let h = u32::from(grid.rows) * opts.cell.1 + 2 * opts.margin;
    let mut img = Image::new(w, h, opts.default_bg);
    let mut glyphs = Glyphs {
        fonts,
        px: opts.px,
        cache: HashMap::new(),
    };
    let baseline = glyphs.baseline(opts.cell.1);
    let mut missing: Vec<char> = Vec::new();
    let mut seen: BTreeSet<char> = BTreeSet::new();
    let (cw, ch) = (i64::from(opts.cell.0), i64::from(opts.cell.1));
    let colours = |style: Style| {
        let mut fg = style.fg;
        let mut bg = style.bg.unwrap_or(opts.default_bg);
        if style.attrs.has(Attrs::REVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if style.attrs.has(Attrs::DIM) {
            fg = mix(bg, fg, 0.5);
        }
        (fg, bg)
    };
    // Every background first: a wide glyph's second half is not painted over.
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let (x, y) = origin(opts, row, col);
            let (_, bg) = colours(grid.at(row, col).style);
            if bg != opts.default_bg {
                img.fill(x, y, cw, ch, bg, 1.0);
            }
        }
    }
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let cell = grid.at(row, col);
            let (x, y) = origin(opts, row, col);
            let attrs = cell.style.attrs;
            let (fg, _) = colours(cell.style);
            if attrs.has(Attrs::HIDDEN) || cell.text.is_empty() {
                continue;
            }
            let wide = col + 1 < grid.cols && grid.at(row, col + 1).text.is_empty();
            let span = if wide { 2 * cw } else { cw };
            if cell.text != " " && !shape(&mut img, &cell.text, x, y, cw, ch, fg) {
                let bold = attrs.has(Attrs::BOLD);
                let mut drawn = false;
                // Marks after a letter sit on it: each glyph starts where
                // the one before it ends (a mark's own box is to its left).
                let mut pen = 0i64;
                for c in cell.text.chars() {
                    let Some((m, cover)) = glyphs.get(c, bold) else {
                        if !c.is_whitespace() && !is_joiner(c) && seen.insert(c) {
                            missing.push(c);
                        }
                        continue;
                    };
                    // Centred in its cells, on the baseline.
                    let gx = x + (span - cw) / 2 + pen + i64::from(m.xmin);
                    pen += m.advance_width.round() as i64;
                    let gy = y + baseline - m.height as i64 - i64::from(m.ymin);
                    let italic = attrs.has(Attrs::ITALIC);
                    for (i, a) in cover.iter().enumerate() {
                        let (dx, dy) = ((i % m.width) as i64, (i / m.width) as i64);
                        // Italic: lean one pixel every four rows.
                        let lean = if italic {
                            (m.height as i64 - dy) / 4
                        } else {
                            0
                        };
                        img.blend(gx + dx + lean, gy + dy, fg, f32::from(*a) / 255.0);
                    }
                    drawn = true;
                }
                if !drawn {
                    // Tofu: an outlined box the size of the grapheme's cells.
                    outline(&mut img, x + 1, y + 3, span - 2, ch - 6, 1, fg);
                }
            }
            if attrs.has(Attrs::UNDERLINE) {
                img.fill(x, y + baseline + 2, span, 1, fg, 1.0);
            }
            if attrs.has(Attrs::STRIKE) {
                img.fill(x, y + ch / 2, span, 1, fg, 1.0);
            }
        }
    }
    if let Some((row, col)) = grid.cursor {
        let (x, y) = origin(opts, row, col);
        img.fill(x, y, cw, ch, crate::grid::DEFAULT_FG, 0.6);
    }
    let warnings = missing
        .into_iter()
        .map(|c| {
            format!(
                "{}: no glyph for U+{:04X}, drawn as a box",
                grid.scene, c as u32
            )
        })
        .collect();
    (img, warnings)
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') || ('\u{1f3fb}'..='\u{1f3ff}').contains(&c)
}

fn outline(img: &mut Image, x: i64, y: i64, w: i64, h: i64, t: i64, c: Rgb) {
    img.fill(x, y, w, t, c, 1.0);
    img.fill(x, y + h - t, w, t, c, 1.0);
    img.fill(x, y, t, h, c, 1.0);
    img.fill(x + w - t, y, t, h, c, 1.0);
}

/// Line weights `[up, right, down, left]`: 1 light, 2 heavy, 3 double.
fn box_lines(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' | '┄' | '┈' | '╌' => [0, 1, 0, 1],
        '━' | '┅' | '┉' | '╍' => [0, 2, 0, 2],
        '│' | '┆' | '┊' | '╎' => [1, 0, 1, 0],
        '┃' | '┇' | '┋' | '╏' => [2, 0, 2, 0],
        '┌' => [0, 1, 1, 0],
        '┐' => [0, 0, 1, 1],
        '└' => [1, 1, 0, 0],
        '┘' => [1, 0, 0, 1],
        '├' => [1, 1, 1, 0],
        '┤' => [1, 0, 1, 1],
        '┬' => [0, 1, 1, 1],
        '┴' => [1, 1, 0, 1],
        '┼' => [1, 1, 1, 1],
        '┏' => [0, 2, 2, 0],
        '┓' => [0, 0, 2, 2],
        '┗' => [2, 2, 0, 0],
        '┛' => [2, 0, 0, 2],
        '┣' => [2, 2, 2, 0],
        '┫' => [2, 0, 2, 2],
        '┳' => [0, 2, 2, 2],
        '┻' => [2, 2, 0, 2],
        '╋' => [2, 2, 2, 2],
        '═' => [0, 3, 0, 3],
        '║' => [3, 0, 3, 0],
        '╔' => [0, 3, 3, 0],
        '╗' => [0, 0, 3, 3],
        '╚' => [3, 3, 0, 0],
        '╝' => [3, 0, 0, 3],
        '╴' => [0, 0, 0, 1],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 1, 0],
        _ => return None,
    })
}

/// Block elements: `(x, y, w, h)` in eighths of a cell, and coverage.
/// Rectangles `(x, y, w, h)` in eighths of a cell.
type Eighths = &'static [(i64, i64, i64, i64)];

fn block(c: char) -> Option<(Eighths, f32)> {
    const FULL: Eighths = &[(0, 0, 8, 8)];
    Some(match c {
        '█' => (FULL, 1.0),
        '░' => (FULL, 0.25),
        '▒' => (FULL, 0.5),
        '▓' => (FULL, 0.75),
        '▀' => (&[(0, 0, 8, 4)], 1.0),
        '▔' => (&[(0, 0, 8, 1)], 1.0),
        '▁' => (&[(0, 7, 8, 1)], 1.0),
        '▂' => (&[(0, 6, 8, 2)], 1.0),
        '▃' => (&[(0, 5, 8, 3)], 1.0),
        '▄' => (&[(0, 4, 8, 4)], 1.0),
        '▅' => (&[(0, 3, 8, 5)], 1.0),
        '▆' => (&[(0, 2, 8, 6)], 1.0),
        '▇' => (&[(0, 1, 8, 7)], 1.0),
        '▏' => (&[(0, 0, 1, 8)], 1.0),
        '▎' => (&[(0, 0, 2, 8)], 1.0),
        '▍' => (&[(0, 0, 3, 8)], 1.0),
        '▌' => (&[(0, 0, 4, 8)], 1.0),
        '▋' => (&[(0, 0, 5, 8)], 1.0),
        '▊' => (&[(0, 0, 6, 8)], 1.0),
        '▉' => (&[(0, 0, 7, 8)], 1.0),
        '▐' => (&[(4, 0, 4, 8)], 1.0),
        '▕' => (&[(7, 0, 1, 8)], 1.0),
        '▖' => (&[(0, 4, 4, 4)], 1.0),
        '▗' => (&[(4, 4, 4, 4)], 1.0),
        '▘' => (&[(0, 0, 4, 4)], 1.0),
        '▝' => (&[(4, 0, 4, 4)], 1.0),
        '▚' => (&[(0, 0, 4, 4), (4, 4, 4, 4)], 1.0),
        '▞' => (&[(4, 0, 4, 4), (0, 4, 4, 4)], 1.0),
        '▙' => (&[(0, 0, 4, 8), (4, 4, 4, 4)], 1.0),
        '▛' => (&[(0, 0, 8, 4), (0, 4, 4, 4)], 1.0),
        '▜' => (&[(0, 0, 8, 4), (4, 4, 4, 4)], 1.0),
        '▟' => (&[(4, 0, 4, 8), (0, 4, 4, 4)], 1.0),
        _ => return None,
    })
}

/// Draws `text` as a shape if it is one (box drawing, rounded corners,
/// blocks, braille). False if it is not.
fn shape(img: &mut Image, text: &str, x: i64, y: i64, cw: i64, ch: i64, fg: Rgb) -> bool {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let (cx, cy) = (x + cw / 2, y + ch / 2);
    if let Some(lines) = box_lines(c) {
        let [up, right, down, left] = lines;
        // Horizontal arms on row cy, vertical ones on column cx.
        let horizontal = |img: &mut Image, from: i64, to: i64, weight: u8| match weight {
            1 => img.fill(from, cy, to - from, 1, fg, 1.0),
            2 => img.fill(from, cy - 1, to - from, 2, fg, 1.0),
            3 => {
                img.fill(from, cy - 1, to - from, 1, fg, 1.0);
                img.fill(from, cy + 1, to - from, 1, fg, 1.0);
            }
            _ => {}
        };
        let vertical = |img: &mut Image, from: i64, to: i64, weight: u8| match weight {
            1 => img.fill(cx, from, 1, to - from, fg, 1.0),
            2 => img.fill(cx - 1, from, 2, to - from, fg, 1.0),
            3 => {
                img.fill(cx - 1, from, 1, to - from, fg, 1.0);
                img.fill(cx + 1, from, 1, to - from, fg, 1.0);
            }
            _ => {}
        };
        horizontal(img, x, cx + 1, left);
        horizontal(img, cx, x + cw, right);
        vertical(img, y, cy + 1, up);
        vertical(img, cy, y + ch, down);
        return true;
    }
    let round = match c {
        '╭' => Some((1, 1)),
        '╮' => Some((-1, 1)),
        '╰' => Some((1, -1)),
        '╯' => Some((-1, -1)),
        _ => None,
    };
    if let Some((hx, vy)) = round {
        let r = cw / 2;
        // Straight parts, out from the arc to the cell's edges.
        if hx > 0 {
            img.fill(cx + r, cy, x + cw - (cx + r), 1, fg, 1.0);
        } else {
            img.fill(x, cy, cx - r - x + 1, 1, fg, 1.0);
        }
        if vy > 0 {
            img.fill(cx, cy + r, 1, y + ch - (cy + r), fg, 1.0);
        } else {
            img.fill(cx, y, 1, cy - r - y + 1, fg, 1.0);
        }
        // The arc: a quarter circle through (cx, cy ± r) and (cx ± r, cy).
        let (ox, oy) = (
            cx as f32 + 0.5 + (hx * r) as f32,
            cy as f32 + 0.5 + (vy * r) as f32,
        );
        let rf = r as f32;
        for py in cy - 1..=cy + r + 1 {
            for px in cx - r - 1..=cx + r + 1 {
                let py = if vy > 0 { py } else { 2 * cy - py };
                let (dx, dy) = (px as f32 + 0.5 - ox, py as f32 + 0.5 - oy);
                if dx * hx as f32 > 0.0 || dy * vy as f32 > 0.0 {
                    continue;
                }
                let d = (dx * dx + dy * dy).sqrt();
                img.blend(px, py, fg, 1.0 - (d - rf).abs());
            }
        }
        return true;
    }
    if let Some((parts, a)) = block(c) {
        for &(bx, by, bw, bh) in parts {
            let (x0, y0) = (x + bx * cw / 8, y + by * ch / 8);
            let (x1, y1) = (x + (bx + bw) * cw / 8, y + (by + bh) * ch / 8);
            img.fill(x0, y0, x1 - x0, y1 - y0, fg, a);
        }
        return true;
    }
    let code = c as u32;
    if (0x2800..=0x28ff).contains(&code) {
        // Dots 1-3 and 7 down the left, 4-6 and 8 down the right.
        const SPOTS: [(f32, f32); 8] = [
            (0.0, 0.0),
            (0.0, 1.0),
            (0.0, 2.0),
            (1.0, 0.0),
            (1.0, 1.0),
            (1.0, 2.0),
            (0.0, 3.0),
            (1.0, 3.0),
        ];
        let bits = code - 0x2800;
        for (i, (sx, sy)) in SPOTS.iter().enumerate() {
            if bits & (1 << i) == 0 {
                continue;
            }
            let dot_x = x as f32 + cw as f32 * (0.3 + 0.4 * sx);
            let dot_y = y as f32 + ch as f32 * (0.16 + 0.22 * sy);
            for py in (dot_y as i64 - 2)..=(dot_y as i64 + 2) {
                for px in (dot_x as i64 - 2)..=(dot_x as i64 + 2) {
                    let (dx, dy) = (px as f32 + 0.5 - dot_x, py as f32 + 0.5 - dot_y);
                    let d = (dx * dx + dy * dy).sqrt();
                    img.blend(px, py, fg, (1.25 + 0.5 - d).clamp(0.0, 1.0));
                }
            }
        }
        return true;
    }
    false
}

/// A region's colour by kind.
fn colour(kind: RegionKind) -> Rgb {
    match kind {
        RegionKind::Added => Rgb(0x3f, 0xb9, 0x50),
        RegionKind::Removed => Rgb(0xf8, 0x51, 0x49),
        RegionKind::Text => Rgb(0xd2, 0x99, 0x22),
        RegionKind::Style => Rgb(0x58, 0xa6, 0xff),
        RegionKind::Cursor => Rgb(0xbc, 0x8c, 0xff),
    }
}

/// The before picture with removed and changed text outlined, and the
/// diff picture: the after picture with unchanged cells dimmed to 35%,
/// each region tinted and outlined in its kind's colour and numbered.
pub fn highlight(
    before: &Image,
    after: &Image,
    d: &SceneDiff,
    fonts: &Fonts,
    opts: &RenderOpts,
) -> (Image, Image) {
    let regions: Vec<(u8, Rect, RegionKind)> = match d {
        SceneDiff::Changed(regions) => regions.iter().map(|r| (r.n, r.rect, r.kind)).collect(),
        SceneDiff::Resized {
            after: (cols, rows),
            ..
        } => vec![(
            1,
            Rect {
                row: 0,
                col: 0,
                rows: *rows,
                cols: *cols,
            },
            RegionKind::Text,
        )],
        _ => Vec::new(),
    };
    let mut diff = after.clone();
    // Dim everything outside the regions.
    let inside = |x: i64, y: i64| {
        regions.iter().any(|(_, r, _)| {
            let (rx, ry, rw, rh) = pixels(opts, *r);
            (rx..rx + rw).contains(&x) && (ry..ry + rh).contains(&y)
        })
    };
    for y in 0..diff.h {
        for x in 0..diff.w {
            if !inside(i64::from(x), i64::from(y)) {
                let c = diff.get(x, y);
                diff.set(x, y, mix(opts.default_bg, c, 0.35));
            }
        }
    }
    let mut marked = before.clone();
    let mut glyphs = Glyphs {
        fonts,
        px: 12.0,
        cache: HashMap::new(),
    };
    for (n, rect, kind) in &regions {
        let c = colour(*kind);
        let (x, y, w, h) = pixels(opts, *rect);
        diff.fill(x, y, w, h, c, 0.15);
        outline(&mut diff, x - 2, y - 2, w + 4, h + 4, 2, c);
        tag(&mut diff, &mut glyphs, *n, x - 2, y - 2, c);
        let on_before = matches!(kind, RegionKind::Removed | RegionKind::Text);
        if on_before && !matches!(d, SceneDiff::Resized { .. }) {
            outline(&mut marked, x - 2, y - 2, w + 4, h + 4, 2, c);
            tag(&mut marked, &mut glyphs, *n, x - 2, y - 2, c);
        }
    }
    (marked, diff)
}

/// A numbered tag at the top-left corner `(x, y)` of an outline, inside
/// the picture.
fn tag(img: &mut Image, glyphs: &mut Glyphs<'_>, n: u8, x: i64, y: i64, c: Rgb) {
    let text = n.to_string();
    let w = 4 + 7 * text.len() as i64;
    let h = 13;
    let x = x.min(i64::from(img.w) - w).max(0);
    let y = (y - h).max(0);
    img.fill(x, y, w, h, c, 1.0);
    let ink = Rgb(0x0c, 0x0c, 0x0c);
    for (i, ch) in text.chars().enumerate() {
        let Some((m, cover)) = glyphs.get(ch, true) else {
            continue;
        };
        let gx = x + 2 + 7 * i as i64 + i64::from(m.xmin);
        let gy = y + 10 - m.height as i64 - i64::from(m.ymin);
        for (j, a) in cover.iter().enumerate() {
            let (dx, dy) = ((j % m.width) as i64, (j / m.width) as i64);
            img.blend(gx + dx, gy + dy, ink, f32::from(*a) / 255.0);
        }
    }
}

/// The picture as a PNG: RGB, 8 bits, no metadata chunks.
pub fn encode_png(image: &Image) -> Result<Vec<u8>, String> {
    let rgb: Vec<u8> = (image.rgba.as_chunks::<4>().0.iter())
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.w, image.h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::grid::{Rgb, Style};

    #[test]
    fn a_picture_has_the_grid_size_and_draws_text() {
        let fonts = Fonts::bundled().unwrap();
        let opts = RenderOpts::default();
        let mut g = Grid::blank("t", 10, 2);
        let (blank, warnings) = render(&g, &fonts, &opts);
        assert!(warnings.is_empty());
        assert_eq!((blank.w, blank.h), (10 * 9 + 24, 2 * 19 + 24));
        g.put(0, 0, "Hi ╭─╮ ▌⣿", Style::default(), &[]);
        let (drawn, _) = render(&g, &fonts, &opts);
        assert_ne!(drawn, blank);
        // The margin stays the background.
        assert_eq!(drawn.get(0, 0), opts.default_bg);
        let png = encode_png(&drawn).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn a_mark_sits_on_its_letter_inside_the_cell() {
        let fonts = Fonts::bundled().unwrap();
        let opts = RenderOpts::default();
        let mut g = Grid::blank("t", 3, 1);
        g.put(0, 0, "e\u{301}", Style::default(), &[]);
        let (img, warnings) = render(&g, &fonts, &opts);
        assert!(warnings.is_empty());
        for y in 0..img.h {
            for x in 0..opts.margin {
                assert_eq!(img.get(x, y), opts.default_bg, "({x}, {y})");
            }
        }
        let mut plain = Grid::blank("t", 3, 1);
        plain.put(0, 0, "e", Style::default(), &[]);
        assert_ne!(render(&plain, &fonts, &opts).0, img);
    }

    #[test]
    fn a_wide_glyph_keeps_both_halves_over_its_background() {
        let fonts = Fonts::bundled().unwrap();
        let opts = RenderOpts::default();
        let style = Style {
            fg: Rgb(0xff, 0xff, 0xff),
            bg: Some(Rgb(0x12, 0x34, 0x56)),
            attrs: crate::grid::Attrs(crate::grid::Attrs::UNDERLINE),
        };
        let mut g = Grid::blank("t", 2, 1);
        g.put(0, 0, "世", style, &["世"]);
        let (img, _) = render(&g, &fonts, &opts);
        // The underline runs under both cells.
        let y = (0..img.h)
            .find(|&y| img.get(opts.margin + 1, y) == Rgb(0xff, 0xff, 0xff))
            .unwrap();
        assert_eq!(
            img.get(opts.margin + opts.cell.0 + 4, y),
            Rgb(0xff, 0xff, 0xff)
        );
    }

    #[test]
    fn a_missing_glyph_is_a_box_and_a_warning() {
        let fonts = Fonts::bundled().unwrap();
        let mut g = Grid::blank("t", 4, 1);
        g.put(0, 0, "世", Style::default(), &["世"]);
        let (_, warnings) = render(&g, &fonts, &RenderOpts::default());
        assert_eq!(warnings, ["t: no glyph for U+4E16, drawn as a box"]);
    }
}
