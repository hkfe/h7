//! The terminal UI. It draws inline: the chat goes into the terminal's own
//! scrollback and only a small viewport at the bottom is live.

mod app;
mod burst;
mod cards;
mod composer;
mod markdown;
mod menu;
mod picker;
mod render;
mod term;
mod theme;
mod transcript;
mod wrap;

use std::io::{self, BufWriter, Stdout, Write};
use std::time::{Duration, Instant};

use crossterm::cursor::{self, Show};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as TermEvent, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{self, supports_keyboard_enhancement};
use ratatui::layout::{Position, Size};
use ratatui::text::{Line, Span};

pub use app::App;
use burst::{Burst, Input};
use term::Term;

/// The shortest time between two frames (about 60 a second).
const FRAME: Duration = Duration::from_millis(16);
/// How often the working line moves.
const ANIMATION: Duration = Duration::from_millis(80);
/// How long to wait for input when nothing runs.
const IDLE: Duration = Duration::from_millis(250);

/// Runs the TUI until the user quits.
pub fn run(app: &mut App) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    if enhanced {
        // Lets terminals that support it report Shift+Enter.
        execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    execute!(io::stdout(), EnableBracketedPaste)?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore(enhanced);
        hook(info);
    }));
    let (width, height) = terminal::size()?;
    let screen = Size::new(width, height);
    let at = cursor::position().map_or(Position::new(0, height.saturating_sub(1)), |(x, y)| {
        Position::new(x, y)
    });
    let out = BufWriter::with_capacity(1 << 16, io::stdout());
    let mut term = Term::new(out, screen, at);
    let result = event_loop(app, &mut term);
    let _ = term.finish();
    restore(enhanced);
    if let Some(id) = app.session.status().session_id {
        println!("To continue this chat: h7 --resume {id}");
    }
    result
}

fn restore(enhanced: bool) {
    let _ = execute!(io::stdout(), DisableBracketedPaste, Show);
    if enhanced {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    let _ = terminal::disable_raw_mode();
    let _ = io::stdout().flush();
}

/// Reads every pending terminal event before drawing, and draws at most
/// once a frame, only when something changed or the working line moves.
fn event_loop(app: &mut App, term: &mut Term<BufWriter<Stdout>>) -> io::Result<()> {
    let mut history = vec![header(app)];
    let mut dirty = true;
    let mut resized = false;
    let mut last_draw = Instant::now() - FRAME;
    let mut last_step = None;
    let mut burst = Burst::default();
    while !app.quit {
        let mut wait = if dirty {
            FRAME.saturating_sub(last_draw.elapsed())
        } else if app.working_for().is_some() {
            FRAME
        } else {
            IDLE
        };
        if let Some(due) = burst.deadline() {
            wait = wait.min(due.saturating_duration_since(Instant::now()));
        }
        if event::poll(wait)? {
            loop {
                match event::read()? {
                    TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                        give(app, burst.key(key, Instant::now()))
                    }
                    TermEvent::Paste(text) => {
                        give(app, burst.flush());
                        app.paste(&text)
                    }
                    TermEvent::Resize(..) => resized = true,
                    _ => {}
                }
                dirty = true;
                if app.quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        let held = burst.tick(Instant::now());
        if !held.is_empty() {
            give(app, held);
            dirty = true;
        }
        if app.tick() {
            dirty = true;
        }
        let step = app
            .working_for()
            .map(|t| t.as_millis() / ANIMATION.as_millis());
        if step != last_step {
            last_step = step;
            dirty = true;
        }
        if app.quit || !dirty || last_draw.elapsed() < FRAME {
            continue;
        }
        if resized {
            resized = false;
            let (width, height) = terminal::size()?;
            let at = cursor::position().ok().map(|(x, y)| Position::new(x, y));
            term.resize(Size::new(width, height), at);
        }
        history.extend(app.transcript.take_history(&app.theme));
        let view = render::view(app, term.width(), term.max_height());
        term.draw(&history, &view.lines, view.cursor)?;
        history.clear();
        last_draw = Instant::now();
        dirty = false;
    }
    // What finished in the last moment still goes to history.
    let history = app.transcript.take_history(&app.theme);
    if !history.is_empty() {
        term.draw(&history, &[Line::default()], None)?;
    }
    Ok(())
}

/// Hands keys and pastes to the app.
fn give(app: &mut App, inputs: Vec<Input>) {
    for input in inputs {
        match input {
            Input::Key(key) => app.key(key),
            Input::Paste(text) => app.paste(&text),
        }
    }
}

/// The first line H7 writes: its name, version and folder.
fn header(app: &App) -> Line<'static> {
    let theme = &app.theme;
    let folder = app.cwd.display().to_string();
    let folder = match std::env::home_dir().map(|h| h.display().to_string()) {
        Some(home) if !home.is_empty() && folder.starts_with(&home) => {
            format!("~{}", &folder[home.len()..])
        }
        _ => folder,
    };
    Line::from(vec![
        Span::styled(">_ ", theme.dim()),
        Span::styled("h7", theme.bold()),
        Span::styled(
            format!(" v{} · {folder}", env!("CARGO_PKG_VERSION")),
            theme.dim(),
        ),
    ])
}
