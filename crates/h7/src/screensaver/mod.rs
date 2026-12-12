mod logo;

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use crossterm::{
    cursor,
    event::{
        self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
        Event, KeyCode, KeyEventKind,
    },
    execute, queue,
    style::ResetColor,
    terminal::{self, Clear, ClearType},
};

use chrono::Timelike;
use clap::Args;
use logo::Scene;
pub use logo::{Palette, Px};

const DEFAULT_PRINT_ROWS: usize = 40;
/// Cell height over width when the terminal will not say: Windows Terminal's
/// default font is 8x15 pixels, most other terminals are close to 1:2.
pub const DEFAULT_ASPECT: f64 = if cfg!(windows) { 1.875 } else { 2.0 };
/// Time between two frames of the animation: 60 a second.
pub const FRAME_TIME: Duration = Duration::from_micros(16_667);
const BLANK: Px = (b' ', [0; 3]);
/// Length of the closing animation.
pub const EXIT_TIME: Duration = Duration::from_millis(280);
/// Mouse reports are ignored for this long after start-up.
const MOUSE_GRACE: Duration = Duration::from_millis(500);

/// Runs the H7 screensaver full-screen. Any key, mouse movement or the window
/// regaining focus plays a short closing animation and exits. Colours follow
/// the time of day: indigo at night, rose and gold at dawn, cyan and mint by
/// day, pink and amber at dusk.
#[derive(Debug, Args)]
pub struct ScreensaverArgs {
    /// Write a single frame to stdout instead of taking over the screen.
    #[arg(long)]
    print: bool,

    /// Height of the printed frame in lines.
    #[arg(long, value_name = "N", default_value_t = DEFAULT_PRINT_ROWS, value_parser = parse_rows)]
    rows: usize,

    /// Height of a character cell divided by its width. Detected where the
    /// terminal reports it. Raise it if the circle looks tall, lower it if the
    /// circle looks wide.
    #[arg(long, value_name = "R", value_parser = parse_aspect)]
    aspect: Option<f64>,

    /// Use the colours for hour H (0-24) instead of the current time.
    #[arg(long, value_name = "H", value_parser = parse_hour)]
    hour: Option<f64>,

    /// Plain ASCII, no ANSI colour.
    #[arg(long)]
    no_color: bool,
}

fn parse_rows(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(n) if n >= 8 => Ok(n),
        _ => Err("needs a number of at least 8".into()),
    }
}

fn parse_aspect(value: &str) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(r) if (1.0..=4.0).contains(&r) => Ok(r),
        _ => Err("needs a number between 1 and 4".into()),
    }
}

fn parse_hour(value: &str) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(h) if (0.0..=24.0).contains(&h) => Ok(h),
        _ => Err("needs a number between 0 and 24".into()),
    }
}

/// Runs the screensaver, or prints one frame when asked to or when stdout is
/// not a terminal.
pub fn run(args: ScreensaverArgs) -> anyhow::Result<()> {
    let is_terminal = io::stdout().is_terminal();
    let print = args.print || !is_terminal;
    let color = is_terminal && std::env::var_os("NO_COLOR").is_none() && !args.no_color;

    if print {
        print_frame(
            args.rows,
            args.aspect.unwrap_or(DEFAULT_ASPECT),
            args.hour,
            color,
        )?;
    } else {
        screensaver(args.aspect, args.hour, color)?;
    }
    Ok(())
}

/// Writes one still frame, `rows` lines tall, to stdout.
fn print_frame(rows: usize, aspect: f64, hour: Option<f64>, color: bool) -> io::Result<()> {
    let scene = Scene::new((rows as f64 * aspect * 1.25) as usize, rows, aspect);
    let mut frame = Vec::new();
    scene.paint(
        0.0,
        &logo::palette_at(hour.unwrap_or_else(local_hour)),
        None,
        &mut frame,
    );

    let mut out = io::stdout().lock();
    for row in frame.chunks(scene.width()) {
        let mut line = String::new();
        let mut pen = None;
        for &(glyph, rgb) in row {
            if color && glyph != b' ' && pen != Some(rgb) {
                let _ = write!(line, "\x1b[38;2;{};{};{}m", rgb[0], rgb[1], rgb[2]);
                pen = Some(rgb);
            }
            line.push(glyph as char);
        }
        let line = line.trim_end();
        writeln!(out, "{line}{}", if color { "\x1b[0m" } else { "" })?;
    }
    Ok(())
}

