//! The core API: chats and sessions. The TUI and scripts use only this;
//! they never run `claude` or read Claude's files themselves.

pub mod agents;
#[cfg(test)]
mod backend_tests;
pub mod backends;
pub mod config;
pub mod gate;
mod home;
pub mod plugins_lock;
pub mod rules;
pub mod run;
mod session;
pub mod swap;
#[cfg(test)]
mod swap_tests;
pub mod testkit;

use std::io;
use std::path::{Path, PathBuf};

pub use agents::{Agent, AgentState, Change, Todo};
pub use h7_backend::{LimitState, UsageCheck, UsageLimit};
pub use h7_claude::complete;
pub use h7_claude::help_has as claude_help_has;
pub use h7_claude::json::lenient as lenient_json;
pub use h7_claude::set_line_tap as set_claude_tap;
pub use h7_claude::set_log as set_claude_log;
pub use h7_claude::{Approval, Completion, Event, Image, Question, QuestionOption};
pub use h7_claude::{ClaudeLine, Direction as ClaudeDirection};
pub use h7_history::scan as history_scan;
pub use h7_history::usage as history_usage;
pub use h7_history::{
    ChatSummary, IndexProgress, Kind, ScanBatch, ScanItem, SearchHit, SlashCommand, Source,
    UsageRow, one_line, with_cli_commands,
};
pub use home::{AllExtras, ChatExtras, Config, RuleHome, RulesFile, folder_key, write_replacing};
pub use rules::Rule;
pub use session::{Phase, Session, Snapshot, Status, Transition, Update};

use h7_history::Entry;

use crate::agents::Agents;
use crate::swap::{SWAPPABLE, SwapError, SwapTarget, SwappedThread};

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
    backend_settings: std::sync::Mutex<(toml::Table, Option<String>)>,
    /// The backend warnings last written to the server log.
    logged_backend_warnings: std::sync::Mutex<Option<Vec<String>>>,
}

/// A new thread, and why it is not on `default_backend`'s backend.
pub struct NewThread {
    pub session: Session,
    /// For the user, on the thread.
    pub notice: Option<String>,
    /// Backend warnings not yet in the server log (see
    /// [`Core::backend_warnings_to_log`]).
    pub log: Vec<String>,
}

