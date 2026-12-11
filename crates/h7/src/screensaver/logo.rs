//! The H7 screensaver scene: a flat disc of slowly flowing ASCII with the
//! letters "H7" cut through it as blank terminal, an orbit ring with two
//! comets chasing round it, and a few twinkling stars behind.
//!
//! The shapes are signed distance functions, so the scene has no native
//! resolution: [`Scene::new`] lays it out for any terminal size, and
//! [`Scene::frame`] renders it at a point in time.

use std::f64::consts::TAU;

/// Glyphs for the flowing disc fill, sparse to dense.
const FILL_RAMP: &[u8] = b":-=+*%#@";
/// Glyphs for the orbit ring, from the faint tail to the comet head.
const RING_RAMP: &[u8] = b".:-=+*#@";

/// Sub-samples per character cell (cells are roughly twice as tall as wide).
/// Both must be even: the cell is split into quadrants for edge glyphs.
const SAMPLES_X: usize = 4;
const SAMPLES_Y: usize = 8;
const CELL_SAMPLES: usize = SAMPLES_X * SAMPLES_Y;
const QUADRANT_SAMPLES: usize = CELL_SAMPLES / 4;

/// Edge glyphs indexed by which quadrants are covered
/// (bit 0 = top-left, 1 = top-right, 2 = bottom-left, 3 = bottom-right).
/// Zero means no glyph has that shape.
const EDGE_GLYPHS: [u8; 16] = [
    0, b'`', b'\'', b'"', b',', b'[', b'/', 0, b'.', b'\\', b']', 0, b'm', 0, 0, 0,
];

// Layout, in units where the orbit ring's outer edge has radius 1.
const DISC_RADIUS: f64 = 0.88;
const RING_INNER: f64 = 0.95;
const STARS_FROM: f64 = 1.12;
const LETTER_SCALE: f64 = 0.93;
/// Fraction of the terminal's smaller dimension the scene fills.
/// The scene scales with the terminal, so it covers the same share of the
/// window at any font size or zoom.
const FIT: f64 = 0.78;

/// Share of the closing animation spent squeezing the picture into a line;
/// the rest shrinks that line to a point.
const SQUEEZE_SHARE: f64 = 0.55;

/// One terminal cell: its glyph and foreground colour.
pub type Px = (u8, [u8; 3]);

/// Colour stops the scene drifts back and forth through.
pub type Palette = [[f64; 3]; 5];

/// Palettes for midnight, 6am, noon and 6pm; the hours between are blends.
const DAY_CYCLE: [Palette; 4] = [
    // Night: indigo, violet, blue, teal, ice.
    [
        [70.0, 60.0, 200.0],
        [120.0, 90.0, 255.0],
        [50.0, 110.0, 255.0],
        [0.0, 170.0, 220.0],
        [150.0, 220.0, 255.0],
    ],
    // Dawn: rose, peach, gold, lilac, sky.
    [
        [255.0, 120.0, 150.0],
        [255.0, 160.0, 110.0],
        [255.0, 205.0, 120.0],
        [190.0, 150.0, 255.0],
        [110.0, 170.0, 255.0],
    ],
    // Day: azure, cyan, mint, lime, sunlight.
    [
        [0.0, 150.0, 255.0],
        [0.0, 212.0, 255.0],
        [94.0, 255.0, 196.0],
        [170.0, 255.0, 140.0],
        [255.0, 240.0, 150.0],
    ],
    // Dusk: pink, coral, amber, violet, blue.
    [
        [255.0, 92.0, 205.0],
        [255.0, 120.0, 90.0],
        [255.0, 180.0, 80.0],
        [168.0, 110.0, 255.0],
        [64.0, 92.0, 255.0],
    ],
];

/// The palette for a local time of day, `hour` in 0..24.
pub fn palette_at(hour: f64) -> Palette {
    let p = hour.rem_euclid(24.0) / 6.0;
    let from = &DAY_CYCLE[p as usize % 4];
    let to = &DAY_CYCLE[(p as usize + 1) % 4];
    let f = smoothstep(0.0, 1.0, p.fract());
    std::array::from_fn(|i| std::array::from_fn(|c| from[i][c] + (to[i][c] - from[i][c]) * f))
}
const STAR_COLOR: [f64; 3] = [150.0, 170.0, 220.0];