/// Takes over the terminal, animates until a key is pressed, then restores
/// the screen.
fn screensaver(aspect: Option<f64>, hour: Option<f64>, color: bool) -> io::Result<()> {
    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;

    let aspect = aspect.unwrap_or_else(|| cell_aspect(&mut out));
    // Mouse and focus reports count as activity that ends the screensaver.
    execute!(out, EnableMouseCapture, EnableFocusChange)?;
    let result = animate(&mut out, aspect, hour, color);

    execute!(
        out,
        DisableFocusChange,
        DisableMouseCapture,
        ResetColor,
        cursor::Show,
        terminal::LeaveAlternateScreen
    )?;
    terminal::disable_raw_mode()?;
    result
}

/// Height of a character cell over its width: what the terminal reports,
/// else what it answers when asked (see `query_aspect`; needs raw mode and
/// reads terminal events, so nothing else may be reading them), else the
/// platform's usual.
pub fn cell_aspect(out: &mut impl Write) -> f64 {
    detect_aspect()
        .or_else(|| query_aspect(out))
        .unwrap_or(DEFAULT_ASPECT)
}

/// The animation, frame by frame, for whoever owns the screen: `h7
/// screensaver` writes the frames itself, the TUI draws them while it is
/// idle.
pub struct Animation {
    aspect: f64,
    /// Terminal (columns, rows) the scene is laid out for.
    size: (u16, u16),
    scene: Scene,
    frame: Vec<Px>,
}

impl Animation {
    /// An animation for a terminal whose cells are `aspect` times as tall as
    /// they are wide. It has no size until `resize`.
    pub fn new(aspect: f64) -> Self {
        Animation {
            aspect,
            size: (0, 0),
            scene: Scene::new(0, 0, DEFAULT_ASPECT),
            frame: Vec::new(),
        }
    }

    /// Lays the scene out for a `columns` x `rows` terminal. Returns whether
    /// that is a new size.
    pub fn resize(&mut self, columns: u16, rows: u16) -> bool {
        if self.size == (columns, rows) {
            return false;
        }
        self.size = (columns, rows);
        self.scene = Scene::new(usize::from(columns), usize::from(rows), self.aspect);
        true
    }

    /// Cells in a row of `paint`'s frame.
    pub fn width(&self) -> usize {
        self.scene.width()
    }

    /// The frame `running` after the animation started, row by row, in the
    /// colours of `hour` (every cell black without `color`). `exit` is the
    /// progress (0..1) of the closing animation, once it has started.
    pub fn paint(&mut self, running: Duration, hour: f64, exit: Option<f64>, color: bool) -> &[Px] {
        let colors = logo::palette_at(hour);
        self.scene
            .paint(running.as_secs_f64(), &colors, exit, &mut self.frame);
        if !color {
            self.frame.iter_mut().for_each(|px| px.1 = [0; 3]);
        }
        &self.frame
    }
}

/// How far the closing animation is, `since` it began: 1 or more when over.
pub fn exit_progress(since: Duration) -> f64 {
    since.as_secs_f64() / EXIT_TIME.as_secs_f64()
}

