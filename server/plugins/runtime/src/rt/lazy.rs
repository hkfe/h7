//! Lazy loading by trigger (design spec 7.3).
//!
//! `[load] on` lists what loads a plugin: a command or key action it
//! declares, a service signal, a file at the root of a folder a thread
//! opens in (or of its repo), a folder path, a row kind a window first
//! draws, or a tool the agent first calls. `eager = true` loads it at
//! start, and so does declaring a scope that forces it (a hook scope: a
//! guard must never be missed). With no `[load] on`, its triggers are
//! [`derived`] from the commands, keys, tools, jobs and context sources it
//! declares (plugin API v3 12, 23.5, 23.3). A plugin with none of these is
//! a library, loaded when a dependent calls `Plugins:Get`.
//!
//! [`plan`] turns a manifest's `[load]` into a [`Load`]. [`Lazy`] holds
//! every plugin's state: [`Lazy::start`] names the eager ones,
//! [`Lazy::fire`] the waiting ones a [`Happening`] loads, each once, and
//! [`Lazy::cause`] keeps what loaded each one for the profiler. A load
//! ends in [`Lazy::done`] or, when init throws, [`Lazy::fail`]. While a
//! lazy plugin loads, [`Lazy::lasting`] refuses the calls in [`LASTING`]
//! (a segment only on a bar in [`LASTING_BARS`]) with `h7/lazy_lasting`:
//! they would not show until its first use.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use thiserror::Error;

use crate::error::{LAZY_LASTING, thrown};

/// The most entries of a folder's root a `file:` glob looks at.
const MAX_ENTRIES: usize = 2000;

/// Whether `file:` and `folder:` triggers ignore case: on Windows and
/// macOS, as their file systems do, so a literal name and a glob agree.
pub const FOLD_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// The calls whose effect lasts past the call (spec 7.3): a lazy plugin
/// may not make them while it loads. `UI:Segment` lasts only on a bar in
/// [`LASTING_BARS`].
pub const LASTING: &[&str] = &[
    "Theme:Register",
    "Theme:Use",
    "Theme:SetMotion",
    "UI:SetWorkingWords",
    "UI:Segment",
    "Input:Idle",
];

/// The bars whose segments last (spec 7.3: a top-bar or status
/// segment). A segment on `composer.left`, `composer.right` or `winbar`
/// does not.
pub const LASTING_BARS: &[&str] = &["top", "status"];

/// Whether `call` (`Service:Method`) is one of [`LASTING`]. `bar` is the
/// bar a `UI:Segment` goes on; other calls ignore it.
pub fn is_lasting(call: &str, bar: Option<&str>) -> bool {
    match call {
        "UI:Segment" => bar.is_some_and(|b| LASTING_BARS.contains(&b)),
        _ => LASTING.contains(&call),
    }
}

/// One `[load] on` entry, `kind:value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// `command:wt`: a `/command` the plugin declares.
    Command(String),
    /// `key:agents.threads`: an action it declares. Action ids are
    /// `<plugin>.<name>` (spec 6.7), so it matches the owner's actions only.
    Key(String),
    /// `event:Sessions.TurnEnded`: a service signal.
    Event(String),
    /// `file:Cargo.toml`: a name glob matched at the root of the folder a
    /// thread opens in, and at the root of the repo that holds it. A glob
    /// looks at the first 2000 entries only, in the order the file system
    /// lists them (unspecified), so in a larger folder it may miss a match;
    /// a name with no `*` or `?` is always found. Case follows
    /// [`FOLD_CASE`].
    File(String),
    /// `folder:**/h7*`: a path glob matched against the folder. A trailing
    /// `/` or `\` is dropped, as it is from the folder. Case follows
    /// [`FOLD_CASE`].
    Folder(String),
    /// `row:tool:agent`: a row kind a window first draws.
    Row(String),
    /// `tool:status`: one of its tools the agent first calls. Tool names
    /// are unique only within a plugin, so it matches the owner's tool only.
    Tool(String),
    /// `schedule:refresh`: one of its jobs comes due (plugin API v3 23.5).
    /// Job names are the plugin's own, so it matches the owner's job only.
    Schedule(String),
    /// `context:tickets`: one of its context sources is first searched or
    /// fetched (plugin API v3 23.3). Source names are the plugin's own, so
    /// it matches the owner's source only.
    Context(String),
}

