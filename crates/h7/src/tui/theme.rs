//! The TUI's colours: foreground tones on the terminal's own background,
//! with an accent taken from the screensaver's time-of-day palette.

use h7_protocol::event::SessionState;
use h7_protocol::ui::StyleToken;
use ratatui::style::{Color, Modifier, Style};

use super::transcript::LineKind;
use crate::palette::{Palette, palette_at};

/// The least contrast ratio (WCAG 2) of any text tone against both
/// reference backgrounds of its variant, at every hour. A little over the
/// 4.5:1 of body text, to leave room for rounding.
pub const MIN_CONTRAST: f64 = 4.6;

/// What a dark-variant accent too dark to read is blended towards.
const LIGHT_BLEND: [f64; 3] = [225.0, 225.0, 235.0];

/// What a light-variant accent too pale to read is blended towards.
const DARK_BLEND: [f64; 3] = [20.0, 24.0, 40.0];

/// A meaning a piece of text carries; the theme alone maps it to a colour.
/// Every tone is a foreground: no cell ever gets a background colour.
#[cfg_attr(not(test), allow(dead_code))] // drawn with once the view uses rows and the footer
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// The terminal's own text colour.
    Text,
    Muted,
    Dim,
    /// The hour's colour: the prompt, the selection, a running turn.
    Accent,
    Code,
    Ok,
    Warn,
    Err,
    Add,
    Del,
}

/// Every text tone; the contrast test walks it.
#[cfg_attr(not(test), allow(dead_code))] // drawn with once the view uses rows and the footer
pub const TEXT_TONES: &[Tone] = &[
    Tone::Text,
    Tone::Muted,
    Tone::Dim,
    Tone::Accent,
    Tone::Code,
    Tone::Ok,
    Tone::Warn,
    Tone::Err,
    Tone::Add,
    Tone::Del,
];

/// Dark or light terminal background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Variant {
    #[default]
    Dark,
    Light,
}

/// The backgrounds each variant must stay readable on: the darkest and
/// lightest common one.
#[cfg_attr(not(test), allow(dead_code))] // drawn with once the view uses rows and the footer
pub const REFERENCE_BG: &[(Variant, [[u8; 3]; 2])] = &[
    (Variant::Dark, [[0x0f, 0x11, 0x17], [0x1e, 0x1e, 0x1e]]),
    (Variant::Light, [[0xff, 0xff, 0xff], [0xf5, 0xf5, 0xf5]]),
];

impl Variant {
    /// `flag` (`--theme`) wins; then `H7_THEME` (`dark`/`light`); then
    /// `COLORFGBG`, light when its last field is 7 or 15; otherwise dark.
    pub fn detect(var: impl Fn(&str) -> Option<String>, flag: Option<Variant>) -> Variant {
        if let Some(flag) = flag {
            return flag;
        }
        match var("H7_THEME").as_deref() {
            Some("light") => return Variant::Light,
            Some("dark") => return Variant::Dark,
            _ => {}
        }
        match var("COLORFGBG") {
            Some(v) if matches!(v.rsplit(';').next(), Some("7" | "15")) => Variant::Light,
            _ => Variant::Dark,
        }
    }

    /// The variant `--theme` names.
    pub fn parse(name: &str) -> Option<Variant> {
        match name {
            "dark" => Some(Variant::Dark),
            "light" => Some(Variant::Light),
            _ => None,
        }
    }
}

/// One variant's fixed colours (spec §9.2). The accent is not here: it
/// follows the hour.
struct Tokens {
    muted: [u8; 3],
    dim: [u8; 3],
    code: [u8; 3],
    ok: [u8; 3],
    warn: [u8; 3],
    err: [u8; 3],
    add: [u8; 3],
    del: [u8; 3],
    line: [u8; 3],
    swatches: [[u8; 3]; 6],
}

const DARK: Tokens = Tokens {
    muted: [0xa3, 0xa7, 0xb8],
    dim: [0x86, 0x8a, 0x9c],
    code: [0xd9, 0xb8, 0xff],
    ok: [0x5a, 0xd4, 0x8c],
    warn: [0xf0, 0xc4, 0x5c],
    err: [0xff, 0x6e, 0x6e],
    add: [0x7f, 0xe3, 0xa3],
    del: [0xff, 0x9a, 0x9a],
    line: [0x3d, 0x44, 0x59],
    swatches: [
        [0x7a, 0xa2, 0xff],
        [0xff, 0x8f, 0xc8],
        [0xff, 0xb8, 0x6b],
        [0x6f, 0xe0, 0xd0],
        [0xc3, 0x9b, 0xff],
        [0xd8, 0xcf, 0x6a],
    ],
};

