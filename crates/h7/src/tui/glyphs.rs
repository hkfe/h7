//! Every glyph the TUI draws, in a Unicode and an ASCII set, and the terminal
//! capabilities that choose between them (spec §10).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps {
    pub ascii: bool,
    pub truecolor: bool,
    pub reduced_motion: bool,
}

impl Caps {
    /// `var` reads an environment variable; `windows` is cfg!(windows).
    ///
    /// Unicode is the default everywhere. ASCII is only for `--ascii`,
    /// `H7_ASCII` and the Linux virtual console (`TERM=linux`), whose font
    /// lacks most of the set. Windows never picks ASCII by itself: H7 needs
    /// Windows 10 or later (as Rust does), whose console host and Windows
    /// Terminal both draw the whole set, braille included, and Rust writes
    /// to a console as UTF-16 (`WriteConsoleW`), so the console's code page
    /// (437 on most machines) does not matter.
    ///
    /// Truecolor: `COLORTERM=truecolor|24bit`, Windows Terminal
    /// (`WT_SESSION`, which it does not pair with `COLORTERM`), a terminal
    /// known to draw 24-bit colour (`TERM_PROGRAM`), or any Windows 10+
    /// console (24-bit since 1703).
    pub fn detect(var: impl Fn(&str) -> Option<String>, ascii_flag: bool, windows: bool) -> Caps {
        let set = |k: &str| var(k).is_some_and(|v| !v.is_empty() && v != "0");
        let truecolor = matches!(var("COLORTERM").as_deref(), Some("truecolor" | "24bit"))
            || var("WT_SESSION").is_some_and(|v| !v.is_empty())
            || matches!(
                var("TERM_PROGRAM").as_deref(),
                Some("vscode" | "WezTerm" | "iTerm.app" | "ghostty")
            )
            || windows;
        Caps {
            ascii: ascii_flag || set("H7_ASCII") || var("TERM").as_deref() == Some("linux"),
            truecolor,
            reduced_motion: set("H7_REDUCED_MOTION"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Glyphs {
    pub prompt: &'static str,
    pub assistant: &'static str,
    pub thinking: &'static str,
    pub elbow: &'static str,
    pub done: &'static str,
    pub failed: &'static str,
    pub interrupted: &'static str,
    pub pending: &'static str,
    pub warn: &'static str,
    pub info: &'static str,
    pub context: &'static str,
    pub relay: &'static str,
    pub custom: &'static str,
    /// A call inside an expanded exploring group.
    pub tool: &'static str,
    pub dot_on: &'static str,
    pub dot_start: &'static str,
    pub dot_off: &'static str,
    /// A suspended session: its backend comes back on the next message.
    pub paused: &'static str,
    pub queued: &'static str,
    pub minus: &'static str,
    pub gap: &'static str,
    pub fold: &'static str,
    pub up: &'static str,
    pub down: &'static str,
    pub sep: &'static str,
    /// A spoken dash, as in `bypass - never asks`.
    pub dash: &'static str,
    /// Where something moved to (`old.rs -> new.rs`).
    pub arrow: &'static str,
    /// The Up and Down keys, as a hint spells them.
    pub updown: &'static str,
    pub bar: &'static str,
    pub thin_bar: &'static str,
    pub guard_on: &'static str,
    pub guard_off: &'static str,
    pub cursor: &'static str,
    pub h: &'static str,
    pub v: &'static str,
    pub tl: &'static str,
    pub tr: &'static str,
    pub bl: &'static str,
    pub br: &'static str,
    /// Where a table's rule crosses its column separator.
    pub cross: &'static str,
    pub bullet: &'static str,
    /// Where a cut-off text ends (`truncate`'s mark).
    pub ellipsis: &'static str,
    pub spinner: &'static [&'static str],
    pub still: &'static str,
    /// One-cell level gauge, empty to full (8 steps).
    pub level: &'static [&'static str],
}

pub static UNICODE: Glyphs = Glyphs {
    prompt: "›",
    assistant: "◆",
    thinking: "∴",
    elbow: "╰",
    done: "✓",
    failed: "✗",
    interrupted: "■",
    pending: "?",
    warn: "!",
    info: "·",
    context: "+",
    relay: "↪",
    custom: "◇",
    tool: "⏵",
    dot_on: "●",
    dot_start: "◌",
    dot_off: "○",
    paused: "⏸",
    queued: "↳",
    minus: "−",
    gap: "⋮",
    fold: "⋯",
    up: "↑",
    down: "↓",
    sep: "·",
    dash: "\u{2014}",
    arrow: "\u{2192}",
    updown: "↑↓",
    bar: "▎",
    thin_bar: "▏",
    guard_on: "▰",
    guard_off: "▱",
    cursor: "▍",
    h: "─",
    v: "│",
    tl: "╭",
    tr: "╮",
    bl: "╰",
    br: "╯",
    cross: "┼",
    bullet: "•",
    ellipsis: "…",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
    still: "◌",
    level: &["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"],
};

pub static ASCII: Glyphs = Glyphs {
    prompt: ">",
    assistant: "*",
    thinking: "~",
    elbow: "`",
    done: "+",
    failed: "x",
    interrupted: "#",
    pending: "?",
    warn: "!",
    info: "-",
    context: "+",
    relay: ">",
    custom: "o",
    tool: ">",
    dot_on: "*",
    dot_start: ".",
    dot_off: "o",
    paused: "=",
    queued: ">",
    minus: "-",
    gap: ":",
    fold: "...",
    up: "^",
    down: "v",
    sep: "|",
    dash: "-",
    arrow: "->",
    updown: "up/down",
    bar: "|",
    thin_bar: "|",
    guard_on: "#",
    guard_off: ".",
    cursor: "_",
    h: "-",
    v: "|",
    tl: "+",
    tr: "+",
    bl: "+",
    br: "+",
    cross: "+",
    bullet: "*",
    ellipsis: "...",
    spinner: &["|", "/", "-", "\\"],
    still: "o",
    level: &[".", ":", "-", "=", "+", "*", "#", "@"],
};

impl Glyphs {
    /// The set for these capabilities.
    pub fn for_caps(caps: Caps) -> &'static Glyphs {
        if caps.ascii { &ASCII } else { &UNICODE }
    }
    /// `text` with the symbols the TUI writes into its own sentences (the
    /// dash, the arrow, the separator dot, the ellipsis) spelled in this set.
    /// The Unicode set is left as written.
    pub fn text(&self, text: &str) -> String {
        if !self.is_ascii() {
            return text.to_owned();
        }
        text.replace('\u{2014}', self.dash)
            .replace('\u{2192}', self.arrow)
            .replace('\u{b7}', self.sep)
            .replace('\u{2026}', self.ellipsis)
    }

    /// Whether this is the ASCII set.
    pub fn is_ascii(&self) -> bool {
        self.h.is_ascii()
    }

    /// Frame `tick` of the spinner, or `still` under reduced motion.
    pub fn spin(&self, tick: u64, reduced: bool) -> &'static str {
        if reduced {
            return self.still;
        }
        // The length is a non-zero constant in both sets, so the index is in range.
        self.spinner[(tick % self.spinner.len() as u64) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn ascii_is_chosen_by_flag_env_or_linux_console_only() {
        assert!(Caps::detect(env(&[]), true, false).ascii);
        assert!(Caps::detect(env(&[]), true, true).ascii);
        assert!(Caps::detect(env(&[("H7_ASCII", "1")]), false, false).ascii);
        assert!(Caps::detect(env(&[("H7_ASCII", "1")]), false, true).ascii);
        assert!(Caps::detect(env(&[("TERM", "linux")]), false, false).ascii);
        assert!(!Caps::detect(env(&[("H7_ASCII", "0")]), false, false).ascii);
        assert!(!Caps::detect(env(&[("TERM", "xterm-256color")]), false, false).ascii);
        assert!(!Caps::detect(env(&[]), false, false).ascii);
    }

    /// cmd or PowerShell in Windows Terminal (`WT_SESSION` set, or not when
    /// Windows hands a console started outside it over to it), or in the
    /// console host: no `TERM`, no `TERM_PROGRAM`, no `COLORTERM`.
    #[test]
    fn windows_consoles_get_unicode_and_truecolor() {
        for vars in [&[][..], &[("WT_SESSION", "0f0e-guid")][..]] {
            let caps = Caps::detect(env(vars), false, true);
            assert!(!caps.ascii, "{vars:?}");
            assert!(caps.truecolor, "{vars:?}");
        }
    }

    #[test]
    fn truecolor_and_reduced_motion_come_from_the_environment() {
        assert!(Caps::detect(env(&[("COLORTERM", "truecolor")]), false, false).truecolor);
        assert!(Caps::detect(env(&[("COLORTERM", "24bit")]), false, false).truecolor);
        assert!(Caps::detect(env(&[("WT_SESSION", "x")]), false, false).truecolor);
        for program in ["vscode", "WezTerm", "iTerm.app", "ghostty"] {
            assert!(
                Caps::detect(env(&[("TERM_PROGRAM", program)]), false, false).truecolor,
                "{program}"
            );
        }
        assert!(!Caps::detect(env(&[("TERM_PROGRAM", "Apple_Terminal")]), false, false).truecolor);
        assert!(!Caps::detect(env(&[]), false, false).truecolor);
        assert!(Caps::detect(env(&[("H7_REDUCED_MOTION", "1")]), false, false).reduced_motion);
    }

    fn all(g: &Glyphs) -> Vec<&'static str> {
        let mut v = vec![
            g.prompt,
            g.assistant,
            g.thinking,
            g.elbow,
            g.done,
            g.failed,
            g.interrupted,
            g.pending,
            g.warn,
            g.info,
            g.context,
            g.relay,
            g.custom,
            g.tool,
            g.dot_on,
            g.dot_start,
            g.dot_off,
            g.paused,
            g.queued,
            g.minus,
            g.gap,
            g.up,
            g.down,
            g.sep,
            g.dash,
            g.arrow,
            g.bar,
            g.thin_bar,
            g.guard_on,
            g.guard_off,
            g.cursor,
            g.h,
            g.v,
            g.tl,
            g.tr,
            g.bl,
            g.br,
            g.cross,
            g.bullet,
            g.ellipsis,
            g.still,
        ];
        v.extend_from_slice(g.spinner);
        v.extend_from_slice(g.level);
        v
    }

    #[test]
    fn every_glyph_is_one_cell_and_ascii_is_printable_ascii() {
        for g in all(&UNICODE) {
            assert_eq!(g.width(), 1, "{g:?}");
        }
        for g in all(&ASCII).into_iter().chain([ASCII.fold]) {
            assert!(g.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{g:?}");
        }
    }

    #[test]
    fn text_is_spelled_in_the_set() {
        let said = "a \u{2014} b \u{b7} c \u{2192} d\u{2026}";
        assert_eq!(UNICODE.text(said), said);
        assert_eq!(ASCII.text(said), "a - b | c -> d...");
    }

    #[test]
    fn the_spinner_cycles_and_stands_still_under_reduced_motion() {
        assert_eq!(UNICODE.spin(0, false), "⠋");
        assert_eq!(UNICODE.spin(10, false), "⠋");
        assert_eq!(UNICODE.spin(3, true), "◌");
        assert_eq!(ASCII.spin(1, false), "/");
    }

    #[test]
    fn the_level_gauge_has_eight_steps_and_no_record_symbols_are_used() {
        assert_eq!(UNICODE.level.len(), 8);
        assert_eq!(ASCII.level.len(), 8);
        assert!(
            all(&UNICODE).iter().all(|g| !g.contains('\u{23FA}')),
            "no record symbol"
        );
    }
}