/// Why a `[load] on` entry is not a trigger.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TriggerError {
    /// No `kind:` part.
    #[error("a trigger is kind:value, as command:wt")]
    NoKind,
    /// Nothing after the `kind:`.
    #[error("the {kind} trigger is empty")]
    Empty {
        /// The kind as written.
        kind: String,
    },
    /// `command:/wt`.
    #[error("command:{value}: name the command without its /, as command:wt")]
    CommandSlash {
        /// The command as written.
        value: String,
    },
    /// A `file:` glob below the folder's root.
    #[error("file:{value}: a file trigger is a name at the folder's root (one level)")]
    FileNotAtRoot {
        /// The glob as written.
        value: String,
    },
    /// A `folder:` glob that climbs out with `..`.
    #[error("folder:{value}: a folder glob may not hold ..")]
    FolderParent {
        /// The glob as written.
        value: String,
    },
    /// A `folder:` glob of only separators.
    #[error("folder:{value}: a folder glob needs a name or path")]
    FolderEmpty {
        /// The glob as written.
        value: String,
    },
    /// A kind H7 does not know.
    #[error(
        "{kind} is not a trigger kind: command, key, event, file, folder, row, tool, schedule or context"
    )]
    UnknownKind {
        /// The kind as written.
        kind: String,
    },
}

/// Why a manifest's `[load]` cannot be planned. It names the entry.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlanError {
    /// An entry that is not a trigger.
    #[error("[load] on {text:?}: {source}")]
    Trigger {
        /// The entry as written.
        text: String,
        /// What is wrong in it.
        source: TriggerError,
    },
    /// A `key:` trigger for an action that is not the plugin's own.
    #[error(
        "[load] on {text:?}: a key trigger names one of this plugin's actions, as key:{owner}.<name>"
    )]
    ForeignKey {
        /// The entry as written.
        text: String,
        /// The plugin that declares it.
        owner: String,
    },
}

impl Trigger {
    /// Reads `kind:value`; the error says which part is wrong.
    pub fn parse(text: &str) -> Result<Trigger, TriggerError> {
        let Some((kind, value)) = text.split_once(':') else {
            return Err(TriggerError::NoKind);
        };
        if value.is_empty() {
            return Err(TriggerError::Empty { kind: kind.into() });
        }
        let value = value.to_string();
        Ok(match kind {
            "command" => {
                if value.starts_with('/') {
                    return Err(TriggerError::CommandSlash { value });
                }
                Trigger::Command(value)
            }
            "key" => Trigger::Key(value),
            "event" => Trigger::Event(value),
            "file" => {
                if value.contains(['/', '\\', ':']) || value == ".." || value == "." {
                    return Err(TriggerError::FileNotAtRoot { value });
                }
                Trigger::File(value)
            }
            "folder" => {
                if value.split(['/', '\\']).any(|p| p == "..") {
                    return Err(TriggerError::FolderParent { value });
                }
                let trimmed = value.trim_end_matches(['/', '\\']);
                if trimmed.is_empty() {
                    return Err(TriggerError::FolderEmpty { value });
                }
                Trigger::Folder(trimmed.to_string())
            }
            "row" => Trigger::Row(value),
            "tool" => Trigger::Tool(value),
            "schedule" => Trigger::Schedule(value),
            "context" => Trigger::Context(value),
            _ => {
                return Err(TriggerError::UnknownKind { kind: kind.into() });
            }
        })
    }

    /// Whether `happening` is this trigger of plugin `owner`.
    pub fn matches(&self, owner: &str, happening: &Happening<'_>) -> bool {
        match (self, happening) {
            (Trigger::Key(a), Happening::Key(b)) => {
                a == b
                    && b.strip_prefix(owner)
                        .is_some_and(|rest| rest.starts_with('.'))
            }
            (Trigger::Command(a), Happening::Command(b))
            | (Trigger::Event(a), Happening::Event(b))
            | (Trigger::Row(a), Happening::Row(b)) => a == b,
            (Trigger::Tool(a), Happening::Tool { plugin, tool }) => owner == *plugin && a == tool,
            (Trigger::Schedule(a), Happening::Schedule { plugin, job }) => {
                owner == *plugin && a == job
            }
            (Trigger::Context(a), Happening::Context { plugin, source }) => {
                owner == *plugin && a == source
            }
            (Trigger::File(glob), Happening::Opened(folder)) => {
                at_root(folder, glob)
                    || repo_root(folder).is_some_and(|root| root != *folder && at_root(&root, glob))
            }
            (Trigger::Folder(glob), Happening::Opened(folder)) => folder_matches(glob, folder),
            _ => false,
        }
    }
}

