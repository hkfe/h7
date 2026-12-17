//! The threads the server holds, kept in `<home>/threads.json` so the
//! next server holds them again: after `h7 stop`, a crash or an upgrade,
//! every thread that had a chat is listed again, dormant, and resumes
//! where it was once used.
//!
//! Only what Claude does not keep is written: each chat's id and folder,
//! its first message (its title until the chat is read), model, mode,
//! effort, "don't ask again" rules, and whether a plugin started it in the
//! background. The chat itself is in Claude's files; a dormant thread
//! reads it when a window opens it or a message comes, and its `claude`
//! starts with `--resume`. Only a thread closed with `session.close` is
//! forgotten (or one dropped before it ever had a chat).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use h7_core::Rule;
use h7_protocol::Background;
use serde::{Deserialize, Serialize};

/// The file, in the H7 home.
pub const FILE: &str = "threads.json";

/// One thread to hold again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// Claude's id for the chat.
    pub chat_id: String,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A plugin started it in the background: who and what (what it did
    /// last is not kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Its first message, the title until its chat is read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its "don't ask again" rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    threads: Vec<Kept>,
}

/// The threads kept in `home`; none if the file is missing or unreadable.
pub fn read(home: &Path) -> Vec<Kept> {
    let Ok(text) = fs::read_to_string(home.join(FILE)) else {
        return Vec::new();
    };
    serde_json::from_str::<File>(&text)
        .map(|file| file.threads)
        .unwrap_or_default()
}

/// Writes `threads` as the ones to hold again: whole, through a temporary
/// file, so a crash midway leaves the last list.
pub fn write(home: &Path, threads: &[Kept]) -> io::Result<()> {
    let file = File {
        threads: threads.to_vec(),
    };
    let text = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
    let path = home.join(FILE);
    let temp = home.join(format!("{FILE}.tmp"));
    fs::write(&temp, text)?;
    fs::rename(&temp, &path)
}

/// What of a background thread is kept: who started it and what it is.
pub fn background(background: &Background) -> Background {
    Background {
        by: background.by.clone(),
        name: background.name.clone(),
        started_at: background.started_at,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn threads_written_are_read_back() {
        let home = tempfile::tempdir().unwrap();
        assert!(read(home.path()).is_empty());
        let threads = vec![
            Kept {
                chat_id: "c1".into(),
                cwd: PathBuf::from("/work"),
                model: Some("haiku".into()),
                mode: Some("plan".into()),
                effort: Some("high".into()),
                background: None,
                title: Some("fix the build".into()),
                rules: vec![
                    Rule::Tool("Edit".into()),
                    Rule::Command {
                        tool: "Bash".into(),
                        words: vec!["cargo".into(), "test".into()],
                    },
                ],
            },
            Kept {
                chat_id: "c2".into(),
                cwd: PathBuf::from("/other"),
                model: None,
                mode: None,
                effort: None,
                background: Some(Background {
                    by: "dispatch".into(),
                    name: "dispatch #7".into(),
                    started_at: 5,
                    ..Default::default()
                }),
                title: None,
                rules: Vec::new(),
            },
        ];
        write(home.path(), &threads).unwrap();
        assert_eq!(read(home.path()), threads);
        write(home.path(), &[]).unwrap();
        assert!(read(home.path()).is_empty());
    }

    #[test]
    fn a_broken_file_holds_nothing() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(FILE), "{not json").unwrap();
        assert!(read(home.path()).is_empty());
    }

    #[test]
    fn what_a_background_thread_did_last_is_not_kept() {
        let kept = background(&Background {
            by: "p".into(),
            name: "n".into(),
            started_at: 1,
            action: Some("Bash ls".into()),
            tools: 3,
            ended: true,
        });
        assert_eq!(kept.action, None);
        assert_eq!(kept.tools, 0);
        assert!(!kept.ended);
        assert_eq!((kept.by.as_str(), kept.name.as_str()), ("p", "n"));
    }
}
