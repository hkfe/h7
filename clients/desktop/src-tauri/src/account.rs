//! The first name of whoever uses this computer, as its account has it. Only
//! the page's sidebar shows it: it goes to no server and into no log.

/// The most characters of a name that are shown.
const LONGEST: usize = 40;

/// The name, or "" when the system has none.
pub fn first_name() -> String {
    named(full_name().as_deref(), account().as_deref())
}

/// The full name in the user's record; on macOS that is the account's too.
#[cfg(unix)]
fn full_name() -> Option<String> {
    let record = crate::search_path::user_record(|user| user.pw_gecos)?;
    Some(String::from_utf8_lossy(&record).into_owned())
}

#[cfg(not(unix))]
fn full_name() -> Option<String> {
    None
}

/// What the account is called.
fn account() -> Option<String> {
    let name = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(name).ok()
}

fn named(full: Option<&str>, account: Option<&str>) -> String {
    // After a comma, some systems keep the office and the telephone.
    let full = full.and_then(|full| full.split(',').next());
    ([full, account].into_iter().flatten())
        .map(first_word)
        .find(|name| !name.is_empty())
        .unwrap_or_default()
}

fn first_word(text: &str) -> String {
    let mut words = text.split_whitespace().map(|word| {
        let shown = word.chars().filter(|c| !c.is_control());
        shown.take(LONGEST).collect::<String>()
    });
    words.find(|word| !word.is_empty()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_the_first_word_of_the_full_one_else_of_the_account() {
        for (full, account, name) in [
            (Some("Ada Lovelace"), Some("ada"), "Ada"),
            (Some("  Ada\tLovelace"), None, "Ada"),
            (Some("Ada,Room 1,555"), Some("al"), "Ada"),
            (Some(",,,"), Some("al"), "al"),
            (Some(""), Some("al"), "al"),
            (None, Some("Ada L"), "Ada"),
            (Some("\u{1b} \u{7}\u{1b}Zo\u{0}\u{eb}"), None, "Zo\u{eb}"),
            (Some(" "), None, ""),
            (None, None, ""),
        ] {
            assert_eq!(named(full, account), name, "{full:?} {account:?}");
        }
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        let long = "\u{e9}".repeat(100);
        assert_eq!(named(Some(&long), None), "\u{e9}".repeat(LONGEST));
    }

    #[test]
    fn this_computer_gives_one_word() {
        let name = first_name();
        assert!(!name.contains(char::is_whitespace) && !name.contains(char::is_control));
        assert!(name.chars().count() <= LONGEST);
    }
}