impl fmt::Display for Trigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, value) = match self {
            Trigger::Command(v) => ("command", v),
            Trigger::Key(v) => ("key", v),
            Trigger::Event(v) => ("event", v),
            Trigger::File(v) => ("file", v),
            Trigger::Folder(v) => ("folder", v),
            Trigger::Row(v) => ("row", v),
            Trigger::Tool(v) => ("tool", v),
            Trigger::Schedule(v) => ("schedule", v),
            Trigger::Context(v) => ("context", v),
        };
        write!(f, "{kind}:{value}")
    }
}

/// Something that happened which may load waiting plugins.
#[derive(Debug, Clone, Copy)]
pub enum Happening<'a> {
    /// A `/command` ran.
    Command(&'a str),
    /// A key bound to an action was pressed.
    Key(&'a str),
    /// A service signal fired (`Sessions.TurnEnded`).
    Event(&'a str),
    /// A thread opened in this folder, or its folder changed.
    Opened(&'a Path),
    /// A window first drew a row of this kind.
    Row(&'a str),
    /// The agent called `tool` of `plugin` (its name in the manifest,
    /// not the MCP name).
    Tool { plugin: &'a str, tool: &'a str },
    /// The job `job` of `plugin` came due.
    Schedule { plugin: &'a str, job: &'a str },
    /// A client or the agent searched or fetched `source` of `plugin`.
    Context { plugin: &'a str, source: &'a str },
}

/// Why a plugin loads at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eager {
    /// `[load] eager = true`.
    Declared,
    /// A declared scope forces it (`approvals.narrow`).
    Forced {
        service: &'static str,
        scope: &'static str,
    },
}

/// When a plugin loads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    /// At start.
    Eager(Eager),
    /// On the first of these.
    Lazy(Vec<Trigger>),
    /// When a dependent calls `Plugins:Get`.
    Library,
}

/// A manifest's `[load] on` and `eager` for the plugin `owner`; `forced`
/// is the service and scope that force it eager (Task 8 finds it). A
/// `key:` trigger must name one of its own actions (`<owner>.<name>`), as
/// no other could ever fire it. The error names the entry that is wrong.
pub fn plan(
    owner: &str,
    on: &[&str],
    eager: bool,
    forced: Option<(&'static str, &'static str)>,
) -> Result<Load, PlanError> {
    let mut triggers = Vec::with_capacity(on.len());
    for text in on {
        let trigger = Trigger::parse(text).map_err(|source| PlanError::Trigger {
            text: (*text).to_string(),
            source,
        })?;
        if let Trigger::Key(action) = &trigger
            && !action
                .strip_prefix(owner)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|name| !name.is_empty())
        {
            return Err(PlanError::ForeignKey {
                text: (*text).to_string(),
                owner: owner.to_string(),
            });
        }
        triggers.push(trigger);
    }
    if let Some((service, scope)) = forced {
        return Ok(Load::Eager(Eager::Forced { service, scope }));
    }
    Ok(match (eager, triggers.is_empty()) {
        (true, _) => Load::Eager(Eager::Declared),
        (false, true) => Load::Library,
        (false, false) => Load::Lazy(triggers),
    })
}

/// The `[load] on` of a plugin that writes none (plugin API v3 12): a
/// trigger for each command, key action, tool, job and context source it
/// declares, in that order, as `plan` reads them. Commands, tools, jobs
/// and sources are named as in the manifest; actions are its own,
/// `<owner>.<action>`.
pub fn derived<'a>(
    owner: &str,
    commands: impl IntoIterator<Item = &'a str>,
    actions: impl IntoIterator<Item = &'a str>,
    tools: impl IntoIterator<Item = &'a str>,
    jobs: impl IntoIterator<Item = &'a str>,
    sources: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut on: Vec<String> = (commands.into_iter())
        .map(|c| format!("command:{c}"))
        .collect();
    on.extend(actions.into_iter().map(|a| format!("key:{owner}.{a}")));
    on.extend(tools.into_iter().map(|t| format!("tool:{t}")));
    on.extend(jobs.into_iter().map(|j| format!("schedule:{j}")));
    on.extend(sources.into_iter().map(|s| format!("context:{s}")));
    on
}

/// What loaded a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// It is eager.
    Start,
    /// The first of its triggers that happened.
    Trigger(Trigger),
    /// A dependent asked for its exports.
    Get { by: String },
}