impl Core {
    /// A core with H7's folder and Claude's folder given.
    pub fn new(h7_home: PathBuf, claude_dir: PathBuf) -> io::Result<Core> {
        let config = Config::load(&h7_home)?;
        let (settings, _) = config::get_all(&h7_home)?;
        Ok(Core {
            backend_settings: std::sync::Mutex::new((settings, None)),
            logged_backend_warnings: std::sync::Mutex::new(None),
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

    pub fn h7_home(&self) -> &Path {
        &self.h7_home
    }

    /// Claude's own folder (`~/.claude`), where its chats are.
    pub fn claude_dir(&self) -> &Path {
        &self.claude_dir
    }

    /// A `config.toml` value by its dotted key, read now.
    pub fn setting(&self, key: &str) -> Option<toml::Value> {
        home::setting(&self.h7_home, key)
    }

    /// Whether the user let `plugin` have `permission` (`[plugins.allowed]`).
    pub fn plugin_allowed(&self, plugin: &str, permission: &str) -> bool {
        home::allowed(&self.h7_home, plugin, permission)
    }

    /// Records that the user let `plugin` have `permission`, in config.toml.
    pub fn allow_plugin(&self, plugin: &str, permission: &str) -> io::Result<()> {
        home::allow(&self.h7_home, plugin, permission)
    }

    /// Whether the user trusted folder `dir`'s `.h7/scripts` (asked once
    /// per folder before they load).
    pub fn folder_trusted(&self, dir: &Path) -> bool {
        home::trusted(&self.h7_home, dir)
    }

    /// Whether the user let plugin `plugin` from folder `dir`'s
    /// `.h7/scripts` have `permission` (kept per folder in `trusted.json`;
    /// `[plugins.allowed]` never covers a folder's plugin).
    pub fn folder_plugin_allowed(&self, dir: &Path, plugin: &str, permission: &str) -> bool {
        home::folder_allowed(&self.h7_home, dir, plugin, permission)
    }

    /// Records that plugin `plugin` from folder `dir`'s `.h7/scripts` may
    /// have `permission`.
    pub fn allow_folder_plugin(
        &self,
        dir: &Path,
        plugin: &str,
        permission: &str,
    ) -> io::Result<()> {
        home::folder_allow(&self.h7_home, dir, plugin, permission)
    }

    /// Whether folder `dir` has Claude settings of its own (`.claude/`
    /// settings, `.mcp.json`) that load only once the user trusts it.
    pub fn brings_claude_config(&self, dir: &Path) -> bool {
        home::brings_claude_config(&self.claude_dir, dir)
    }

    /// Records that the user trusts folder `dir`'s `.h7/scripts`.
    pub fn trust_folder(&self, dir: &Path) -> io::Result<()> {
        home::trust(&self.h7_home, dir)
    }

    /// The `claude` executable every Claude Code session runs:
    /// `[backends.claude] program`, else the top-level `claude`, else
    /// `claude` on the PATH.
    pub fn claude_program(&self) -> PathBuf {
        self.backends().registry.claude_program().to_path_buf()
    }

    /// The top-level `claude`, else `claude` on the PATH.
    fn top_level_claude(&self) -> PathBuf {
        self.config.claude.clone().unwrap_or_else(default_claude)
    }

    /// The backends of the last valid `config.toml` and the one new
    /// threads start on, read now.
    pub fn backends(&self) -> backends::Resolved {
        backends::Backends::resolve(&self.top_level_claude(), &self.backend_settings())
    }

    /// `warnings` if they are not those last given here: each set of
    /// warnings reaches the server log once, not at every request.
    pub fn backend_warnings_to_log(&self, warnings: &[String]) -> Vec<String> {
        let mut logged = (self.logged_backend_warnings.lock()).unwrap_or_else(|e| e.into_inner());
        if logged.as_deref() == Some(warnings) {
            return Vec::new();
        }
        *logged = Some(warnings.to_vec());
        warnings.to_vec()
    }

    /// Chats, pinned first, then this folder's, newest first. A name given
    /// in H7 replaces the title.
    pub fn list_chats(&self, scope: Scope) -> Vec<ChatSummary> {
        self.chats(scope).into_iter().map(|(c, _)| c).collect()
    }

    /// [`Core::list_chats`], each with H7's extras, read once.
    pub fn chats(&self, scope: Scope) -> Vec<(ChatSummary, ChatExtras)> {
        // `here` reads only this folder's chats, not every project's.
        let listed = match &scope {
            Scope::Here(dir) => h7_history::list_folder_chats(&self.claude_dir, dir),
            Scope::All(dir) => h7_history::list_chats(&self.claude_dir, dir),
        };
        let extras = home::load_extras(&self.h7_home);
        let mut chats: Vec<_> = listed.into_iter().map(|c| named(c, &extras)).collect();
        chats.sort_by_key(|(_, e)| !e.pinned);
        chats
    }

    /// One chat, in any folder, with H7's extras; its name is its title.
    pub fn chat(&self, id: &str) -> Option<(ChatSummary, ChatExtras)> {
        let chat = h7_history::find_chat(&self.claude_dir, id)?;
        Some(named(chat, &home::load_extras(&self.h7_home)))
    }

    /// Claude's own title for a chat (its `/rename`, its generated title,
    /// a summary, else its first message), if its file exists.
    pub fn claude_title(&self, id: &str) -> Option<String> {
        h7_history::find_chat(&self.claude_dir, id).map(|c| c.title)
    }

    /// The ids of every chat Claude has stored, in any folder. Nothing is
    /// read but the folders' listings. An error if they cannot be listed.
    pub fn chat_ids(&self) -> io::Result<std::collections::HashSet<String>> {
        h7_history::chat_ids(&self.claude_dir)
    }

    /// The permission mode a session starts in: config's, else `default`.
    pub fn default_mode(&self) -> String {
        (self.config.permission_mode.clone()).unwrap_or_else(|| "default".into())
    }

    /// Last valid backend configuration, retained through incomplete edits
    /// and temporary I/O failures. No session state lock is held here.
    fn backend_settings(&self) -> toml::Table {
        let current = config::get_all(&self.h7_home);
        let mut last = self
            .backend_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match current {
            Ok((settings, _)) => *last = (settings, None),
            Err(error) => {
                last.1 = Some(format!(
                    "{error}; using the last valid backend configuration"
                ))
            }
        }
        last.0.clone()
    }

    /// Why an incomplete configuration edit is using cached settings.
    pub fn backend_config_warning(&self) -> Option<String> {
        self.backend_settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .clone()
    }

    /// A new interactive session on `backend`, or on the configured
    /// `default_backend` if `None`. Plugin-created sessions and stored
    /// Claude chats keep using `open`. An `InvalidInput` error for an
    /// explicit backend that is unknown, disabled or misconfigured.
    pub fn new_thread(&self, cwd: PathBuf, backend: Option<&str>) -> io::Result<Session> {
        Ok(self.start_thread(cwd, backend)?.session)
    }

    /// [`Core::new_thread`], with why it is on Claude Code if
    /// `default_backend` names a backend it cannot start on. A backend
    /// named here is never replaced: one that cannot start is an error.
    pub fn start_thread(&self, cwd: PathBuf, backend: Option<&str>) -> io::Result<NewThread> {
        let resolved = self.backends();
        let log = self.backend_warnings_to_log(&resolved.warnings);
        let (backend, notice) = match backend {
            None => (resolved.default, resolved.fallback),
            Some(selected) => {
                let backend = resolved.registry.get(selected).ok_or_else(|| {
                    let known = (resolved.registry.list().iter()).any(|entry| entry.id == selected);
                    let why = if known {
                        format!("Backend '{selected}' is disabled or misconfigured. Check [backends.{selected}] and set enabled = true")
                    } else {
                        format!("Unknown backend '{selected}'")
                    };
                    io::Error::new(io::ErrorKind::InvalidInput, why)
                })?;
                (backend, None)
            }
        };
        let session = if backend.id() == backends::DEFAULT {
            Session::on(
                backend,
                cwd,
                None,
                self.config.model.clone(),
                self.config.permission_mode.clone(),
                Vec::new(),
                0,
            )
            .with_effort(self.config.effort.clone())
            .with_store(self.claude_dir.clone())
            .with_trust(self.h7_home.clone(), self.claude_dir.clone())
        } else {
            let mode = self.start_mode(backend.as_ref());
            Session::on(backend, cwd, None, None, mode, Vec::new(), 0)
                .with_trust(self.h7_home.clone(), self.claude_dir.clone())
        };
        Ok(NewThread {
            session,
            notice,
            log,
        })
    }

    /// The configured `permission_mode` for a session on `backend`, which
    /// is not Claude Code's: it names a Claude mode, so only if `backend`
    /// offers it. An ACP agent names its own modes, and one it refuses
    /// ends its session before the first prompt.
    fn start_mode(&self, backend: &dyn h7_backend::Backend) -> Option<String> {
        let modes = backend.caps().modes;
        (self.config.permission_mode.clone()).filter(|mode| modes.contains(mode))
    }

    /// Restore the backend saved with a thread, regardless of the default
    /// for new threads. Disabled Codex sessions remain readable.
    pub fn restore_thread(
        &self,
        backend: &str,
        chat_id: &str,
        cwd: PathBuf,
    ) -> io::Result<Session> {
        if backend == backends::DEFAULT {
            return Ok(self.dormant(chat_id, cwd));
        }
        let registry = self.backends().registry;
        let backend = registry.configured(backend).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Unknown saved backend '{backend}'"),
            )
        })?;
        let mode = self.start_mode(backend.as_ref());
        let session = Session::on(
            backend,
            cwd,
            Some(chat_id.into()),
            None,
            mode,
            Vec::new(),
            0,
        )
        .with_trust(self.h7_home.clone(), self.claude_dir.clone());
        session.doze();
        Ok(session)
    }