fn animate(out: &mut impl Write, aspect: f64, hour: Option<f64>, color: bool) -> io::Result<()> {
    let start = Instant::now();
    let mut next_frame = start;
    let mut animation = Animation::new(aspect);
    // What is on screen now: only the difference to the next frame is sent.
    let mut shown: Vec<Px> = Vec::new();
    let mut output = String::new();
    // When activity was seen and the closing animation began.
    let mut exiting: Option<Instant> = None;

    loop {
        let exit = exiting.map(|at: Instant| exit_progress(at.elapsed()));
        if exit.is_some_and(|p| p >= 1.0) {
            return Ok(());
        }

        let (columns, rows) = terminal::size()?;
        if animation.resize(columns, rows) {
            queue!(out, Clear(ClearType::All))?;
            shown.clear();
            shown.resize(usize::from(columns) * usize::from(rows), BLANK);
        }

        let width = animation.width();
        let frame = animation.paint(
            start.elapsed(),
            hour.unwrap_or_else(local_hour),
            exit,
            color,
        );
        output.clear();
        diff(&shown, frame, width, color, &mut output);
        shown.clear();
        shown.extend_from_slice(frame);
        if !output.is_empty() {
            queue!(out, terminal::BeginSynchronizedUpdate)?;
            out.write_all(output.as_bytes())?;
            queue!(out, terminal::EndSynchronizedUpdate)?;
            out.flush()?;
        }

        // Sleep until the next frame is due, watching for activity meanwhile.
        next_frame = (next_frame + FRAME_TIME).max(Instant::now());
        while event::poll(next_frame.saturating_duration_since(Instant::now()))? {
            let event = event::read()?;
            if exiting.is_none() && is_activity(&event, start.elapsed()) {
                exiting = Some(Instant::now());
            }
        }
    }
}

/// Whether an event means someone is back at the terminal.
fn is_activity(event: &Event, running: Duration) -> bool {
    match event {
        Event::Key(key) => key.kind == KeyEventKind::Press,
        // The pointer may still be settling from whatever launched us.
        Event::Mouse(_) => running >= MOUSE_GRACE,
        Event::FocusGained | Event::Paste(_) => true,
        _ => false,
    }
}

/// Appends the escape sequences that turn the screen from `shown` into `frame`.
fn diff(shown: &[Px], frame: &[Px], width: usize, color: bool, output: &mut String) {
    let mut cursor = None;
    let mut pen = None;
    for (i, (&(glyph, rgb), &old)) in frame.iter().zip(shown).enumerate() {
        if (glyph, rgb) == old {
            continue;
        }
        if cursor != Some(i) {
            let _ = write!(output, "\x1b[{};{}H", i / width + 1, i % width + 1);
        }
        if color && glyph != b' ' && pen != Some(rgb) {
            let _ = write!(output, "\x1b[38;2;{};{};{}m", rgb[0], rgb[1], rgb[2]);
            pen = Some(rgb);
        }
        output.push(glyph as char);
        // The cursor does not reliably wrap after the last column.
        cursor = Some(i + 1).filter(|next| next % width != 0);
    }
}

/// Cell height over cell width, if the terminal reports its pixel size.
fn detect_aspect() -> Option<f64> {
    let size = terminal::window_size().ok()?;
    if size.width == 0 || size.height == 0 || size.columns == 0 || size.rows == 0 {
        return None;
    }
    let cell_width = f64::from(size.width) / f64::from(size.columns);
    let cell_height = f64::from(size.height) / f64::from(size.rows);
    Some((cell_height / cell_width).clamp(1.0, 4.0))
}

/// Asks the terminal for its cell size in pixels (`CSI 16 t`) and reads the
/// `CSI 6 ; height ; width t` reply. Terminals that do not answer cost a short
/// wait. Needs raw mode.
fn query_aspect(out: &mut impl Write) -> Option<f64> {
    out.write_all(b"\x1b[16t").ok()?;
    out.flush().ok()?;

    let deadline = Instant::now() + Duration::from_millis(150);
    let mut reply = String::new();
    while event::poll(deadline.saturating_duration_since(Instant::now())).ok()? {
        if let Event::Key(key) = event::read().ok()?
            && let (KeyEventKind::Press, KeyCode::Char(c)) = (key.kind, key.code)
        {
            reply.push(c);
            if c == 't' {
                break;
            }
        }
    }

    let mut fields = reply.strip_suffix('t')?.rsplit(';');
    let width: f64 = fields.next()?.parse().ok()?;
    let height: f64 = fields.next()?.parse().ok()?;
    if !fields.next()?.ends_with('6') || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((height / width).clamp(1.0, 4.0))
}

