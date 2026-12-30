//! The rules every classified code follows (error codes spec 6.7). The
//! generator applies them to core codes and the plugin host to plugin
//! codes, so both refuse the same things in the same words.

use std::fmt;

use crate::{Class, Fixer, Link, Retry, Severity, Show};

/// The areas whose codes may set `link` (rule 9).
pub const LINK_AREAS: &[&str] = &["wire", "sdk", "core"];

/// One code as declared, its keys read and their defaults applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorDecl<'a> {
    /// `<owner>/<name>`: `h7/...` for H7's own codes, else a plugin's.
    pub code: &'a str,
    /// The area it belongs to.
    pub area: &'a str,
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
    pub show: Show,
    pub caller_fault: bool,
    pub link: Option<Link>,
    pub message: &'a str,
    pub next: &'a str,
    pub fix: &'a str,
    /// The names its `{hole}`s may use.
    pub fields: &'a [&'a str],
    /// The fields that make two occurrences the same problem.
    pub once: &'a [&'a str],
}

impl ErrorDecl<'_> {
    /// Whether a plugin declared it: its owner is not `h7`.
    pub fn is_plugin(&self) -> bool {
        !self.code.starts_with("h7/")
    }
}

/// One broken rule: its number in spec 6.7, the key at fault and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleError {
    pub rule: u8,
    pub key: &'static str,
    pub message: String,
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

fn broken(rule: u8, key: &'static str, message: impl Into<String>) -> RuleError {
    RuleError {
        rule,
        key,
        message: message.into(),
    }
}

/// Every rule `d` breaks, in rule order. Empty when it is sound.
pub fn check(d: &ErrorDecl<'_>) -> Vec<RuleError> {
    let mut out = Vec::new();
    let plugin = d.is_plugin();
    // 1. `h7` is for bugs in H7, which only H7 can fix.
    if d.class == Class::H7 {
        if d.fixer != Fixer::H7 {
            out.push(broken(1, "fixer", "class `h7` needs fixer `h7`"));
        }
        if plugin {
            out.push(broken(
                1,
                "class",
                "a plugin code cannot be class `h7`: that class is for bugs in H7",
            ));
        }
    }
    // 2. A transient problem heals itself, so it can be retried.
    if d.class == Class::Transient {
        if d.fixer != Fixer::Nobody {
            out.push(broken(2, "fixer", "class `transient` needs fixer `none`"));
        }
        if d.retry == Retry::No {
            out.push(broken(
                2,
                "retry",
                "class `transient` needs retry `yes` or `auto`",
            ));
        }
    }
    // 3. `info` is not a failure.
    if d.class == Class::Info {
        if !matches!(d.severity, Severity::Info | Severity::Warn) {
            out.push(broken(
                3,
                "severity",
                "class `info` needs severity `info` or `warn`",
            ));
        }
        if d.retry != Retry::No {
            out.push(broken(3, "retry", "class `info` needs retry `no`"));
        }
    }
    // 4. Nothing retries a run that has ended.
    if d.severity == Severity::Fatal && d.retry != Retry::No {
        out.push(broken(4, "retry", "severity `fatal` needs retry `no`"));
    }
    // 5. An author needs to be told what to change, and can change only
    // their plugin.
    if d.fixer == Fixer::Author {
        if d.fix.trim().is_empty() {
            out.push(broken(
                5,
                "fix",
                "fixer `author` needs a `fix`: what the plugin's author must change",
            ));
        }
        if matches!(d.class, Class::H7 | Class::Network | Class::Backend) {
            out.push(broken(
                5,
                "fixer",
                format!("fixer `author` cannot go with class `{}`", d.class),
            ));
        }
    }
    // 6. Every hole names a field, and so does every `once` entry.
    for (key, text) in [("message", d.message), ("next", d.next), ("fix", d.fix)] {
        match holes(text) {
            Err(why) => out.push(broken(6, key, format!("`{key}` {why}"))),
            Ok(names) => {
                for name in names {
                    if !d.fields.contains(&name) {
                        out.push(broken(
                            6,
                            key,
                            format!("`{{{name}}}` in `{key}` names no field"),
                        ));
                    }
                }
            }
        }
    }
    for name in d.once {
        if !d.fields.contains(name) {
            out.push(broken(
                6,
                "once",
                format!("`once` names `{name}`, which is not a field"),
            ));
        }
    }
    // 7. A problem that ends the run is never only logged.
    if d.show == Show::Log && d.severity == Severity::Fatal {
        out.push(broken(
            7,
            "show",
            "show `log` cannot go with severity `fatal`",
        ));
    }
    // 8. Only H7 may end a session or the process, or speak for a caller.
    if plugin {
        if d.fixer == Fixer::H7 {
            out.push(broken(8, "fixer", "a plugin code cannot use fixer `h7`"));
        }
        if d.severity == Severity::Fatal {
            out.push(broken(
                8,
                "severity",
                "a plugin code cannot be `fatal`: only H7 may end a session or the process",
            ));
        }
        if d.caller_fault {
            out.push(broken(
                8,
                "caller_fault",
                "a plugin code cannot set `caller_fault`",
            ));
        }
        if d.link.is_some() {
            out.push(broken(8, "link", "a plugin code cannot set `link`"));
        }
    }
    // 9. Only the link's own codes steer the link loops.
    if d.link.is_some() {
        if !LINK_AREAS.contains(&d.area) {
            out.push(broken(
                9,
                "link",
                "`link` is only for codes of the wire, sdk and core areas",
            ));
        }
        if d.retry != Retry::No {
            out.push(broken(9, "retry", "`link` needs retry `no`"));
        }
    }
    // 10. A caller can only be at fault for what it asked.
    if d.caller_fault && !matches!(d.class, Class::Input | Class::Grant) {
        out.push(broken(
            10,
            "caller_fault",
            "`caller_fault` needs class `input` or `grant`",
        ));
    }
    out
}

/// Why a template's braces are wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoleError {
    CloseWithoutOpen,
    OpenWithoutClose,
    NotAName,
}

impl fmt::Display for HoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CloseWithoutOpen => "has a `}` without `{`",
            Self::OpenWithoutClose => "has a `{` without `}`",
            Self::NotAName => "has braces around something that is not a snake_case field name",
        })
    }
}

/// The `{name}` holes of a template, in order. Braces only ever wrap a
/// snake_case field name.
pub fn holes(text: &str) -> Result<Vec<&str>, HoleError> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(['{', '}']) {
        if rest[i..].starts_with('}') {
            return Err(HoleError::CloseWithoutOpen);
        }
        let after = &rest[i + 1..];
        let end = after.find('}').ok_or(HoleError::OpenWithoutClose)?;
        let name = &after[..end];
        if !is_name(name) {
            return Err(HoleError::NotAName);
        }
        out.push(name);
        rest = &after[end + 1..];
    }
    Ok(out)
}

/// A lower-case letter, then lower-case letters, digits and single
/// underscores, not ending in one.
fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !s.contains("__")
        && !s.ends_with('_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holes_are_names_in_braces() {
        assert_eq!(
            holes("no {item} in {folder_2}"),
            Ok(vec!["item", "folder_2"])
        );
        assert_eq!(holes("plain"), Ok(vec![]));
        assert_eq!(holes("a } b"), Err(HoleError::CloseWithoutOpen));
        assert_eq!(holes("a {b"), Err(HoleError::OpenWithoutClose));
        assert_eq!(holes("{Not}"), Err(HoleError::NotAName));
        assert_eq!(holes("{}"), Err(HoleError::NotAName));
    }
}
