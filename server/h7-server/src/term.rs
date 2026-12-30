//! How `h7-server`'s own command output looks on a terminal (`h7 plugin
//! check`, `pack`, `test`, ... and errors), in the look of `h7 update`
//! (`packaging/h7up/ui.py`): H7's orange (#FF6A1F, 256-colour 202), grey
//! details, a green check, a red cross, a yellow warning.
//!
//! Plain text, exactly as before, where nothing should be drawn: not a
//! terminal (scripts and tests read this output), `NO_COLOR`, `TERM=dumb`,
//! `CI` / `GITHUB_ACTIONS`, `H7_PLAIN`, or a Windows console that refuses
//! VT escapes. Every helper returns its text unchanged in plain mode.

use std::io::IsTerminal;

const ORANGE_RGB: (u8, u8, u8) = (0xFF, 0x6A, 0x1F);
const ORANGE_256: u8 = 202;

/// What output to one stream may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Term {
    /// Colour and symbols; false: plain text.
    pub rich: bool,
    /// 24-bit colour, else 256 colours.
    pub truecolor: bool,
    /// Symbols outside the classic Windows console fonts (✓ ✗).
    pub unicode: bool,
}

impl Term {
    /// Plain text: what scripts and tests see.
    pub const PLAIN: Term = Term {
        rich: false,
        truecolor: false,
        unicode: false,
    };

    /// For standard output.
    pub fn stdout() -> Term {
        let out = std::io::stdout();
        Term::detect(
            out.is_terminal(),
            &|k| std::env::var(k).ok(),
            cfg!(windows),
            vt::enable_stdout,
        )
    }

    /// For standard error.
    pub fn stderr() -> Term {
        let err = std::io::stderr();
        Term::detect(
            err.is_terminal(),
            &|k| std::env::var(k).ok(),
            cfg!(windows),
            vt::enable_stderr,
        )
    }

    /// Decides from whether the stream is a terminal, the environment, the
    /// platform and whether the console takes VT escapes (asked last, only
    /// when the rest allows colour).
    pub fn detect(
        tty: bool,
        env: &dyn Fn(&str) -> Option<String>,
        windows: bool,
        vt: fn() -> bool,
    ) -> Term {
        let set = |k: &str| env(k).is_some_and(|v| !v.is_empty());
        let plain = !tty
            || set("H7_PLAIN")
            || set("NO_COLOR")
            || env("TERM").is_some_and(|t| t.eq_ignore_ascii_case("dumb"))
            || set("CI")
            || set("GITHUB_ACTIONS");
        if plain || !vt() {
            return Term::PLAIN;
        }
        let unicode = !windows || set("WT_SESSION") || set("TERM_PROGRAM") || set("TERM");
        let truecolor = windows
            || set("WT_SESSION")
            || env("COLORTERM").is_some_and(|c| c == "truecolor" || c == "24bit")
            || env("TERM_PROGRAM").is_some_and(|p| {
                matches!(p.as_str(), "vscode" | "iTerm.app" | "WezTerm" | "ghostty")
            });
        Term {
            rich: true,
            truecolor,
            unicode,
        }
    }

    fn sgr(&self, code: &str, text: &str) -> String {
        if !self.rich || text.is_empty() {
            return text.to_string();
        }
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    /// H7's orange.
    pub fn orange(&self, text: &str) -> String {
        let (r, g, b) = ORANGE_RGB;
        if self.truecolor {
            self.sgr(&format!("38;2;{r};{g};{b}"), text)
        } else {
            self.sgr(&format!("38;5;{ORANGE_256}"), text)
        }
    }

    pub fn bold(&self, text: &str) -> String {
        self.sgr("1", text)
    }

    /// A grey, not "faint": the classic Windows console ignores faint.
    pub fn grey(&self, text: &str) -> String {
        if self.truecolor {
            self.sgr("38;2;138;138;138", text)
        } else {
            self.sgr("38;5;245", text)
        }
    }

    pub fn green(&self, text: &str) -> String {
        self.sgr("32", text)
    }

    pub fn red(&self, text: &str) -> String {
        self.sgr("31", text)
    }

    pub fn yellow(&self, text: &str) -> String {
        self.sgr("33", text)
    }

    pub fn check_mark(&self) -> &'static str {
        if self.unicode { "\u{2713}" } else { "\u{221a}" }
    }