/// As Profile shows it (spec 15.6): `start (eager)`, `command:/usage`,
/// `get by agents`. A command keeps its `/`, as its entries are named.
impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cause::Start => write!(f, "start (eager)"),
            Cause::Trigger(Trigger::Command(name)) => write!(f, "command:/{name}"),
            Cause::Trigger(trigger) => write!(f, "{trigger}"),
            Cause::Get { by } => write!(f, "get by {by}"),
        }
    }
}

#[derive(Debug)]
enum State {
    Waiting(Load),
    Loading(Cause),
    Loaded(Cause),
    Failed { cause: Cause, reason: String },
}

/// Every plugin's load state, by name.
#[derive(Debug, Default)]
pub struct Lazy {
    plugins: BTreeMap<String, State>,
}

impl Lazy {
    /// Adds (or replaces) plugin `name`, not loaded yet.
    pub fn add(&mut self, name: impl Into<String>, load: Load) {
        self.plugins.insert(name.into(), State::Waiting(load));
    }

    /// Forgets plugin `name` (it was removed or turned off): no
    /// happening loads it after.
    pub fn remove(&mut self, name: &str) {
        self.plugins.remove(name);
    }

    /// The eager plugins to load now, by name; they are loading after.
    pub fn start(&mut self) -> Vec<String> {
        self.take(|_, load| matches!(load, Load::Eager(_)).then_some(Cause::Start))
    }

    /// The waiting plugins `happening` loads, by name; they are loading
    /// after, so the same happening never loads one twice.
    pub fn fire(&mut self, happening: &Happening<'_>) -> Vec<String> {
        self.take(|name, load| match load {
            Load::Lazy(triggers) => (triggers.iter())
                .find(|t| t.matches(name, happening))
                .map(|t| Cause::Trigger(t.clone())),
            _ => None,
        })
    }

    /// `Plugins:Get(name)` from plugin `by`: true when `name` was waiting
    /// and is to load now.
    pub fn get(&mut self, name: &str, by: &str) -> bool {
        let Some(state) = self.plugins.get_mut(name) else {
            return false;
        };
        if !matches!(state, State::Waiting(_)) {
            return false;
        }
        *state = State::Loading(Cause::Get { by: by.into() });
        true
    }

    /// Plugin `name` finished loading.
    pub fn done(&mut self, name: &str) {
        if let Some(state) = self.plugins.get_mut(name)
            && let State::Loading(cause) = state
        {
            *state = State::Loaded(cause.clone());
        }
    }

    /// Plugin `name` threw as it loaded: it stays failed (no trigger or
    /// `Plugins:Get` loads it again) and [`Lazy::failure`] says why.
    pub fn fail(&mut self, name: &str, reason: impl Into<String>) {
        if let Some(state) = self.plugins.get_mut(name)
            && let State::Loading(cause) = state
        {
            let cause = cause.clone();
            *state = State::Failed {
                cause,
                reason: reason.into(),
            };
        }
    }

    /// Why plugin `name` failed to load, when it did.
    pub fn failure(&self, name: &str) -> Option<&str> {
        match self.plugins.get(name)? {
            State::Failed { reason, .. } => Some(reason),
            _ => None,
        }
    }

    /// What loaded plugin `name`, once it started loading.
    pub fn cause(&self, name: &str) -> Option<&Cause> {
        match self.plugins.get(name)? {
            State::Loading(cause) | State::Loaded(cause) | State::Failed { cause, .. } => {
                Some(cause)
            }
            State::Waiting(_) => None,
        }
    }

    /// Whether plugin `name` is loading now.
    pub fn is_loading(&self, name: &str) -> bool {
        matches!(self.plugins.get(name), Some(State::Loading(_)))
    }

    /// Whether plugin `name` has loaded.
    pub fn is_loaded(&self, name: &str) -> bool {
        matches!(self.plugins.get(name), Some(State::Loaded(_)))
    }

    /// The plugins not loading or loaded yet, by name: their manifests'
    /// commands and keys are listed as if they were there.
    pub fn waiting(&self) -> impl Iterator<Item = &str> {
        (self.plugins.iter())
            .filter(|(_, state)| matches!(state, State::Waiting(_)))
            .map(|(name, _)| name.as_str())
    }

