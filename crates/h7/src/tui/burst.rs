//! Pastes that arrive as keys. Where the terminal does not send a
//! bracketed paste (Windows consoles), pasted text comes as a fast run of
//! key presses, and its newlines as Enter: they must not send the message
//! line by line. Characters are held for a few milliseconds; a run that
//! comes faster than anyone types becomes one paste, Enter in it included.
//! The console hands a long paste over in chunks, so once a run is a
//! paste, it goes on until no key came for a little longer.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Keys closer together than this may be a paste, not typing.
const GAP: Duration = Duration::from_millis(12);
/// Once a run is a paste, keys this close still belong to it.
const WINDOW: Duration = Duration::from_millis(80);
/// Characters in a fast run that make it a paste.
const RUN: usize = 3;

/// What to hand on to the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Key(KeyEvent),
    Paste(String),
}

#[derive(Debug, Default)]
pub struct Burst {
    /// Characters held back, and the first key as it came.
    held: String,
    first: Option<KeyEvent>,
    last: Option<Instant>,
    /// The held run is a paste.
    paste: bool,
}

impl Burst {
    /// Takes a key pressed at `now`; returns what to hand on now.
    pub fn key(&mut self, key: KeyEvent, now: Instant) -> Vec<Input> {
        let since = self.last.map(|t| now.saturating_duration_since(t));
        let close = since.is_some_and(|d| d <= GAP);
        let joins = !self.held.is_empty() && (close || (self.paste && since <= Some(WINDOW)));
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let c = match key.code {
            KeyCode::Char(c) if plain => c,
            KeyCode::Enter if key.modifiers.is_empty() && joins => '\r',
            KeyCode::Tab if key.modifiers.is_empty() && joins => '\t',
            _ => {
                let mut out = self.flush();
                out.push(Input::Key(key));
                return out;
            }
        };
        let out = if joins { Vec::new() } else { self.flush() };
        if self.held.is_empty() {
            self.first = Some(key);
        }
        self.held.push(c);
        self.last = Some(now);
        if self.held.chars().count() >= RUN || matches!(c, '\r' | '\t') {
            self.paste = true;
        }
        out
    }

    /// When held characters are due, if any.
    pub fn deadline(&self) -> Option<Instant> {
        let wait = if self.paste { WINDOW } else { GAP };
        self.last
            .filter(|_| !self.held.is_empty())
            .map(|t| t + wait)
    }

    /// Hands on held characters once no more came for a moment.
    pub fn tick(&mut self, now: Instant) -> Vec<Input> {
        match self.deadline() {
            Some(due) if now >= due => self.flush(),
            _ => Vec::new(),
        }
    }

    /// Hands on held characters now. One typed key is a key press; a
    /// paste is a paste.
    pub fn flush(&mut self) -> Vec<Input> {
        let held = std::mem::take(&mut self.held);
        let first = self.first.take();
        let paste = std::mem::take(&mut self.paste);
        match (held.chars().count(), first) {
            (0, _) => Vec::new(),
            (1, Some(key)) if !paste => vec![Input::Key(key)],
            (2, Some(key)) if !paste => held
                .chars()
                .enumerate()
                .map(|(i, c)| match i {
                    0 => Input::Key(key),
                    _ => Input::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
                })
                .collect(),
            _ => vec![Input::Paste(held)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn typing_passes_keys_on_one_by_one() {
        let start = Instant::now();
        let mut burst = Burst::default();
        assert!(burst.key(press(KeyCode::Char('h')), start).is_empty());
        let later = start + Duration::from_millis(80);
        assert_eq!(
            burst.key(press(KeyCode::Char('i')), later),
            [Input::Key(press(KeyCode::Char('h')))]
        );
        // Enter after a pause sends.
        let enter = later + Duration::from_millis(80);
        assert_eq!(
            burst.key(press(KeyCode::Enter), enter),
            [
                Input::Key(press(KeyCode::Char('i'))),
                Input::Key(press(KeyCode::Enter))
            ]
        );
        assert_eq!(burst.deadline(), None);
    }

    #[test]
    fn two_keys_pressed_together_are_still_typing() {
        let t = Instant::now();
        let mut burst = Burst::default();
        burst.key(press(KeyCode::Char('o')), t);
        burst.key(press(KeyCode::Char('k')), t + Duration::from_millis(5));
        assert_eq!(
            burst.tick(t + Duration::from_millis(30)),
            [
                Input::Key(press(KeyCode::Char('o'))),
                Input::Key(press(KeyCode::Char('k')))
            ]
        );
        // An Enter well after them sends.
        assert_eq!(
            burst.key(press(KeyCode::Enter), t + Duration::from_millis(60)),
            [Input::Key(press(KeyCode::Enter))]
        );
    }

    #[test]
    fn a_fast_run_with_enters_is_one_paste_even_in_chunks() {
        let t = Instant::now();
        let mut burst = Burst::default();
        let ms = |n: u64| t + Duration::from_millis(n);
        for (n, code) in [
            (0, KeyCode::Char('a')),
            (1, KeyCode::Char('b')),
            (2, KeyCode::Char('c')),
            // The console hands the rest over a little later.
            (40, KeyCode::Enter),
            (41, KeyCode::Char('d')),
            (42, KeyCode::Enter),
        ] {
            assert!(burst.key(press(code), ms(n)).is_empty());
        }
        assert!(burst.tick(ms(60)).is_empty());
        assert_eq!(burst.tick(ms(200)), [Input::Paste("abc\rd\r".into())]);
    }

    #[test]
    fn a_held_character_waits_for_its_moment_and_other_keys_flush_it() {
        let t = Instant::now();
        let mut burst = Burst::default();
        burst.key(press(KeyCode::Char('y')), t);
        assert_eq!(burst.deadline(), Some(t + GAP));
        assert_eq!(
            burst.key(press(KeyCode::Esc), t),
            [
                Input::Key(press(KeyCode::Char('y'))),
                Input::Key(press(KeyCode::Esc))
            ]
        );
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(burst.key(ctrl_c, t), [Input::Key(ctrl_c)]);
    }
}