    /// The agent `backend` for a thread in folder `cwd` to change to, as
    /// `config.toml` has it now, with the model and effort a new thread on
    /// it gets. An error, for the user, unless it is one of
    /// [`SWAPPABLE`], enabled, can resume a chat, and may start in the
    /// folder: an agent that reads the folder's own settings starts only in
    /// one the user trusted. It runs no program.
    pub fn swap_target(&self, backend: &str, cwd: &Path) -> Result<SwapTarget, SwapError> {
        if !SWAPPABLE.contains(&backend) {
            return Err(SwapError::NotSwappable(backend.into()));
        }
        let found = (self.backends().registry.get(backend))
            .ok_or_else(|| SwapError::Disabled(backend.into()))?;
        if !found.caps().resume {
            return Err(SwapError::CannotResume(found.name().into()));
        }
        if !found.isolates_untrusted() && !home::trusted(&self.h7_home, cwd) {
            return Err(SwapError::Untrusted(found.name().into()));
        }
        // The top-level model and effort are Claude's (see `start_thread`).
        let claude = backend == backends::DEFAULT;
        let effort = (self.config.effort.clone()).filter(|effort| {
            let catalog = found.catalog().unwrap_or_default();
            claude && catalog.all_efforts().contains(&effort.as_str())
        });
        Ok(SwapTarget {
            model: self.config.model.clone().filter(|_| claude),
            effort,
            store: claude.then(|| self.claude_dir.clone()),
            backend: found,
        })
    }

