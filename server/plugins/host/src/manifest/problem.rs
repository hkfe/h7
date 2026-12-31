//! Problems: what is wrong with a plugin, with a code, a level and where.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

/// How bad a problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(text: &str) -> Option<Level> {
        match text {
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A problem code: `h7/<code>` for H7's own, `<plugin>/<code>` for a
/// plugin's. Matches `^[a-z0-9-]+/[a-z0-9_]+$`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(String);

impl Code {
    /// A code, if `text` has the right form.
    pub fn new(text: &str) -> Option<Code> {
        let (owner, code) = text.split_once('/')?;
        let owner_ok = !owner.is_empty()
            && owner
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        (owner_ok && valid_local_code(code)).then(|| Code(text.to_string()))
    }

    /// One of H7's own codes, from its constant.
    pub fn core(code: h7_errors::Code) -> Code {
        Code(code.as_str().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The part of a code after the slash, as a plugin declares it in
/// `[errors.<code>]`: `^[a-z0-9_]+$`.
pub fn valid_local_code(code: &str) -> bool {
    !code.is_empty()
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A one-key repair the manager can offer for a problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    MigrateLegacySettings,
    ResetSetting(String),
    Install(String),
    Update(String),
    Grant(String),
}

/// What is wrong, with which plugin, and where.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// The plugin's name (or the folder's, when the name is unknown).
    pub plugin: String,
    pub code: Code,
    pub level: Level,
    pub message: String,
    /// The TOML key path of what is wrong, one item per key (an array item
    /// is its index). Empty when the problem is not about one key.
    pub key: Vec<String>,
    /// File, line and column (both from 1).
    pub at: Option<(String, u32, u32)>,
    pub fix: Option<Fix>,
}

impl Problem {
    /// A problem with one of H7's codes, at the catalog's level.
    pub fn core(plugin: &str, code: h7_errors::Code, message: impl Into<String>) -> Problem {
        // The catalog is keyed by the name after `h7/`.
        let local = code.as_str().split_once('/').map_or("", |(_, name)| name);
        // A renamed code keeps the level its old name has there.
        let level = core_error(local)
            .or_else(|| {
                let spec = h7_errors::global().get(code)?;
                (spec.replaces.iter()).find_map(|old| core_error(old.strip_prefix("h7/")?))
            })
            .map_or(Level::Error, |e| e.level);
        Problem {
            plugin: plugin.to_string(),
            code: Code::core(code),
            level,
            message: message.into(),
            key: Vec::new(),
            at: None,
            fix: None,
        }
    }

    pub fn with_key(mut self, key: Vec<String>) -> Problem {
        self.key = key;
        self
    }

    pub fn with_level(mut self, level: Level) -> Problem {
        self.level = level;
        self
    }

    pub fn with_fix(mut self, fix: Fix) -> Problem {
        self.fix = Some(fix);
        self
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((file, line, column)) = &self.at {
            write!(f, "{}:{line}:{column}: ", printable(file))?;
        }
        write!(
            f,
            "{} {}: {}",
            self.level,
            self.code,
            printable(&self.message)
        )?;
        if !self.key.is_empty() {
            write!(f, " (at {})", printable(&self.key.join(".")))?;
        }
        Ok(())
    }
}

/// What an error code means: `[errors.<code>]` in a manifest, or an entry
/// of H7's own catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDoc {
    pub level: Level,
    pub message: String,
    pub help: String,
}

/// H7's own error catalog, `core_errors.toml`, by code (without `h7/`).
pub fn core_errors() -> &'static BTreeMap<String, ErrorDoc> {
    static CATALOG: OnceLock<BTreeMap<String, ErrorDoc>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let table: toml::Table =
            toml::from_str(include_str!("core_errors.toml")).unwrap_or_default();
        let text = |v: &toml::Value, key: &str| {
            v.get(key)
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        (table.iter())
            .map(|(code, v)| {
                let level = v
                    .get("level")
                    .and_then(toml::Value::as_str)
                    .and_then(Level::parse);
                let doc = ErrorDoc {
                    level: level.unwrap_or(Level::Error),
                    message: text(v, "message"),
                    help: text(v, "help"),
                };
                (code.clone(), doc)
            })
            .collect()
    })
}

/// One code of H7's catalog, without `h7/`.
pub fn core_error(code: &str) -> Option<&'static ErrorDoc> {
    core_errors().get(code)
}

/// Text with control characters escaped, so a manifest's keys or a file
/// name cannot add lines or terminal codes to what `h7-manifest check`
/// prints (or to a grant prompt). Bidi controls, zero-width characters and
/// line or paragraph separators are escaped too, so they cannot reorder or
/// hide text on a terminal.
pub fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else if hidden(c) {
                c.escape_unicode().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

/// A format character that changes how text around it shows.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}
