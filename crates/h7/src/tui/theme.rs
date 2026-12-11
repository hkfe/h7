//! The TUI's colours, taken from the screensaver's time-of-day palette.

use h7_protocol::event::SessionState;
use ratatui::style::{Color, Modifier, Style};

use super::transcript::LineKind;
use crate::palette::{Palette, palette_at};

/// Errors, failed tools and denied approvals. The one colour that does not
/// follow the time of day: no palette is sure to have a red.
const ERROR: Color = Color::Rgb(255, 96, 96);

/// Text drawn on a palette colour (the approval bar, the selected row).
const ON_ACCENT: Color = Color::Rgb(0, 0, 0);

/// How much of a palette colour secondary text keeps.
const DIM: f64 = 0.7;

/// The style of everything the view draws. Without colour every style is
/// `Style::default()`: no colours and no modifiers, so the view never relies
/// on a style alone to say something.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// The palette the styles were taken from; the H7 mark is painted in it.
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
        let palette = palette_at(hour);
        if no_color {
            return Theme::plain(palette);
        }
        let [first, second, third, fourth, fifth] = palette;
        let fg = |stop| Style::new().fg(rgb(stop, 1.0));
        let dim = Style::new().fg(rgb(first, DIM));
        Theme {
            palette,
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

    /// The style of a cell of the H7 mark painted in `rgb`.
    pub fn mark(&self, rgb: [u8; 3]) -> Style {
        if self.color {
            Style::new().fg(Color::Rgb(rgb[0], rgb[1], rgb[2]))
        } else {
            Style::new()
        }
    }
}

/// A palette colour stop scaled by `brightness`.
fn rgb(stop: [f64; 3], brightness: f64) -> Color {
    let [r, g, b] = stop.map(|c| (c * brightness).round().clamp(0.0, 255.0) as u8);
    Color::Rgb(r, g, b)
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
}
