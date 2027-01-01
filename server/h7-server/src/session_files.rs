//! The session file trial (routes spec 7.8, task R13). With the
//! config-only setting `claude_session_file = true` at the top of
//! `config.toml`, a full seed to Claude goes as a new Claude Code chat
//! file, which the CLI resumes. Off by default; any error sends the text
//! seed. No picker or settings screen shows it (routes spec 12, T16).

use std::collections::BTreeMap;
use std::path::Path;

use h7_backend_claude::seedfile::{self, Item, Transcript};
use h7_threads::seed::Route;
use h7_threads::seed::file::{self, SessionFileError, SessionFiles};

/// The setting's id, a top-level key of `config.toml`.
pub const SETTING: &str = "claude_session_file";

/// The backend whose chats the trial writes.
pub const BACKEND: &str = "claude";

/// Whether `<home>/config.toml` turns the trial on. A missing file, or
/// one that does not parse, leaves it off.
pub fn enabled(home: &Path) -> bool {
    std::fs::read_to_string(h7_config::config_path(home)).is_ok_and(|text| enabled_in(&text))
}

/// Whether `config.toml` text sets `claude_session_file = true`.
pub fn enabled_in(text: &str) -> bool {
    text.parse::<toml::Table>()
        .is_ok_and(|t| t.get(SETTING).and_then(toml::Value::as_bool) == Some(true))
}

/// Writes Claude Code chat files in the default login's folder. A route
/// with an account is refused until the account's config dir is passed
/// through (routes spec 7.8): its CLI would not find the file.
pub struct ClaudeFiles;

/// The default login's config dir.
fn config() -> Result<std::path::PathBuf, SessionFileError> {
    seedfile::config_dir(&BTreeMap::new()).ok_or(SessionFileError::NotTaken {
        why: "there is no home folder",
    })
}

impl SessionFiles for ClaudeFiles {
    fn takes(&self, backend: &str) -> bool {
        backend == BACKEND
    }

    fn write(
        &self,
        route: &Route,
        cwd: &Path,
        items: &[file::Item],
    ) -> Result<String, SessionFileError> {
        if route.account.as_deref().is_some_and(|a| !a.is_empty()) {
            return Err(SessionFileError::NotTaken {
                why: "a route with an account",
            });
        }
        let config = config()?;
        let items: Vec<Item> = items.iter().map(item).collect();
        let model = (route.model.as_deref())
            .filter(|m| !m.is_empty())
            .unwrap_or(BACKEND);
        let t = Transcript {
            cwd,
            model,
            items: &items,
        };
        seedfile::write_session(&config, &t).map_err(SessionFileError::failed)
    }

    fn discard(&self, cwd: &Path, id: &str) {
        let removed = config()
            .and_then(|c| seedfile::remove_session(&c, cwd, id).map_err(SessionFileError::failed));
        if let Err(why) = removed {
            tracing::warn!("the unused session file {id} was not removed: {why}");
        }
    }
}

fn item(i: &file::Item) -> Item {
    match i {
        file::Item::User(text) => Item::User(text.clone()),
        file::Item::Text(text) => Item::Text(text.clone()),
        file::Item::ToolUse {
            id,
            name,
            input_json,
        } => Item::ToolUse {
            id: id.clone(),
            name: name.clone(),
            input: serde_json::from_str(input_json).unwrap_or_default(),
        },
        file::Item::ToolResult {
            id,
            output,
            is_error,
        } => Item::ToolResult {
            id: id.clone(),
            output: output.clone(),
            is_error: *is_error,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_true_turns_it_on() {
        assert!(enabled_in("claude_session_file = true\n"));
        for text in [
            "",
            "claude_session_file = false\n",
            "claude_session_file = \"true\"\n",
            "[backends.claude]\nclaude_session_file = true\n",
            "not toml = =",
        ] {
            assert!(!enabled_in(text), "{text:?}");
        }
    }

    #[test]
    fn a_route_with_an_account_is_refused() {
        let route = Route {
            backend: BACKEND.into(),
            model: None,
            account: Some("work".into()),
        };
        let items = [file::Item::User("one".into())];
        let got = ClaudeFiles.write(&route, Path::new("/w"), &items);
        assert!(got.is_err(), "{got:?}");
    }

    #[test]
    fn only_claude_is_taken() {
        assert!(ClaudeFiles.takes("claude"));
        assert!(!ClaudeFiles.takes("codex"));
    }
}
