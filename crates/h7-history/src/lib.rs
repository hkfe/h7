//! Reads Claude Code's own files under `~/.claude`: the chats it keeps, a
//! chat's transcript, and the user's slash commands and skills.
//!
//! Read only: nothing here writes to Claude's folder.

mod chats;
mod commands;
mod transcript;

use std::path::Path;

pub use chats::{ChatSummary, chat_ids, find_chat, list_chats, list_folder_chats, one_line};
pub use commands::{Kind, SlashCommand, Source, find_commands, with_cli_commands};
pub use transcript::{Entry, last_context, load_transcript};

/// The folder name Claude Code uses for a project: the folder's path with
/// every character that is not ASCII alphanumeric replaced by `-`.
pub fn project_key(dir: &Path) -> String {
    dir.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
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
}
