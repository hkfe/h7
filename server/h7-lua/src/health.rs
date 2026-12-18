//! A plugin's health: H7's own checks of it (its manifest, whether it
//! loaded, its settings, its permissions, the programs it runs, its
//! faults, its costs and its last problems), then what its `health()`
//! says, if it has one.
//!
//! A plugin's module may have `health(check)`: it calls `check.ok`,
//! `check.info`, `check.warn` or `check.error`, each with `(text, code?)`.
//! It runs under the call budget; an error or an overrun is a failed
//! check. Health never loads a plugin.

use h7_protocol::Level;

/// One line of a plugin's health.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// `None` for a check that passed.
    pub level: Option<Level>,
    pub text: String,
    /// The problem code it is about, if any.
    pub code: Option<String>,
}

impl Check {
    pub fn ok(text: impl Into<String>) -> Check {
        Check {
            level: None,
            text: text.into(),
            code: None,
        }
    }

    pub fn at(level: Level, text: impl Into<String>) -> Check {
        Check {
            level: Some(level),
            text: text.into(),
            code: None,
        }
    }

    pub fn code(mut self, code: impl Into<String>) -> Check {
        self.code = Some(code.into());
        self
    }

    /// How it shows, one line: `ok`, `info`, `warn` or `error`, then the
    /// text and its code.
    pub fn line(&self) -> String {
        let word = match self.level {
            None => "ok",
            Some(Level::Info) => "info",
            Some(Level::Warn) => "warn",
            Some(Level::Error) => "error",
        };
        match &self.code {
            Some(code) => format!("{word:<5} {} ({code})", self.text),
            None => format!("{word:<5} {}", self.text),
        }
    }
}

/// Load times above this are worth a warning.
pub const SLOW_LOAD_MS: u128 = 100;