    /// Restores a thread that changed agent, asleep, on the agent it is on
    /// (configured or not enabled: sending says so), with its memory. Its
    /// history is H7's own transcript, so its agent's files are never read.
    /// The caller sets its rules, cost, model, mode and effort as for
    /// [`Core::restore_thread`], and the handoff of a pending swap with
    /// [`Session::renew_handoff`].
    pub fn restore_swapped(&self, thread: SwappedThread) -> io::Result<Session> {
        let registry = self.backends().registry;
        // Claude's settings are the config's until the caller sets the
        // thread's, as in `dormant`; but not a model or effort: a thread
        // that changed agent and has none of its own really has none.
        let (backend, mode) = if thread.backend == backends::DEFAULT {
            let mode = self.config.permission_mode.clone();
            (registry.default_backend(), mode)
        } else {
            let backend = registry.configured(&thread.backend).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Unknown saved backend '{}'", thread.backend),
                )
            })?;
            let mode = self.start_mode(backend.as_ref());
            (backend, mode)
        };
        let agents = Agents::restored(&thread.cwd, thread.agents, thread.todos, thread.since_ms);
        let session = Session::on(
            backend,
            thread.cwd,
            Some(thread.chat_id),
            None,
            mode,
            Vec::new(),
            0,
        )
        .with_trust(self.h7_home.clone(), self.claude_dir.clone())
        .with_swap(thread.memory, agents);
        session.doze();
        Ok(session)
    }

    /// What backend `id` can do, as configured (enabled or not); `None`
    /// for one this server does not know.
    pub fn backend_caps(&self, id: &str) -> Option<h7_backend::Caps> {
        let registry = self.backends().registry;
        let backend = match id {
            backends::DEFAULT => Some(registry.default_backend()),
            _ => registry.configured(id),
        };
        backend.map(|backend| backend.caps())
    }

    /// Check current configuration before starting a session's next process.
    pub fn check_backend_enabled(&self, session: &Session) -> io::Result<()> {
        let registry = self.backends().registry;
        let backend = session.backend_id();
        if registry.get(&backend).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Backend '{backend}' is disabled. Set enabled = true in [backends.{backend}]"
                ),
            ));
        }
        Ok(())
    }

    /// Opens a session. Nothing runs until its first message.
    pub fn open(&self, open: Open) -> io::Result<Session> {
        let program = self.claude_program();
        let model = self.config.model.clone();
        let mode = self.config.permission_mode.clone();
        match open {
            // Its chat is stored too once Claude writes it: read again if
            // it sleeps.
            Open::New(dir) => Ok(Session::new(program, dir, None, model, mode, Vec::new(), 0)
                .with_effort(self.config.effort.clone())
                .with_store(self.claude_dir.clone())
                .with_trust(self.h7_home.clone(), self.claude_dir.clone())),
            Open::Chat(id) => {
                let stored = load_chat(&self.claude_dir, &id)?;
                // Never another folder: `claude` would resume there, with
                // that folder's files, permissions and settings.
                let cwd = match stored.cwd {
                    Some(dir) if dir.is_dir() => dir,
                    Some(dir) => {
                        let why = format!("the folder of chat {id}, {}, is gone", dir.display());
                        return Err(io::Error::new(io::ErrorKind::NotFound, why));
                    }
                    None => {
                        let why = format!("chat {id} does not say which folder it ran in");
                        return Err(io::Error::new(io::ErrorKind::NotFound, why));
                    }
                };
                Ok(Session::new(
                    program,
                    cwd,
                    Some(id),
                    model,
                    mode,
                    stored.history,
                    stored.context,
                )
                .with_effort(self.config.effort.clone())
                .with_store(self.claude_dir.clone())
                .with_trust(self.h7_home.clone(), self.claude_dir.clone()))
            }
        }
    }

    /// A new thread that forks stored chat `chat_id`, ending at message
    /// `at` if given: its transcript is the chat's, and its first `claude`
    /// starts a new chat from it (`--fork-session`), leaving the chat as it
    /// was. Plan mode is kept; approvals turned off are not.
    pub fn fork(&self, chat_id: &str, at: Option<String>) -> io::Result<Session> {
        let session = self.open(Open::Chat(chat_id.into()))?;
        if session.status().mode == "bypassPermissions" {
            session.set_mode("default")?;
        }
        Ok(session.with_fork(at))
    }

    /// A session for stored chat `chat_id` in folder `cwd`, dormant: its
    /// transcript is read, and its `claude` started with `--resume`, only
    /// once something needs them (see [`Session::transition`]).
    pub fn dormant(&self, chat_id: &str, cwd: PathBuf) -> Session {
        let program = self.claude_program();
        let session = Session::new(
            program,
            cwd,
            Some(chat_id.into()),
            self.config.model.clone(),
            self.config.permission_mode.clone(),
            Vec::new(),
            0,
        )
        .with_effort(self.config.effort.clone())
        .with_store(self.claude_dir.clone())
        .with_trust(self.h7_home.clone(), self.claude_dir.clone());
        session.doze();
        session
    }

    /// The user's Claude commands and skills for a folder.
    pub fn commands(&self, dir: &Path) -> Vec<SlashCommand> {
        h7_history::find_commands(&self.claude_dir, dir)
    }

    /// Names a chat in H7 (Claude's files are not changed). The name is
    /// made one clean line ([`clean_name`]); an empty one removes it. The
    /// name kept.
    pub fn rename_chat(&self, id: &str, name: &str) -> io::Result<Option<String>> {
        self.rename_chat_by(id, name, None)
    }

    /// [`Core::rename_chat`], recording who named the chat (`named_by`):
    /// a plugin's name, or `None` for a plain rename, which clears it.
    pub fn rename_chat_by(
        &self,
        id: &str,
        name: &str,
        by: Option<&str>,
    ) -> io::Result<Option<String>> {
        let name = clean_name(name);
        self.update_extras(id, |e| {
            e.name = name.clone();
            e.named_by = name.as_ref().and(by).map(str::to_string);
        })?;
        Ok(name)
    }

    /// A chat Claude resumed under a new id: H7's name, who named it, and
    /// its pin follow it.
    pub fn move_chat(&self, from: &str, to: &str) -> io::Result<()> {
        home::move_extras(&self.h7_home, from, to)
    }

    /// Pins a chat to the top of the list, or unpins it.
    pub fn pin_chat(&self, id: &str, pinned: bool) -> io::Result<()> {
        self.update_extras(id, |e| e.pinned = pinned)
    }

    /// What plugin `plugin` keeps about chat `chat` (see
    /// [`Core::set_plugin_meta`]).
    pub fn plugin_meta(
        &self,
        chat: &str,
        plugin: &str,
    ) -> serde_json::Map<String, serde_json::Value> {
        let extras = home::load_extras(&self.h7_home)
            .remove(chat)
            .unwrap_or_default();
        home::plugin_meta(&extras, plugin)
    }

    /// Sets or removes one key of what plugin `plugin` keeps about chat
    /// `chat`; with `inherit`, a fork of the chat gets it too.
    pub fn set_plugin_meta(
        &self,
        chat: &str,
        plugin: &str,
        key: &str,
        value: Option<serde_json::Value>,
        inherit: bool,
    ) -> io::Result<()> {
        home::update_plugin_meta(&self.h7_home, chat, plugin, key, value, inherit)
    }

    /// A fork `to` of chat `from` gets the plugin meta marked to inherit.
    pub fn copy_inheritable(&self, from: &str, to: &str) -> io::Result<()> {
        home::copy_inheritable(&self.h7_home, from, to)
    }

    /// Keeps a "don't ask again" rule for every thread in a folder, or
    /// everywhere (`rules.json`).
    pub fn keep_rule(&self, at: RuleHome, rule: &Rule) -> io::Result<()> {
        home::add_rule(&self.h7_home, at, rule)
    }

    /// The rules kept for folders and everywhere; an error while
    /// `rules.json` cannot be read (then they allow nothing).
    pub fn kept_rules(&self) -> io::Result<RulesFile> {
        home::read_rules(&self.h7_home)
    }

    /// Why entries of `[approvals] allow` in config.toml were refused, if
    /// any were: each allows nothing.
    pub fn config_allow_errors(&self) -> Vec<String> {
        home::config_allow(&self.h7_home).1
    }

    /// H7's extras of every chat that has some, by Claude's session id.
    pub fn chat_extras(&self) -> home::AllExtras {
        home::load_extras(&self.h7_home)
    }

    fn update_extras(&self, id: &str, change: impl FnOnce(&mut ChatExtras)) -> io::Result<()> {
        home::update_extras(&self.h7_home, id, change)
    }
}