    /// What every lasting call checks first: `h7/lazy_lasting` when
    /// plugin `name` is a lazy plugin loading now. `bar` is as in
    /// [`is_lasting`].
    pub fn lasting(&self, name: &str, call: &str, bar: Option<&str>) -> mlua::Result<()> {
        match self.plugins.get(name) {
            Some(State::Loading(cause)) if *cause != Cause::Start && is_lasting(call, bar) => {
                Err(thrown(
                    LAZY_LASTING,
                    format!(
                        "{name} is lazy, so it may not call {call} as it loads (it would not \
                         show until its first use): declare [load] eager = true in plugin.toml"
                    ),
                ))
            }
            _ => Ok(()),
        }
    }

    /// Moves each waiting plugin `pick` gives a cause to loading, and
    /// names them. `pick` gets the plugin's name and load.
    fn take(&mut self, pick: impl Fn(&str, &Load) -> Option<Cause>) -> Vec<String> {
        let mut names = Vec::new();
        for (name, state) in &mut self.plugins {
            if let State::Waiting(load) = state
                && let Some(cause) = pick(name, load)
            {
                *state = State::Loading(cause);
                names.push(name.clone());
            }
        }
        names
    }
}

/// Whether `pattern` (`*` any run but `/`, `**` any run, `?` one but
/// `/`) matches the whole of `text`, in time the pattern's length times
/// the text's. Case is ignored when [`FOLD_CASE`].
fn glob(pattern: &str, text: &str) -> bool {
    match FOLD_CASE {
        true => glob_exact(&pattern.to_lowercase(), &text.to_lowercase()),
        false => glob_exact(pattern, text),
    }
}

fn glob_exact(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Tok {
        Char(char),
        One,
        Star,
        Stars,
    }
    let mut toks = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        toks.push(match c {
            '?' => Tok::One,
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                Tok::Stars
            }
            '*' => Tok::Star,
            c => Tok::Char(c),
        });
    }
    let text: Vec<char> = text.chars().collect();
    // row[j]: the tokens so far match text[..j].
    let mut row = vec![false; text.len() + 1];
    row[0] = true;
    for tok in toks {
        let mut next = vec![false; text.len() + 1];
        for j in 0..=text.len() {
            next[j] = match tok {
                Tok::Star => row[j] || (j > 0 && next[j - 1] && text[j - 1] != '/'),
                Tok::Stars => row[j] || (j > 0 && next[j - 1]),
                Tok::One => j > 0 && row[j - 1] && text[j - 1] != '/',
                Tok::Char(c) => j > 0 && row[j - 1] && text[j - 1] == c,
            };
        }
        row = next;
    }
    row[text.len()]
}

/// `/` for `\`, so one glob fits Windows and Unix paths.
fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A `folder:` glob: with a `/` it matches the whole path, without one
/// the folder's own name.
fn folder_matches(pattern: &str, folder: &Path) -> bool {
    let pattern = pattern.replace('\\', "/");
    let path = slashes(folder);
    let path = path.trim_end_matches('/');
    match pattern.contains('/') {
        true => glob(&pattern, path),
        false => glob(&pattern, path.rsplit('/').next().unwrap_or(path)),
    }
}

/// The root of the git repo that holds `folder`: the nearest folder,
/// `folder` itself included, with a `.git` entry (a folder, or the file
/// of a worktree). `None` outside a repo.
pub fn repo_root(folder: &Path) -> Option<std::path::PathBuf> {
    (folder.ancestors())
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .map(Path::to_path_buf)
}

/// A `file:` glob: something at `root` whose name matches.
fn at_root(root: &Path, pattern: &str) -> bool {
    if !pattern.contains(['*', '?']) {
        return root.join(pattern).symlink_metadata().is_ok();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    (entries.flatten().take(MAX_ENTRIES))
        .any(|entry| entry.file_name().to_str().is_some_and(|n| glob(pattern, n)))
}

#[cfg(test)]
mod tests {
    use super::{FOLD_CASE, glob};

    #[test]
    fn globs_match_whole_text() {
        assert!(glob("*.rs", "main.rs"));
        assert!(glob("?at", "cat"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXXbYc"));
        assert!(glob("**/h7*", "/home/me/h7-ui"));
        assert!(glob("**", "a/b/c"));
        assert!(!glob("*", "a/b"));
        assert!(!glob("?", "/"));
        assert!(!glob("*.rs", "main.rsx"));
        assert!(!glob("a*b", "acd"));
    }

    #[test]
    fn globs_fold_case_where_the_file_system_does() {
        assert_eq!(glob("**/h7*", "C:/Users/me/H7"), FOLD_CASE);
        assert_eq!(glob("*.TOML", "Cargo.toml"), FOLD_CASE);
    }
}
