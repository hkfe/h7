//! Name shapes: plugins, settings, interfaces, events, programs and commands.

use crate::RESERVED;

/// Whether `name` is a plugin name schema 2 allows: `^[a-z][a-z0-9-]{0,39}$`
/// and not reserved.
pub fn valid_name(name: &str) -> bool {
    shaped_name(name) && !RESERVED.contains(&name)
}

pub(super) fn shaped_name(name: &str) -> bool {
    let b = name.as_bytes();
    !device_name(name)
        && !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Whether `name` is one Windows keeps for a device (`con`, `nul`, `com1`
/// and so on, and COM and LPT with a superscript 1-3): a plugin's folder
/// has its name, and Windows cannot make that folder.
pub(super) fn device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // Windows drops spaces before the extension too: `nul .txt` is NUL.
    let stem = lower
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    if matches!(stem, "con" | "prn" | "aux" | "nul") {
        return true;
    }
    let Some(n) = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"))
    else {
        return false;
    };
    // Windows also keeps COM and LPT with a superscript 1, 2 or 3.
    (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        || matches!(n, "\u{b9}" | "\u{b2}" | "\u{b3}")
}

/// A name schema 1 still accepts (with a warning when schema 2 would not):
/// lowercase letters, digits, dashes and dots, starting with a letter.
pub(super) fn legacy_name(name: &str) -> bool {
    let b = name.as_bytes();
    !device_name(name)
        && !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.' || *c == b'_'
        })
}

pub(super) fn setting_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// An interface name has at least two parts, such as `git.status`.
pub fn interface_name(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|p| {
            let b = p.as_bytes();
            !b.is_empty()
                && b[0].is_ascii_lowercase()
                && b.iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        })
}

pub(super) fn event_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-')
        })
}

/// A bare program name, as `h7.run` takes it: `^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$`.
pub(super) fn program_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

pub(super) fn command_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// A glob relative to a folder's root: not absolute, no `..` part, no
/// drive. A name with dots in it (`build..json`) is fine.
pub(super) fn relative_glob(glob: &str) -> bool {
    !(glob.is_empty()
        || glob.starts_with(['/', '\\'])
        || glob.split(['/', '\\']).any(|part| part == "..")
        || glob.contains(':'))
}