#[derive(Clone, Copy)]
enum Cell {
    Empty,
    /// Part of the disc. `edge` is a fixed outline glyph for cells the disc
    /// only partly covers.
    Fill {
        x: f64,
        y: f64,
        edge: Option<u8>,
    },
    Ring {
        angle: f64,
    },
    Star {
        phase: f64,
        speed: f64,
    },
}

/// The scene laid out for one terminal size.
pub struct Scene {
    width: usize,
    cells: Vec<Cell>,
}

impl Scene {
    /// Lays the scene out for a `width` x `height` terminal whose character
    /// cells are `aspect` times as tall as they are wide.
    pub fn new(width: usize, height: usize, aspect: f64) -> Self {
        // Rows per unit of scene space.
        let scale = ((height as f64).min(width as f64 / aspect) * 0.5 * FIT).max(1.0);
        let mut cells = Vec::with_capacity(width * height);

        for row in 0..height {
            for col in 0..width {
                let to_scene = |px: f64, py: f64| {
                    (
                        (px - width as f64 / 2.0) / (aspect * scale),
                        (height as f64 / 2.0 - py) / scale,
                    )
                };

                let mut quadrants = [0usize; 4];
                let mut ring = 0usize;
                for sy in 0..SAMPLES_Y {
                    for sx in 0..SAMPLES_X {
                        let (x, y) = to_scene(
                            col as f64 + (sx as f64 + 0.5) / SAMPLES_X as f64,
                            row as f64 + (sy as f64 + 0.5) / SAMPLES_Y as f64,
                        );
                        let r = x.hypot(y);
                        if r <= DISC_RADIUS && sd_letters(x, y) >= 0.0 {
                            let q = usize::from(sx >= SAMPLES_X / 2)
                                + 2 * usize::from(sy >= SAMPLES_Y / 2);
                            quadrants[q] += 1;
                        } else if (RING_INNER..=1.0).contains(&r) {
                            ring += 1;
                        }
                    }
                }

                let (x, y) = to_scene(col as f64 + 0.5, row as f64 + 0.5);
                let inside: usize = quadrants.iter().sum();
                let cell = if inside > 0 {
                    disc_cell(x, y, quadrants, inside)
                } else if ring * 4 >= CELL_SAMPLES {
                    Cell::Ring { angle: y.atan2(x) }
                } else if x.hypot(y) > STARS_FROM {
                    star_cell(col as u32, row as u32)
                } else {
                    Cell::Empty
                };
                cells.push(cell);
            }
        }

        Scene { width, cells }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Renders the scene at time `t` (seconds) into `frame`, row by row.
    ///
    /// `exit` is the progress (0..1) of the closing animation, if it has
    /// started. It switches off like an old CRT: the picture flares white as
    /// it is squeezed into a horizontal line, which then shrinks to a point.
    pub fn paint(&self, t: f64, colors: &Palette, exit: Option<f64>, frame: &mut Vec<Px>) {
        frame.clear();
        let Some(p) = exit else {
            frame.extend(self.cells.iter().map(|cell| paint(cell, t, colors)));
            return;
        };

        const BLANK: Px = (b' ', [0; 3]);
        let width = self.width.max(1);
        let height = self.cells.len() / width;
        let (mid_col, mid_row) = (width as f64 / 2.0, (height / 2) as f64);

        frame.extend(self.cells.iter().enumerate().map(|(i, cell)| {
            let from_mid_row = ((i / width) as f64 - mid_row).abs();
            let from_mid_col = ((i % width) as f64 + 0.5 - mid_col).abs();

            if p < SQUEEZE_SHARE {
                let squeeze = p / SQUEEZE_SHARE;
                if from_mid_row > mid_row * (1.0 - squeeze).powi(2) {
                    return BLANK;
                }
                let (glyph, rgb) = paint(cell, t, colors);
                let flare = |c: u8| c + ((255.0 - f64::from(c)) * squeeze) as u8;
                (glyph, rgb.map(flare))
            } else {
                let shrink = (p - SQUEEZE_SHARE) / (1.0 - SQUEEZE_SHARE);
                if from_mid_row > 0.0 || from_mid_col > mid_col * (1.0 - shrink).powi(2) {
                    return BLANK;
                }
                (b'=', [255; 3])
            }
        }));
    }
}

/// Classifies a cell the disc at least partly covers.
fn disc_cell(x: f64, y: f64, quadrants: [usize; 4], inside: usize) -> Cell {
    if inside == CELL_SAMPLES {
        return Cell::Fill { x, y, edge: None };
    }
    let mask = quadrants
        .iter()
        .enumerate()
        .filter(|&(_, &n)| n * 2 >= QUADRANT_SAMPLES)
        .fold(0, |m, (i, _)| m | 1 << i);
    let edge = match mask {
        0 if inside * 8 < CELL_SAMPLES => return Cell::Empty,
        0 if quadrants[2] + quadrants[3] >= quadrants[0] + quadrants[1] => Some(b'.'),
        0 => Some(b'\''),
        m => Some(EDGE_GLYPHS[m]).filter(|&g| g != 0),
    };
    Cell::Fill { x, y, edge }
}

fn hash(a: u32, b: u32) -> u32 {
    let mut h = a.wrapping_mul(0x9E37_79B1) ^ b.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^ (h >> 15)
}

/// Scatters stars pseudo-randomly but stably across the background.
fn star_cell(col: u32, row: u32) -> Cell {
    let h = hash(col, row);

    if h % 1000 >= 12 {
        return Cell::Empty;
    }
    Cell::Star {
        phase: f64::from((h >> 10) & 1023) / 1023.0 * TAU,
        speed: 0.4 + f64::from((h >> 20) & 255) / 255.0 * 1.2,
    }
}

/// Glyph and colour of a cell at time `t`.
fn paint(cell: &Cell, t: f64, colors: &Palette) -> Px {
    match *cell {
        Cell::Empty => (b' ', [0; 3]),
        Cell::Fill { x, y, edge } => {
            let (flow, hue) = flow(x, y, t);
            let glyph = edge.unwrap_or_else(|| ramp(FILL_RAMP, flow.powf(0.7)));
            (glyph, tint(palette(colors, hue), 0.40 + 0.60 * flow))
        }
        Cell::Ring { angle } => {
            // Two comets on opposite sides, each trailing a fading tail.
            let behind = ((t * 0.45 - angle) / TAU).rem_euclid(0.5) * 2.0;
            let glow = 0.18 + 0.82 * (-behind * 5.0).exp();
            let hue = 0.5 + 0.5 * (t * 0.05 + angle).sin();
            (
                ramp(RING_RAMP, glow),
                tint(palette(colors, hue), 0.25 + 0.75 * glow),
            )
        }
        Cell::Star { phase, speed } => {
            let twinkle = (t * speed + phase).sin();
            let glyph = match twinkle {
                s if s > 0.92 => b'*',
                s if s > 0.6 => b'+',
                _ => b'.',
            };
            (glyph, tint(STAR_COLOR, 0.25 + 0.5 * twinkle.max(0.0)))
        }
    }
}

/// The slow plasma that drives the disc: returns (density, hue), both 0..1.
fn flow(x: f64, y: f64, t: f64) -> (f64, f64) {
    // Warp the domain a little so the bands look liquid rather than striped.
    let wx = x + 0.15 * (y * 2.7 + t * 0.20).sin();
    let wy = y + 0.15 * (x * 2.3 - t * 0.16).sin();

    let (cx, cy) = (0.6 * (t * 0.13).cos(), 0.6 * (t * 0.17).sin());
    let waves = (wx * 2.3 + t * 0.35).sin()
        + (wy * 3.1 - t * 0.27).sin()
        + ((wx + wy) * 1.9 + t * 0.21).sin()
        + ((wx - cx).hypot(wy - cy) * 4.2 - t * 0.5).sin();
    let density = smoothstep(0.1, 0.9, waves / 8.0 + 0.5);

    let hue =
        0.5 + 0.25 * (x * 1.1 + t * 0.11).sin() + 0.25 * (y * 1.3 - t * 0.07 + density * 1.5).sin();
    (density, hue)
}

/// Picks from a glyph ramp with `v` in 0..1.
fn ramp(glyphs: &[u8], v: f64) -> u8 {
    glyphs[((v.clamp(0.0, 1.0) * (glyphs.len() - 1) as f64).round()) as usize]
}

/// Colour at position `v` (0..1) along the palette.
fn palette(colors: &Palette, v: f64) -> [f64; 3] {
    let p = v.clamp(0.0, 1.0) * (colors.len() - 1) as f64;
    let i = (p as usize).min(colors.len() - 2);
    let f = p - i as f64;
    std::array::from_fn(|c| colors[i][c] + (colors[i + 1][c] - colors[i][c]) * f)
}

/// Scales a colour by `brightness`, quantised slightly so neighbouring cells
/// share escape codes more often.
fn tint(rgb: [f64; 3], brightness: f64) -> [u8; 3] {
    rgb.map(|c| (c * brightness).round().clamp(0.0, 255.0) as u8 & 0xFC)
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed distance to an axis-aligned box (centre `c`, half-size `b`).
fn sd_box(x: f64, y: f64, c: (f64, f64), b: (f64, f64)) -> f64 {
    let qx = (x - c.0).abs() - b.0;
    let qy = (y - c.1).abs() - b.1;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)
}

/// Signed distance to a line segment `a`-`b` thickened by `r`.
fn sd_segment(x: f64, y: f64, a: (f64, f64), b: (f64, f64), r: f64) -> f64 {
    let (pax, pay) = (x - a.0, y - a.1);
    let (bax, bay) = (b.0 - a.0, b.1 - a.1);
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h) - r
}

