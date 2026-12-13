//! Pastes that arrive as keys. Where the terminal does not send a
//! bracketed paste (Windows consoles), pasted text comes as a fast run of
//! key presses, and its newlines as Enter: they must not send the message
//! line by line. Characters are held for a few milliseconds; a run that
//! comes faster than anyone types becomes one paste, Enter in it included.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Keys closer together than this are a paste, not typing.
const GAP: Duration = Duration::from_millis(12);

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
}

impl Burst {
    /// Takes a key pressed at `now`; returns what to hand on now.
    pub fn key(&mut self, key: KeyEvent, now: Instant) -> Vec<Input> {
        let fast = self.last.is_some_and(|t| now.duration_since(t) <= GAP);
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let c = match key.code {
            KeyCode::Char(c) if plain => c,
            KeyCode::Enter if key.modifiers.is_empty() && fast && !self.held.is_empty() => '\n',
            KeyCode::Tab if key.modifiers.is_empty() && fast && !self.held.is_empty() => '\t',
            _ => {
                let mut out = self.flush();
                out.push(Input::Key(key));
                return out;
            }
        };
        let out = if fast { Vec::new() } else { self.flush() };
        if self.held.is_empty() {
            self.first = Some(key);
        }
        self.held.push(c);
        self.last = Some(now);
        out
    }

    /// When held characters are due, if any.
    pub fn deadline(&self) -> Option<Instant> {
        self.last.filter(|_| !self.held.is_empty()).map(|t| t + GAP)
    }

    /// Hands on held characters once no more came for a moment.
    pub fn tick(&mut self, now: Instant) -> Vec<Input> {
        match self.deadline() {
            Some(due) if now >= due => self.flush(),
            _ => Vec::new(),
        }
    }

    /// Hands on held characters now. One is a key press; more are a paste.
    pub fn flush(&mut self) -> Vec<Input> {
        let held = std::mem::take(&mut self.held);
        let first = self.first.take();
        match (held.chars().count(), first) {
            (0, _) => Vec::new(),
            (1, Some(key)) => vec![Input::Key(key)],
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
    fn a_fast_run_with_enters_is_one_paste() {
        let t = Instant::now();
        let mut burst = Burst::default();
        for (i, code) in [
            KeyCode::Char('a'),
            KeyCode::Enter,
            KeyCode::Char('b'),
            KeyCode::Enter,
        ]
        .into_iter()
        .enumerate()
        {
            let now = t + Duration::from_millis(i as u64);
            assert!(burst.key(press(code), now).is_empty());
        }
        assert!(burst.tick(t + Duration::from_millis(5)).is_empty());
        assert_eq!(
            burst.tick(t + Duration::from_millis(40)),
            [Input::Paste("a\nb\n".into())]
        );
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
