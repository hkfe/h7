//! Account names: what people type and see. An account keeps its id when
//! its name changes.

use icu_normalizer::ComposingNormalizerBorrowed;

use crate::AccountsError;
use crate::id::AccountId;

/// The name of a provider's main login.
pub const MAIN: &str = "main";

/// Longest name, in characters.
pub const MAX_NAME: usize = 32;

/// Names that are words of `/account` and `h7 account`.
pub const RESERVED: [&str; 12] = [
    MAIN, "default", "fresh", "add", "agree", "all", "login", "remove", "rename", "list", "folder",
    "status",
];

/// How names are compared, so that two that look the same are the same:
/// ignoring case, the number and kind of spaces, how an accent was typed,
/// and the marks that only choose how a character is drawn.
pub fn name_key(name: &str) -> String {
    let drawing = |c: char| matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    let name: String = name.chars().filter(|c| !drawing(*c)).collect();
    let name = ComposingNormalizerBorrowed::new_nfc().normalize(&name);
    let words: Vec<&str> = name.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

/// A name as it was typed, ignoring case: what no two accounts of a file
/// share. [`name_key`] judges new names only. A later H7 may find more
/// names alike, and a file must not become unreadable for that.
pub(crate) fn typed(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Characters that draw nothing or turn the text around, so that two names
/// could look the same.
fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Characters that are drawn as a space or not at all, though they count as
/// letters or signs. Refused in new names only, as with [`name_key`].
fn blank(c: char) -> bool {
    matches!(
        c,
        '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'
            ..='\u{180f}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
    )
}

/// What every stored name keeps, also one that somebody wrote into the file.
/// A later H7 may reserve more words; a file must not become unreadable for
/// that, so only `main` is refused here.
/// Returns what is wrong with it.
pub(crate) fn misshapen(name: &str) -> Option<&'static str> {
    if name.trim() != name || name.is_empty() {
        Some("a name is not empty and has no spaces around it")
    } else if name.chars().count() > MAX_NAME {
        Some("a name has at most 32 characters")
    } else if name.chars().any(|c| c.is_control() || invisible(c)) {
        Some("a name has no control or invisible characters")
    } else if typed(name) == MAIN {
        Some("\"main\" is the name of the usual login")
    } else {
        None
    }
}

/// A name for a new or renamed account of `backend`: the name without the
/// spaces around it, or why it cannot be one. Whether it is taken is
/// [`crate::Accounts`]' to say.
pub fn check_name<'a>(backend: &str, name: &'a str) -> Result<&'a str, AccountsError> {
    let trimmed = name.trim();
    let bad = |why: &str| AccountsError::BadName {
        name: name.to_owned(),
        why: why.to_owned(),
    };
    if let Some(why) = misshapen(trimmed) {
        return Err(bad(why));
    }
    if trimmed.chars().any(blank) {
        return Err(bad("a name has no control or invisible characters"));
    }
    let key = name_key(trimmed);
    if RESERVED.contains(&key.as_str()) || key == backend {
        return Err(bad("it is a word of the account commands"));
    }
    if key.starts_with('-') {
        return Err(bad("a command would read it as an option"));
    }
    if AccountId::parse(&key).is_some() {
        return Err(bad("it looks like an account's id"));
    }
    Ok(trimmed)
}
