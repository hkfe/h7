//! The core API: chats and sessions. The TUI and scripts use only this;
//! they never run `claude` or read Claude's files themselves.

mod home;
mod session;

use std::io;
use std::path::{Path, PathBuf};

pub use h7_claude::{Approval, Event, Question, QuestionOption};
pub use h7_history::{ChatSummary, Kind, SlashCommand, Source, with_cli_commands};
pub use home::{AllExtras, ChatExtras, Config};
pub use session::{Session, Status};

use h7_history::Entry;

/// Which chats to list.
#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    /// Only the chats of this folder.
    Here(PathBuf),
    /// All chats, those of this folder first.
    All(PathBuf),
}

/// What to open.
#[derive(Debug, Clone, PartialEq)]
pub enum Open {
    /// A new chat in this folder.
    New(PathBuf),
    /// An existing chat, by Claude's session id.
    Chat(String),
}

pub struct Core {
    h7_home: PathBuf,
    claude_dir: PathBuf,
    config: Config,
}

impl Core {
    /// A core with H7's folder and Claude's folder given.
    pub fn new(h7_home: PathBuf, claude_dir: PathBuf) -> io::Result<Core> {
        let config = Config::load(&h7_home)?;
        Ok(Core {
            h7_home,
            claude_dir,
            config,
        })
    }

    /// H7's folder from `$H7_HOME` (default `~/.h7`), Claude's from
    /// `$CLAUDE_CONFIG_DIR` (default `~/.claude`).
    pub fn from_env() -> io::Result<Core> {
        Core::with_home(env_dir("H7_HOME", ".h7"))
    }

    /// A core with H7's folder given and Claude's from `$CLAUDE_CONFIG_DIR`
    /// (default `~/.claude`).
    pub fn with_home(h7_home: PathBuf) -> io::Result<Core> {
        Core::new(h7_home, env_dir("CLAUDE_CONFIG_DIR", ".claude"))
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn h7_home(&self) -> &Path {
        &self.h7_home
    }

    /// Chats, pinned first, then this folder's, newest first. A name given
    /// in H7 replaces the title.
    pub fn list_chats(&self, scope: Scope) -> Vec<ChatSummary> {
        let (dir, only_here) = match &scope {
            Scope::Here(dir) => (dir, true),
            Scope::All(dir) => (dir, false),
        };
        let extras = home::load_extras(&self.h7_home);
        let mut chats: Vec<_> = h7_history::list_chats(&self.claude_dir, dir)
            .into_iter()
            .filter(|c| c.here || !only_here)
            .collect();
        for chat in &mut chats {
            if let Some(name) = extras.get(&chat.id).and_then(|e| e.name.clone()) {
                chat.title = name;
            }
        }
        let pinned = |c: &ChatSummary| extras.get(&c.id).is_some_and(|e| e.pinned);
        chats.sort_by_key(|c| !pinned(c));
        chats
    }

    /// The newest chat of this folder (`h7 --continue`).
    pub fn newest_chat_in(&self, dir: &Path) -> Option<ChatSummary> {
        h7_history::list_chats(&self.claude_dir, dir)
            .into_iter()
            .find(|c| c.here)
    }

    /// Opens a session. Nothing runs until its first message.
    pub fn open(&self, open: Open) -> io::Result<Session> {
        let program = self
            .config
            .claude
            .clone()
            .unwrap_or_else(|| "claude".into());
        let model = self.config.model.clone();
        let mode = self.config.permission_mode.clone();
        match open {
            Open::New(dir) => Ok(Session::new(program, dir, None, model, mode, Vec::new())),
            Open::Chat(id) => {
                let chat = h7_history::find_chat(&self.claude_dir, &id).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("no chat {id}"))
                })?;
                let history = h7_history::load_transcript(&chat.path)?
                    .into_iter()
                    .map(entry_event)
                    .collect();
                let cwd = chat
                    .cwd
                    .filter(|dir| dir.is_dir())
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_default();
                Ok(Session::new(program, cwd, Some(id), model, mode, history))
            }
        }
    }

    /// The user's Claude commands and skills for a folder.
    pub fn commands(&self, dir: &Path) -> Vec<SlashCommand> {
        h7_history::find_commands(&self.claude_dir, dir)
    }

    /// Names a chat in H7 (Claude's files are not changed).
    pub fn rename_chat(&self, id: &str, name: &str) -> io::Result<()> {
        self.update_extras(id, |e| {
            e.name = Some(name.into()).filter(|n: &String| !n.is_empty())
        })
    }

    /// Pins a chat to the top of the list, or unpins it.
    pub fn pin_chat(&self, id: &str, pinned: bool) -> io::Result<()> {
        self.update_extras(id, |e| e.pinned = pinned)
    }

    /// H7's extras of every chat that has some, by Claude's session id.
    pub fn chat_extras(&self) -> home::AllExtras {
        home::load_extras(&self.h7_home)
    }

    fn update_extras(&self, id: &str, change: impl FnOnce(&mut ChatExtras)) -> io::Result<()> {
        let mut extras = home::load_extras(&self.h7_home);
        change(extras.entry(id.to_string()).or_default());
        home::save_extras(&self.h7_home, &extras)
    }
}

/// `$var` if set and not empty, otherwise `~/<default>`.
fn env_dir(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(default))
}

/// A stored transcript entry as the event a live session would have sent.
fn entry_event(entry: Entry) -> Event {
    match entry {
        Entry::User(text) => Event::UserMessage { text },
        Entry::Text(text) => Event::Text { text },
        Entry::ToolCall { id, name, input } => Event::ToolCall { id, name, input },
        Entry::ToolResult {
            id,
            output,
            is_error,
        } => Event::ToolResult {
            id,
            output,
            is_error,
        },
        Entry::Compacted => Event::Compacted {
            pre_tokens: 0,
            post_tokens: 0,
        },
    }
}
