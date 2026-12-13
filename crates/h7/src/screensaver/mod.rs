mod life;

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

use chrono::Timelike;
use clap::Args;
use crossterm::{
    cursor,
    event::{
        self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
        Event, KeyEventKind,
    },
    execute, queue,
    style::ResetColor,
    terminal::{self, Clear, ClearType},
};
pub use life::{Animation, FRAME_TIME, Grain, Px};
// For the TUI, which draws the caption and the dots in its own theme.
pub use life::{CaptionBox, Census, caption as caption_text};
use life::{DEFAULT_FG, caption, overlay_caption};

use crate::palette::palette_at;

const DEFAULT_PRINT_ROWS: usize = 40;
/// Generations the printed frame has run for, so it shows more than a seed.
const PRINT_GENERATIONS: u64 = 40;
const BLANK: Px = (' ', [0; 3]);
/// Length of the closing animation.
pub const EXIT_TIME: Duration = Duration::from_millis(280);
/// Mouse reports are ignored for this long after start-up.
const MOUSE_GRACE: Duration = Duration::from_millis(500);

/// Runs the H7 screensaver full-screen: Conway's Game of Life in the accent
/// colour of the time of day. Any key, mouse movement or the window regaining
/// focus plays a short closing animation and exits.
#[derive(Debug, Args)]
pub struct ScreensaverArgs {
    /// Write a single frame to stdout instead of taking over the screen.
    #[arg(long)]
    print: bool,

    /// Height of the printed frame in lines.
    #[arg(long, value_name = "N", default_value_t = DEFAULT_PRINT_ROWS, value_parser = parse_rows)]
    rows: usize,

    /// Use the colours for hour H (0-24) instead of the current time.
    #[arg(long, value_name = "H", value_parser = parse_hour)]
    hour: Option<f64>,

    /// Plain ASCII, no ANSI colour.
    #[arg(long)]
    no_color: bool,

    /// Draw in braille dots, as the TUI's screensaver does in Unicode mode,
    /// instead of `#`.
    #[arg(long)]
    braille: bool,

    /// Number of sessions to name in the caption.
    #[arg(long, value_name = "N")]
    sessions: Option<usize>,

    /// Seed of the random start, to get the same board again.
    #[arg(long, value_name = "N")]
    seed: Option<u64>,
}

fn parse_rows(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(n) if n >= 8 => Ok(n),
        _ => Err("needs a number of at least 8".into()),
    }
}

fn parse_hour(value: &str) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(h) if (0.0..=24.0).contains(&h) => Ok(h),
        _ => Err("needs a number between 0 and 24".into()),
    }
}

/// The accent of the time of day `hour`: what the standalone screensaver
/// draws in (the TUI uses its theme's).
fn accent_at(hour: f64) -> [u8; 3] {
    palette_at(hour)[1].map(|c| c as u8)
}

/// Runs the screensaver, or prints one frame when asked to or when stdout is
/// not a terminal.
pub fn run(args: ScreensaverArgs) -> anyhow::Result<()> {
    let is_terminal = io::stdout().is_terminal();
    let print = args.print || !is_terminal;
    let color = is_terminal && std::env::var_os("NO_COLOR").is_none() && !args.no_color;
    let grain = if args.braille {
        Grain::Braille
    } else {
        Grain::Ascii
    };
    let hour = args.hour.unwrap_or_else(local_hour);
    let census = args.sessions.map(|sessions| Census {
        sessions,
        ..Census::default()
    });
    let text = caption(census, grain == Grain::Ascii);

    if print {
        let frame = frame_text(args.rows, hour, color, grain, &text, args.seed);
        io::stdout().lock().write_all(frame.as_bytes())?;
    } else {
        screensaver(hour, color, grain, &text, args.seed)?;
    }
    Ok(())
}

/// One still frame, `rows` lines tall, as text.
fn frame_text(
    rows: usize,
    hour: f64,
    color: bool,
    grain: Grain,
    text: &str,
    seed: Option<u64>,
) -> String {
    let columns = rows * 3;
    let mut animation = match seed {
        Some(seed) => Animation::with_seed(grain, seed),
        None => Animation::new(grain),
    };
    animation.resize(columns as u16, rows as u16);
    let running = FRAME_TIME * PRINT_GENERATIONS as u32;
    let mut frame = animation
        .paint_with(running, accent_at(hour), None, color)
        .to_vec();
    overlay_caption(&mut frame, columns, text);

    let mut out = String::new();
    for row in frame.chunks(columns) {
        let mut line = String::new();
        let mut pen = None;
        for &(glyph, rgb) in row {
            if color && glyph != ' ' && pen != Some(rgb) {
                if rgb == DEFAULT_FG {
                    line.push_str("\x1b[39m");
                } else {
                    let _ = write!(line, "\x1b[38;2;{};{};{}m", rgb[0], rgb[1], rgb[2]);
                }
                pen = Some(rgb);
            }
            line.push(glyph);
        }
        let line = line.trim_end();
        let _ = writeln!(out, "{line}{}", if color { "\x1b[0m" } else { "" });
    }
    out
}

