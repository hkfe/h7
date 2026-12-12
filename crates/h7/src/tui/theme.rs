//! The TUI's colours, taken from the screensaver's time-of-day palette.

use h7_protocol::event::SessionState;
use h7_protocol::ui::StyleToken;
use ratatui::style::{Color, Modifier, Style};

use super::transcript::LineKind;
use crate::palette::{Palette, palette_at};

/// Errors, failed tools and denied approvals. The one colour that does not
/// follow the time of day: no palette is sure to have a red.
const ERROR: Color = Color::Rgb(255, 96, 96);

/// Text drawn on a palette colour (the approval bar, the selected row).
const ON_ACCENT: Color = Color::Rgb(0, 0, 0);

/// How much of a palette colour secondary text keeps, before it is lifted
/// to `MIN_CONTRAST`.
const DIM: f64 = 0.7;

/// The least contrast ratio (WCAG 2) of any text colour against a black
/// terminal background, and of the black text on an accent background. A
/// little over the 4.5:1 of body text, to leave room for rounding.
const MIN_CONTRAST: f64 = 4.6;

/// What a colour too dark to read is blended towards.
const LIGHT: [f64; 3] = [225.0, 225.0, 235.0];

/// The style of everything the view draws. Without colour every style is
/// `Style::default()`: no colours and no modifiers, so the view never relies
/// on a style alone to say something.
///
/// Two themes are equal when they draw the same: the runtime compares the
/// theme of the moment with the one on screen to know whether to draw
/// again. So a theme holds nothing finer than what reaches the screen:
/// 8-bit colours, and a palette in whole numbers. The time of day moves the
/// palette continuously, but the theme only every so often; without colour,
/// never.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// The palette the H7 mark is painted in: that of the hour to the
    /// nearest whole number, or a fixed one without colour (the mark's
    /// glyphs do not depend on it).
    palette: Palette,
    color: bool,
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
    /// The selected row of the session switcher.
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

impl Theme {
    /// The theme for a local time of day, `hour` in 0..24. With `no_color`
    /// (`--no-color` or `NO_COLOR`) it has no colours at all.
    pub fn for_hour(hour: f64, no_color: bool) -> Self {
        if no_color {
            return Theme::plain(palette_at(0.0));
        }
        let palette = palette_at(hour);
        let [first, second, third, fourth, fifth] = palette;
        let fg = |stop| Style::new().fg(rgb(stop, 1.0));
        // The night's indigo at 70% is close to black: `rgb` lifts it just
        // far enough to read, which still leaves it well under ordinary text.
        let dim = Style::new().fg(rgb(first, DIM));
        Theme {
            palette: palette.map(|stop| stop.map(f64::round)),
            color: true,
            user: fg(second).add_modifier(Modifier::BOLD),
            assistant: Style::new(),
            code: fg(fifth),
            tool_running: fg(third),
            tool_done: fg(fourth),
            approval_pending: fg(third).add_modifier(Modifier::BOLD),
            approval_approved: fg(fourth),
            error: Style::new().fg(ERROR),
            dim,
            prompt: fg(second).add_modifier(Modifier::BOLD),
            approval_bar: Style::new().fg(ON_ACCENT).bg(rgb(third, 1.0)),
            selection: Style::new().fg(ON_ACCENT).bg(rgb(second, 1.0)),
            border: dim,
            title: fg(second).add_modifier(Modifier::BOLD),
            status: dim,
            message: fg(fifth),
            state_starting: fg(fifth),
            state_running: fg(third),
            state_idle: fg(fourth),
            state_exited: dim,
        }
    }

