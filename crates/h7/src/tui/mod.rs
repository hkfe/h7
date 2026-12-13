//! The terminal UI.

mod app;
mod cards;
mod composer;
mod markdown;
mod menu;
mod picker;
mod render;
mod theme;
mod transcript;
mod wrap;

use std::io;
use std::time::Duration;

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as TermEvent, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::supports_keyboard_enhancement;

pub use app::App;

/// Runs the TUI until the user quits.
pub fn run(app: &mut App) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    if enhanced {
        // Lets terminals that support it report Shift+Enter.
        execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    execute!(io::stdout(), EnableBracketedPaste)?;
    let result = (|| -> io::Result<()> {
        let mut dirty = true;
        while !app.quit {
            if dirty {
                terminal.draw(|frame| render::draw(frame, app))?;
            }
            dirty = app.tick();
            if event::poll(Duration::from_millis(50))? {
                match event::read()? {
                    TermEvent::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                    TermEvent::Paste(text) => app.paste(&text),
                    _ => {}
                }
                dirty = true;
            }
        }
        Ok(())
    })();
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    if enhanced {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();
    result
}