/// Local time of day in hours, 0..24.
pub fn local_hour() -> f64 {
    let now = chrono::Local::now();
    f64::from(now.hour()) + f64::from(now.minute()) / 60.0 + f64::from(now.second()) / 3600.0
}

/// The most rows `mark` returns.
#[cfg_attr(not(test), allow(dead_code))] // the first-run card is text; the still is unused for now
pub const MARK_ROWS: usize = 9;

/// A small still of the logo for the TUI's empty state: at most `MARK_ROWS`
/// rows of equal width, each cell a glyph and its colour in `palette`.
#[cfg_attr(not(test), allow(dead_code))] // the first-run card is text; the still is unused for now
pub fn mark(palette: &Palette) -> Vec<Vec<Px>> {
    // The scene leaves a margin row above and below the logo.
    const ROWS: usize = MARK_ROWS + 2;
    const ASPECT: f64 = 2.0;
    let scene = Scene::new((ROWS as f64 * ASPECT * 1.25) as usize, ROWS, ASPECT);
    let mut frame = Vec::new();
    scene.paint(0.0, palette, None, &mut frame);
    frame
        .chunks(scene.width().max(1))
        .skip(1)
        .take(MARK_ROWS)
        .map(<[Px]>::to_vec)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_take_values_in_their_ranges_only() {
        assert_eq!(parse_rows("8"), Ok(8));
        assert_eq!(parse_rows("200"), Ok(200));
        for bad in ["7", "0", "-8", "8.5", "", "x"] {
            assert!(parse_rows(bad).is_err(), "--rows {bad:?}");
        }
        assert_eq!(parse_aspect("1"), Ok(1.0));
        assert_eq!(parse_aspect("2.25"), Ok(2.25));
        assert_eq!(parse_aspect("4"), Ok(4.0));
        for bad in ["0.99", "4.01", "-2", "NaN", "inf", ""] {
            assert!(parse_aspect(bad).is_err(), "--aspect {bad:?}");
        }
        assert_eq!(parse_hour("0"), Ok(0.0));
        assert_eq!(parse_hour("13.5"), Ok(13.5));
        assert_eq!(parse_hour("24"), Ok(24.0));
        for bad in ["-0.1", "24.5", "NaN", "noon"] {
            assert!(parse_hour(bad).is_err(), "--hour {bad:?}");
        }
    }

    #[test]
    fn the_mark_is_small_rectangular_and_not_blank() {
        let mark = mark(&logo::palette_at(12.0));
        assert!((1..=MARK_ROWS).contains(&mark.len()));
        let width = mark[0].len();
        assert!((1..=40).contains(&width));
        assert!(mark.iter().all(|row| row.len() == width));
        for row in [0, mark.len() - 1] {
            assert!(mark[row].iter().any(|&(glyph, _)| glyph != b' '));
        }
    }

    #[test]
    fn an_animation_is_laid_out_for_the_size_it_is_given() {
        let mut animation = Animation::new(2.0);
        assert!(animation.resize(80, 24));
        assert!(!animation.resize(80, 24));
        assert_eq!(animation.width(), 80);
        let frame = animation.paint(Duration::from_secs(1), 12.0, None, true);
        assert_eq!(frame.len(), 80 * 24);
        assert!(frame.iter().any(|&(glyph, _)| glyph != b' '));
        assert!(frame.iter().any(|&(_, rgb)| rgb != [0; 3]));

        assert!(animation.resize(40, 12));
        let frame = animation.paint(Duration::from_secs(1), 12.0, None, false);
        assert_eq!(frame.len(), 40 * 12);
        assert!(frame.iter().all(|&(_, rgb)| rgb == [0; 3]));
    }

    #[test]
    fn the_closing_animation_takes_its_time() {
        assert_eq!(exit_progress(Duration::ZERO), 0.0);
        assert!(exit_progress(EXIT_TIME / 2) < 1.0);
        assert!(exit_progress(EXIT_TIME) >= 1.0);
    }
}