const LIGHT: Tokens = Tokens {
    muted: [0x4f, 0x54, 0x66],
    dim: [0x58, 0x5d, 0x6f],
    code: [0x7b, 0x3f, 0xb8],
    ok: [0x14, 0x6c, 0x34],
    warn: [0x7d, 0x52, 0x00],
    err: [0xb8, 0x1d, 0x29],
    add: [0x17, 0x66, 0x3a],
    del: [0xb0, 0x22, 0x2c],
    line: [0xc9, 0xce, 0xdb],
    swatches: [
        [0x2f, 0x5f, 0xd0],
        [0xc0, 0x30, 0x7f],
        [0xa8, 0x5a, 0x00],
        [0x14, 0x7f, 0x72],
        [0x70, 0x40, 0xc0],
        [0x7a, 0x70, 0x10],
    ],
};

/// The style of everything the view draws. Without colour every style is
/// `Style::default()`: no colours and no modifiers, so the view never relies
/// on a style alone to say something.
///
/// Two themes are equal when they draw the same: the runtime compares the
/// theme of the moment with the one on screen to know whether to draw
/// again. So a theme holds nothing finer than what reaches the screen:
/// 8-bit colours, and a palette in whole numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// The palette the H7 mark is painted in: that of the hour to the
    /// nearest whole number, or a fixed one without colour.
    palette: Palette,
    color: bool,
    variant: Variant,
    /// The colour of each tone, in `TEXT_TONES` order; `None` for the
    /// terminal default (and for every tone without colour).
    tones: [Option<Color>; 10],
    line: Option<Color>,
    swatches: [Option<Color>; 6],
    pub user: Style,
    pub assistant: Style,
    pub code: Style,
    pub tool_running: Style,
    pub tool_done: Style,
    pub approval_pending: Style,
    pub approval_approved: Style,
    pub error: Style,
    /// Notices, the exit line and other secondary text.
    pub dim: Style,
    /// The `›` before the input.
    pub prompt: Style,
    pub approval_bar: Style,
    /// The selected row of a list: bold in the accent, never a background.
    pub selection: Style,
    pub border: Style,
    /// Overlay titles and the section titles of the help.
    pub title: Style,
    pub status: Style,
    /// A message in the status line.
    pub message: Style,
    pub state_starting: Style,
    pub state_running: Style,
    pub state_idle: Style,
    pub state_exited: Style,
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::Rgb(r, g, b)
}

fn index(tone: Tone) -> usize {
    match tone {
        Tone::Text => 0,
        Tone::Muted => 1,
        Tone::Dim => 2,
        Tone::Accent => 3,
        Tone::Code => 4,
        Tone::Ok => 5,
        Tone::Warn => 6,
        Tone::Err => 7,
        Tone::Add => 8,
        Tone::Del => 9,
    }
}

