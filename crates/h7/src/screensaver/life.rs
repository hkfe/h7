//! The screensaver scene: Conway's Game of Life on a torus, one board cell
//! per braille dot (2 wide by 4 tall per character) or per character in
//! plain ASCII. The board is reseeded when it dies out, stops changing or has
//! run for a while, so the screen never settles.

use std::time::Duration;

use unicode_width::UnicodeWidthStr;

/// One terminal cell: its glyph and foreground colour.
pub type Px = (char, [u8; 3]);

/// Foreground of a cell that should use the terminal's own colour (the
/// caption). Never an accent: it is black.
pub const DEFAULT_FG: [u8; 3] = [0; 3];

/// Time between two generations: 12 a second.
pub const FRAME_TIME: Duration = Duration::from_micros(83_333);
/// Share of the board that is alive after a (re)seed.
const SEED_DENSITY: f64 = 0.22;
/// Generations before the board is reseeded whatever it looks like.
const RESEED_AFTER: u32 = 600;
/// How many past boards are remembered to notice a board that has stopped
/// changing (still lifes and short oscillators).
const REMEMBERED: usize = 6;
/// Generations computed per frame at most, when frames were missed.
const MAX_CATCH_UP: u64 = 8;
/// Fraction of the accent's intensity the dots are drawn at.
const DIM: f64 = 0.55;

/// Dot bits of a braille cell indexed by `dy * 2 + dx`.
const DOT_BITS: [u32; 8] = [1, 8, 2, 16, 4, 32, 64, 128];

/// How finely the board is drawn: one glyph per cell, or the 2x4 dots of a
/// braille cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grain {
    Ascii,
    Braille,
}

/// SplitMix64: small, fast and the same on every platform, so a seed gives
/// the same screensaver in tests.
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn chance(&mut self, p: f64) -> bool {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64) < p
    }
}

/// A Game of Life board whose edges wrap round.
#[derive(Clone, Debug)]
pub struct Life {
    width: usize,
    height: usize,
    cells: Vec<bool>,
    next: Vec<bool>,
    generation: u32,
    past: [u64; REMEMBERED],
    rng: Rng,
}

impl Life {
    /// A `width` x `height` board with a random start.
    pub fn new(width: usize, height: usize, seed: u64) -> Self {
        let mut life = Life {
            width,
            height,
            cells: vec![false; width * height],
            next: vec![false; width * height],
            generation: 0,
            past: [0; REMEMBERED],
            rng: Rng(seed),
        };
        life.reseed();
        life
    }

    /// A board with exactly these live `(x, y)` cells.
    #[cfg(test)]
    pub fn from_cells(width: usize, height: usize, alive: &[(usize, usize)], seed: u64) -> Self {
        let mut life = Life::new(width, height, seed);
        life.cells.fill(false);
        for &(x, y) in alive {
            life.cells[y * width + x] = true;
        }
        life.remember_only_this_board();
        life
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn is_alive(&self, x: usize, y: usize) -> bool {
        self.cells[y * self.width + x]
    }

    pub fn population(&self) -> usize {
        self.cells.iter().filter(|&&alive| alive).count()
    }

    /// Generations since the last (re)seed.
    #[cfg(test)]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Throws the board away for a fresh random one.
    pub fn reseed(&mut self) {
        for cell in &mut self.cells {
            *cell = self.rng.chance(SEED_DENSITY);
        }
        self.generation = 0;
        self.remember_only_this_board();
    }

    fn remember_only_this_board(&mut self) {
        self.past = [0; REMEMBERED];
        self.past[REMEMBERED - 1] = self.hash();
    }

    /// One generation, nothing else.
    pub fn step(&mut self) {
        let (w, h) = (self.width, self.height);
        for y in 0..h {
            let (up, down) = ((y + h - 1) % h * w, (y + 1) % h * w);
            let row = y * w;
            for x in 0..w {
                let (left, right) = ((x + w - 1) % w, (x + 1) % w);
                let neighbours = [
                    up + left,
                    up + x,
                    up + right,
                    row + left,
                    row + right,
                    down + left,
                    down + x,
                    down + right,
                ]
                .iter()
                .filter(|&&i| self.cells[i])
                .count();
                self.next[row + x] = matches!(
                    (self.cells[row + x], neighbours),
                    (true, 2) | (true, 3) | (false, 3)
                );
            }
        }
        std::mem::swap(&mut self.cells, &mut self.next);
        self.generation += 1;
    }

    /// One generation, then a reseed if the board died out, has stopped
    /// changing or is old. Returns whether it reseeded.
    pub fn step_or_reseed(&mut self) -> bool {
        self.step();
        let hash = self.hash();
        let stuck = self.population() == 0 || self.past.contains(&hash);
        if stuck || self.generation >= RESEED_AFTER {
            self.reseed();
            return true;
        }
        self.past.rotate_left(1);
        self.past[REMEMBERED - 1] = hash;
        false
    }

    /// FNV-1a over the cells. Zero is never returned, so it can mean "no
    /// board remembered".
    fn hash(&self) -> u64 {
        let h = self.cells.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &c| {
            (h ^ u64::from(c)).wrapping_mul(0x100_0000_01b3)
        });
        h.max(1)
    }

