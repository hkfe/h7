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
use logo::{Px, Scene};

const USAGE: &str = "\
Usage: h7 [--print] [--rows N] [--aspect R] [--hour H] [--no-color]

Runs the H7 screensaver full-screen. Any key, mouse movement or the window
regaining focus plays a short closing animation and exits. Colours follow the
time of day: indigo at night, rose and gold at dawn, cyan and mint by day,
pink and amber at dusk.

  --print      Write a single frame to stdout instead of taking over the screen.
  --rows N     Height of the printed frame in lines (default 40).
  --aspect R   Height of a character cell divided by its width. Detected where
               the terminal reports it. Raise it if the circle looks tall,
               lower it if the circle looks wide.
  --hour H     Use the colours for hour H (0-24) instead of the current time.
  --no-color   Plain ASCII, no ANSI colour.";

const DEFAULT_PRINT_ROWS: usize = 40;
/// Cell height over width when the terminal will not say: Windows Terminal's
/// default font is 8x15 pixels, most other terminals are close to 1:2.
const DEFAULT_ASPECT: f64 = if cfg!(windows) { 1.875 } else { 2.0 };
const FRAME_TIME: Duration = Duration::from_micros(16_667);
const BLANK: Px = (b' ', [0; 3]);
/// Length of the closing animation.
const EXIT_TIME: Duration = Duration::from_millis(280);
/// Mouse reports are ignored for this long after start-up.
const MOUSE_GRACE: Duration = Duration::from_millis(500);

fn main() {
    let is_terminal = io::stdout().is_terminal();
    let mut rows = DEFAULT_PRINT_ROWS;
    let mut aspect = None;
    let mut hour = None;
    let mut print = !is_terminal;
    let mut color = is_terminal && std::env::var_os("NO_COLOR").is_none();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rows" => match args.next().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) if n >= 8 => rows = n,
                _ => fail("--rows needs a number of at least 8"),
            },
            "--aspect" => match args.next().and_then(|v| v.parse::<f64>().ok()) {
                Some(r) if (1.0..=4.0).contains(&r) => aspect = Some(r),
                _ => fail("--aspect needs a number between 1 and 4"),
            },
            "--hour" => match args.next().and_then(|v| v.parse::<f64>().ok()) {
                Some(h) if (0.0..=24.0).contains(&h) => hour = Some(h),
                _ => fail("--hour needs a number between 0 and 24"),
            },
            "--print" => print = true,
            "--no-color" => color = false,
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => fail(&format!("unknown argument: {other}")),
        }
    }

    let result = if print {
        print_frame(rows, aspect.unwrap_or(DEFAULT_ASPECT), hour, color)
    } else {
        screensaver(aspect, hour, color)
    };

    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

/// Writes one still frame, `rows` lines tall, to stdout.
fn print_frame(rows: usize, aspect: f64, hour: Option<f64>, color: bool) -> io::Result<()> {
    let scene = Scene::new((rows as f64 * aspect * 1.25) as usize, rows, aspect);
    let mut frame = Vec::new();
    scene.paint(0.0, &logo::palette_at(hour.unwrap_or_else(local_hour)), None, &mut frame);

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

    let aspect = aspect
        .or_else(detect_aspect)
        .or_else(|| query_aspect(&mut out))
        .unwrap_or(DEFAULT_ASPECT);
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

fn animate(out: &mut impl Write, aspect: f64, hour: Option<f64>, color: bool) -> io::Result<()> {
    let start = Instant::now();
    let mut next_frame = start;
    let mut size = (0, 0);
    let mut scene = Scene::new(0, 0, DEFAULT_ASPECT);
    // What is on screen now, and what should be: only the difference is sent.
    let mut shown: Vec<Px> = Vec::new();
    let mut frame: Vec<Px> = Vec::new();
    let mut output = String::new();
    // When activity was seen and the closing animation began.
    let mut exiting: Option<Instant> = None;

    loop {
        let exit = exiting.map(|at| at.elapsed().as_secs_f64() / EXIT_TIME.as_secs_f64());
        if exit.is_some_and(|p| p >= 1.0) {
            return Ok(());
        }

        let now = terminal::size()?;
        if now != size {
            size = now;
            scene = Scene::new(size.0 as usize, size.1 as usize, aspect);
            queue!(out, Clear(ClearType::All))?;
            shown.clear();
            shown.resize(size.0 as usize * size.1 as usize, BLANK);
        }

        let colors = logo::palette_at(hour.unwrap_or_else(local_hour));
        scene.paint(start.elapsed().as_secs_f64(), &colors, exit, &mut frame);
        if !color {
            frame.iter_mut().for_each(|px| px.1 = [0; 3]);
        }
        output.clear();
        diff(&shown, &frame, scene.width(), color, &mut output);
        std::mem::swap(&mut shown, &mut frame);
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
        if let Event::Key(key) = event::read().ok()? {
            if let (KeyEventKind::Press, KeyCode::Char(c)) = (key.kind, key.code) {
                reply.push(c);
                if c == 't' {
                    break;
                }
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
fn local_hour() -> f64 {
    let now = chrono::Local::now();
    f64::from(now.hour()) + f64::from(now.minute()) / 60.0 + f64::from(now.second()) / 3600.0
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}\n\n{USAGE}");
    std::process::exit(2);
}
