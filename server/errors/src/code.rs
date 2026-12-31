//! Error codes: `h7/` then a lower-case snake_case name.

use std::fmt;

/// An error code such as `h7/plugin_error`. Codes are stable: clients,
/// docs and the registry key on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Code(&'static str);

/// A text that is not an error code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not an error code (want h7/ then lower-case snake_case)")]
pub struct CodeError {
    pub text: &'static str,
}

impl Code {
    /// A code from a literal, for `const` items only, where a bad code
    /// fails the build: `const PLUGIN_ERROR: Code = Code::new("h7/plugin_error");`.
    /// Never call it in a function body (there it would panic at run
    /// time); use [`Code::parse`] there.
    ///
    /// ```compile_fail
    /// const BAD: h7_errors::Code = h7_errors::Code::new("h7/Bad");
    /// ```
    pub const fn new(text: &'static str) -> Code {
        assert!(is_valid(text), "not an h7/ error code");
        Code(text)
    }

    /// A code from a `'static` text that is not a `const` item (a table
    /// built at start). A code that came over the wire is looked up with
    /// `Registry::by_text` instead.
    pub const fn parse(text: &'static str) -> Result<Code, CodeError> {
        if is_valid(text) {
            Ok(Code(text))
        } else {
            Err(CodeError { text })
        }
    }

    pub const fn as_str(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl PartialEq<str> for Code {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Code {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

const PREFIX: &[u8] = b"h7/";

/// `h7/`, a lower-case letter, then lower-case letters, digits and single
/// underscores, not ending in one; at most 64 bytes.
const fn is_valid(text: &str) -> bool {
    let b = text.as_bytes();
    if b.len() <= PREFIX.len() || b.len() > 64 {
        return false;
    }
    let mut i = 0;
    while i < PREFIX.len() {
        if b[i] != PREFIX[i] {
            return false;
        }
        i += 1;
    }
    if !b[i].is_ascii_lowercase() || b[b.len() - 1] == b'_' {
        return false;
    }
    while i < b.len() {
        let c = b[i];
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') {
            return false;
        }
        if c == b'_' && b[i - 1] == b'_' {
            return false;
        }
        i += 1;
    }
    true
}

/// A plugin's own error code, `<plugin>/<name>` (plugin API v3 spec 7.3):
/// made at run time from what the plugin's manifest declares, so its
/// strings are owned. The plugin is a plugin's name (a lower-case letter,
/// then up to 39 lower-case letters, digits and `-`), and never `h7`; the
/// name is lower-case letters, digits and `_`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PluginCode {
    /// The whole code; the plugin is the part before `/`.
    text: String,
    slash: usize,
}

/// A text that is not a plugin's error code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text:?} is not a plugin error code (want <plugin>/<name>)")]
pub struct PluginCodeError {
    pub text: String,
}

impl PluginCode {
    /// The code `<plugin>/<name>`.
    pub fn new(plugin: &str, name: &str) -> Result<PluginCode, PluginCodeError> {
        PluginCode::parse(&format!("{plugin}/{name}"))
    }

    /// A code from its text, `git/no_repo`. An `h7/` code is refused: a
    /// plugin may pass one on, never make one.
    pub fn parse(text: &str) -> Result<PluginCode, PluginCodeError> {
        let bad = || PluginCodeError {
            text: text.to_string(),
        };
        let (plugin, name) = text.split_once('/').ok_or_else(bad)?;
        let plugin_ok = plugin.len() <= 40
            && plugin.starts_with(|c: char| c.is_ascii_lowercase())
            && plugin != "h7"
            && (plugin.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let name_ok = !name.is_empty()
            && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !(plugin_ok && name_ok) {
            return Err(bad());
        }
        Ok(PluginCode {
            text: text.to_string(),
            slash: plugin.len(),
        })
    }

    /// The plugin that declares it.
    pub fn plugin(&self) -> &str {
        &self.text[..self.slash]
    }

    /// The name after the slash, as `[errors.<name>]` declares it.
    pub fn name(&self) -> &str {
        &self.text[self.slash + 1..]
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for PluginCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