/// A name as H7 keeps it: one line (line breaks and control characters
/// become spaces, runs of spaces one), trimmed, and at most 80 characters
/// as a person sees them. `None` if nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let one: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    Some(h7_history::one_line(&one)).filter(|n| !n.is_empty())
}

/// A chat with its extras; its H7 name, if any, is its title.
fn named(mut chat: ChatSummary, extras: &home::AllExtras) -> (ChatSummary, ChatExtras) {
    let extra = extras.get(&chat.id).cloned().unwrap_or_default();
    if let Some(name) = &extra.name {
        chat.title = name.clone();
    }
    (chat, extra)
}

/// The `claude` to run when config.toml names none: `claude` on the PATH.
fn default_claude() -> PathBuf {
    claude_on_path(cfg!(windows), std::env::var_os("PATH"))
}

/// `claude`, or on Windows without a `claude.exe` on `path`, the first
/// `claude.cmd` there: Windows finds a bare program only as an `.exe`, and
/// npm installs Claude Code as `claude.cmd`. Only absolute folders count.
fn claude_on_path(windows: bool, path: Option<std::ffi::OsString>) -> PathBuf {
    let bare = PathBuf::from("claude");
    let Some(path) = path.filter(|_| windows) else {
        return bare;
    };
    let folders: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .collect();
    if folders.iter().any(|d| d.join("claude.exe").is_file()) {
        return bare;
    }
    (folders.into_iter())
        .map(|d| d.join("claude.cmd"))
        .find(|c| c.is_file())
        .unwrap_or(bare)
}

