//! The traits every agent CLI implements: a [`Backend`] starts
//! [`Driver`]s, one per running chat.

use std::any::Any;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::Value;

use crate::{Approval, Caps, Catalog, Event, Image, Limits};

/// How to start a chat's CLI. The backend knows its own program.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Launch {
    /// The chat's folder.
    pub cwd: PathBuf,
    /// The backend's own id of a chat to continue.
    pub resume: Option<String>,
    pub model: Option<String>,
    /// The mode to start in: an H7 mode or one of the CLI's own.
    pub mode: Option<String>,
    pub effort: Option<String>,
    /// How full the resumed chat's context was.
    pub context_tokens: u64,
    /// Whether the folder's own agent settings load: false for a folder
    /// the user has not trusted. False in `Launch::default()`, the safe
    /// side (Claude's own `Launch::new` starts from true).
    pub project_settings: bool,
    /// Continue `resume` as a new chat with an id of its own.
    pub fork: bool,
    /// With `fork`: the message the fork ends at, when the CLI can.
    pub fork_at: Option<String>,
    /// Register the CLI's hooks, for a backend that has them
    /// (`[hooks] enabled` in config.toml). Off by default.
    pub hooks: bool,
    /// Changes to the server's environment for the CLI: a value sets a
    /// variable, `None` removes it (the thread's environment, see
    /// `h7_core::env`).
    pub env: BTreeMap<String, Option<String>>,
    /// The program to run, found by [`Backend::program_for`] before the
    /// spawn; `None`: the backend finds it at the spawn.
    pub program: Option<PathBuf>,
    /// H7's own MCP server for this chat (its tools, spec §10), when the
    /// thread has any. `None` by default.
    pub mcp: Option<McpServer>,
}

/// H7's MCP server, as a CLI starts it: `h7-server mcp --thread <id>`
/// with the launch's token and the server's address in its environment.
/// Its `Debug` shows the names in `env`, never their values.
#[derive(Clone, PartialEq, Default)]
pub struct McpServer {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// The same server as a Claude `--mcp-config` file, written for this
    /// launch only. Backends that take servers another way ignore it.
    pub config_file: Option<PathBuf>,
}

impl std::fmt::Debug for McpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServer")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("config_file", &self.config_file)
            .finish()
    }
}

/// Whether a backend's CLI is there and usable. Finding out never opens
/// a window or a browser and never logs in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Probe {
    pub available: bool,
    pub version: Option<String>,
    /// `None` when the CLI cannot say without logging in.
    pub logged_in: Option<bool>,
    /// Why it is not usable, for the user.
    pub why: Option<String>,
}

/// An agent CLI H7 can run threads on. `Any`, so a test can see the
/// driver a factory built.
pub trait Backend: Any + Send + Sync {
    /// Its id in config and on the wire: `claude`, `codex`, `gemini`, ...
    fn id(&self) -> &str;
    /// Its name for people.
    fn name(&self) -> &str;
    /// What it can do, before a session says more.
    fn caps(&self) -> Caps;
    fn probe(&self) -> Probe;
    fn catalog(&self) -> io::Result<Catalog>;
    /// Starts its CLI for one chat. Its events arrive on the receiver and
    /// end with [`Event::Ended`] when the process exits.
    fn spawn(&self, launch: &Launch) -> io::Result<(Box<dyn Driver>, Receiver<Event>)>;
    /// The program `launch` runs, when finding it reads the disk (a bare
    /// name looked up on the launch's PATH). A session asks it off its
    /// lock, so a drive that does not answer never holds the session, and
    /// puts the answer in [`Launch::program`]. `None`: nothing to find.
    fn program_for(&self, _launch: &Launch) -> io::Result<Option<PathBuf>> {
        Ok(None)
    }
    /// Whether it can start in a folder the user has not trusted without
    /// reading that folder's own agent config. False until a backend
    /// proves it, so untrusted folders are refused.
    fn isolates_untrusted(&self) -> bool {
        false
    }
    /// Whether a CLI launched in mode `launched` takes mode `mode` only at
    /// launch: a running one restarts with it at the next message.
    fn mode_at_launch(&self, _launched: Option<&str>, _mode: &str) -> bool {
        false
    }
    /// Asks how much of the plan is used, without a chat; `None` if this
    /// CLI cannot be asked. It may start a process and it waits for the
    /// answer, for about `timeout` at most: never call it where a wait
    /// would hold up others.
    fn check_usage(&self, _timeout: Duration) -> io::Result<Option<Limits>> {
        Ok(None)
    }
    /// A short label for model `model` (an id or alias), for status lines:
    /// its catalog name, else the id without a `[...]` suffix.
    fn model_label(&self, model: &str) -> String {
        let listed = (self.catalog().ok())
            .and_then(|c| c.models.into_iter().find(|m| m.id == model))
            .map(|m| m.name)
            .filter(|name| !name.trim().is_empty());
        listed.unwrap_or_else(|| without_suffix(model).to_string())
    }
}

