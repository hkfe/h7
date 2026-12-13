//! The two themes: dark (default) and light.

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub ok: Color,
    pub warn: Color,
    pub error: Color,
    pub code: Color,
    pub added: Color,
    pub removed: Color,
    pub panel: Color,
}

impl Theme {
    pub fn named(name: Option<&str>) -> Theme {
        match name {
            Some("light") => Theme::LIGHT,
            _ => Theme::DARK,
        }
    }

    pub const DARK: Theme = Theme {
        text: Color::Reset,
        dim: Color::DarkGray,
        accent: Color::Cyan,
        ok: Color::Green,
        warn: Color::Yellow,
        error: Color::Red,
        code: Color::LightYellow,
        added: Color::Green,
        removed: Color::Red,
        panel: Color::Rgb(40, 44, 52),
    };

    pub const LIGHT: Theme = Theme {
        text: Color::Reset,
        dim: Color::Gray,
        accent: Color::Blue,
        ok: Color::Green,
        warn: Color::Rgb(160, 110, 0),
        error: Color::Red,
        code: Color::Magenta,
        added: Color::Green,
        removed: Color::Red,
        panel: Color::Rgb(232, 234, 238),
    };

    pub fn dim(&self) -> Style {
        Style::new().fg(self.dim)
    }

    pub fn accent(&self) -> Style {
        Style::new().fg(self.accent)
    }

    pub fn bold(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
}