    /// Draws the board into `out` as `columns` x `rows` cells (cleared and
    /// refilled), every lit glyph in `rgb`. `exit` (0..1) is the progress of
    /// the closing animation: that share of the cells has dissolved.
    pub fn paint(&self, grain: Grain, rgb: [u8; 3], exit: Option<f64>, out: &mut Vec<Px>) {
        let (per_x, per_y) = grain.cell();
        let (columns, rows) = (self.width / per_x, self.height / per_y);
        out.clear();
        out.resize(columns * rows, (' ', rgb));
        let alive = |x: usize, y: usize| {
            self.is_alive(x, y) && exit.is_none_or(|p| dissolve_order(x, y) >= p)
        };
        for row in 0..rows {
            for column in 0..columns {
                let glyph = match grain {
                    Grain::Ascii => {
                        if alive(column, row) {
                            '#'
                        } else {
                            ' '
                        }
                    }
                    Grain::Braille => {
                        let mut bits = 0;
                        for dy in 0..4 {
                            for dx in 0..2 {
                                if alive(column * 2 + dx, row * 4 + dy) {
                                    bits |= DOT_BITS[dy * 2 + dx];
                                }
                            }
                        }
                        if bits == 0 {
                            ' '
                        } else {
                            char::from_u32(0x2800 + bits).unwrap_or(' ')
                        }
                    }
                };
                out[row * columns + column] = (glyph, rgb);
            }
        }
    }
}

/// A fixed pseudo-random value in 0..1 for a board cell: the closing
/// animation removes the cells in this order.
fn dissolve_order(x: usize, y: usize) -> f64 {
    let mut z = (x as u64) << 32 | y as u64;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

impl Grain {
    /// Board cells per character, across and down.
    fn cell(self) -> (usize, usize) {
        match self {
            Grain::Ascii => (1, 1),
            Grain::Braille => (2, 4),
        }
    }
}

/// The accent colour at reduced intensity: what the dots are drawn in.
pub fn dimmed(accent: [u8; 3]) -> [u8; 3] {
    accent.map(|c| (f64::from(c) * DIM).round() as u8)
}

/// Where the caption goes: the middle row, centred, with a space of padding
/// each side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptionBox {
    pub row: usize,
    /// First column of the padded box.
    pub x: usize,
    /// Width of the padded box, text plus one space each side.
    pub len: usize,
}

impl CaptionBox {
    /// The box for a caption of `text_width` columns on a `width` x `height`
    /// screen, or none when it does not fit.
    pub fn centred(width: usize, height: usize, text_width: usize) -> Option<Self> {
        let len = text_width + 2;
        (len <= width && height > 0).then(|| CaptionBox {
            row: height / 2,
            x: (width - len) / 2,
            len,
        })
    }
}

/// What the caption counts: the sessions there are, and of those how many
/// have their agent at work and how many wait for an approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Census {
    pub sessions: usize,
    pub running: usize,
    pub waiting: usize,
}