/// `$var` if set and not empty, otherwise `~/<default>`.
fn env_dir(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(default))
}

/// What a stored chat holds for a session.
pub(crate) struct Stored {
    /// Its events, each with the time of its line, if it has one.
    pub history: Vec<(Option<u64>, Event)>,
    /// Its folder, if the chat says (it may be gone since).
    pub cwd: Option<PathBuf>,
    pub context: u64,
}

/// Reads stored chat `id` from Claude's folder.
pub(crate) fn load_chat(claude_dir: &Path, id: &str) -> io::Result<Stored> {
    let chat = h7_history::find_chat(claude_dir, id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no chat {id}")))?;
    let history = h7_history::load_timed_transcript(&chat.path)?
        .into_iter()
        .map(|(at, entry)| (at, entry_event(entry)))
        .collect();
    Ok(Stored {
        history,
        cwd: chat.cwd,
        context: h7_history::last_context(&chat.path).unwrap_or(0),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_npm_install_of_claude_is_found_as_claude_cmd_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let (npm, other) = (dir.path().join("npm"), dir.path().join("other"));
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(npm.join("claude.cmd"), "").unwrap();
        let path = std::env::join_paths([&other, &npm]).ok();
        assert_eq!(claude_on_path(true, path.clone()), npm.join("claude.cmd"));
        // Elsewhere, `claude` as it is.
        assert_eq!(claude_on_path(false, path), PathBuf::from("claude"));
        // A claude.exe anywhere on the PATH is what Windows would run.
        std::fs::write(other.join("claude.exe"), "").unwrap();
        let path = std::env::join_paths([&npm, &other]).ok();
        assert_eq!(claude_on_path(true, path), PathBuf::from("claude"));
        assert_eq!(claude_on_path(true, None), PathBuf::from("claude"));
    }
}
