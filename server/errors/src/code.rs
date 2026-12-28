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
