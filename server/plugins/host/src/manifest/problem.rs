//! Problems: what is wrong with a plugin, with a code, a severity and
//! where.

use std::fmt;

pub use h7_errors::Severity;
// A declared code's keys: `[errors.<code>]` in a manifest.
pub use h7_plugins_runtime::errors::CodeSpec as ErrorDoc;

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

/// An API 2 `[errors.<code>]` (`level`, `message`, `help`) as `h7-server
/// plugin migrate` writes it (error codes spec 8.1): class `plugin`, its
/// author fixes it, `help` is both next and fix, the holes are its fields,
/// and the title is the message's first sentence.
pub fn api2_error(severity: Severity, message: &str, help: &str) -> ErrorDoc {
    let mut fields: Vec<String> = Vec::new();
    for text in [message, help] {
        for name in h7_errors::rules::holes(text).unwrap_or_default() {
            if !fields.iter().any(|f| f == name) {
                fields.push(name.to_string());
            }
        }
    }
    ErrorDoc {
        title: first_sentence(message),
        message: message.to_string(),
        next: help.to_string(),
        fix: help.to_string(),
        doc: String::new(),
        class: h7_errors::Class::Plugin,
        severity,
        fixer: h7_errors::Fixer::Author,
        retry: h7_errors::Retry::No,
        show: h7_errors::Show::Message,
        fields,
        once: Vec::new(),
        replaces: Vec::new(),
        deprecated: None,
    }
}

/// The text up to its first full stop, without it.
pub fn first_sentence(text: &str) -> String {
    let end = text.find(". ").unwrap_or(text.len());
    text[..end].trim_end_matches('.').to_string()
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
    pub level: Severity,
    pub message: String,
    /// The TOML key path of what is wrong, one item per key (an array item
    /// is its index). Empty when the problem is not about one key.
    pub key: Vec<String>,
    /// File, line and column (both from 1).
    pub at: Option<(String, u32, u32)>,
    pub fix: Option<Fix>,
}

impl Problem {
    /// A problem with one of H7's codes, at the registry's severity. A
    /// problem never ends H7, so `fatal` reads as `error`.
    pub fn core(plugin: &str, code: h7_errors::Code, message: impl Into<String>) -> Problem {
        let level = match h7_errors::global().get(code).map(|s| s.severity) {
            Some(Severity::Fatal) | None => Severity::Error,
            Some(severity) => severity,
        };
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

    pub fn with_level(mut self, level: Severity) -> Problem {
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
