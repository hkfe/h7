//! History import (moved from h7-history, spec 16). Reads Claude Code's own files under
//! `~/.claude`: the chats it keeps, a chat's transcript, and the user's slash commands and skills.
//! [`scan()`] reads new messages across all chats in batches.
//!
//! Read only: nothing here writes to Claude's folder.

mod cache;
mod chats;
mod commands;
mod context;
#[cfg(test)]
pub(crate) mod fuzz;
mod scan;
mod transcript;
mod usage;

use std::path::Path;

pub use chats::{
    ChatSummary, chat_ids, find_chat, has_chat, list_chats, list_folder_chats, one_line,
};
pub use commands::{Kind, SlashCommand, Source, find_commands, with_cli_commands};
pub use context::split_context;
pub use scan::{ScanBatch, ScanItem, scan};
pub use transcript::{
    Entry, MarkedEntry, last_context, load_marked_transcript, load_timed_transcript,
    load_transcript, rfc3339_ms,
};
pub use usage::{UsageRow, usage};

/// The folder name Claude Code uses for a project: the folder's path with
/// every UTF-16 unit that is not ASCII alphanumeric replaced by `-`, as
/// JavaScript's `replace(/[^a-zA-Z0-9]/g, '-')` does (an emoji, two units,
/// is two dashes). Claude Code cuts a longer name to [`KEY_CUT`]
/// characters and adds a hash; see [`is_project_folder`].
pub fn project_key(dir: &Path) -> String {
    dir.to_string_lossy()
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect()
}

/// How long a project folder name Claude Code keeps whole; a longer one
/// is cut to this many characters, then `-` and a hash.
pub const KEY_CUT: usize = 200;

/// Whether `folder` (a name under `projects`) is the folder of the
/// project whose key is `key`. Names are compared without regard to ASCII
/// case where the file system does so (Windows, macOS): Claude Code
/// reuses the folder that exists, whatever case it was made with. A key
/// longer than [`KEY_CUT`] matches a folder of its first characters, a
/// `-` and a hash, as well as the whole key.
pub fn is_project_folder(folder: &str, key: &str) -> bool {
    let same = |a: &str, b: &str| {
        if cfg!(any(windows, target_os = "macos")) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    if same(folder, key) {
        return true;
    }
    // `project_key` makes ASCII keys, but a caller's key or a folder on
    // disk may not be: a cut inside a character matches nothing.
    let (Some(folder_cut), Some(key_cut)) = (folder.get(..KEY_CUT), key.get(..KEY_CUT)) else {
        return false;
    };
    key.len() > KEY_CUT
        && folder.len() > KEY_CUT + 1
        && same(folder_cut, key_cut)
        && folder.as_bytes()[KEY_CUT] == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_key_replaces_every_non_alphanumeric_character() {
        assert_eq!(project_key(Path::new(r"C:\Users\me\h7")), "C--Users-me-h7");
        assert_eq!(
            project_key(Path::new("/home/me/my.repo_x")),
            "-home-me-my-repo-x"
        );
    }

    // Claude Code replaces UTF-16 units: an emoji (two units) is two
    // dashes, an accented letter (one) is one.
    #[test]
    fn project_key_counts_utf16_units_as_claude_code_does() {
        assert_eq!(project_key(Path::new("/a/\u{1F600}b")), "-a---b");
        assert_eq!(project_key(Path::new("/caf\u{e9}")), "-caf-");
    }

    #[test]
    fn a_long_key_matches_its_cut_folder() {
        let key = format!("-{}", "a".repeat(250));
        let cut = format!("{}-1x2y3z", &key[..KEY_CUT]);
        assert!(is_project_folder(&cut, &key));
        assert!(is_project_folder(&key, &key));
        assert!(!is_project_folder(
            &format!("{}-1x", &key[..KEY_CUT - 1]),
            &key
        ));
        let short = "-home-me-x";
        assert!(!is_project_folder("-home-me-x-1x2y", short));
    }

    // Found by the randomized tests: a key longer than the cut with a
    // character across byte 200 panicked.
    #[test]
    fn a_cut_inside_a_character_matches_nothing() {
        let key = format!("{}\u{e9}{}", "a".repeat(KEY_CUT - 1), "b".repeat(10));
        let folder = format!("{}-hash", "a".repeat(KEY_CUT));
        assert!(!is_project_folder(&folder, &key));
        assert!(!is_project_folder(&key, &folder));
        assert!(is_project_folder(&key, &key));
    }

    // NTFS and APFS ignore case: Claude Code reuses `C--code-app` for a
    // session started from `c:\code\app`.
    #[test]
    fn folder_case_is_ignored_where_the_file_system_ignores_it() {
        let matches = is_project_folder("C--code-app", "c--code-app");
        assert_eq!(matches, cfg!(any(windows, target_os = "macos")));
        assert!(is_project_folder("C--code-app", "C--code-app"));
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn a_project_key_is_one_ascii_character_per_utf16_unit(path in any::<String>()) {
            let key = project_key(Path::new(&path));
            prop_assert_eq!(key.len(), path.encode_utf16().count());
            prop_assert!(key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
            prop_assert!(is_project_folder(&key, &key));
        }

        // Folder names come from the disk and keys from callers: neither
        // may be ASCII, and a cut inside a character used to panic.
        #[test]
        fn matching_any_folder_and_key_never_panics(
            folder in any::<String>(),
            key in any::<String>(),
            pad in 190usize..210,
        ) {
            let _ = is_project_folder(&folder, &key);
            let long_folder = format!("{}{folder}", "a".repeat(pad));
            let long_key = format!("{}{key}", "a".repeat(pad));
            let _ = is_project_folder(&long_folder, &long_key);
            let _ = is_project_folder(&long_key, &long_folder);
        }

        #[test]
        fn a_long_key_matches_a_cut_folder_and_no_other(
            key in "[A-Za-z0-9-]{201,260}",
            hash in "[a-z0-9]{1,8}",
            other in "[A-Za-z0-9-]{1,10}",
        ) {
            let cut = format!("{}-{hash}", &key[..KEY_CUT]);
            prop_assert!(is_project_folder(&cut, &key));
            // Cut one short (unless that spells the key itself).
            let short = format!("{}-{hash}", &key[..KEY_CUT - 1]);
            if !short.eq_ignore_ascii_case(&key) {
                prop_assert!(!is_project_folder(&short, &key));
            }
            let short_key = &key[..KEY_CUT];
            prop_assert!(!is_project_folder(&cut, short_key));
            let wrong = format!("{other}{}", &key[other.len()..]);
            if !wrong[..KEY_CUT].eq_ignore_ascii_case(&key[..KEY_CUT]) {
                let cut_wrong = format!("{}-{hash}", &wrong[..KEY_CUT]);
                prop_assert!(!is_project_folder(&cut_wrong, &key));
            }
        }
    }
}