/// The caption: `h7 · 3 sessions · 1 running · 1 waiting · any key`, the
/// running and waiting parts only when not zero, or without any count when
/// it is not known.
pub fn caption(census: Option<Census>, ascii: bool) -> String {
    let dot = if ascii { "-" } else { "\u{b7}" };
    let mut text = String::from("h7");
    if let Some(c) = census {
        let noun = if c.sessions == 1 {
            "session"
        } else {
            "sessions"
        };
        text.push_str(&format!(" {dot} {} {noun}", c.sessions));
        if c.running > 0 {
            text.push_str(&format!(" {dot} {} running", c.running));
        }
        if c.waiting > 0 {
            text.push_str(&format!(" {dot} {} waiting", c.waiting));
        }
    }
    text.push_str(&format!(" {dot} any key"));
    text
}

/// Writes `text` over `frame` (`width` cells a row) in the middle: the padded
/// box is cleared and the text drawn in the terminal's own foreground.
pub fn overlay_caption(frame: &mut [Px], width: usize, text: &str) {
    let height = frame.len().checked_div(width).unwrap_or(0);
    let Some(at) = CaptionBox::centred(width, height, text.width()) else {
        return;
    };
    let row = &mut frame[at.row * width + at.x..][..at.len];
    row.fill((' ', DEFAULT_FG));
    for (cell, glyph) in row[1..].iter_mut().zip(text.chars()) {
        *cell = (glyph, DEFAULT_FG);
    }
}

/// The animation, frame by frame, for whoever owns the screen: `h7
/// screensaver` writes the frames itself, the TUI draws them while it is
/// idle.
pub struct Animation {
    grain: Grain,
    seed: u64,
    /// Terminal (columns, rows) the board is laid out for.
    size: (u16, u16),
    life: Life,
    /// Generations computed so far, counted in frames of the animation.
    done: u64,
    frame: Vec<Px>,
}