    fn plain(palette: Palette) -> Self {
        let plain = Style::new();
        Theme {
            palette,
            color: false,
            user: plain,
            assistant: plain,
            code: plain,
            tool_running: plain,
            tool_done: plain,
            approval_pending: plain,
            approval_approved: plain,
            error: plain,
            dim: plain,
            prompt: plain,
            approval_bar: plain,
            selection: plain,
            border: plain,
            title: plain,
            status: plain,
            message: plain,
            state_starting: plain,
            state_running: plain,
            state_idle: plain,
            state_exited: plain,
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
    #[allow(dead_code)] // Used by the widgets once panels are wired in.
    pub fn token(&self, token: StyleToken) -> Style {
        match token {
            StyleToken::Text => self.assistant,
            StyleToken::Dim => self.dim,
            StyleToken::Accent => self.prompt,
            StyleToken::Title => self.title,
            StyleToken::Code => self.code,
            StyleToken::Ok => self.tool_done,
            StyleToken::Warn => self.approval_pending,
            StyleToken::Error => self.error,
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

/// A palette colour stop scaled by `brightness`, then blended towards
/// `LIGHT` by the least amount (if any) that makes it readable on black:
/// a contrast ratio of at least `MIN_CONTRAST`. The same holds for black
/// text on it, the ratio being symmetric.
fn rgb(stop: [f64; 3], brightness: f64) -> Color {
    const STEPS: u32 = 32;
    let scaled = stop.map(|c| (c * brightness).clamp(0.0, 255.0));
    let mut bytes = scaled.map(|c| c.round() as u8);
    for step in 1..=STEPS {
        if contrast_on_black(bytes) >= MIN_CONTRAST {
            break;
        }
        let t = f64::from(step) / f64::from(STEPS);
        bytes = [0, 1, 2].map(|i| (scaled[i] + (LIGHT[i] - scaled[i]) * t).round() as u8);
    }
    let [r, g, b] = bytes;
    Color::Rgb(r, g, b)
}

/// The WCAG 2 contrast ratio of an sRGB colour against black.
fn contrast_on_black(rgb: [u8; 3]) -> f64 {
    let [r, g, b] = rgb.map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    (luminance + 0.05) / 0.05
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

    #[test]
    fn no_color_produces_only_default_styles() {
        for hour in [0.0, 6.5, 12.0, 19.25] {
            let theme = Theme::for_hour(hour, true);
            // Destructured so that a new field cannot be left out.
            let Theme {
                palette: _,
                color,
                user,
                assistant,
                code,
                tool_running,
                tool_done,
                approval_pending,
                approval_approved,
                error,
                dim,
                prompt,
                approval_bar,
                selection,
                border,
                title,
                status,
                message,
                state_starting,
                state_running,
                state_idle,
                state_exited,
            } = theme.clone();
            assert!(!color);
            let styles = [
                user,
                assistant,
                code,
                tool_running,
                tool_done,
                approval_pending,
                approval_approved,
                error,
                dim,
                prompt,
                approval_bar,
                selection,
                border,
                title,
                status,
                message,
                state_starting,
                state_running,
                state_idle,
                state_exited,
            ];
            assert!(styles.iter().all(|style| *style == Style::default()));
            assert!(KINDS.iter().all(|k| theme.line(*k) == Style::default()));
            assert!(STATES.iter().all(|s| theme.state(*s) == Style::default()));
            assert_eq!(theme.mark([255, 0, 128]), Style::default());
        }
    }

    #[test]
    fn colours_come_from_the_palette_of_the_hour() {
        let noon = Theme::for_hour(12.0, false);
        let [_, second, third, ..] = palette_at(12.0);
        assert_eq!(noon.user.fg, Some(rgb(second, 1.0)));
        assert_eq!(noon.approval_bar.bg, Some(rgb(third, 1.0)));
        assert_eq!(noon.mark([1, 2, 3]).fg, Some(Color::Rgb(1, 2, 3)));
        assert_ne!(noon, Theme::for_hour(0.0, false));
        assert_eq!(Theme::for_hour(0.0, false), Theme::for_hour(24.0, false));
    }

    /// The runtime draws again when the theme is no longer equal to the one
    /// on screen: a second later it almost always still is.
    #[test]
    fn themes_differ_only_when_what_they_draw_does() {
        const SECOND: f64 = 1.0 / 3600.0;
        // Three in the afternoon: when the palette moves fastest.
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
        // It does follow the time of day.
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
            assert_eq!(theme.line(kind).fg, Some(ERROR));
        }
        assert_eq!(theme.line(LineKind::Assistant), Style::default());
    }

    #[test]
    fn a_styled_line_takes_its_tokens_style() {
        let theme = Theme::for_hour(9.0, false);
        assert_eq!(theme.line(LineKind::Styled(StyleToken::Error)), theme.error);
        for token in [StyleToken::Text, StyleToken::Ok, StyleToken::Dim] {
            assert_eq!(theme.line(LineKind::Styled(token)), theme.token(token));
        }
    }

    /// Relative luminance of an sRGB colour (WCAG 2).
    fn luminance(color: Color) -> f64 {
        let Color::Rgb(r, g, b) = color else {
            panic!("not an RGB colour: {color:?}");
        };
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// WCAG contrast ratio between two colours.
    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every style of a theme that text is drawn in, by name.
    fn text_styles(theme: &Theme) -> Vec<(&'static str, Style)> {
        // Destructured so that a new field cannot be left out.
        let Theme {
            palette: _,
            color: _,
            user,
            assistant,
            code,
            tool_running,
            tool_done,
            approval_pending,
            approval_approved,
            error,
            dim,
            prompt,
            approval_bar,
            selection,
            border,
            title,
            status,
            message,
            state_starting,
            state_running,
            state_idle,
            state_exited,
        } = theme.clone();
        vec![
            ("user", user),
            ("assistant", assistant),
            ("code", code),
            ("tool_running", tool_running),
            ("tool_done", tool_done),
            ("approval_pending", approval_pending),
            ("approval_approved", approval_approved),
            ("error", error),
            ("dim", dim),
            ("prompt", prompt),
            ("approval_bar", approval_bar),
            ("selection", selection),
            ("border", border),
            ("title", title),
            ("status", status),
            ("message", message),
            ("state_starting", state_starting),
            ("state_running", state_running),
            ("state_idle", state_idle),
            ("state_exited", state_exited),
        ]
    }

    #[test]
    fn every_text_colour_is_readable_on_black_at_every_hour() {
        const BLACK: Color = Color::Rgb(0, 0, 0);
        // Every quarter of an hour of the day.
        for quarter in 0..=96 {
            let hour = f64::from(quarter) / 4.0;
            let theme = Theme::for_hour(hour, false);
            for (name, style) in text_styles(&theme) {
                // A style without a foreground is the terminal's own text
                // colour: plain, and not ours to check.
                let Some(fg) = style.fg else { continue };
                let ratio = contrast(fg, style.bg.unwrap_or(BLACK));
                assert!(
                    ratio >= 4.5,
                    "{name} at {hour}h: contrast {ratio:.2} of {fg:?} on {:?}",
                    style.bg
                );
            }
        }
    }

    #[test]
    fn dim_stays_dimmer_than_ordinary_text() {
        // What terminals draw ordinary text in, give or take.
        let ordinary = luminance(Color::Rgb(204, 204, 204));
        for quarter in 0..=96 {
            let hour = f64::from(quarter) / 4.0;
            let theme = Theme::for_hour(hour, false);
            let dim = luminance(theme.dim.fg.unwrap());
            assert!(dim < ordinary * 0.75, "dim at {hour}h: {dim:.3}");
            assert_eq!(theme.border, theme.dim);
            assert_eq!(theme.status, theme.dim);
            assert_eq!(theme.state_exited, theme.dim);
        }
    }

    #[test]
    fn every_style_token_reads_on_black() {
        for hour in 0..24 {
            let theme = Theme::for_hour(f64::from(hour), false);
            for token in StyleToken::ALL {
                if let Some(Color::Rgb(r, g, b)) = theme.token(token).fg {
                    assert!(
                        contrast_on_black([r, g, b]) >= MIN_CONTRAST,
                        "{token:?} at {hour}h"
                    );
                }
            }
        }
        let plain = Theme::for_hour(12.0, true);
        assert!(
            StyleToken::ALL
                .iter()
                .all(|t| plain.token(*t) == Style::new())
        );
    }
}