/// Signed distance to the "H7" lettering (negative inside the strokes), +y up.
fn sd_letters(x: f64, y: f64) -> f64 {
    const TOP: f64 = 0.52;
    const HALF_STROKE: f64 = 0.095;
    let (x, y) = (x / LETTER_SCALE, y / LETTER_SCALE);

    // H: two stems and a crossbar.
    let h = sd_box(x, y, (-0.565, 0.0), (HALF_STROKE, TOP))
        .min(sd_box(x, y, (-0.195, 0.0), (HALF_STROKE, TOP)))
        .min(sd_box(x, y, (-0.38, 0.0), (0.185, 0.085)));

    // 7: top bar plus a diagonal, cut flat at the baseline.
    let bar = sd_box(x, y, (0.38, TOP - HALF_STROKE), (0.28, HALF_STROKE));
    let diagonal = sd_segment(
        x,
        y,
        (0.565, TOP - HALF_STROKE),
        (0.247, -0.709),
        HALF_STROKE,
    )
    .max(-TOP - y);

    h.min(bar).min(diagonal) * LETTER_SCALE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_every_cell_and_the_exit_animation_blanks_them() {
        let scene = Scene::new(80, 30, 2.0);
        let colors = palette_at(12.0);
        let mut frame = Vec::new();

        scene.paint(0.0, &colors, None, &mut frame);
        assert_eq!(frame.len(), 80 * 30);
        let centre_row = &frame[15 * 80..16 * 80];
        assert!(centre_row.iter().any(|&(glyph, _)| glyph != b' '));

        scene.paint(0.0, &colors, Some(1.0), &mut frame);
        assert_eq!(frame.len(), 80 * 30);
        assert!(frame.iter().all(|&(glyph, _)| glyph == b' '));
    }

    #[test]
    fn palette_wraps_around_the_day() {
        assert_eq!(palette_at(0.0), palette_at(24.0));
    }
}
