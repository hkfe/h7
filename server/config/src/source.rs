//! Where a setting came from.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// The layer that set a value; errors name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Default,
    File(PathBuf),
    /// An environment variable, by name.
    Env(String),
    /// A named in-memory layer (tests, a client's override).
    Inline(&'static str),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Default => f.write_str("the built-in default"),
            Source::File(path) => write!(f, "{}", path.display()),
            Source::Env(var) => write!(f, "environment variable {var}"),
            Source::Inline(name) => f.write_str(name),
        }
    }
}

/// Which layer set each key (`"limits.mailbox"`); keys not here are
/// built-in defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origins(BTreeMap<String, Source>);

impl Origins {
    pub fn set(&mut self, key: String, at: Source) {
        self.0.insert(key, at);
    }

    pub fn of(&self, key: &str) -> Source {
        self.0.get(key).cloned().unwrap_or(Source::Default)
    }

    pub fn is_default(&self, key: &str) -> bool {
        !self.0.contains_key(key)
    }
}
