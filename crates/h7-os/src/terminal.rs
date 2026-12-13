//! Terminal escapes that act on the user's own machine, also over SSH: OSC 52 sets the clipboard
//! (xterm, kitty, WezTerm, iTerm2, Windows Terminal, foot, Alacritty) and OSC 9 shows a
//! notification (iTerm2, Windows Terminal, kitty, WezTerm, foot). A terminal that does not know
//! them ignores them. Reading the clipboard with OSC 52 is off in almost every terminal, and
//! the answer would arrive mixed with keystrokes, so `TerminalOs` never reads.
//!
//! Inside tmux the escape is wrapped in tmux's passthrough (needs `set -g allow-passthrough on`,
//! tmux 3.3 or later). GNU screen gets the escape unwrapped: its passthrough splits long
//! sequences and is not worth the bytes.

use std::io::Write;
use std::sync::{Mutex, PoisonError};

use crate::{BODY_MAX_CHARS, Notification, OsBackend, OsError, TITLE_MAX_CHARS};

/// The most text OSC 52 carries: its base64 stays within 100 000 bytes, which xterm and tmux
/// accept; longer sequences are silently dropped by many terminals.
pub const OSC52_MAX_BYTES: usize = 74_994;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (RFC 4648 §4).
pub(crate) fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let sextet = |shift: u32| char::from(ALPHABET[((n >> shift) & 0x3f) as usize]);
        out.push(sextet(18));
        out.push(sextet(12));
        out.push(if chunk.len() > 1 { sextet(6) } else { '=' });
        out.push(if chunk.len() > 2 { sextet(0) } else { '=' });
    }
    out
}

/// `ESC ] 52 ; c ; <base64> BEL`.
pub fn osc52_set(text: &str) -> Result<String, OsError> {
    if text.len() > OSC52_MAX_BYTES {
        return Err(OsError::Unsupported(format!(
            "the terminal clipboard takes at most {OSC52_MAX_BYTES} bytes"
        )));
    }
    Ok(format!("\x1b]52;c;{}\x07", base64(text.as_bytes())))
}

/// Control characters (C0, DEL, C1) become spaces, then runs of spaces one; cut to `max` chars.
fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        out.push(c);
    }
    out.trim().chars().take(max).collect()
}