impl Animation {
    /// An animation with no size until `resize`, seeded from the clock.
    pub fn new(grain: Grain) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Self::with_seed(grain, nanos)
    }

    /// Like `new`, with a fixed seed: the same size gives the same animation.
    pub fn with_seed(grain: Grain, seed: u64) -> Self {
        Animation {
            grain,
            seed,
            size: (0, 0),
            life: Life::new(0, 0, seed),
            done: 0,
            frame: Vec::new(),
        }
    }

    /// Lays the board out for a `columns` x `rows` terminal. Returns whether
    /// that is a new size.
    pub fn resize(&mut self, columns: u16, rows: u16) -> bool {
        if self.size == (columns, rows) {
            return false;
        }
        self.size = (columns, rows);
        self.layout();
        true
    }

    /// Changes the grain of the dots. Returns whether that is a change.
    pub fn set_grain(&mut self, grain: Grain) -> bool {
        if self.grain == grain {
            return false;
        }
        self.grain = grain;
        self.layout();
        true
    }

    fn layout(&mut self) {
        let (per_x, per_y) = self.grain.cell();
        let (columns, rows) = (usize::from(self.size.0), usize::from(self.size.1));
        self.seed = self.seed.wrapping_add(1);
        self.life = Life::new(columns * per_x, rows * per_y, self.seed);
        self.done = 0;
    }

    /// Cells in a row of a painted frame.
    pub fn width(&self) -> usize {
        usize::from(self.size.0)
    }

    /// The frame `running` after the animation started, row by row, the dots
    /// in `accent` at reduced intensity (every cell black without `color`).
    /// `exit` is the progress (0..1) of the closing animation, once it has
    /// started. The caption is the caller's to draw (`CaptionBox`).
    pub fn paint_with(
        &mut self,
        running: Duration,
        accent: [u8; 3],
        exit: Option<f64>,
        color: bool,
    ) -> &[Px] {
        let due = (running.as_secs_f64() / FRAME_TIME.as_secs_f64()) as u64;
        let missed = due.saturating_sub(self.done).min(MAX_CATCH_UP);
        if self.life.width() > 0 && self.life.height() > 0 {
            for _ in 0..missed {
                self.life.step_or_reseed();
            }
        }
        self.done = self.done.max(due);
        let rgb = if color { dimmed(accent) } else { [0; 3] };
        self.life.paint(self.grain, rgb, exit, &mut self.frame);
        &self.frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alive_set(life: &Life) -> Vec<(usize, usize)> {
        let mut cells = Vec::new();
        for y in 0..life.height() {
            for x in 0..life.width() {
                if life.is_alive(x, y) {
                    cells.push((x, y));
                }
            }
        }
        cells
    }

    #[test]
    fn a_blinker_oscillates() {
        let mut life = Life::from_cells(5, 5, &[(1, 2), (2, 2), (3, 2)], 1);
        life.step();
        assert_eq!(alive_set(&life), vec![(2, 1), (2, 2), (2, 3)]);
        life.step();
        assert_eq!(alive_set(&life), vec![(1, 2), (2, 2), (3, 2)]);
    }

    #[test]
    fn a_glider_moves_and_wraps_round_the_edges() {
        let glider = [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)];
        let mut life = Life::from_cells(8, 8, &glider, 1);
        for _ in 0..4 {
            life.step();
        }
        let moved: Vec<_> = glider.iter().map(|&(x, y)| (x + 1, y + 1)).collect();
        let mut moved = moved;
        moved.sort_by_key(|&(x, y)| (y, x));
        assert_eq!(alive_set(&life), moved);
        // Eight steps of (1, 1) bring it round the 8x8 torus to where it began.
        for _ in 0..28 {
            life.step();
        }
        let mut start = glider.to_vec();
        start.sort_by_key(|&(x, y)| (y, x));
        assert_eq!(alive_set(&life), start);
    }

    #[test]
    fn a_seed_is_about_a_fifth_alive_and_repeatable() {
        let life = Life::new(200, 100, 7);
        let share = life.population() as f64 / 20_000.0;
        assert!((0.19..0.25).contains(&share), "{share}");
        assert_eq!(alive_set(&life), alive_set(&Life::new(200, 100, 7)));
        assert_ne!(alive_set(&life), alive_set(&Life::new(200, 100, 8)));
    }

    #[test]
    fn an_extinct_board_is_reseeded() {
        let mut life = Life::from_cells(16, 16, &[(3, 3)], 5);
        assert!(life.step_or_reseed(), "a lone cell dies");
        assert!(life.population() > 0);
        assert_eq!(life.generation(), 0);
    }

    #[test]
    fn a_board_that_stops_changing_is_reseeded() {
        let block = [(3, 3), (4, 3), (3, 4), (4, 4)];
        let mut life = Life::from_cells(16, 16, &block, 5);
        assert!(life.step_or_reseed(), "a block never changes");
        assert!(life.population() > 10);

        let mut life = Life::from_cells(16, 16, &[(5, 8), (6, 8), (7, 8)], 5);
        let reseeds = (0..10).filter(|_| life.step_or_reseed()).count();
        assert_eq!(reseeds, 1, "a blinker repeats within the memory");
    }

    #[test]
    fn an_old_board_is_reseeded_after_600_generations() {
        // Two gliders far apart never settle, so only age can reseed them.
        let glider = [(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)];
        let cells: Vec<_> = glider
            .iter()
            .map(|&(x, y)| (x, y))
            .chain(glider.iter().map(|&(x, y)| (x + 20, y + 30)))
            .collect();
        let mut life = Life::from_cells(97, 61, &cells, 9);
        let reseeds_at: Vec<_> = (1..=RESEED_AFTER)
            .filter(|_| life.step_or_reseed())
            .collect();
        assert_eq!(reseeds_at, vec![RESEED_AFTER]);
    }

    #[test]
    fn dots_are_packed_into_braille_cells() {
        // Top left dot (bit 1) and bottom right dot (bit 128) of cell (0, 0),
        // and the whole of cell (1, 0).
        let mut cells = vec![(0, 0), (1, 3)];
        cells.extend((0..4).flat_map(|y| [(2, y), (3, y)]));
        let life = Life::from_cells(4, 4, &cells, 1);
        let mut frame = Vec::new();
        life.paint(Grain::Braille, [1, 2, 3], None, &mut frame);
        assert_eq!(
            frame,
            vec![('\u{2881}', [1, 2, 3]), ('\u{28ff}', [1, 2, 3])]
        );
        life.paint(Grain::Ascii, [1, 2, 3], None, &mut frame);
        assert_eq!(frame.len(), 16);
        assert_eq!(frame.iter().filter(|px| px.0 == '#').count(), 10);
    }

    #[test]
    fn the_closing_animation_dissolves_the_board() {
        let life = Life::new(40, 40, 3);
        let count = |exit| {
            let mut frame = Vec::new();
            life.paint(Grain::Braille, [9; 3], exit, &mut frame);
            frame.iter().filter(|px| px.0 != ' ').count()
        };
        assert!(count(Some(0.5)) < count(None));
        assert_eq!(count(Some(1.0)), 0);
    }

    #[test]
    fn the_caption_is_centred_for_odd_and_even_sizes() {
        // "h7 - any key" is 12 wide, 14 with its padding.
        let text = caption(None, true);
        assert_eq!(text.width(), 12);
        let even = CaptionBox::centred(80, 24, 12).unwrap();
        assert_eq!((even.row, even.x, even.len), (12, 33, 14));
        let odd = CaptionBox::centred(81, 25, 12).unwrap();
        assert_eq!((odd.row, odd.x, odd.len), (12, 33, 14));
        // An odd box in an even width leans left by half a cell.
        let leaning = CaptionBox::centred(80, 24, 11).unwrap();
        assert_eq!((leaning.x, leaning.len), (33, 13));
        assert!(CaptionBox::centred(13, 24, 12).is_none());

        let mut frame = vec![('#', [7; 3]); 81 * 25];
        overlay_caption(&mut frame, 81, &text);
        let row: String = frame[12 * 81..13 * 81].iter().map(|px| px.0).collect();
        assert_eq!(row.find("h7"), Some(34));
        assert_eq!(&row[33..47], " h7 - any key ");
        assert_eq!(&row[..33], "#".repeat(33));
        assert_eq!(frame[12 * 81 + 34].1, DEFAULT_FG);
        assert_eq!(frame[11 * 81 + 40].0, '#');
    }

    #[test]
    fn the_caption_counts_sessions_with_the_right_wording() {
        let census = |sessions, running, waiting| {
            Some(Census {
                sessions,
                running,
                waiting,
            })
        };
        assert_eq!(
            caption(census(3, 1, 1), false),
            "h7 \u{b7} 3 sessions \u{b7} 1 running \u{b7} 1 waiting \u{b7} any key"
        );
        assert_eq!(
            caption(census(2, 2, 0), false),
            "h7 \u{b7} 2 sessions \u{b7} 2 running \u{b7} any key"
        );
        assert_eq!(
            caption(census(1, 0, 0), false),
            "h7 \u{b7} 1 session \u{b7} any key"
        );
        assert_eq!(
            caption(census(4, 0, 2), true),
            "h7 - 4 sessions - 2 waiting - any key"
        );
        assert_eq!(caption(census(0, 0, 0), true), "h7 - 0 sessions - any key");
        assert_eq!(caption(None, true), "h7 - any key");
    }

    #[test]
    fn an_animation_steps_with_time_and_is_deterministic() {
        let run = || {
            let mut animation = Animation::with_seed(Grain::Braille, 11);
            assert!(animation.resize(30, 10));
            assert!(!animation.resize(30, 10));
            assert_eq!(animation.width(), 30);
            let first = animation
                .paint_with(Duration::ZERO, [200, 100, 50], None, true)
                .to_vec();
            assert_eq!(first.len(), 300);
            let later = animation
                .paint_with(FRAME_TIME * 3, [200, 100, 50], None, true)
                .to_vec();
            (first, later)
        };
        let (first, later) = run();
        assert_eq!(run().1, later);
        assert_ne!(first, later);
        assert!(
            first
                .iter()
                .any(|&(g, rgb)| g != ' ' && rgb == [110, 55, 28])
        );

        let mut animation = Animation::with_seed(Grain::Ascii, 11);
        animation.resize(10, 5);
        let plain = animation.paint_with(Duration::ZERO, [200, 100, 50], None, false);
        assert!(plain.iter().all(|&(_, rgb)| rgb == [0; 3]));
    }
}