/// `model` without a trailing `[...]` (`opus[1m]` -> `opus`).
pub fn without_suffix(model: &str) -> &str {
    match model.strip_suffix(']').and_then(|m| m.rfind('[')) {
        Some(at) => &model[..at],
        None => model,
    }
}

/// A new random UUID (v4), as [`Driver::steer`] takes them.
pub fn message_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    // Each `RandomState` has keys of its own, from the system's randomness.
    let half = |n: u8| u128::from(RandomState::new().hash_one(n));
    let bits = (half(0) << 64) | half(1);
    let bits = (bits & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{bits:032x}");
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    parts.join("-")
}

/// One running CLI. Nothing here waits for the CLI: writes are queued.
/// Dropping a driver stops its process on a thread of its own.
pub trait Driver: Send {
    /// Sends a user message, with images if the CLI takes them.
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()>;
    /// Answers approval `request_id`; `input` is what the CLI asked about.
    /// If it allows and `then_mode` is set, the chat then switches to that
    /// mode (how H7 leaves plan mode when the user approves a plan).
    fn approve(
        &mut self,
        request_id: &str,
        input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()>;
    /// Answers question `request_id` with a label per question text.
    fn answer(
        &mut self,
        request_id: &str,
        input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()>;
    fn interrupt(&mut self) -> io::Result<()>;
    /// Whether this running CLI takes a message for its running turn now
    /// ([`Driver::steer`]). Asked of each launch: an updated CLI next to an
    /// old one answers for itself.
    fn steers(&self) -> bool {
        false
    }
    /// Gives the running turn a user message: the agent takes it at its
    /// next step, or right after the turn if no step follows. `id` is a
    /// UUID of the caller's. Every message this took is answered with one
    /// [`Event::Steered`], unless the CLI ends first.
    fn steer(&mut self, _id: &str, _text: &str, _images: &[Image]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn set_model(&mut self, model: &str) -> io::Result<()>;
    fn set_mode(&mut self, mode: &str) -> io::Result<()>;
    /// How long a write may wait for the CLI to read it before the CLI is
    /// taken as stuck and stopped.
    fn set_stall_timeout(&mut self, stall: Duration);
    /// Closes its input and waits a moment for it to exit, then stops it.
    fn stop(self: Box<Self>);
    /// Closes its input and waits up to `grace` for it to exit, then stops
    /// it. True if it had to be killed.
    fn stop_within(self: Box<Self>, grace: Duration) -> bool;
    /// The user message sent last, as its write to the CLI's input goes
    /// (see [`Written`]). None if the driver writes it as it sends it.
    fn last_sent(&self) -> Option<Arc<dyn Written>> {
        None
    }
}

/// Whether a user message a driver took (see [`Driver::send`]) is written
/// to its CLI's input yet: a driver queues writes, and a message still in
/// the queue never reached the CLI.
pub trait Written: Send + Sync {
    /// It is written.
    fn done(&self) -> bool;
    /// Its write began, so the CLI may have read it (all of it, or some):
    /// until then it surely never had it.
    fn begun(&self) -> bool {
        self.done()
    }
    /// Waits up to `timeout` for it to be written: true if it is, false
    /// if the time ran out or the input stopped first.
    fn wait(&self, timeout: Duration) -> bool;
}