/// Takes over the terminal, animates until a key is pressed, then restores
/// the screen.
fn screensaver(
    hour: f64,
    color: bool,
    grain: Grain,
    text: &str,
    seed: Option<u64>,
) -> io::Result<()> {
    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    execute!(out, terminal::EnterAlternateScreen, cursor::Hide)?;
    // Mouse and focus reports count as activity that ends the screensaver.
    execute!(out, EnableMouseCapture, EnableFocusChange)?;
    let result = animate(&mut out, hour, color, grain, text, seed);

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

/// How far the closing animation is, `since` it began: 1 or more when over.
pub fn exit_progress(since: Duration) -> f64 {
    since.as_secs_f64() / EXIT_TIME.as_secs_f64()
}

fn animate(
    out: &mut impl Write,
    hour: f64,
    color: bool,
    grain: Grain,
    text: &str,
    seed: Option<u64>,
) -> io::Result<()> {
    let start = Instant::now();
    let mut next_frame = start;
    let mut animation = match seed {
        Some(seed) => Animation::with_seed(grain, seed),
        None => Animation::new(grain),
    };
    let accent = accent_at(hour);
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
        let mut frame = animation
            .paint_with(start.elapsed(), accent, exit, color)
            .to_vec();
        if exit.is_none() {
            overlay_caption(&mut frame, width, text);
        }
        output.clear();
        diff(&shown, &frame, width, color, &mut output);
        shown = frame;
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
        if color && glyph != ' ' && pen != Some(rgb) {
            if rgb == DEFAULT_FG {
                output.push_str("\x1b[39m");
            } else {
                let _ = write!(output, "\x1b[38;2;{};{};{}m", rgb[0], rgb[1], rgb[2]);
            }
            pen = Some(rgb);
        }
        output.push(glyph);
        // The cursor does not reliably wrap after the last column.
        cursor = Some(i + 1).filter(|next| next % width != 0);
    }
}

/// Local time of day in hours, 0..24.
pub fn local_hour() -> f64 {
    let now = chrono::Local::now();
    f64::from(now.hour()) + f64::from(now.minute()) / 60.0 + f64::from(now.second()) / 3600.0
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
        assert_eq!(parse_hour("0"), Ok(0.0));
        assert_eq!(parse_hour("13.5"), Ok(13.5));
        assert_eq!(parse_hour("24"), Ok(24.0));
        for bad in ["-0.1", "24.5", "NaN", "noon"] {
            assert!(parse_hour(bad).is_err(), "--hour {bad:?}");
        }
    }

    #[test]
    fn a_printed_frame_is_ascii_unless_braille_is_asked_for() {
        let two = Some(Census {
            sessions: 2,
            running: 1,
            waiting: 0,
        });
        let text = caption(two, true);
        let ascii = frame_text(16, 12.0, false, Grain::Ascii, &text, Some(1));
        assert!(ascii.is_ascii() && ascii.contains('#'), "{ascii}");
        assert!(ascii.contains("h7 - 2 sessions - 1 running - any key"));
        assert_eq!(ascii.lines().count(), 16);

        let text = caption(two, false);
        let braille = frame_text(16, 12.0, false, Grain::Braille, &text, Some(1));
        assert!(
            braille
                .chars()
                .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)),
            "{braille}"
        );
        assert!(braille.contains("h7 \u{b7} 2 sessions \u{b7} 1 running \u{b7} any key"));
        assert!(!braille.contains('\x1b'));
        let coloured = frame_text(16, 12.0, true, Grain::Braille, &text, Some(1));
        assert!(coloured.contains("\x1b[38;2;") && coloured.contains("\x1b[39m"));
        assert_eq!(
            braille,
            frame_text(16, 12.0, false, Grain::Braille, &text, Some(1))
        );
    }

    #[test]
    fn the_closing_animation_takes_its_time() {
        assert_eq!(exit_progress(Duration::ZERO), 0.0);
        assert!(exit_progress(EXIT_TIME / 2) < 1.0);
        assert!(exit_progress(EXIT_TIME) >= 1.0);
    }
}