    pub fn cross_mark(&self) -> &'static str {
        if self.unicode { "\u{2717}" } else { "\u{00d7}" }
    }

    /// `  ✓ title  detail`: something that ended well. Plain: `plain`.
    pub fn ok(&self, plain: &str, title: &str, detail: &str) -> String {
        self.marked(plain, self.green(self.check_mark()), title, detail)
    }

    /// `  ✗ title  detail`: something that failed. Plain: `plain`.
    pub fn fail(&self, plain: &str, title: &str, detail: &str) -> String {
        self.marked(plain, self.red(self.cross_mark()), title, detail)
    }

    /// `  ▲ title  detail`, in yellow: a warning. Plain: `plain`.
    pub fn warn(&self, plain: &str, title: &str, detail: &str) -> String {
        self.marked(plain, self.yellow("\u{25b2}"), title, detail)
    }

    fn marked(&self, plain: &str, mark: String, title: &str, detail: &str) -> String {
        if !self.rich {
            return plain.to_string();
        }
        if detail.is_empty() {
            format!("  {mark} {title}")
        } else {
            format!("  {mark} {title:<22}  {}", self.grey(detail))
        }
    }

    /// An indented grey line under a result. Plain: `plain`.
    pub fn detail(&self, plain: &str, text: &str) -> String {
        if !self.rich {
            return plain.to_string();
        }
        format!("    {}", self.grey(text))
    }

    /// What to run next: `  next  <command in orange>`. Plain: `plain`.
    pub fn next(&self, plain: &str, label: &str, command: &str) -> String {
        if !self.rich {
            return plain.to_string();
        }
        format!("  {}{}", self.grey(label), self.orange(command))
    }

    /// An error report (`H7Error::render`): a red cross and `Error` first.
    pub fn error(&self, rendered: &str) -> String {
        if !self.rich {
            return rendered.to_string();
        }
        let body: Vec<String> = rendered.lines().map(|l| format!("    {l}")).collect();
        format!(
            "  {} {}\n{}",
            self.red(self.cross_mark()),
            self.red(&self.bold("Error")),
            body.join("\n")
        )
    }
}

/// Turning on VT processing for a Windows console.
mod vt {
    #[cfg(windows)]
    fn enable(which: windows_sys::Win32::System::Console::STD_HANDLE) -> bool {
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, SetConsoleMode,
        };
        // SAFETY: GetStdHandle takes no pointers; GetConsoleMode writes one
        // u32 into `mode`, which lives for the call; SetConsoleMode takes the
        // handle and a value. A handle that is not a console fails both.
        unsafe {
            let handle = GetStdHandle(which);
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return false;
            }
            if mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
                return true;
            }
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }

    #[cfg(windows)]
    pub fn enable_stdout() -> bool {
        enable(windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE)
    }

    #[cfg(windows)]
    pub fn enable_stderr() -> bool {
        enable(windows_sys::Win32::System::Console::STD_ERROR_HANDLE)
    }

    #[cfg(not(windows))]
    pub fn enable_stdout() -> bool {
        true
    }

    #[cfg(not(windows))]
    pub fn enable_stderr() -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    fn yes() -> bool {
        true
    }

    fn no() -> bool {
        false
    }

    /// A stream is a terminal, its environment, and whether VT works.
    type Case = (bool, &'static [(&'static str, &'static str)], fn() -> bool);

    #[test]
    fn plain_where_nothing_should_be_drawn() {
        let cases: [Case; 7] = [
            (false, &[], yes),
            (true, &[("NO_COLOR", "1")], yes),
            (true, &[("TERM", "dumb")], yes),
            (true, &[("CI", "true")], yes),
            (true, &[("GITHUB_ACTIONS", "true")], yes),
            (true, &[("H7_PLAIN", "1")], yes),
            (true, &[], no),
        ];
        for (tty, env, vt) in cases {
            assert_eq!(
                Term::detect(tty, &env_of(env), false, vt),
                Term::PLAIN,
                "{env:?}"
            );
        }
        assert!(Term::detect(true, &env_of(&[]), false, yes).rich);
    }

    #[test]
    fn plain_text_is_the_plain_line() {
        let t = Term::PLAIN;
        assert_eq!(t.ok("ok plugins/a", "a", "no problems"), "ok plugins/a");
        assert_eq!(t.fail("x: error", "a", "1 problem"), "x: error");
        assert_eq!(t.warn("x: warn", "a", "1 warning"), "x: warn");
        assert_eq!(t.detail("  wrote x", "wrote x"), "  wrote x");
        assert_eq!(t.next("next: h7 x", "next ", "h7 x"), "next: h7 x");
        assert_eq!(t.error("h7/x: failed"), "h7/x: failed");
        assert_eq!(t.orange("x"), "x");
    }

    #[test]
    fn rich_text_keeps_the_facts() {
        let t = Term {
            rich: true,
            truecolor: true,
            unicode: true,
        };
        let bare = |s: String| {
            let mut out = String::new();
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    for c in chars.by_ref() {
                        if c == 'm' {
                            break;
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            out
        };
        assert_eq!(
            bare(t.ok("p", "Packed a 1.0.0", "3 files")),
            format!("  \u{2713} {:<22}  3 files", "Packed a 1.0.0")
        );
        assert!(
            bare(t.error("h7/x: failed\n  because"))
                .contains("Error\n    h7/x: failed\n      because")
        );
    }
}
