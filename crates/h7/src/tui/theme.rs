//! The two themes: dark (default) and light. Colour is used sparingly:
//! "dim" is the terminal's own faint text, so it reads well on any
//! background, and the colours are the terminal's named ones, which its
//! own palette adapts.

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub error: Color,
    /// Inline `code`.
    pub code: Color,
    /// Strings in code blocks.
    pub string: Color,
    /// Keywords in code blocks.
    pub keyword: Color,
    pub added: Color,
    pub removed: Color,
}

impl Theme {
    pub fn named(name: Option<&str>) -> Theme {
        match name {
            Some("light") => Theme::LIGHT,
            _ => Theme::DARK,
        }
    }

    pub const DARK: Theme = Theme {
        accent: Color::Cyan,
        ok: Color::Green,
        warn: Color::Yellow,
        error: Color::Red,
        code: Color::Cyan,
        string: Color::Green,
        keyword: Color::Magenta,
        added: Color::Green,
        removed: Color::Red,
    };

    pub const LIGHT: Theme = Theme {
        accent: Color::Blue,
        ok: Color::Green,
        warn: Color::Rgb(160, 110, 0),
        error: Color::Red,
        code: Color::Blue,
        string: Color::Green,
        keyword: Color::Magenta,
        added: Color::Green,
        removed: Color::Red,
    };

    pub fn dim(&self) -> Style {
        Style::new().add_modifier(Modifier::DIM)
    }

    pub fn accent(&self) -> Style {
        Style::new().fg(self.accent)
    }

    pub fn bold(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
}