impl Theme {
    /// The theme for a local time of day, `hour` in 0..24, on a `variant`
    /// background. With `no_color` (`--no-color` or `NO_COLOR`) it has no
    /// colours at all.
    pub fn new(hour: f64, variant: Variant, no_color: bool) -> Self {
        let (palette, tones, line, swatches) = if no_color {
            (palette_at(0.0), [None; 10], None, [None; 6])
        } else {
            let palette = palette_at(hour);
            let t = match variant {
                Variant::Dark => &DARK,
                Variant::Light => &LIGHT,
            };
            let accent = match variant {
                Variant::Dark => readable(palette[1], LIGHT_BLEND, [0x1e, 0x1e, 0x1e]),
                Variant::Light => readable(palette[1], DARK_BLEND, [0xf5, 0xf5, 0xf5]),
            };
            let tones = [
                None,
                Some(color(t.muted)),
                Some(color(t.dim)),
                Some(color(accent)),
                Some(color(t.code)),
                Some(color(t.ok)),
                Some(color(t.warn)),
                Some(color(t.err)),
                Some(color(t.add)),
                Some(color(t.del)),
            ];
            (
                palette.map(|stop| stop.map(f64::round)),
                tones,
                Some(color(t.line)),
                t.swatches.map(|s| Some(color(s))),
            )
        };
        let fg = |tone: Tone| match tones[index(tone)] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        };
        let bold = |style: Style| {
            if no_color {
                style
            } else {
                style.add_modifier(Modifier::BOLD)
            }
        };
        let rule = match line {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        };
        Theme {
            palette,
            color: !no_color,
            variant,
            tones,
            line,
            swatches,
            user: bold(fg(Tone::Accent)),
            assistant: fg(Tone::Text),
            code: fg(Tone::Code),
            tool_running: fg(Tone::Accent),
            tool_done: fg(Tone::Ok),
            approval_pending: bold(fg(Tone::Warn)),
            approval_approved: fg(Tone::Ok),
            error: fg(Tone::Err),
            dim: fg(Tone::Dim),
            prompt: bold(fg(Tone::Accent)),
            approval_bar: bold(fg(Tone::Warn)),
            selection: bold(fg(Tone::Accent)),
            border: rule,
            title: bold(fg(Tone::Text)),
            status: fg(Tone::Muted),
            message: fg(Tone::Accent),
            state_starting: fg(Tone::Warn),
            state_running: fg(Tone::Accent),
            state_idle: fg(Tone::Ok),
            state_exited: fg(Tone::Dim),
        }
    }

    /// The dark theme for an hour; what tests and the old call sites use.
    pub fn for_hour(hour: f64, no_color: bool) -> Self {
        Theme::new(hour, Variant::Dark, no_color)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Whether this theme has colours.
    pub fn color(&self) -> bool {
        self.color
    }

    /// A tone as a foreground style; `Style::default()` without colour.
    pub fn fg(&self, tone: Tone) -> Style {
        match self.tones[index(tone)] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// The colour of rules and borders: a line, not text.
    pub fn rule(&self) -> Style {
        match self.line {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// A session's identity colour, from its id alone (FNV-1a into six).
    pub fn swatch(&self, session_id: &str) -> Style {
        let mut hash: u32 = 0x811c_9dc5;
        for byte in session_id.bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        match self.swatches[(hash % 6) as usize] {
            Some(c) => Style::new().fg(c),
            None => Style::new(),
        }
    }

    /// The palette the H7 mark is painted in.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// The style of a transcript line.
    pub fn line(&self, kind: LineKind) -> Style {
        match kind {
            LineKind::Blank | LineKind::Assistant => self.assistant,
            LineKind::User => self.user,
            LineKind::Code => self.code,
            LineKind::ToolRunning => self.tool_running,
            LineKind::ToolDone => self.tool_done,
            LineKind::ApprovalPending => self.approval_pending,
            LineKind::ApprovalApproved => self.approval_approved,
            LineKind::ToolFailed
            | LineKind::ToolError
            | LineKind::ApprovalDenied
            | LineKind::Error => self.error,
            LineKind::Exited | LineKind::Notice => self.dim,
            LineKind::Styled(token) => self.token(token),
        }
    }

    /// The style of a session state (the status line's dot, the switcher).
    pub fn state(&self, state: SessionState) -> Style {
        match state {
            SessionState::Starting => self.state_starting,
            SessionState::Running => self.state_running,
            SessionState::Idle => self.state_idle,
            SessionState::Exited => self.state_exited,
        }
    }

    /// The style a plugin's style token names.
    pub fn token(&self, token: StyleToken) -> Style {
        match token {
            StyleToken::Text => self.fg(Tone::Text),
            StyleToken::Dim => self.fg(Tone::Dim),
            StyleToken::Accent => self.fg(Tone::Accent),
            StyleToken::Title => self.title,
            StyleToken::Code => self.fg(Tone::Code),
            StyleToken::Ok => self.fg(Tone::Ok),
            StyleToken::Warn => self.fg(Tone::Warn),
            StyleToken::Error => self.fg(Tone::Err),
        }
    }

    /// The style of a cell of the H7 mark painted in `rgb`.
    pub fn mark(&self, rgb: [u8; 3]) -> Style {
        if self.color {
            Style::new().fg(Color::Rgb(rgb[0], rgb[1], rgb[2]))
        } else {
            Style::new()
        }
    }
}

/// A palette colour stop blended towards `towards` by the least amount (if
/// any) that makes it readable on `bg`: a contrast ratio of at least
/// `MIN_CONTRAST`.
fn readable(stop: [f64; 3], towards: [f64; 3], bg: [u8; 3]) -> [u8; 3] {
    const STEPS: u32 = 64;
    let scaled = stop.map(|c| c.clamp(0.0, 255.0));
    let mut bytes = scaled.map(|c| c.round() as u8);
    for step in 1..=STEPS {
        if contrast_rgb(bytes, bg) >= MIN_CONTRAST {
            break;
        }
        let t = f64::from(step) / f64::from(STEPS);
        bytes = [0, 1, 2].map(|i| (scaled[i] + (towards[i] - scaled[i]) * t).round() as u8);
    }
    bytes
}

/// Relative luminance of an sRGB colour (WCAG 2).
fn luminance_rgb(rgb: [u8; 3]) -> f64 {
    let [r, g, b] = rgb.map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The WCAG 2 contrast ratio of two sRGB colours.
fn contrast_rgb(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (a, b) = (luminance_rgb(a), luminance_rgb(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [LineKind; 14] = [
        LineKind::Blank,
        LineKind::User,
        LineKind::Assistant,
        LineKind::Code,
        LineKind::ToolRunning,
        LineKind::ToolDone,
        LineKind::ToolFailed,
        LineKind::ToolError,
        LineKind::ApprovalPending,
        LineKind::ApprovalApproved,
        LineKind::ApprovalDenied,
        LineKind::Error,
        LineKind::Exited,
        LineKind::Notice,
    ];

    const STATES: [SessionState; 4] = [
        SessionState::Starting,
        SessionState::Running,
        SessionState::Idle,
        SessionState::Exited,
    ];

    /// Relative luminance of an RGB colour (WCAG 2).
    fn luminance(c: Color) -> f64 {
        let Color::Rgb(r, g, b) = c else {
            panic!("not an RGB colour: {c:?}");
        };
        luminance_rgb([r, g, b])
    }

    /// WCAG contrast ratio between two colours.
    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn no_color_produces_only_default_styles() {
        for hour in [0.0, 6.5, 12.0, 19.25] {
            for variant in [Variant::Dark, Variant::Light] {
                let theme = Theme::new(hour, variant, true);
                assert!(!theme.color());
                assert!(TEXT_TONES.iter().all(|t| theme.fg(*t) == Style::default()));
                assert!(KINDS.iter().all(|k| theme.line(*k) == Style::default()));
                assert!(STATES.iter().all(|s| theme.state(*s) == Style::default()));
                for style in [
                    theme.user,
                    theme.prompt,
                    theme.selection,
                    theme.approval_bar,
                    theme.title,
                    theme.border,
                    theme.rule(),
                ] {
                    assert_eq!(style, Style::default());
                }
                assert_eq!(theme.mark([255, 0, 128]), Style::default());
            }
        }
    }

    #[test]
    fn every_text_tone_is_readable_on_both_reference_backgrounds() {
        for (variant, backgrounds) in REFERENCE_BG {
            for tenth in 0..240 {
                let theme = Theme::new(f64::from(tenth) / 10.0, *variant, false);
                for bg in backgrounds {
                    for tone in TEXT_TONES.iter().filter(|t| **t != Tone::Text) {
                        let fg = theme.fg(*tone).fg.expect("a coloured tone");
                        let ratio = contrast(fg, Color::Rgb(bg[0], bg[1], bg[2]));
                        assert!(
                            ratio >= MIN_CONTRAST,
                            "{variant:?} {tone:?} on {bg:?} at {tenth}: {ratio:.2}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn no_tone_carries_a_background() {
        for variant in [Variant::Dark, Variant::Light] {
            let theme = Theme::new(12.0, variant, false);
            for tone in TEXT_TONES {
                assert_eq!(theme.fg(*tone).bg, None, "{tone:?}");
            }
            assert_eq!(theme.rule().bg, None);
            assert_eq!(theme.swatch("a1b2c3").bg, None);
            for style in [
                theme.selection,
                theme.approval_bar,
                theme.user,
                theme.border,
            ] {
                assert_eq!(style.bg, None);
            }
        }
    }

    #[test]
    fn only_the_accent_follows_the_hour() {
        let noon = Theme::new(12.0, Variant::Dark, false);
        let dusk = Theme::new(18.0, Variant::Dark, false);
        assert_ne!(noon.fg(Tone::Accent), dusk.fg(Tone::Accent));
        for tone in [
            Tone::Muted,
            Tone::Dim,
            Tone::Code,
            Tone::Ok,
            Tone::Warn,
            Tone::Err,
            Tone::Add,
            Tone::Del,
        ] {
            assert_eq!(noon.fg(tone), dusk.fg(tone), "{tone:?}");
        }
    }

    #[test]
    fn without_colour_every_tone_and_surface_is_plain() {
        let t = Theme::new(12.0, Variant::Light, true);
        for tone in [Tone::Text, Tone::Accent, Tone::Err, Tone::Add] {
            assert_eq!(t.fg(tone), Style::default());
        }
        assert_eq!(t.swatch("a1b2c3"), Style::default());
    }

    #[test]
    fn the_swatch_depends_on_the_id_only() {
        let t = Theme::for_hour(12.0, false);
        assert_eq!(t.swatch("a1b2c3"), t.swatch("a1b2c3"));
        let distinct: std::collections::HashSet<_> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .iter()
            .map(|id| format!("{:?}", t.swatch(id)))
            .collect();
        assert!(distinct.len() >= 4);
    }

    #[test]
    fn light_is_chosen_by_flag_or_a_light_colorfgbg() {
        let none = |_: &str| None;
        assert_eq!(Variant::detect(none, None), Variant::Dark);
        assert_eq!(Variant::detect(none, Some(Variant::Light)), Variant::Light);
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "COLORFGBG").then(|| "0;15".to_owned()),
                None
            ),
            Variant::Light
        );
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "H7_THEME").then(|| "light".to_owned()),
                None
            ),
            Variant::Light
        );
        assert_eq!(
            Variant::detect(
                |k: &str| (k == "COLORFGBG").then(|| "15;0".to_owned()),
                None
            ),
            Variant::Dark
        );
    }

    #[test]
    fn style_tokens_map_onto_tones() {
        let t = Theme::for_hour(12.0, false);
        assert_eq!(t.token(StyleToken::Dim), t.fg(Tone::Dim));
        assert_eq!(t.token(StyleToken::Accent), t.fg(Tone::Accent));
        assert_eq!(t.token(StyleToken::Error), t.fg(Tone::Err));
        assert_eq!(
            t.token(StyleToken::Title),
            t.fg(Tone::Text).add_modifier(Modifier::BOLD)
        );
    }

    #[test]
    fn the_accent_comes_from_the_palette_of_the_hour() {
        let noon = Theme::for_hour(12.0, false);
        assert_eq!(noon.user.fg, noon.fg(Tone::Accent).fg);
        assert_eq!(noon.mark([1, 2, 3]).fg, Some(Color::Rgb(1, 2, 3)));
        assert_ne!(noon, Theme::for_hour(0.0, false));
        assert_eq!(Theme::for_hour(0.0, false), Theme::for_hour(24.0, false));
    }

    /// The runtime draws again when the theme is no longer equal to the one
    /// on screen: a second later it almost always still is.
    #[test]
    fn themes_differ_only_when_what_they_draw_does() {
        const SECOND: f64 = 1.0 / 3600.0;
        let mut changes = 0;
        let mut theme = Theme::for_hour(15.0, false);
        for second in 1..=60 {
            let next = Theme::for_hour(15.0 + f64::from(second) * SECOND, false);
            if next != theme {
                changes += 1;
                theme = next;
            }
        }
        assert!(changes <= 6, "{changes} changes in a minute");
        assert_ne!(Theme::for_hour(15.0, false), Theme::for_hour(15.5, false));
    }

    #[test]
    fn without_colour_the_theme_never_changes() {
        let noon = Theme::for_hour(12.0, true);
        for hour in [0.0, 6.5, 12.0 + 1.0 / 3600.0, 19.25] {
            assert_eq!(Theme::for_hour(hour, true), noon, "at {hour}h");
        }
    }

    #[test]
    fn errors_are_told_apart_from_ordinary_text() {
        let theme = Theme::for_hour(3.0, false);
        for kind in [
            LineKind::ToolFailed,
            LineKind::ToolError,
            LineKind::ApprovalDenied,
            LineKind::Error,
        ] {
            assert_eq!(theme.line(kind), theme.fg(Tone::Err));
        }
        assert_eq!(theme.line(LineKind::Assistant), Style::default());
    }

    #[test]
    fn a_styled_line_takes_its_tokens_style() {
        let theme = Theme::for_hour(9.0, false);
        for token in StyleToken::ALL {
            assert_eq!(theme.line(LineKind::Styled(token)), theme.token(token));
        }
    }

    #[test]
    fn dim_stays_dimmer_than_ordinary_text() {
        let ordinary = luminance(Color::Rgb(204, 204, 204));
        for quarter in 0..=96 {
            let theme = Theme::for_hour(f64::from(quarter) / 4.0, false);
            let dim = luminance(theme.dim.fg.unwrap());
            assert!(dim < ordinary * 0.75, "dim at {quarter}: {dim:.3}");
            assert_eq!(theme.state_exited, theme.dim);
        }
    }
}