/// `ESC ] 9 ; <title>: <body> BEL` (just the title when the body is empty).
///
/// ConEmu and Windows Terminal read `ESC ] 9 ; <digits> ;` as a command (progress, cwd), not a
/// notification: a title that starts with a digit gets a leading space, so it is never one.
pub fn osc9_notify(title: &str, body: &str) -> String {
    let mut title = clean(title, TITLE_MAX_CHARS);
    if title.starts_with(|c: char| c.is_ascii_digit()) {
        title.insert(0, ' ');
    }
    let body = clean(body, BODY_MAX_CHARS);
    if body.is_empty() {
        format!("\x1b]9;{title}\x07")
    } else {
        format!("\x1b]9;{title}: {body}\x07")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multiplexer {
    None,
    Tmux,
}

impl Multiplexer {
    pub fn from_env() -> Multiplexer {
        Multiplexer::from_lookup(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
    }

    pub fn from_lookup(has: impl Fn(&str) -> bool) -> Multiplexer {
        if has("TMUX") {
            Multiplexer::Tmux
        } else {
            Multiplexer::None
        }
    }

    /// tmux passthrough: `ESC P tmux ; <escape with every ESC doubled> ESC \`.
    pub fn wrap(self, escape: &str) -> String {
        match self {
            Multiplexer::None => escape.to_owned(),
            Multiplexer::Tmux => format!("\x1bPtmux;{}\x1b\\", escape.replace('\x1b', "\x1b\x1b")),
        }
    }
}

/// Writes escapes to `out`: the terminal itself, or a queue a UI drains between frames.
pub struct TerminalOs<W> {
    out: Mutex<W>,
    mux: Multiplexer,
}

impl<W: Write + Send> TerminalOs<W> {
    pub fn new(out: W, mux: Multiplexer) -> TerminalOs<W> {
        TerminalOs {
            out: Mutex::new(out),
            mux,
        }
    }

    fn write(&self, escape: &str) -> Result<(), OsError> {
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        out.write_all(self.mux.wrap(escape).as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| OsError::Failed(format!("cannot write to the terminal: {e}")))
    }
}

impl<W: Write + Send> OsBackend for TerminalOs<W> {
    fn notify(&self, notification: &Notification) -> Result<(), OsError> {
        self.write(&osc9_notify(&notification.title, &notification.body))
    }
    fn clipboard_get(&self) -> Result<String, OsError> {
        Err(OsError::Unsupported(
            "the terminal clipboard cannot be read".into(),
        ))
    }
    fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
        self.write(&osc52_set(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Notification, OsBackend, OsError};
    use std::sync::{Arc, Mutex};

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain:?}");
        }
    }

    #[test]
    fn osc52_sets_the_clipboard_and_refuses_what_terminals_drop() {
        assert_eq!(osc52_set("hi").unwrap(), "\x1b]52;c;aGk=\x07");
        assert_eq!(osc52_set("é").unwrap(), "\x1b]52;c;w6k=\x07");
        let big = "x".repeat(OSC52_MAX_BYTES + 1);
        assert!(matches!(osc52_set(&big), Err(OsError::Unsupported(_))));
        assert!(osc52_set(&"x".repeat(OSC52_MAX_BYTES)).is_ok());
    }

    #[test]
    fn osc9_strips_control_characters_and_cuts_to_the_limits() {
        assert_eq!(osc9_notify("Build", "done"), "\x1b]9;Build: done\x07");
        // ESC, BEL, newline, C1 controls and DEL cannot end or break the sequence.
        assert_eq!(
            osc9_notify("a\x1b]x\x07", "b\nc\u{9b}d\x7f"),
            "\x1b]9;a ]x: b c d\x07"
        );
        assert_eq!(osc9_notify("t", ""), "\x1b]9;t\x07");
        // Not a ConEmu command (`9;4;...` is progress).
        assert_eq!(osc9_notify("4;3;50", "x"), "\x1b]9; 4;3;50: x\x07");
        let long = osc9_notify(&"t".repeat(500), &"b".repeat(5000));
        assert_eq!(
            long.chars().filter(|c| *c == 't').count(),
            crate::TITLE_MAX_CHARS
        );
        assert_eq!(
            long.chars().filter(|c| *c == 'b').count(),
            crate::BODY_MAX_CHARS
        );
    }

    #[test]
    fn tmux_passthrough_doubles_escapes() {
        assert_eq!(
            Multiplexer::Tmux.wrap("\x1b]9;x\x07"),
            "\x1bPtmux;\x1b\x1b]9;x\x07\x1b\\"
        );
        assert_eq!(Multiplexer::None.wrap("\x1b]9;x\x07"), "\x1b]9;x\x07");
        assert_eq!(Multiplexer::from_lookup(|k| k == "TMUX"), Multiplexer::Tmux);
        assert_eq!(Multiplexer::from_lookup(|_| false), Multiplexer::None);
    }

    /// A writer the test can read back.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_terminal_backend_writes_escapes_and_cannot_read() {
        let out = Shared::default();
        let os = TerminalOs::new(out.clone(), Multiplexer::None);
        os.clipboard_set("hi").unwrap();
        os.notify(&Notification {
            title: "T".into(),
            body: "B".into(),
        })
        .unwrap();
        assert_eq!(
            String::from_utf8(out.0.lock().unwrap().clone()).unwrap(),
            "\x1b]52;c;aGk=\x07\x1b]9;T: B\x07"
        );
        assert!(matches!(os.clipboard_get(), Err(OsError::Unsupported(_))));
    }
}
