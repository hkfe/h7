//! The user's Luau scripts. They see the core API and the plugin UI pieces:
//!
//! ```lua
//! h7.command("hello", "Say hello", function(args, ctx)
//!   ctx.session:send("Say hello to " .. args)
//! end)
//! h7.on("turn_ended", function(event, ctx)
//!   ctx.status(string.format("$%.2f", event.cost_usd))
//! end)
//! ```
//!
//! `h7` also has `theme(name, colors)`, `key(key, description, fn(ctx),
//! opts?)`, `motion(spec)`, `working_words(words, {every_ms?, style?}?)`,
//! `config(key)`, `sessions()`, `clients()`, `fs` (`read`, `parent`, `join`),
//! `store` (`get`, `set`, `delete`, `keys`, `usage`, `flush`) and
//! `require(name)`. `ctx` has `session` (nil without one), `client` (the
//! caller, if known), `size` (`{columns, rows}` when a key sent it),
//! `notify(text, level?)`, `status(text_or_spans, style?, {slot?}?)`,
//! `pick(title, options, fn(index))`, `panel(key, title, lines)`,
//! `screen(key, lines, opts?)`, `popup(key, box, on_key?)`, `close(key)`,
//! `label(target, text)` and `action(name, arg?)`. What scripts show comes
//! out of [`Scripts::take_output`] as protocol UI pieces; the theme,
//! motion, working words and keys out of [`Scripts::lasting`].
//!
//! A folder holds loose scripts (`hello.luau`) and plugin folders
//! (`motion/init.luau`, plus any other files). A plugin folder's other
//! `*.luau` files are its modules: `h7.require("motion/easings")` loads
//! `motion/easings.luau`. In a later folder a plugin of the same name
//! replaces an earlier one; in one folder a loose script replaces a plugin
//! folder of the same name.
//!
//! Bundled scripts, given in [`Setup::bundled`], load like the user's. A
//! user script or plugin of the same name replaces one, and
//! `plugins.disabled` in `config.toml` turns any plugin off by name.
//!
//! A script is also a module: what its chunk returns is what
//! `h7.require(name)` gives another script (`local motion =
//! h7.require("motion")`). A script that needs another loads after it,
//! whatever their file names; a missing, turned-off or broken dependency
//! is an `error` notice for the script that needs it, and a cycle too.
//!
//! Scripts are the user's own code. An error in one is reported and never
//! stops H7. Each plugin still runs on its own: it has its own globals and
//! its own `h7`, the standard libraries, other plugins' modules and event
//! tables are read-only, and its permissions work only from its own
//! handlers, commands, keys and callbacks (see [`PluginId`]).

mod api;
pub mod api_version;
mod budget;
pub mod bus;
mod consent;
mod env;
pub mod error;
mod exports;
pub mod harness;
pub mod health;
mod http;
pub mod json;
pub mod keymap;
mod lazy;
mod manage;
// One file for both runtimes, as `stdlib` below.
#[path = "../../h7-api/src/meter.rs"]
mod meter;
mod problems;
pub mod scrub;
pub mod secret;
mod settings;
mod settings_form;
pub mod stats;
mod store;
// One file for both runtimes: h7-api's VMs build theirs from it too.
#[path = "../../h7-api/src/stdlib.rs"]
mod stdlib;
mod task;
mod testkit;
mod ui;

pub use api_version::API_VERSION;
pub use budget::{Budgets, FAULT_LIMIT, FAULT_WINDOW, FaultBook, TIMEOUT_LIMIT};
pub use bus::BusEvent;
pub use consent::{Consent, Settled};
pub use health::Check;
pub use http::{HttpHeader, HttpRequest, HttpResponse, NetAccess, StartFetch};
pub use problems::{Problem, SHOWN as PROBLEMS_SHOWN};
pub use scrub::{ScrubError, Scrubber};
pub use settings_form::{FormAnswer, change_for, form_key, old_names};
pub use stats::{PluginStats, StatsBook, Times};
pub use store::{StoreBook, StoreWrite, data_dir};
pub use task::{MAX_PARKED, MAX_TASKS, WALL};
pub use testkit::TestResult;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use budget::{Gate, Stamps, Trip, Verdict};
use h7_core::gate::{GateRequest, Narrow, OfferChoice, RuleScope, Verdicts};
use h7_core::{Completion, Core, Session};
pub use h7_protocol::{FieldKind, FormField, FormOp, KeyBinding, Level, SessionInfo, UiPiece};
use mlua::thread::ThreadStatus;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value};
use serde::Serialize;

/// Luau definitions for the plugin API, installed in `<home>/types` at server start.
pub const TYPES: &str = include_str!("../types/h7.d.luau");

/// Where a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, serde::Deserialize)]
pub enum Origin {
    /// H7's own: the built-in script and the bundled ones.
    Builtin,
    /// The user's: `<home>/scripts` (and any other [`Setup::dirs`]).
    Home,
    /// A trusted project folder's `.h7/scripts`; the folder, as
    /// `h7_core::folder_key` writes it.
    Folder(PathBuf),
    /// A plugin folder an author works on (`[plugins] dev`), anywhere on
    /// disk: the folder. Unverified: it is never trusted by its name, and
    /// never holds `manage`.
    Dev(PathBuf),
}

/// Which plugin a call comes from. Each plugin's `h7`, `ctx` and session
/// handles carry the plugin they were made for, so another plugin that
/// gets hold of them cannot act as it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, serde::Deserialize)]
pub struct PluginId {
    /// `dispatch` for `dispatch/init.luau` and `dispatch.luau`.
    pub name: String,
    pub origin: Origin,
}

impl PluginId {
    /// How the user is told about it: `dispatch`, or `dispatch (from
    /// C:\repo\.h7\scripts)`.
    pub fn label(&self) -> String {
        match &self.origin {
            Origin::Folder(folder) => format!(
                "{} (from {})",
                self.name,
                folder.join(".h7").join("scripts").display()
            ),
            Origin::Dev(dir) => format!("{} (dev, from {})", self.name, dir.display()),
            _ => self.name.clone(),
        }
    }

    /// Who it is, in one string: `builtin:status`, `home:dispatch`,
    /// `folder:<folder>:dispatch`.
    pub fn key(&self) -> String {
        match &self.origin {
            Origin::Builtin => format!("builtin:{}", self.name),
            Origin::Home => format!("home:{}", self.name),
            Origin::Folder(folder) => format!("folder:{}:{}", folder.display(), self.name),
            Origin::Dev(dir) => format!("dev:{}:{}", dir.display(), self.name),
        }
    }
}

/// A loaded plugin: who it is, and its globals.
struct Plugin {
    id: Rc<PluginId>,
    env: Table,
}

/// A UI piece a script wants shown. `ui_id`s are unique in the process.
#[derive(Debug, Clone, PartialEq)]
pub struct Ui {
    pub ui_id: String,
    pub piece: UiPiece,
    /// The script that showed it (its file, e.g. `status.luau` or
    /// `agents/init.luau`); empty for H7's own.
    pub script: String,
}

/// A `/` command a script added.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptCommand {
    pub name: String,
    pub description: String,
    /// The file that added it, e.g. `hello.luau`.
    pub script: String,
    /// It comes from the embedded built-in script, not the user's.
    pub builtin: bool,
}

/// What to load.
#[derive(Default)]
pub struct Setup {
    /// Folders of `*.luau` files and plugin folders (`<name>/init.luau`),
    /// earliest first: a later one's plugin replaces an earlier one's of
    /// the same name. Missing folders are fine.
    pub dirs: Vec<PathBuf>,
    /// Plugin folders (`<dir>/src/init.luau`, spec 13.1, or today's
    /// `<dir>/init.luau`) an author works on, anywhere on disk (`[plugins]
    /// dev`, `h7 plugin dev`). They load after `dirs`, as the user's: each
    /// replaces the plugin of its folder's name, with all its modules. A
    /// folder with neither is left out.
    pub dev: Vec<PathBuf>,
    /// Install `h7test` for [`Scripts::run_spec`]. Off in the server.
    pub testkit: bool,
    /// A trusted project folder: its `.h7/scripts` load after `dirs`, as
    /// plugins from that folder ([`Origin::Folder`]).
    pub folder: Option<PathBuf>,
    /// Only `folder`'s plugins run here. `dirs`' plugins are libraries: one
    /// loads only when a folder plugin requires it, what it registers
    /// (handlers, commands, keys, a theme) is not kept, and it acts as the
    /// plugin that required it, so it brings no permissions.
    pub folder_only: bool,
    /// An embedded script loaded first, as `builtin.luau`; its commands are
    /// H7's own and go before the user's.
    pub builtin: Option<&'static str>,
    /// H7's bundled scripts: file name and code, loaded after the built-in
    /// one and before the user's.
    pub bundled: Vec<(&'static str, &'static str)>,
    /// Modules `h7.require` gives in place of a plugin this runtime does
    /// not run, by plugin name and code: h7-server's bridges for plugins
    /// the v2 runtime runs (v1's `motion` for `h7.require("motion")` once
    /// motion is schema 3). One loads only when required, and a plugin of
    /// that name v1 does run wins.
    pub bridges: Vec<(&'static str, &'static str)>,
    /// The manifests of `bundled` plugins, by plugin name (`motion`), as
    /// `h7_manifest::parse_dir` reads them: a bundled plugin with one gets
    /// its settings as a plugin folder's does. Tests use it; H7 itself
    /// loads its defaults from the plugin folder.
    pub manifests: Vec<(String, h7_manifest::Manifest)>,
    /// Plugins not to load, bundled or the user's, by name with or without
    /// `.luau`.
    pub disabled: Vec<String>,
    /// Whether the user's plugin of that name is H7's default plugin as
    /// H7 ships it (seeded into `<home>/scripts`, unedited). Only it, and
    /// H7's built-in and bundled scripts, hold keys in the official tier: a
    /// plugin's own `default = true` does not count. Without one, no home
    /// plugin is official.
    pub official: Option<Official>,
    /// The schema 3 plugin folders the v2 runtime runs (h7-server): v1
    /// skips each, and a loose script of its name. A schema 3 folder v2
    /// refused is not in it, so a loose script of its name still runs.
    pub v2: Option<V2Folders>,
    /// Plugin API v1 code that may still load (design spec 20.1: 0.5.0
    /// loads none). `None`: every v1 plugin loads, as `h7 plugin test`
    /// and the tests have it. `Some(allowed)`: a user's v1 plugin (a
    /// folder without a schema 3 manifest, or a loose script) loads only
    /// if `allowed(name)`; any other is listed as `needs-migrate` with
    /// `h7/needs_migrate`, and one notice says so. H7's built-in and
    /// bundled scripts and its bridges always load.
    pub v1: Option<V1Allowed>,
    /// Gives scripts `h7.rename_chat`, `h7.pin_chat` and `h7.config`.
    pub core: Option<Arc<Core>>,
    /// Gives scripts `h7.sessions()`.
    pub sessions: Option<SessionList>,
    /// The connected clients for `h7.clients()`.
    pub clients: Option<Rc<dyn Fn() -> Vec<ClientView>>>,
    /// One connected client by its connection id, for `ctx.client`.
    pub client: Option<Rc<dyn Fn(u64) -> Option<ClientView>>>,
    /// Gives scripts `h7.session(id)`: a thread by its hub id (`s1-2`) or
    /// its chat's id.
    pub session_by_id: Option<SessionById>,
    /// The hub id of a thread (`session:id()`), `None` once it is closed.
    pub id_of: Option<IdOf>,
    /// Gives scripts `h7.window(id, fn)`: what a window shows now.
    pub window: Option<WindowOf>,
    /// Lets scripts that declare the `sessions` permission drive threads
    /// other than the one their event or command is about.
    pub drive: Option<SessionsAccess>,
    /// Gives scripts `session:fork`: a new thread from a thread's chat.
    pub fork: Option<ForkThread>,
    /// Gives scripts `session:new_thread`: a new, empty thread on another
    /// coding agent in a thread's folder.
    pub new_thread: Option<NewThread>,
    /// Gives scripts `h7.backends()`: the coding agents a thread may run
    /// on. Without one, the list is empty.
    pub backends: Option<ListBackends>,
    /// Told the chat id after a script renames or pins a chat, so every
    /// window shows it.
    pub chat_changed: Option<ChatChanged>,
    /// Gives scripts that declare the `model` permission `h7.complete`.
    pub model: Option<ModelAccess>,
    /// Gives scripts that declare the `presence` permission `h7.presence`.
    pub presence: Option<PresenceAccess>,
    /// Gives scripts that declare the `notify` permission `h7.os.notify`.
    pub notify: Option<NotifyAccess>,
    /// Gives scripts that declare the `run` permission `h7.run`.
    pub run: Option<RunAccess>,
    /// Gives scripts that declare the `agents` permission `h7.agents`.
    pub agents: Option<AgentsAccess>,
    /// Gives scripts that declare the `history` permission `h7.history`.
    pub history: Option<HistoryAccess>,
    /// Gives plugins whose manifest declares `[permissions] network`
    /// `h7.http`.
    pub net: Option<NetAccess>,
    /// Lets scripts that declare the `bypass` permission turn Claude's
    /// approvals off (`bypassPermissions`).
    pub bypass: Option<BypassAccess>,
    /// Lets scripts that declare `manage` use `h7.plugins`.
    pub manage: Option<ManageAccess>,
    /// What `h7.about()` says about this H7.
    pub about: Option<About>,
    /// How long each entry point may run.
    pub budgets: Budgets,
    /// Each plugin's faults, kept across reloads (and shared by every
    /// runtime H7 has). Without one, the runtime keeps its own.
    pub faults: Option<FaultBook>,
    /// What each plugin costs, kept across reloads (and shared by every
    /// runtime H7 has). Without one, the runtime keeps its own.
    pub stats: Option<StatsBook>,
    /// The user's answers and open questions about permissions, kept
    /// across reloads (and shared by every runtime H7 has). Without one,
    /// the runtime keeps its own.
    pub consent: Option<Consent>,
    /// Plugin data shared across runtimes and reloads. Without a book,
    /// this runtime keeps its own data in memory and flushes immediately.
    pub store: Option<StoreBook>,
    /// Where the runtime logs overruns and dropped events.
    pub log: Option<Log>,
}

/// Whether the user's plugin of a name is H7's default as shipped
/// ([`Setup::official`]).
pub type Official = Rc<dyn Fn(&str) -> bool>;

/// Whether a v1 plugin of a name may still load ([`Setup::v1`]).
pub type V1Allowed = Rc<dyn Fn(&str) -> bool>;

/// The plugin folders the v2 runtime runs ([`Setup::v2`]).
pub type V2Folders = Arc<BTreeSet<PathBuf>>;

/// Writes a line to H7's log.
pub type Log = Arc<dyn Fn(String) + Send + Sync>;

/// This H7, for `h7.about()`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    pub version: String,
    /// The branch it was built from.
    pub git_ref: String,
    /// The H7 home.
    pub home: PathBuf,
}

/// What lets plugins read every Claude chat on the computer (`h7.history`).
/// Each job runs off the plugin thread and comes back through
/// [`Scripts::scanned`] with the same id.
#[derive(Clone)]
pub struct HistoryAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
    pub start: StartHistory,
}

/// Starts history job `id` for a script in the session it runs in.
pub type StartHistory = Arc<dyn Fn(u64, HistoryJob, Option<&Session>) + Send + Sync>;

/// What a plugin asked of Claude's chats.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryJob {
    /// `h7.history.scan` from this cursor.
    Scan(Option<String>),
    /// `h7.history.usage` since this time (Unix ms).
    Usage(Option<u64>),
}

/// What came back.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryAnswer {
    Scan(ScanBatch),
    Usage(Vec<UsageRow>),
}

/// The most chat lines, in bytes, one `h7.history.scan` reads.
pub const SCAN_BYTES: u64 = 4 << 20;

pub use h7_core::{ScanBatch, ScanItem, UsageRow};

/// Forks a thread (`session:fork`): the thread, the message to end at and
/// the new thread's name; the new thread's id, or why there is none.
pub type ForkThread =
    Arc<dyn Fn(&Session, Option<String>, Option<String>) -> Result<String, String> + Send + Sync>;

/// Starts a thread on another coding agent (`session:new_thread`): the
/// thread whose folder it opens in, the backend and the new thread's name;
/// the new thread's id, or why there is none.
pub type NewThread =
    Arc<dyn Fn(&Session, String, Option<String>) -> Result<String, String> + Send + Sync>;

/// The coding agents a thread may run on (`h7.backends()`).
pub type ListBackends = Arc<dyn Fn() -> Vec<h7_protocol::BackendEntry> + Send + Sync>;

/// One connection as scripts see it in `h7.clients()`, `ctx.client` and
/// the `client_joined` and `client_left` events.
#[derive(Debug, Clone, Serialize)]
pub struct ClientView {
    /// This connection's id, the same number as `ctx.window`.
    pub conn: u64,
    /// The kind of client it declared.
    pub kind: h7_protocol::ClientKind,
    /// The client program's name.
    pub name: String,
    /// The client program's version.
    pub version: String,
    /// An optional name for this instance.
    pub label: Option<String>,
    /// Where the client runs.
    pub platform: h7_protocol::Platform,
    /// The capabilities the server granted.
    pub caps: Vec<String>,
    /// The id the client keeps across reconnects.
    pub instance: String,
    /// The protocol negotiated at hello.
    pub protocol: u32,
    /// The hub id of the thread the client shows, if any.
    pub session: Option<String>,
    /// Whether this client acts as a window for plugins.
    pub window: bool,
    /// When the client said hello, in Unix milliseconds.
    pub since: u64,
}

/// What lets plugins start background sessions (`h7.agents.start`):
/// whether the user let a plugin, letting it, and starting one, which
/// gives the new session's id or why there is none.
#[derive(Clone)]
pub struct AgentsAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
    pub start: StartAgent,
}

/// Starts a background session for plugin `by`, from the session the
/// script runs in (its folder is the base of a relative `cwd`).
pub type StartAgent =
    Arc<dyn Fn(&PluginId, AgentStart, Option<&Session>) -> Result<String, String> + Send + Sync>;

/// A background session a plugin asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStart {
    /// Its folder; empty for the script's, relative from there.
    pub cwd: PathBuf,
    /// The first message.
    pub prompt: String,
    /// What it is, for the dashboard.
    pub name: String,
    pub model: Option<String>,
    /// `default`, `acceptEdits`, `plan` or `auto`; [`BYPASS_MODE`] only for a
    /// plugin with the `bypass` permission.
    pub mode: Option<String>,
}

/// The permission modes a session may have: `session:set_mode` takes
/// only these ([`BYPASS_MODE`] only for a plugin with the `bypass`
/// permission).
pub const SESSION_MODES: [&str; 5] = ["default", "acceptEdits", "plan", "auto", BYPASS_MODE];

/// The permission modes a plugin may start a session in.
pub const AGENT_MODES: [&str; 5] = SESSION_MODES;

/// The permission mode in which Claude runs every tool without asking:
/// only a plugin with the `bypass` permission may set it.
pub const BYPASS_MODE: &str = "bypassPermissions";

/// The key a window sends a screen or popup it closed itself (Ctrl+C), so
/// its script can forget it.
pub const CLOSED_KEY: &str = "close";

/// What lets plugins use `h7.plugins` (the `manage` permission).
#[derive(Clone)]
pub struct ManageAccess {
    /// Whether plugin `id` may manage plugins (H7's own defaults may;
    /// others once allowed from a shell).
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    /// Starts reading the plugin registry for `h7.plugins.registry` call
    /// `id`, made about `session` (the host answers with
    /// [`Scripts::registry_read`], for that session); `None`: this H7
    /// cannot.
    pub registry: Option<RegistryStart>,
}

/// Starts a registry read: its id, and the session it is about.
pub type RegistryStart = Arc<dyn Fn(u64, Option<&Session>) + Send + Sync>;

/// What lets plugins turn Claude's approvals off ([`BYPASS_MODE`], from
/// `session:set_mode` or `h7.agents.start`): whether the user let a
/// plugin, and letting it.
#[derive(Clone)]
pub struct BypassAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
}

/// What lets plugins drive threads other than the one their event or
/// command is about (send, interrupt, set the model, mode or effort):
/// whether the user let a plugin, and letting it.
#[derive(Clone)]
pub struct SessionsAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
}

/// A thread by its hub id or its chat's id.
pub type SessionById = Arc<dyn Fn(&str) -> Option<Session> + Send + Sync>;

/// A thread's hub id.
pub type IdOf = Arc<dyn Fn(&Session) -> Option<String> + Send + Sync>;

/// The thread window `id` shows (`Some(None)`: none, it is on the home
/// screen); `None` once the window is gone.
pub type WindowOf = Arc<dyn Fn(u64) -> Option<Option<Session>> + Send + Sync>;

/// What lets plugins ask a model (`h7.complete`): whether the user let a
/// plugin, letting it, and starting a call, whose answer comes back
/// through [`Scripts::completed`] with the same id.
#[derive(Clone)]
pub struct ModelAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
    pub start: StartCompletion,
}

/// Starts model call `id` for a script, in the session it runs in.
pub type StartCompletion = Arc<dyn Fn(u64, Completion, Option<&Session>) + Send + Sync>;

/// What lets plugins show the user's activity on a chat app's profile
/// (`h7.presence`):
/// whether the user let a plugin, letting it, showing an activity (`None`
/// clears it), and the connection's state.
#[derive(Clone)]
pub struct PresenceAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
    pub set: Arc<dyn Fn(Option<Activity>) + Send + Sync>,
    /// A word (`connected`, `waiting`, `no_client_id`, ...) and a line.
    pub status: Arc<dyn Fn() -> (String, String) + Send + Sync>,
    /// Whether the provider takes a (trimmed, non-empty) app id; `Err`
    /// says what it takes, after "app_id ": `must be 1 to 20 digits`.
    pub check_app_id: CheckAppId,
}

/// See [`PresenceAccess::check_app_id`].
pub type CheckAppId = Arc<dyn Fn(&str) -> std::result::Result<(), String> + Send + Sync>;

/// What lets plugins show OS notifications (`h7.os.notify`): whether the
/// user let a plugin, letting it, and handing a note on to be shown. `show`
/// must not block: the server queues the note for a worker.
#[derive(Clone)]
pub struct NotifyAccess {
    pub allowed: Arc<dyn Fn(&PluginId) -> bool + Send + Sync>,
    pub allow: Arc<dyn Fn(&PluginId) + Send + Sync>,
    pub show: ShowNote,
}

/// Hands plugin `id`'s note on, or says why it will not be shown.
pub type ShowNote = Arc<dyn Fn(&PluginId, OsNote) -> Result<(), NoteRefused> + Send + Sync>;

/// Why a note is not shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteRefused {
    /// The plugin sent too many lately.
    TooMany(String),
    /// Nothing can show it now.
    Unavailable(String),
}

/// A notification a plugin asked for (`h7.os.notify`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsNote {
    pub title: String,
    pub body: String,
    /// Notes with the same tag are about the same thing (a thread).
    pub tag: Option<String>,
    /// `low`, `normal` or `critical`.
    pub urgency: String,
}

/// What a plugin shows on the user's chat-app profile (`h7.presence.set`).
/// Provider-neutral: the server hands it to its presence provider
/// (Discord today), and h7-lua never names one (check-deps R11).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    pub details: Option<String>,
    pub state: Option<String>,
    /// Unix time in seconds the elapsed time counts from.
    pub start: Option<u64>,
    pub large_image: Option<String>,
    pub large_text: Option<String>,
    pub small_image: Option<String>,
    pub small_text: Option<String>,
    pub buttons: Vec<Button>,
    /// The provider's app id the plugin shows it with; `None`: H7's own.
    pub app_id: Option<String>,
}

/// A link under an [`Activity`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Button {
    pub label: String,
    pub url: String,
}

/// What lets plugins run programs (`h7.run`): whether the user let a
/// plugin run a program, letting it run its declared ones, and starting a
/// run, whose result comes back through [`Scripts::ran`] with the same id.
/// A run's `cwd` is empty when the script gave none: the session's folder,
/// else the runtime's, and a relative one is from there.
#[derive(Clone)]
pub struct RunAccess {
    pub allowed: RunAllowed,
    pub allow: AllowRuns,
    pub start: StartRun,
}

/// Whether the user let a plugin run a program.
pub type RunAllowed = Arc<dyn Fn(&PluginId, &str) -> bool + Send + Sync>;

/// Lets a plugin run these programs.
pub type AllowRuns = Arc<dyn Fn(&PluginId, &[String]) + Send + Sync>;

/// Starts run `id` for a script, in the session it runs in.
pub type StartRun = Arc<dyn Fn(u64, Run, Option<&Session>) + Send + Sync>;

pub use h7_core::run::{Output as RunOutput, Run};

/// Every session the server has.
pub type SessionList = Arc<dyn Fn() -> Vec<SessionInfo> + Send + Sync>;

/// Called with a chat's id after its name or pin changed.
pub type ChatChanged = Arc<dyn Fn(&str) + Send + Sync>;

/// The window size a key came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Size {
    pub columns: u32,
    pub rows: u32,
}

/// An action's name from a v1 key's description: `threads`, or
/// `open-the-list` for "Open the list".
fn action_name(description: &str) -> String {
    let mut name = String::new();
    for c in description.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '_' {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        "key".to_string()
    } else {
        name.to_string()
    }
}

/// An open screen or popup that takes keys.
struct View {
    script: String,
    owner: Rc<PluginId>,
    on_key: Option<Function>,
    session: Option<Session>,
}

/// A pick-list waiting for its answer (or a model call, for its result).
#[derive(Clone)]
pub(crate) struct Pick {
    script: String,
    owner: Rc<PluginId>,
    function: Function,
    session: Option<Session>,
}

/// One `h7.on` registration. Kind, script, owner, callback and `from_folders`.
type Handler = (String, String, Rc<PluginId>, Function, bool);

/// What scripts registered, shared with the Lua callbacks.
#[derive(Default)]
struct Registry {
    /// The script being loaded.
    loading: String,
    /// Increases at the start of each file, including nested requires.
    load_number: u64,
    /// The settings of every plugin that declares some, read now.
    settings: settings::Book,
    /// `config.toml [keys]` as read with the settings: what clients were
    /// sent and what keys run agree until the next read.
    user_keys: Option<toml::Value>,
    /// The problems plugins raised (`ctx.problem`, `h7.fail`).
    problems: problems::Book,
    /// What each plugin costs (shared with [`Scripts`]'s).
    stats: StatsBook,
    /// For each load under way, the time the loads it made took.
    load_clock: Vec<Duration>,
    /// Schema-2 plugins whose `h7.config` read of another key was refused
    /// (said once each).
    config_private: BTreeSet<String>,
    /// The script whose callback runs.
    running: String,
    /// The plugin whose entry point H7 called (a handler, command, key,
    /// callback, or its file loading): only its own `h7` may use its
    /// permissions.
    acting: Option<Rc<PluginId>>,
    /// Every plugin loaded or loading, by name.
    plugins: BTreeMap<String, Plugin>,
    /// The read-only globals every plugin reads through.
    globals: Option<Table>,
    /// What the scripts were given, for each plugin's `h7`.
    setup: Rc<Setup>,
    /// Only test runtimes have a driver, a frozen clock and a work limit.
    testkit: Option<Rc<RefCell<testkit::Kit>>>,
    commands: Vec<(ScriptCommand, Rc<PluginId>, Function)>,
    handlers: Vec<Handler>,
    picks: BTreeMap<String, Pick>,
    output: Vec<Ui>,
    theme: Option<UiPiece>,
    motion: Option<UiPiece>,
    words: Option<UiPiece>,
    keys: Vec<(KeyBinding, String, Rc<PluginId>, Function)>,
    /// Open screens, popups and lists, by the window that opened them
    /// (none: one an event or timer opened, shared by every window) and key.
    views: BTreeMap<(Option<u64>, String), View>,
    /// The window of the entry point that runs: a key or command it sent,
    /// or `h7.window`. What is shown meanwhile goes to it alone.
    window: Option<u64>,
    /// What was shown for one window, by `ui_id`: that window.
    windows: BTreeMap<String, u64>,
    /// The row selected in the list a key is for (`ctx.row`).
    row: Option<String>,
    /// Every script that may load, by name without `.luau`.
    sources: BTreeMap<String, Source>,
    /// What each loaded script returned: its module.
    modules: BTreeMap<String, Value>,
    /// Interfaces provided in this runtime.
    exports: Vec<exports::Export>,
    /// Scripts that failed to load; they are not tried again.
    failed: BTreeSet<String>,
    /// Plugins not loaded because they are plugin API v1 code
    /// ([`Setup::v1`]): `h7.plugins.list()` says `needs-migrate`.
    needs_migrate: BTreeSet<String>,
    /// The scripts being loaded, outermost first: a cycle shows here.
    stack: Vec<String>,
    /// The session of the callback that runs (inside `h7.with`, that one's).
    session: Option<Session>,
    /// The session the entry point H7 called is about: a plugin drives it
    /// without the `sessions` permission.
    own: Option<Session>,
    /// Inside `h7.with`: its session, and the hub id what is shown goes to.
    within: Option<(Session, String)>,
    /// What was shown inside `h7.with`, by `ui_id`: the thread it goes to.
    routes: BTreeMap<String, String>,
    /// Plugins the user is being asked about for `sessions`, and the calls
    /// that wait.
    sessions_asking: BTreeMap<String, Vec<(Session, api::Drive)>>,
    /// `h7.after` and `h7.every` timers that have not run out, by id.
    timers: BTreeMap<u64, Timer>,
    /// The id of the next timer.
    next_timer: u64,
    /// What each plugin declared it needs (`--! permissions: model`).
    declared: BTreeMap<String, BTreeSet<String>>,
    /// Model calls under way: id to the callback.
    completions: BTreeMap<u64, Pick>,
    /// Plugins the user is being asked about, and the calls that wait.
    asking: BTreeMap<String, Vec<(Completion, Pick)>>,
    /// Plugins the user is being asked about for `presence`, and the
    /// latest activity they asked for (`None`: a clear).
    presence_asking: BTreeMap<String, Option<Activity>>,
    /// The plugin that last showed an activity: a reload in which it does
    /// not load (removed, turned off, or failing) clears it.
    presence_owner: Option<String>,
    /// The programs each plugin declared it runs (`--! run: gh, git`).
    runs_declared: BTreeMap<String, BTreeSet<String>>,
    /// The `--!` names each schema-1 plugin had left out, by its label,
    /// and how many of them were said one by one: each is said once per
    /// plugin, however many of its files repeat it.
    left_out: BTreeMap<String, (BTreeSet<String>, usize)>,
    /// Runs under way: id to the callback.
    runs: BTreeMap<u64, Pick>,
    /// `h7.plugins.health` calls waiting for the host: the plugin each is
    /// about, and the callback.
    health_asks: Vec<(String, Pick)>,
    /// `h7.plugins.registry` calls waiting for the registry, by id.
    registry_reads: BTreeMap<u64, Pick>,
    /// HTTP requests under way, by id.
    fetches: BTreeMap<u64, http::Waiting>,
    /// Plugins the user is being asked about for `network`, and the
    /// requests that wait.
    net_asking: BTreeMap<String, Vec<(HttpRequest, http::Waiting)>>,
    /// Plugins the user is being asked about for `run`, and the runs that wait.
    run_asking: BTreeMap<String, Vec<(Run, Pick)>>,
    /// Plugins the user is being asked about for `agents`, and the starts
    /// that wait.
    agents_asking: BTreeMap<String, Vec<(AgentStart, Pick)>>,
    /// Scans of the chats under way: id to the callback.
    scans: BTreeMap<u64, Pick>,
    /// Plugins the user is being asked about for `history`, and the scans
    /// that wait (their cursors).
    history_asking: BTreeMap<String, Vec<(HistoryJob, Pick)>>,
    /// Who may turn approvals off.
    bypass: Option<BypassAccess>,
    /// Plugins the user is being asked about for `bypass`, and the
    /// sessions that wait to have approvals turned off.
    bypass_asking: BTreeMap<String, Vec<Session>>,
    /// What the user said no to, and the questions open, across reloads.
    consent: Consent,
    /// Plugins turned off after repeated faults.
    off: BTreeSet<PluginId>,
    /// Each plugin's approvals hook (`h7.approvals.on_request`), one per
    /// plugin, in load order: its script, the plugin, the function.
    approvals: Vec<(String, Rc<PluginId>, Function)>,
    /// Plugins whose approvals hook was lost when faults turned them off:
    /// nothing is auto-allowed until each loads again, is disabled or is
    /// removed. Kept across reloads.
    lost: BTreeSet<PluginId>,
    /// Plugins turned off since [`Scripts::take_dropped`] last ran.
    dropped: Vec<PluginId>,
    /// Parked tasks, by id (see `task.rs`).
    tasks: BTreeMap<u64, task::Task>,
    /// The id of the last task.
    next_task: u64,
    /// The task that runs, its thread and its plugin.
    current_task: Option<(u64, mlua::Thread, Rc<PluginId>)>,
    /// Whether H7 resumes a task now (see `task.rs`).
    resuming: bool,
    /// Where what a task shows goes when it runs in [`Scripts::settle`],
    /// after the entry point that started it: its thread's hub id.
    route: Option<String>,
    /// Bus events emitted, not delivered yet.
    bus: bus::Queue,
    /// The event being delivered keeps its slot while its handlers run.
    bus_in_flight: bool,
    /// Locally emitted events ready for the host to forward, in order.
    outgoing: Vec<BusEvent>,
    /// When each plugin emitted lately, by [`PluginId::key`].
    bus_rate: BTreeMap<String, std::collections::VecDeque<Instant>>,
    /// The depth of the bus event being handled (0: none).
    bus_depth: u32,
    /// Futures not done yet, by the plugin that made them.
    pending: Vec<(Rc<PluginId>, std::rc::Weak<RefCell<task::FutureState>>)>,
    /// Store writes whose futures this runtime resolves.
    flushes: Vec<store::Flush>,
    store: StoreBook,
    store_generations: store::Generations,
    /// What runs once the entry point under way returns.
    ready: std::collections::VecDeque<task::Ready>,
    /// Whether [`Scripts::settle`] runs.
    settling: bool,
    /// Lazy plugins (`[load] lazy = true`) left out at load: each loads on
    /// first use.
    lazy: BTreeSet<String>,
}

/// The plugin a script file belongs to: `autotitle/init.luau` and
/// `autotitle/words.luau` are `autotitle`; `hello.luau` is `hello`.
fn plugin_of(file: &str) -> &str {
    module_name(file.split('/').next().unwrap_or(file))
}

/// The permissions a script declares: `--! permissions: model, run`.
pub fn declared(code: &str) -> BTreeSet<String> {
    (code.lines())
        .filter_map(|l| l.trim_start().strip_prefix("--!"))
        .filter_map(|l| l.trim_start().strip_prefix("permissions:"))
        .flat_map(|l| l.split(h7_manifest::header_separator))
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

/// The programs a script declares it runs: `--! run: gh, git`. A name that
/// is not a bare program name ([`h7_manifest::program_name`]) is left out,
/// as the manifest reader leaves it out.
pub fn declared_runs(code: &str) -> BTreeSet<String> {
    let mut runs = header_runs(code);
    runs.retain(|p| h7_manifest::program_name(p));
    runs
}

/// Every name on a script's `--! run:` lines, bare program names or not.
fn header_runs(code: &str) -> BTreeSet<String> {
    (code.lines())
        .filter_map(|l| l.trim_start().strip_prefix("--!"))
        .filter_map(|l| l.trim_start().strip_prefix("run:"))
        .flat_map(|l| l.split(h7_manifest::header_separator))
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

/// At most this many "left out" notices for one plugin's `--!` lines;
/// one more for each file says how many others it had.
const MAX_LEFT_OUT: usize = 5;

/// Says what of plugin `id`'s `--!` lines was left out (`problems`), each
/// once per plugin and at most [`MAX_LEFT_OUT`] one by one.
fn left_out(r: &mut Registry, id: &PluginId, problems: Vec<String>) {
    let label = id.label();
    let (seen, said) = r.left_out.entry(label.clone()).or_default();
    let mut texts = Vec::new();
    let mut more = 0;
    for problem in problems {
        if !seen.insert(problem.clone()) {
            continue;
        }
        if *said < MAX_LEFT_OUT {
            *said += 1;
            texts.push(format!("{label}: {problem} (left out)"));
        } else {
            more += 1;
        }
    }
    if more > 0 {
        texts.push(format!("{label}: {more} more --! names left out"));
    }
    for text in texts {
        r.show(UiPiece::Notice {
            text,
            level: Level::Warn,
        });
    }
}

/// The permissions module `name` of plugin `id` declares, and the
/// programs it runs. A plugin with a schema-2 manifest declares them in
/// its `[permissions]`; its `--!` lines are read only to say when they
/// disagree (`h7/header_mismatch`). A schema-1 plugin's `--!` names the
/// service registry does not back, and its `--! run:` names that are not
/// bare program names, are left out, with a warning. A project folder's
/// plugin never gets `manage`.
fn permissions_of(
    r: &mut Registry,
    id: &PluginId,
    name: &str,
    code: &str,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let header = declared(code);
    let manifest = (r.settings.plugins.get(&id.name))
        .filter(|(m, _)| m.schema >= 2)
        .map(|(m, _)| Rc::clone(m));
    let (mut wanted, runs) = match &manifest {
        // Schema 1: the header, less what the service registry does not back.
        None => {
            let mut header = header;
            let mut problems = Vec::new();
            header.retain(|p| match h7_manifest::services::schema_1_problem(p) {
                None => true,
                Some(problem) => {
                    problems.push(problem);
                    false
                }
            });
            for program in header_runs(code) {
                if !h7_manifest::program_name(&program) {
                    problems.push(format!(
                        "run: {program:?} is not a program name: a bare name that starts with a letter, digit or _"
                    ));
                }
            }
            left_out(r, id, problems);
            (header, declared_runs(code))
        }
        Some(m) => {
            let wanted: BTreeSet<String> = m.permissions.names().into_iter().collect();
            let runs: BTreeSet<String> = (m.permissions.run.iter())
                .flat_map(|run| run.items.iter().cloned())
                .collect();
            // Only the plugin's own file is read for the header: its others
            // load later, and their lines are as ignored.
            // The raw names: a bad one (`-helper`) is a disagreement too.
            let raw_runs = header_runs(code);
            let headed = !header.is_empty() || !raw_runs.is_empty();
            if name == id.name && headed && (header != wanted || raw_runs != runs) {
                let doc = h7_manifest::core_errors().get("header_mismatch");
                let said = doc.map_or("its --! lines and its plugin.toml disagree", |d| {
                    d.message.as_str()
                });
                r.show(UiPiece::Notice {
                    text: format!("h7/header_mismatch: {}: {said}", id.label()),
                    level: Level::Warn,
                });
            }
            (wanted, runs)
        }
    };
    let never = match id.origin {
        Origin::Folder(_) => Some("a project folder's plugin"),
        Origin::Dev(_) => Some("a dev plugin"),
        _ => None,
    };
    if let Some(never) = never
        && wanted.remove("manage")
    {
        r.show(UiPiece::Notice {
            text: format!("{} asks for manage, which {never} never gets", id.label()),
            level: Level::Warn,
        });
    }
    (wanted, runs)
}

/// Why plugin `id` asks for the permissions of `grants` (`run:gh` counts
/// as `run`), as its manifest says, in one short line: `why: <reason>`,
/// `no reason given`, or each named when they differ. `None` for a plugin
/// without a schema-2 manifest.
fn reasons(r: &Registry, id: &PluginId, grants: &[String]) -> Option<String> {
    let (m, _) = r.settings.plugins.get(&id.name)?;
    if m.schema < 2 {
        return None;
    }
    let p = &m.permissions;
    let mut kinds: Vec<&str> = grants
        .iter()
        .map(|g| g.split(':').next().unwrap_or_default())
        .collect();
    kinds.dedup();
    let why = |kind: &str| match kind {
        "run" => p.run.as_ref().and_then(|l| l.why.clone()),
        "network" => p.network.as_ref().and_then(|l| l.why.clone()),
        _ => p.simple.get(kind).cloned().flatten(),
    };
    // A reason is one line, and short: the question must stay in view.
    let short = |text: String| {
        let line = text.lines().next().unwrap_or_default().trim().to_string();
        match line.char_indices().nth(80) {
            Some((at, _)) => format!("{}...", &line[..at]),
            None => line,
        }
    };
    let said: Vec<(&str, Option<String>)> = kinds.iter().map(|k| (*k, why(k).map(short))).collect();
    Some(match &said[..] {
        [(_, Some(why))] => format!("why: {why}"),
        [(_, None)] | [] => "no reason given".to_string(),
        many => many
            .iter()
            .map(|(kind, why)| match why {
                Some(why) => format!("{kind}: {why}"),
                None => format!("{kind}: no reason given"),
            })
            .collect::<Vec<_>>()
            .join("; "),
    })
}

/// Where a script comes from, as `h7.require` finds it.
#[derive(Clone)]
enum Source {
    /// Its file name, code and origin.
    Code(String, String, Origin),
    /// A plugin `plugins.disabled` turns off.
    Disabled,
    /// A plugin turned off after repeated errors or overruns.
    Off,
    /// A file that could not be read: the error, and where it is from.
    Unreadable(String, Origin),
}

/// `motion.luau` -> `motion`.
fn module_name(name: &str) -> &str {
    name.strip_suffix(".luau").unwrap_or(name)
}

/// Why v1 plugin `name`, whose entry is the file at `entry`, does not
/// load: `h7/needs_migrate` and the command that moves it to v2. A loose
/// script goes into a folder first, as `h7 plugin migrate` takes one.
pub fn needs_migrate_why(name: &str, entry: &Path) -> String {
    let loose = entry.file_name().is_some_and(|f| f != "init.luau");
    let parent = entry.parent().unwrap_or(entry);
    if loose {
        let dir = parent.join(name);
        format!(
            "h7/needs_migrate: {} is plugin API v1 code, which this H7 does not load; \
             move it to {} and run `h7 plugin migrate {}`",
            entry.display(),
            dir.join("init.luau").display(),
            dir.display()
        )
    } else {
        format!(
            "h7/needs_migrate: it is plugin API v1 code, which this H7 does not load; \
             run `h7 plugin migrate {}`",
            parent.display()
        )
    }
}

/// Loads script `name` (without `.luau`) unless it already is, and returns
/// its module. A dependency it requires loads first, from inside it.
fn load_module(lua: &Lua, registry: &Rc<RefCell<Registry>>, name: &str) -> mlua::Result<Value> {
    let source = {
        let r = registry.borrow();
        if let Some(module) = r.modules.get(name) {
            return Ok(module.clone());
        }
        if r.stack.iter().any(|s| s == name) {
            let mut chain: Vec<&str> = r.stack.iter().map(String::as_str).collect();
            chain.push(name);
            return Err(mlua::Error::runtime(format!(
                "plugins need each other in a cycle: {}",
                chain.join(" -> ")
            )));
        }
        r.sources.get(name).cloned()
    };
    let (file, code, origin) = match source {
        Some(Source::Code(file, code, origin)) => (file, code, origin),
        Some(Source::Disabled) => {
            return Err(needs(
                name,
                "is turned off (plugins.disabled in config.toml)",
            ));
        }
        Some(Source::Off) => {
            return Err(needs(
                name,
                "was turned off after repeated errors (it loads again when its files change)",
            ));
        }
        Some(Source::Unreadable(error, _)) => {
            return Err(needs(name, &format!("could not be read: {error}")));
        }
        None => {
            return Err(needs(
                name,
                &format!("is missing (no {name}.luau or {name}/init.luau)"),
            ));
        }
    };
    // What its manifest says it needs loads first: without it, it does not
    // load either.
    let required = registry.borrow().settings.needs.get(name).cloned();
    for dep in required.unwrap_or_default() {
        if registry.borrow().failed.contains(&dep) {
            return Err(needs(&dep, "did not load"));
        }
        load_module(lua, registry, &dep)?;
    }
    let plugin = plugin_of(&file).to_string();
    let (id, env) = plugin_for(lua, registry, &plugin, origin)?;
    let (outer, outer_acting, counted) = {
        let mut r = registry.borrow_mut();
        r.stack.push(name.to_string());
        r.load_number += 1;
        let (wanted, runs) = permissions_of(&mut r, &id, name, &code);
        if !wanted.is_empty() {
            let plugin = plugin_of(&file).to_string();
            r.declared.entry(plugin).or_default().extend(wanted);
        }
        if !runs.is_empty() {
            let plugin = plugin_of(&file).to_string();
            r.runs_declared.entry(plugin).or_default().extend(runs);
        }
        // Its own load is counted (not a file it requires).
        let counted = (name == plugin).then(|| Rc::clone(&id));
        // A library acts as the plugin that required it.
        let acting = match r.library(&id) {
            true => r.acting.clone(),
            false => Some(Rc::clone(&id)),
        };
        (
            std::mem::replace(&mut r.loading, file.clone()),
            std::mem::replace(&mut r.acting, acting),
            counted,
        )
    };
    let before = Registered::of(&registry.borrow(), id);
    registry.borrow_mut().load_clock.push(Duration::ZERO);
    let started = Instant::now();
    let result = (lua.load(code).set_name(format!("@{file}")))
        .set_mode(mlua::chunk::ChunkMode::Text)
        .set_environment(env)
        .eval::<Value>();
    let took = started.elapsed();
    let mut r = registry.borrow_mut();
    let inner = r.load_clock.pop().unwrap_or_default();
    if let Some(outer) = r.load_clock.last_mut() {
        *outer += took;
    }
    if let Some(counted) = &counted {
        r.stats.loaded(counted, took.saturating_sub(inner));
        if result.is_err() {
            r.stats.failed(counted);
            r.stats.log(counted, &format!("error: {file} did not load"));
        }
    }
    r.loading = outer;
    r.acting = outer_acting;
    r.stack.pop();
    match result {
        Ok(module) => {
            exports::commit(&mut r, &file);
            let module = if module.is_nil() {
                Value::Boolean(true)
            } else {
                module
            };
            // Whoever requires it gets it as it is now, for good.
            env::freeze_deep(&module);
            r.modules.insert(name.to_string(), module.clone());
            Ok(module)
        }
        Err(e) => {
            r.failed.insert(name.to_string());
            // What it registered before the error goes: it did not load.
            r.exports
                .retain(|export| export.script != file && export.owner.name != name);
            let futures = before.restore(&mut r, &file);
            drop(r);
            // A cached submodule can still hand out a removed task's future.
            let cancelled =
                error::H7Error::new(error::Code::Cancelled, "the script failed to load");
            for future in futures {
                let _ = task::cancel_with(lua, registry, &future, &cancelled);
            }
            // Its own error goes under its own name, once.
            registry.borrow_mut().show(UiPiece::Notice {
                text: format!("script {file}: {}", clean(&e)),
                level: Level::Error,
            });
            Err(needs(name, "failed to load"))
        }
    }
}

/// What scripts had registered before one loads, to take back what that
/// one registered if it fails part-way.
struct Registered {
    load_number: u64,
    owner: Rc<PluginId>,
    commands: Vec<(ScriptCommand, Rc<PluginId>, Function)>,
    approvals: Vec<(String, Rc<PluginId>, Function)>,
    keys: Vec<(KeyBinding, String, Rc<PluginId>, Function)>,
    theme: Option<UiPiece>,
    motion: Option<UiPiece>,
    words: Option<UiPiece>,
}

impl Registered {
    fn of(r: &Registry, plugin: Rc<PluginId>) -> Registered {
        Registered {
            load_number: r.load_number,
            owner: r.acting.clone().unwrap_or(plugin),
            commands: r.commands.clone(),
            approvals: r.approvals.clone(),
            keys: r.keys.clone(),
            theme: r.theme.clone(),
            motion: r.motion.clone(),
            words: r.words.clone(),
        }
    }

    /// Drops the commands, handlers and keys of `file`, puts back what
    /// they replaced, and the theme, motion and words as they were.
    /// Returns the futures to cancel once its callbacks are gone.
    fn restore(self, r: &mut Registry, file: &str) -> Vec<Rc<RefCell<task::FutureState>>> {
        r.commands.retain(|(c, ..)| c.script != file);
        r.handlers.retain(|(_, script, ..)| script != file);
        // Roll back only work registered during this load for the plugin
        // it acted as. A folder's libraries act as their caller. Earlier
        // registrations and dependencies with their own owners survive.
        let keep =
            |number: u64, owner: &Rc<PluginId>| number < self.load_number || self.owner != *owner;
        r.timers.retain(|_, t| keep(t.load_number, &t.owner));
        let futures = r
            .tasks
            .extract_if(.., |_, t| !keep(t.ctx.load_number, &t.owner))
            .filter_map(|(_, t)| t.future)
            .collect();
        // An on_done callback may already be queued or still on its future.
        let keep_call = |call: &task::DoneCall| keep(call.ctx.load_number, &call.owner);
        r.ready.retain(|ready| match ready {
            task::Ready::Call(call, ..) => keep_call(call),
            task::Ready::Start(id) | task::Ready::Resume(id, ..) => r.tasks.contains_key(id),
        });
        for (_, future) in &r.pending {
            if let Some(state) = future.upgrade() {
                state.borrow_mut().on_done.retain(keep_call);
            }
        }
        // What it emitted is not delivered: it never loaded.
        r.bus
            .retain(|emitted| emitted.script.as_deref() != Some(file));
        r.keys.retain(|(_, script, ..)| script != file);
        r.approvals.retain(|(script, ..)| script != file);
        for entry in self.approvals {
            if !(r.approvals.iter()).any(|(_, owner, _)| *owner == entry.1) {
                r.approvals.push(entry);
            }
        }
        for entry in self.commands {
            let (c, ..) = &entry;
            if !(r.commands.iter()).any(|(n, ..)| n.name == c.name && n.builtin == c.builtin) {
                r.commands.push(entry);
            }
        }
        for entry in self.keys {
            if !(r.keys.iter()).any(|(b, _, o, _)| b.key == entry.0.key && o.name == entry.2.name) {
                r.keys.push(entry);
            }
        }
        r.theme = self.theme;
        r.motion = self.motion;
        r.words = self.words;
        futures
    }
}

/// Plugin `name`'s identity and globals, made the first time one of its
/// files loads (its sub-modules share them). Its origin is its entry
/// file's, else that of the file loading now.
fn plugin_for(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    name: &str,
    origin: Origin,
) -> mlua::Result<(Rc<PluginId>, Table)> {
    let (setup, globals, origin) = {
        let r = registry.borrow();
        if let Some(plugin) = r.plugins.get(name) {
            return Ok((Rc::clone(&plugin.id), plugin.env.clone()));
        }
        let origin = match r.sources.get(name) {
            Some(Source::Code(_, _, origin)) => origin.clone(),
            _ => origin,
        };
        (Rc::clone(&r.setup), r.globals.clone(), origin)
    };
    let globals = globals.unwrap_or_else(|| lua.globals());
    let id = Rc::new(PluginId {
        name: name.to_string(),
        origin,
    });
    let h7 = api::plugin_h7(lua, registry, &setup, Rc::clone(&id))?;
    let env = env::plugin_env(lua, &globals, h7)?;
    let plugin = Plugin {
        id: Rc::clone(&id),
        env: env.clone(),
    };
    registry
        .borrow_mut()
        .plugins
        .insert(name.to_string(), plugin);
    Ok((id, env))
}

/// `h7.require(name)`: the module of script `name`, loading it first if
/// needed.
fn require(lua: &Lua, registry: &Rc<RefCell<Registry>>, name: &str) -> mlua::Result<Value> {
    let name = module_name(name);
    if registry.borrow().failed.contains(name) {
        return Err(needs(name, "failed to load"));
    }
    load_module(lua, registry, name)
}

/// The error a script gets for a dependency it cannot have.
fn needs(name: &str, why: &str) -> mlua::Error {
    mlua::Error::runtime(format!("needs the {name} plugin, which {why}"))
}

/// An error's first line, without mlua's `runtime error: `, the callbacks'
/// tracebacks, and the position of the `h7.require` call that raised it.
fn clean(error: &mlua::Error) -> String {
    let mut error = error;
    while let mlua::Error::CallbackError { cause, .. } = error {
        error = cause;
    }
    let text = match error {
        mlua::Error::RuntimeError(text) => text.clone(),
        other => other.to_string(),
    };
    let first = text.lines().next().unwrap_or_default();
    let first = first.strip_prefix("runtime error: ").unwrap_or(first);
    match first.find("needs the ") {
        Some(at) => first[at..].to_string(),
        None => first.to_string(),
    }
}

/// An action's registered key and its plugin's name.
type KeyOrigin = (String, String);

impl Registry {
    /// The lazy plugins that have not loaded (nor failed to), with their
    /// manifests.
    fn waiting(&self) -> Vec<(String, Rc<h7_manifest::Manifest>)> {
        (self.lazy.iter())
            .filter(|name| {
                !self.modules.contains_key(*name)
                    && !self.failed.contains(*name)
                    && !self.stack.contains(name)
                    && !self.off.iter().any(|id| id.name == **name)
            })
            .filter_map(|name| {
                let (m, _) = self.settings.plugins.get(name)?;
                Some((name.clone(), Rc::clone(m)))
            })
            .collect()
    }

    /// The keys bound here as v1 registered them: those registered, then
    /// those lazy plugins declare and will bind when they load; each with
    /// its plugin.
    fn registered(&self) -> Vec<(KeyBinding, Rc<PluginId>)> {
        let mut bindings: Vec<(KeyBinding, Rc<PluginId>)> = (self.keys.iter())
            .map(|(b, _, owner, _)| (b.clone(), Rc::clone(owner)))
            .collect();
        for (name, m) in self.waiting() {
            // Where it will load from, so its tier does not change when it does.
            let origin = match self.sources.get(&name) {
                Some(Source::Code(_, _, origin) | Source::Unreadable(_, origin)) => origin.clone(),
                _ => Origin::Home,
            };
            let owner = Rc::new(PluginId { name, origin });
            for (key, decl) in &m.keys {
                if !(bindings.iter()).any(|(b, o)| b.key == *key && o.name == owner.name) {
                    let binding = KeyBinding {
                        key: key.clone(),
                        description: decl.description.clone(),
                        after_ms: decl.after_ms,
                        action: None,
                    };
                    bindings.push((binding, Rc::clone(&owner)));
                }
            }
        }
        bindings
    }

    /// The key map over the keys registered here: each key without
    /// `after_ms` is an action `<plugin>.<description>`, which
    /// `config.toml [keys]` may move or unbind. Also each action's
    /// registered key and plugin, which the v1 runtime finds its function
    /// by.
    ///
    /// An id must not change when a lazy plugin loads, or the user's
    /// `[keys]` stops finding it: a key the manifest declares is named by
    /// the manifest's description, and a name two keys share gets `-2`,
    /// `-3` in the order of the keys, not of registration. The manifest's
    /// keys take their names first, so a key that only loading adds never
    /// takes a name one of them had.
    fn keymap(&self) -> (keymap::Keymap, BTreeMap<String, KeyOrigin>) {
        let mut problems = Vec::new();
        let mut named: Vec<(KeyBinding, Rc<PluginId>, String, bool)> = Vec::new();
        for (b, owner) in self.registered() {
            if b.after_ms.is_some() {
                continue;
            }
            let declared = (self.settings.plugins.get(&owner.name))
                .and_then(|(m, _)| m.keys.get(&b.key))
                .map(|decl| decl.description.clone());
            let in_manifest = declared.is_some();
            let name = match declared {
                Some(declared) => {
                    if action_name(&declared) != action_name(&b.description) {
                        problems.push(format!(
                            "{}: {} is \"{declared}\" in plugin.toml but \"{}\" in h7.key; its action is named from plugin.toml",
                            owner.name, b.key, b.description
                        ));
                    }
                    action_name(&declared)
                }
                None => action_name(&b.description),
            };
            named.push((b, owner, name, in_manifest));
        }
        let mut ids = vec![String::new(); named.len()];
        let mut order: Vec<usize> = (0..named.len()).collect();
        order.sort_by(|&a, &b| {
            let (x, y) = (&named[a], &named[b]);
            (&x.1.name, !x.3, &x.0.key).cmp(&(&y.1.name, !y.3, &y.0.key))
        });
        let mut used = BTreeSet::new();
        for i in order {
            let base = format!("{}.{}", named[i].1.name, named[i].2);
            let mut id = base.clone();
            let mut n = 2;
            while used.contains(&id) {
                id = format!("{base}-{n}");
                n += 1;
            }
            used.insert(id.clone());
            ids[i] = id;
        }
        let mut actions: Vec<keymap::Action> = Vec::new();
        let mut origins = BTreeMap::new();
        for ((b, owner, ..), id) in named.into_iter().zip(ids) {
            // Where it comes from decides, never what its manifest claims.
            let shipped = |name: &str| (self.setup.official.as_ref()).is_some_and(|f| f(name));
            let tier = match owner.origin {
                Origin::Builtin => keymap::Tier::Official,
                Origin::Home if shipped(&owner.name) => keymap::Tier::Official,
                _ => keymap::Tier::Unverified,
            };
            origins.insert(id.clone(), (b.key.clone(), owner.name.clone()));
            actions.push(keymap::Action {
                id,
                plugin: owner.name.clone(),
                tier,
                mode: keymap::Mode::Global,
                desc: b.description,
                keys: vec![b.key],
            });
        }
        let (user, read_problems) = self.overrides();
        // A folder's `.h7/config.toml [keys]` comes with the v2 runtime's
        // per-window bindings; until then nothing narrows.
        let mut map = keymap::resolve(&actions, &user, &keymap::Overrides::default());
        map.problems
            .splice(0..0, read_problems.into_iter().chain(problems));
        (map, origins)
    }

    /// `config.toml [keys]` as read, and what is wrong in it.
    fn overrides(&self) -> (keymap::Overrides, Vec<String>) {
        match &self.user_keys {
            Some(table) => keymap::Overrides::read(table),
            None => (keymap::Overrides::default(), Vec::new()),
        }
    }

    /// The keys bound here, as clients get them: each action's resolved
    /// keys, then the idle keys.
    fn bindings(&self) -> Vec<KeyBinding> {
        let (map, _) = self.keymap();
        let mut bindings: Vec<KeyBinding> = Vec::new();
        for b in &map.bindings {
            for key in &b.keys {
                bindings.push(KeyBinding {
                    key: key.clone(),
                    description: b.desc.clone(),
                    after_ms: None,
                    action: Some(b.action.clone()),
                });
            }
        }
        let idle = self.registered().into_iter().map(|(b, _)| b);
        bindings.extend(idle.filter(|b| b.after_ms.is_some()));
        bindings
    }

    /// The registered key that `key`, as a client sent it, runs, and the
    /// plugin whose it is when the key map says: the registered key of
    /// the action bound to it, or `key` itself. None for a registered key
    /// the user moved or unbound in `[keys]`.
    fn route(&self, key: &str) -> Option<(String, Option<String>)> {
        let (map, origins) = self.keymap();
        if let Some(b) = map
            .bindings
            .iter()
            .find(|b| b.keys.iter().any(|k| k == key))
        {
            let (key, plugin) = origins.get(&b.action)?;
            return Some((key.clone(), Some(plugin.clone())));
        }
        let moved = (map.bindings.iter()).any(|b| {
            b.source != keymap::Source::Default
                && origins.get(&b.action).is_some_and(|(k, _)| k == key)
        });
        (!moved).then(|| (key.to_string(), None))
    }

    /// The keys bound now to action `id` (`agents.threads`), for hints.
    fn keys_for(&self, id: &str) -> Vec<String> {
        self.keymap().0.keys_for(id)
    }

    /// What `open_agent`'s `back` names, as the key the window sends on
    /// Esc: an action id (`agents.threads`), or a key plugin `plugin`
    /// registered (`ctrl+b`); either goes to the action's first key now.
    /// None when that action has no key now. Anything else is kept.
    fn back_key(&self, plugin: &str, back: String) -> Option<String> {
        let (map, origins) = self.keymap();
        let action = if origins.contains_key(&back) {
            Some(back.clone())
        } else {
            let mine = (origins.iter()).find(|(_, (k, p))| *k == back && p == plugin);
            let any = || (origins.iter()).find(|(_, (k, _))| *k == back);
            mine.or_else(any).map(|(id, _)| id.clone())
        };
        match action {
            Some(id) => map.keys_for(&id).into_iter().next(),
            None => Some(back),
        }
    }

    /// The entry file of plugin `name`, e.g. `chats/init.luau`.
    fn file_of(&self, name: &str) -> String {
        match self.sources.get(name) {
            Some(Source::Code(file, ..)) => file.clone(),
            _ => format!("{name}.luau"),
        }
    }

    /// Whether plugin `owner` is a lazy plugin loading now: what it sets
    /// then that lasts (`h7/lazy_lasting`) is refused, with a notice.
    fn lazy_lasting(&mut self, owner: &PluginId, call: &str) -> bool {
        if !self.lazy.contains(&owner.name) || !self.stack.contains(&owner.name) {
            return false;
        }
        let file = self.file_of(&owner.name);
        self.show(UiPiece::Notice {
            text: format!(
                "script {file}: h7/lazy_lasting: a lazy plugin cannot call {call} as it \
                 loads (it would not show until its first use); remove lazy = true"
            ),
            level: Level::Warn,
        });
        true
    }

    /// Only global handlers need to opt in to a folder's events.
    fn bus_handlers<'a>(&'a self, event: &'a BusEvent) -> impl Iterator<Item = &'a Handler> {
        let needs_opt_in =
            self.setup.folder.is_none() && matches!(event.from.origin, Origin::Folder(_));
        self.handlers
            .iter()
            .filter(move |(kind, .., from_folders)| {
                *kind == event.kind && (!needs_opt_in || *from_folders)
            })
    }

    /// Plugin `id` is only a library here (see [`Setup::folder_only`]).
    fn library(&self, id: &PluginId) -> bool {
        self.setup.folder_only && !matches!(id.origin, Origin::Folder(_))
    }

    fn show(&mut self, piece: UiPiece) -> String {
        let ui_id = next_ui_id();
        match (self.window, &self.within) {
            // What lasts (a status segment, a panel, a theme) is the
            // thread's or the folder's, never one window's.
            (Some(window), _) if !lasting(&piece) => {
                self.windows.insert(ui_id.clone(), window);
            }
            (_, Some((_, to))) => {
                self.routes.insert(ui_id.clone(), to.clone());
            }
            _ => {
                if let Some(to) = &self.route {
                    self.routes.insert(ui_id.clone(), to.clone());
                }
            }
        }
        let script = if self.running.is_empty() {
            self.loading.clone()
        } else {
            self.running.clone()
        };
        self.output.push(Ui {
            ui_id: ui_id.clone(),
            piece,
            script,
        });
        ui_id
    }

    /// Shows pick `ui_id` again, under the same id: a window that never
    /// answered it (one that closed, or opened since) can. Once per batch.
    fn show_again(&mut self, ui_id: String, piece: UiPiece) {
        if self.output.iter().any(|ui| ui.ui_id == ui_id) {
            return;
        }
        let script = if self.running.is_empty() {
            self.loading.clone()
        } else {
            self.running.clone()
        };
        self.output.push(Ui {
            ui_id,
            piece,
            script,
        });
    }
}

/// A piece that stays for a thread or a folder, not for one window.
fn lasting(piece: &UiPiece) -> bool {
    matches!(
        piece,
        UiPiece::Status { .. }
            | UiPiece::Panel { .. }
            | UiPiece::Label { .. }
            | UiPiece::Theme { .. }
            | UiPiece::Motion { .. }
            | UiPiece::Words { .. }
            | UiPiece::Keys { .. }
    )
}

/// A Rust value as Lua sees it. A missing field (`None`) and a JSON `null`
/// are `nil`, never mlua's `NULL` userdata, so `agent.action or "x"` works
/// in every script.
pub(crate) fn to_lua<T: Serialize + ?Sized>(lua: &Lua, value: &T) -> mlua::Result<Value> {
    let options = mlua::serde::SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

static NEXT_UI_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh `ui_id`, unique in the process.
pub fn next_ui_id() -> String {
    format!("u{}", NEXT_UI_ID.fetch_add(1, Ordering::Relaxed))
}

static NEXT_CALL_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh id for an `h7.complete` or `h7.run` call, unique in the
/// process. A reload starts a new registry, but calls of the old scripts
/// still answer: their ids must never match a newer call's.
pub(crate) fn next_call_id() -> u64 {
    NEXT_CALL_ID.fetch_add(1, Ordering::Relaxed)
}

pub struct Scripts {
    setup: Rc<Setup>,
    lua: Lua,
    registry: Rc<RefCell<Registry>>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    /// Each plugin's files and their change times, by plugin name.
    plugin_stamps: BTreeMap<String, Stamps>,
    /// `config.toml`'s change time when the settings were last read.
    config_stamp: Option<SystemTime>,
    /// The `h7/legacy_setting` notes already said: each is said once, not
    /// again at every reload (`/plugin info` keeps showing it).
    legacy_said: RefCell<BTreeSet<String>>,
    /// The v1 plugins whose `h7/needs_migrate` notice was shown: once each,
    /// not again at every reload.
    migrate_said: RefCell<BTreeSet<String>>,
    /// Each plugin folder's `plugin.toml` and its change time (none: no
    /// such file): adding, editing or removing one reloads.
    manifest_stamps: Vec<(PathBuf, Option<SystemTime>)>,
    /// The deadline of the entry point that runs.
    gate: Rc<Gate>,
    faults: FaultBook,
    stats: StatsBook,
    consent: Consent,
    store: StoreBook,
    /// Lazy plugins that have loaded once: they load at start from then on,
    /// across reloads.
    loaded_lazy: BTreeSet<String>,
    /// A lazy plugin loaded since [`Scripts::take_activated`] last ran.
    activated: bool,
}

/// Which kind of entry point runs, for its budget.
#[derive(Clone, Copy)]
pub(crate) enum Entry {
    Event,
    Key,
    Call,
    /// A timer: a call's budget, an event's quiet errors.
    Timer,
    /// An approvals hook: an event's budget, cut to the time left before
    /// the gate's deadline.
    Approval(Duration),
}

impl Entry {
    /// Its name in a plugin's stats.
    fn kind(&self) -> &'static str {
        match self {
            Entry::Event => "event",
            Entry::Key => "key",
            Entry::Call => "call",
            Entry::Timer => "timer",
            Entry::Approval(_) => "approval",
        }
    }
}

/// What an entry point inherits from its caller.
#[derive(Clone, Default)]
struct Caller {
    size: Option<Size>,
    window: Option<u64>,
    /// A list's selected row, with its key.
    row: Option<String>,
    /// The bus depth of a deferred reply, otherwise zero.
    depth: u32,
}

/// The most slices one [`Scripts::settle`] runs: a plugin that spawns
/// forever never holds up the others.
const SETTLE_SLICES: usize = 1000;

/// The shortest `h7.every` period.
pub const MIN_EVERY: Duration = Duration::from_millis(250);
/// The most timers one plugin has at once.
pub const MAX_TIMERS: usize = 64;
/// The longest a timer waits, in ms: a day.
pub const MAX_DELAY_MS: u64 = 86_400_000;

/// An `h7.after` or `h7.every` timer.
struct Timer {
    due: Instant,
    /// The period of an `h7.every` timer.
    every: Option<Duration>,
    /// An `h7.after` callback continues the bus event that scheduled it.
    depth: u32,
    script: String,
    load_number: u64,
    owner: Rc<PluginId>,
    function: Function,
    /// The task of its last run, while that waits: an `h7.every` timer
    /// does not run again meanwhile.
    task: Option<u64>,
}

impl Scripts {
    /// Loads every `*.luau` file in `dirs`.
    pub fn load(dirs: Vec<PathBuf>) -> Scripts {
        Scripts::load_with(Setup {
            dirs,
            ..Setup::default()
        })
    }

    pub fn load_with(setup: Setup) -> Scripts {
        let stats = setup.stats.clone().unwrap_or_default();
        let store = setup.store.clone().unwrap_or_default();
        // A test case can reset its own fault history without changing
        // the book other runtimes share.
        let faults = if setup.testkit {
            FaultBook::new()
        } else {
            setup.faults.clone().unwrap_or_default()
        };
        let consent = setup.consent.clone().unwrap_or_default();
        let mut scripts = Scripts {
            setup: Rc::new(setup),
            lua: Lua::new(),
            registry: Rc::default(),
            stamps: Vec::new(),
            plugin_stamps: BTreeMap::new(),
            config_stamp: None,
            legacy_said: RefCell::default(),
            migrate_said: RefCell::default(),
            manifest_stamps: Vec::new(),
            gate: Rc::default(),
            faults,
            stats,
            consent,
            store,
            loaded_lazy: BTreeSet::new(),
            activated: false,
        };
        scripts.reload();
        scripts
    }

    /// The user's plugins that are plugin API v1 code and may not load
    /// ([`Setup::v1`]): each, with its other files, becomes unreadable
    /// with `h7/needs_migrate`, and its notice is shown once (and logged).
    /// A schema 3 folder is not one: this runtime refuses it in its own
    /// way, and the v2 runtime runs it.
    fn needs_migrate(
        &mut self,
        found: &[Found],
        sources: &mut BTreeMap<String, Source>,
    ) -> BTreeSet<String> {
        let Some(allowed) = self.setup.v1.clone() else {
            return BTreeSet::new();
        };
        let mut why: BTreeMap<String, String> = BTreeMap::new();
        for (name, source) in sources.iter() {
            let Source::Code(file, _, origin) = source else {
                continue;
            };
            if name.contains('/') || *origin == Origin::Builtin || allowed(name) {
                continue;
            }
            // The file that won the name: the last of its origin.
            let Some(f) =
                (found.iter().rev()).find(|f| f.entry && f.file == *file && f.origin == *origin)
            else {
                continue;
            };
            if f.src {
                continue;
            }
            why.insert(name.clone(), needs_migrate_why(name, &f.path));
        }
        for (module, source) in sources.iter_mut() {
            let plugin = module.split('/').next().unwrap_or_default();
            if let (Some(why), Source::Code(_, _, origin)) = (why.get(plugin), &*source) {
                *source = Source::Unreadable(why.clone(), origin.clone());
            }
        }
        for (name, why) in &why {
            if !self.migrate_said.borrow_mut().insert(name.clone()) {
                continue;
            }
            if let Some(log) = &self.setup.log {
                log(format!("plugin {name}: not loaded: {why}"));
            }
            self.registry.borrow_mut().show(UiPiece::Notice {
                text: format!("plugin {name}: not loaded: {why}"),
                level: Level::Warn,
            });
        }
        why.into_keys().collect()
    }

    /// The settings of every plugin that may load here (those in `order`,
    /// and libraries) whose folder's `plugin.toml` declares some, from the
    /// file that wins its name in `sources`. What is wrong with one is a
    /// notice; a schema-2 plugin whose manifest is wrong does not load (its
    /// name is returned).
    fn read_settings(
        &mut self,
        found: &[Found],
        sources: &BTreeMap<String, Source>,
    ) -> (settings::Book, Vec<String>, Vec<String>) {
        self.config_stamp = self.config_time();
        let core = self.setup.core.clone();
        self.registry.borrow_mut().user_keys = core.as_ref().and_then(|core| core.setting("keys"));
        let mut book = settings::Book::default();
        let mut refused = Vec::new();
        // Plugins refused for a manifest that is wrong: what needs one is
        // blocked, not missing a plugin.
        let mut invalid: BTreeSet<String> = BTreeSet::new();
        let mut notices = Vec::new();
        // Every manifest read, for the check of the plugins together.
        let mut set: Vec<(Rc<h7_manifest::Manifest>, h7_manifest::Origin, String)> = Vec::new();
        for (name, source) in sources {
            let Source::Code(file, _, origin) = source else {
                continue;
            };
            // The file that won the name: the last of its origin.
            let winner =
                (found.iter().rev()).find(|f| f.entry && f.file == *file && f.origin == *origin);
            let read = match winner {
                Some(f) => settings::manifest_for(&f.path, name, f.src),
                None => match self.setup.manifests.iter().find(|(n, _)| n == name) {
                    Some((_, m)) => settings::given(m, name),
                    None => continue,
                },
            };
            let set_origin = match origin {
                Origin::Builtin => h7_manifest::Origin::Builtin,
                Origin::Home => h7_manifest::Origin::Home,
                Origin::Folder(folder) => h7_manifest::Origin::Folder(folder.clone()),
                Origin::Dev(dir) => h7_manifest::Origin::Dev(dir.clone()),
            };
            match read {
                settings::Read::Nothing => {}
                settings::Read::Old(m) => {
                    book.read
                        .insert(name.clone(), (m.schema, m.version.to_string()));
                    book.about
                        .insert(name.clone(), (m.description.clone(), m.default));
                    set.push((Rc::new(*m), set_origin, file.clone()))
                }
                settings::Read::Invalid { schema_2, problems } => {
                    let then = if schema_2 {
                        "not loaded"
                    } else {
                        "loaded anyway"
                    };
                    for p in &problems {
                        notices.push(format!("script {file}: {p} ({then})"));
                    }
                    if schema_2 {
                        refused.push(name.clone());
                        invalid.insert(name.clone());
                        let first = problems.first().map(ToString::to_string);
                        let why = first.unwrap_or_else(|| "its plugin.toml is not valid".into());
                        book.why_not.insert(name.clone(), why);
                    }
                }
                settings::Read::Valid(m) => {
                    book.read
                        .insert(name.clone(), (m.schema, m.version.to_string()));
                    book.about
                        .insert(name.clone(), (m.description.clone(), m.default));
                    let (values, problems) = settings::effective(&m, core.as_deref());
                    for p in &problems {
                        let text = format!("script {file}: {p}");
                        let legacy = p.contains("h7/legacy_setting");
                        if !legacy || self.legacy_said.borrow_mut().insert(text.clone()) {
                            notices.push(text);
                        }
                    }
                    book.problems.insert(name.clone(), problems);
                    let m = Rc::new(*m);
                    set.push((Rc::clone(&m), set_origin, file.clone()));
                    book.plugins.insert(name.clone(), (m, values));
                }
            }
        }
        // The plugins together: the API and H7 they need, what they need
        // of each other, conflicts. Only a schema-2 plugin is checked: the
        // others take part as they are (a name and a version), never
        // blocked, so an old plugin loads as it always has.
        let order = {
            let v2 = |m: &h7_manifest::Manifest| m.schema >= 2;
            let mut members: Vec<(Rc<h7_manifest::Manifest>, h7_manifest::Origin, String)> =
                Vec::new();
            for (name, source) in sources {
                let Source::Code(file, _, origin) = source else {
                    continue;
                };
                if refused.contains(name) || name.contains('/') {
                    continue;
                }
                let set_origin = match origin {
                    Origin::Builtin => h7_manifest::Origin::Builtin,
                    Origin::Home => h7_manifest::Origin::Home,
                    Origin::Folder(folder) => h7_manifest::Origin::Folder(folder.clone()),
                    Origin::Dev(dir) => h7_manifest::Origin::Dev(dir.clone()),
                };
                let read = set.iter().find(|(m, _, _)| m.name == *name);
                let member = match read {
                    Some((m, _, _)) if v2(m) => Rc::clone(m),
                    Some((m, _, _)) => Rc::new(settings::passive(m)),
                    None => match settings::stub(name) {
                        Some(m) => Rc::new(m),
                        None => continue,
                    },
                };
                members.push((member, set_origin, file.clone()));
            }
            // A conflict with a plugin that is not checked blocks the one
            // that is.
            let all = members.clone();
            let present = |name: &str| all.iter().find(|(m, _, _)| m.name == name).cloned();
            let mut against_old: Vec<(String, String)> = Vec::new();
            for (m, _, file) in members.iter().filter(|(m, _, _)| v2(m)) {
                for (other, c) in &m.conflicts {
                    if let Some((o, _, _)) = present(other)
                        && !v2(&o)
                        && c.req.matches(&o.version)
                    {
                        let why = c
                            .reason
                            .as_deref()
                            .map(|r| format!(": {r}"))
                            .unwrap_or_default();
                        notices.push(format!(
                            "script {file}: h7/conflict: {} conflicts with {other}{why} (not loaded)",
                            m.name
                        ));
                        book.why_not.insert(
                            m.name.clone(),
                            format!("h7/conflict: it conflicts with {other}{why}"),
                        );
                        against_old.push((m.name.clone(), file.clone()));
                    }
                }
            }
            for (name, _) in &against_old {
                refused.push(name.clone());
            }
            members.retain(|(m, _, _)| !against_old.iter().any(|(n, _)| *n == m.name));
            let api = semver::Version::parse(API_VERSION).unwrap_or(semver::Version::new(1, 0, 0));
            let h7 = semver::Version::parse(env!("CARGO_PKG_VERSION"))
                .unwrap_or(semver::Version::new(0, 0, 0));
            // A plugin this runtime's API cannot run is refused before the
            // set is checked: it never loads, so its version must not
            // block a plugin that only may use it. One refused for a
            // conflict with an old plugin cannot load either.
            // One refused for its manifest cannot load either.
            let mut no_api: BTreeSet<String> = against_old.iter().map(|(n, _)| n.clone()).collect();
            no_api.extend(invalid.iter().cloned());
            for (m, _, file) in members.iter().filter(|(m, _, _)| v2(m)) {
                if m.h7.api.matches(&api) {
                    continue;
                }
                let name = &m.name;
                // Schema 3 has no [h7] api: its schema sets the API.
                let key = if m.schema >= 3 {
                    vec!["schema".into()]
                } else {
                    vec!["h7".into(), "api".into()]
                };
                let p = h7_manifest::Problem::core(
                    name,
                    "api_mismatch",
                    format!("{name} needs plugin API {}; this H7 has {api}", m.h7.api),
                )
                .with_key(key);
                notices.push(format!("script {file}: {p} (not loaded)"));
                book.why_not.insert(name.clone(), p.to_string());
                refused.push(name.clone());
                no_api.insert(name.clone());
            }
            members.retain(|(m, _, _)| !no_api.contains(&m.name));
            let pairs: Vec<(&h7_manifest::Manifest, &h7_manifest::Origin)> =
                members.iter().map(|(m, o, _)| (&**m, o)).collect();
            let mut check = h7_manifest::check_set(&pairs, &api, &h7);
            // Needing one of those is needing a plugin that cannot load,
            // not one that is missing.
            let missing_code = h7_manifest::Code::core("dep_missing");
            for (name, problems) in &mut check.blocked {
                for p in problems {
                    let Some(dep) = p.key.get(1).filter(|d| no_api.contains(*d)).cloned() else {
                        continue;
                    };
                    if p.code == missing_code {
                        *p = h7_manifest::Problem::core(
                            name,
                            "dep_blocked",
                            format!("{name} needs {dep}, which cannot load"),
                        )
                        .with_key(vec!["dependencies".into(), dep]);
                    }
                }
            }
            // A dependency that is installed but turned off is not
            // missing: the plugin is still not loaded, saying so as an old
            // plugin's `h7.require` does.
            let missing = h7_manifest::Code::core("dep_missing");
            let off = |p: &h7_manifest::Problem| -> Option<String> {
                let dep = p.key.get(1)?;
                (p.code == missing
                    && matches!(sources.get(dep), Some(Source::Disabled | Source::Off)))
                .then(|| {
                    format!(
                        "needs the {dep} plugin, which is turned off (plugins.disabled in config.toml)"
                    )
                })
            };
            for (name, problems) in &check.blocked {
                let Some((_, _, file)) = members.iter().find(|(m, _, _)| m.name == *name) else {
                    continue;
                };
                for p in problems {
                    notices.push(match off(p) {
                        Some(why) => format!("script {file}: {why}"),
                        None => format!("script {file}: {p} (not loaded)"),
                    });
                }
                if let Some(p) = problems.first() {
                    book.why_not
                        .insert(name.clone(), off(p).unwrap_or_else(|| p.to_string()));
                }
                refused.push(name.clone());
            }
            // What moves: the schema-2 plugins and what they need; the
            // others keep their places.
            let mut moving: BTreeSet<String> = BTreeSet::new();
            for (m, _, _) in members.iter().filter(|(m, _, _)| v2(m)) {
                moving.insert(m.name.clone());
                moving.extend(m.dependencies.keys().cloned());
            }
            // Where each is in the order: an optional one placed after the
            // plugin closes a cycle the order broke, so it is not waited for.
            let place: BTreeMap<String, usize> = (check.order.iter().enumerate())
                .map(|(i, name)| (name.clone(), i))
                .collect();
            let before = |dep: &str, name: &str| match (place.get(dep), place.get(name)) {
                (Some(d), Some(n)) => d < n,
                _ => true,
            };
            let wanted: Vec<String> = (check.order.into_iter())
                .filter(|name| moving.contains(name) && !refused.contains(name))
                .collect();
            // What each needs loads before it (`h7.require` or not). An
            // optional one that is refused does not load, so it is not
            // waited for.
            for (m, _, _) in members.iter().filter(|(m, _, _)| v2(m)) {
                let required: Vec<String> = (m.dependencies.iter())
                    .filter(|(dep, d)| {
                        !d.optional
                            || (present(dep).is_some()
                                && !refused.contains(*dep)
                                && before(dep, &m.name))
                    })
                    .map(|(dep, _)| dep.clone())
                    .collect();
                book.needs.insert(m.name.clone(), required);
            }
            wanted
        };
        // A refused plugin's settings are not watched.
        for name in &refused {
            book.plugins.remove(name);
            book.needs.remove(name);
        }
        let mut r = self.registry.borrow_mut();
        for text in notices {
            r.show(UiPiece::Notice {
                text,
                level: Level::Warn,
            });
        }
        (book, refused, order)
    }

    /// `config.toml`'s change time, with a core: an edit kept in memory
    /// for lack of room counts.
    fn config_time(&self) -> Option<SystemTime> {
        let core = self.setup.core.as_ref()?;
        h7_core::config::changed_at(core.h7_home())
    }

    /// Takes over what `old`'s plugins raised (a runtime built again in
    /// its place), with their rate limit.
    pub fn adopt_problems(&mut self, old: &Scripts) {
        let problems = std::mem::take(&mut old.registry.borrow_mut().problems);
        self.registry.borrow_mut().problems = problems;
        // And the legacy-setting notes it said.
        self.legacy_said
            .borrow_mut()
            .extend(old.legacy_said.borrow().iter().cloned());
        // And the needs-migrate notices.
        self.migrate_said
            .borrow_mut()
            .extend(old.migrate_said.borrow().iter().cloned());
    }

    /// Closes what `old`'s plugins had open (a runtime built again in its
    /// place, as for a changed config), each in the window that has it:
    /// the new plugins do not have those views.
    pub fn adopt_views(&mut self, old: &Scripts) {
        let views = std::mem::take(&mut old.registry.borrow_mut().views);
        let mut r = self.registry.borrow_mut();
        for ((window, key), view) in views {
            let ui_id = next_ui_id();
            if let Some(window) = window {
                r.windows.insert(ui_id.clone(), window);
            }
            r.output.push(Ui {
                ui_id,
                piece: UiPiece::Close { key },
                script: view.script,
            });
        }
    }

    /// Plugin `name`'s health: H7's checks, then its own `health()`'s.
    /// `None` when there is no plugin of that name here.
    pub fn health(&mut self, name: &str) -> Option<Vec<Check>> {
        use health::SLOW_LOAD_MS;
        let mut checks = Vec::new();
        let (source, id) = {
            let r = self.registry.borrow();
            let source = r.sources.get(name).cloned()?;
            (source, self.plugin_id(name))
        };
        {
            let r = self.registry.borrow();
            // The manifest.
            match r.settings.read.get(name) {
                Some((schema, version)) => checks.push(Check::ok(format!(
                    "plugin.toml: schema {schema}, version {version}"
                ))),
                None => checks.push(Check::at(Level::Info, "no plugin.toml in use")),
            }
            // Whether it loaded.
            match &source {
                Source::Code(..) if r.failed.contains(name) => {
                    checks.push(Check::at(Level::Error, "it did not load (see its notices)"))
                }
                Source::Code(..) if r.modules.contains_key(name) => {
                    checks.push(Check::ok("loaded"))
                }
                Source::Code(..) if r.lazy.contains(name) => {
                    checks.push(Check::ok("lazy: it loads on first use"))
                }
                Source::Code(..) => checks.push(Check::at(Level::Info, "not loaded yet")),
                Source::Disabled => checks.push(Check::at(
                    Level::Info,
                    "turned off in config.toml (plugins.disabled)",
                )),
                Source::Off => checks.push(
                    Check::at(Level::Error, "turned off after repeated errors").code("h7/faulted"),
                ),
                Source::Unreadable(why, _) if r.needs_migrate.contains(name) => checks.push(
                    Check::at(Level::Error, format!("not loaded: {why}")).code("h7/needs_migrate"),
                ),
                Source::Unreadable(why, _) => {
                    checks.push(Check::at(Level::Error, format!("not loaded: {why}")))
                }
            }
            // Its settings.
            for problem in r.settings.problems.get(name).into_iter().flatten() {
                let level = match problem.contains("h7/legacy_setting") {
                    true => Level::Info,
                    false => Level::Warn,
                };
                checks.push(Check::at(level, problem.clone()));
            }
            // Its permissions, and the programs it runs.
            if let Some(declared) = r.declared.get(name).filter(|d| !d.is_empty()) {
                let list: Vec<&str> = declared.iter().map(String::as_str).collect();
                checks.push(Check::ok(format!("permissions: {}", list.join(", "))));
            }
            for program in r.runs_declared.get(name).into_iter().flatten() {
                match h7_core::run::find(program, std::env::var_os("PATH")) {
                    Some(_) => checks.push(Check::ok(format!("runs {program}: found"))),
                    None => checks.push(Check::at(
                        Level::Warn,
                        format!("runs {program}: not found on PATH"),
                    )),
                }
            }
        }
        // Its costs and its last problems.
        let loaded = self.registry.borrow().modules.contains_key(name);
        if let Some(stats) = self.stats.get(&id) {
            if let Some(load) = stats.load.filter(|_| loaded) {
                let ms = load.as_millis();
                let text = format!("loads in {ms} ms");
                checks.push(if ms > SLOW_LOAD_MS {
                    Check::at(Level::Warn, text)
                } else {
                    Check::ok(text)
                });
            }
            if stats.errors > 0 || stats.overruns > 0 {
                checks.push(Check::at(
                    Level::Warn,
                    format!(
                        "{} errors, {} overruns since H7 started",
                        stats.errors, stats.overruns
                    ),
                ));
            }
        }
        for problem in self.problems(name).iter().rev().take(3) {
            checks
                .push(Check::at(problem.level, problem.message.clone()).code(problem.code.clone()));
        }
        // What it says itself.
        let hook = match self.registry.borrow().modules.get(name) {
            Some(Value::Table(module)) => {
                module.raw_get::<Option<Function>>("health").ok().flatten()
            }
            _ => None,
        };
        if let Some(hook) = hook {
            checks.extend(self.own_health(&id, hook));
        }
        Some(checks)
    }

    /// Runs plugin `id`'s `health(check)` under the call budget.
    fn own_health(&mut self, id: &Rc<PluginId>, hook: Function) -> Vec<Check> {
        let said: Rc<RefCell<Vec<Check>>> = Rc::default();
        let check = (|| -> mlua::Result<Table> {
            let check = self.lua.create_table()?;
            for (word, level) in [
                ("ok", None),
                ("info", Some(Level::Info)),
                ("warn", Some(Level::Warn)),
                ("error", Some(Level::Error)),
            ] {
                let said = Rc::clone(&said);
                check.set(
                    word,
                    self.lua.create_function(
                        move |_, (text, code): (String, Option<String>)| {
                            let text: String = text.chars().take(200).collect();
                            let mut line = Check {
                                level,
                                text,
                                code: None,
                            };
                            line.code = code;
                            let mut said = said.borrow_mut();
                            if said.len() < 50 {
                                said.push(line);
                            }
                            Ok(())
                        },
                    )?,
                )?;
            }
            Ok(check)
        })();
        let check = match check {
            Ok(check) => check,
            Err(e) => return vec![Check::at(Level::Error, format!("health(): {}", clean(&e)))],
        };
        // What it shows meanwhile is dropped: health answers in checks only.
        // So is anything it leaves to run later (a timer, a task): health
        // only answers.
        let (shown, timers, tasks) = {
            let r = self.registry.borrow();
            let last = |keys: Option<&u64>| keys.copied().unwrap_or(0);
            (
                r.output.len(),
                last(r.timers.keys().next_back()),
                last(r.tasks.keys().next_back()),
            )
        };
        let armed = self.gate.arm(self.setup.budgets.call);
        let result = hook.call::<()>(check);
        let trip = armed.and_then(|a| a.end());
        {
            let mut r = self.registry.borrow_mut();
            r.output.truncate(shown);
            r.timers.retain(|id, _| *id <= timers);
            r.tasks.retain(|id, _| *id <= tasks);
        }
        let mut checks = std::mem::take(&mut *said.borrow_mut());
        match (trip, result) {
            (Some(trip), _) => {
                checks.push(Check::at(
                    Level::Error,
                    format!("health() took longer than {} ms", trip.budget.as_millis()),
                ));
                self.stats.overran(id);
            }
            (None, Err(e)) => {
                checks.push(Check::at(Level::Error, format!("health(): {}", clean(&e))));
                self.stats.failed(id);
            }
            (None, Ok(())) => {}
        }
        checks
    }

    /// What plugin `id` costs (load and entry times, overruns, errors, its
    /// last log lines).
    pub fn stats(&self, id: &PluginId) -> Option<PluginStats> {
        self.stats.get(id)
    }

    /// The last problems plugin `name` raised (`ctx.problem`, `h7.fail`),
    /// oldest first.
    pub fn problems(&self, name: &str) -> Vec<Problem> {
        self.registry.borrow().problems.recent(name)
    }

    /// Whether `config.toml` changed since the plugins' settings and
    /// `[keys]` were read.
    pub fn settings_pending(&self) -> bool {
        self.config_time() != self.config_stamp
    }

    /// When `config.toml` changed: reads the plugins' settings again; one
    /// whose values changed gets `settings_changed` (`{ kind, keys }`), and
    /// all reload when a `reload = true` setting changed. A value newly
    /// wrong is a notice. A changed `[keys]` is read again
    /// ([`SettingsPoll::Rebound`]).
    pub fn settings_if_changed(&mut self) -> SettingsPoll {
        if !self.settings_pending() {
            return SettingsPoll::Same;
        }
        self.config_stamp = self.config_time();
        let core = self.setup.core.clone();
        let (changes, said) = self.registry.borrow_mut().settings.refresh(core.as_deref());
        if changes
            .values()
            .any(|c| matches!(c, settings::Change::Reload))
        {
            self.reload();
            return SettingsPoll::Reloaded;
        }
        let mut poll = SettingsPoll::Same;
        let keys = core.as_ref().and_then(|core| core.setting("keys"));
        let rebound = {
            let mut registry = self.registry.borrow_mut();
            let rebound = registry.user_keys != keys;
            registry.user_keys = keys;
            rebound
        };
        for (name, text) in said {
            let file = self.plugin_file(&name);
            self.registry.borrow_mut().show(UiPiece::Notice {
                text: format!("script {file}: {text}"),
                level: Level::Warn,
            });
            poll = SettingsPoll::Raised;
        }
        #[derive(Serialize)]
        struct Changed {
            kind: &'static str,
            keys: Vec<String>,
        }
        for (name, change) in changes {
            let settings::Change::Keys(keys) = change else {
                continue;
            };
            let handlers: Vec<_> = (self.registry.borrow().handlers.iter())
                .filter(|(wanted, _, owner, ..)| wanted == "settings_changed" && owner.name == name)
                .map(|(_, script, owner, f, ..)| (script.clone(), Rc::clone(owner), f.clone()))
                .collect();
            if handlers.is_empty() {
                continue;
            }
            poll = SettingsPoll::Raised;
            let event = Changed {
                kind: "settings_changed",
                keys,
            };
            let value = match to_lua(&self.lua, &event) {
                Ok(value) => value,
                Err(e) => {
                    self.error("h7", &e);
                    continue;
                }
            };
            env::freeze_deep(&value);
            for (script, owner, function) in handlers {
                self.call(
                    &owner,
                    &script,
                    &function,
                    None,
                    Entry::Event,
                    value.clone(),
                );
            }
        }
        if rebound { SettingsPoll::Rebound } else { poll }
    }

    /// How plugin `name`'s entry file is named in notices.
    fn plugin_file(&self, name: &str) -> String {
        match self.registry.borrow().sources.get(name) {
            Some(Source::Code(file, _, _)) => file.clone(),
            _ => format!("{name}/init.luau"),
        }
    }

    /// Reloads all scripts when a file was added, changed or removed.
    /// Whether a script file changed since the scripts loaded (what
    /// [`Scripts::reload_if_changed`] would reload for).
    pub fn changed(&self) -> bool {
        let found = scan(&self.dirs(), &self.setup.dev, self.setup.v2.as_deref());
        stamps(&found) != self.stamps || manifest_stamps(&found) != self.manifest_stamps
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let found = scan(&self.dirs(), &self.setup.dev, self.setup.v2.as_deref());
        if stamps(&found) == self.stamps && manifest_stamps(&found) == self.manifest_stamps {
            return false;
        }
        self.reload();
        true
    }

    fn reload(&mut self) {
        self.note_loaded_lazy();
        let (mut output, views, presence_owner, mut windows, lost) = {
            let mut old = self.registry.borrow_mut();
            // Every guard counts as lost until its plugin loads again: one
            // that now fails to load stays a guard nobody can pass.
            let mut lost = std::mem::take(&mut old.lost);
            lost.extend(old.approvals.iter().map(|(_, owner, _)| (**owner).clone()));
            (
                std::mem::take(&mut old.output),
                std::mem::take(&mut old.views),
                old.presence_owner.clone(),
                std::mem::take(&mut old.windows),
                lost,
            )
        };
        // Open screens and popups belonged to the old scripts: they close,
        // each in the window that has it.
        for ((window, key), view) in views {
            let ui_id = next_ui_id();
            if let Some(window) = window {
                windows.insert(ui_id.clone(), window);
            }
            output.push(Ui {
                ui_id,
                piece: UiPiece::Close { key },
                script: view.script,
            });
        }
        self.lua = Lua::new();
        // What plugins raised is kept across reloads (with its rate limit).
        let problems = std::mem::take(&mut self.registry.borrow_mut().problems);
        self.registry = Rc::new(RefCell::new(Registry {
            output,
            windows,
            problems,
            stats: self.stats.clone(),
            setup: Rc::clone(&self.setup),
            bypass: self.setup.bypass.clone(),
            consent: self.consent.clone(),
            store: self.store.clone(),
            lost,
            ..Registry::default()
        }));
        let found = scan(&self.dirs(), &self.setup.dev, self.setup.v2.as_deref());
        self.registry.borrow_mut().store_generations = self.store.generations(&found);
        self.stamps = stamps(&found);
        self.manifest_stamps = manifest_stamps(&found);
        self.plugin_stamps = plugin_stamps(&found);
        if self.setup.testkit {
            match testkit::install(&self.lua, &self.registry) {
                Ok(kit) => self.registry.borrow_mut().testkit = Some(kit),
                Err(e) => {
                    self.error("h7test", &e);
                    return;
                }
            }
        }
        if let Err(e) = env::test_clock_and_seed(&self.lua) {
            self.error("h7", &e);
        }
        match env::sandbox(&self.lua) {
            Ok(globals) => self.registry.borrow_mut().globals = Some(globals),
            Err(e) => {
                self.error("h7", &e);
                return;
            }
        }
        Gate::install(&self.gate, &self.lua);
        // Every script by name, in load order: the built-in, the bundled
        // ones, then the user's; a user's replaces a bundled one, and a
        // later folder's an earlier one's.
        let off = |name: &str| {
            self.setup
                .disabled
                .iter()
                .any(|d| module_name(d) == module_name(name))
        };
        let mut order = Vec::new();
        let mut sources = BTreeMap::new();
        if let Some(code) = self.setup.builtin {
            let name = module_name(BUILTIN).to_string();
            let source = Source::Code(BUILTIN.into(), code.into(), Origin::Builtin);
            sources.insert(name.clone(), source);
            order.push(name);
        }
        let users: BTreeSet<&str> = found
            .iter()
            .filter(|f| f.entry)
            .map(|f| f.name.as_str())
            .collect();
        for (file, code) in self.setup.bundled.clone() {
            let name = module_name(file).to_string();
            if users.contains(name.as_str()) {
                continue;
            }
            if off(&name) {
                sources.insert(name, Source::Disabled);
            } else {
                let source = Source::Code(file.into(), code.into(), Origin::Builtin);
                sources.insert(name.clone(), source);
                order.push(name);
            }
        }
        for f in &found {
            // The name is H7's own: a user's `builtin` would replace /help
            // and /quit and pass for H7's.
            if f.name.split('/').next() == Some(module_name(BUILTIN)) {
                if f.entry {
                    self.registry.borrow_mut().show(UiPiece::Notice {
                        text: format!(
                            "script {}: not loaded: the name builtin is H7's own",
                            f.file
                        ),
                        level: Level::Warn,
                    });
                }
                continue;
            }
            let source = if f.entry && off(&f.name) {
                Source::Disabled
            } else {
                match fs::read_to_string(&f.path) {
                    Ok(code) => Source::Code(f.file.clone(), code, f.origin.clone()),
                    Err(e) => Source::Unreadable(e.to_string(), f.origin.clone()),
                }
            };
            let disabled = matches!(source, Source::Disabled);
            sources.insert(f.name.clone(), source);
            if f.entry && !disabled {
                order.push(f.name.clone());
            }
        }
        // Plugin API v1 code does not load unless allowed (spec 20.1).
        let migrate = self.needs_migrate(&found, &mut sources);
        order.retain(|name| !migrate.contains(name));
        // A bridge stands in for a plugin no script here is: it loads
        // only when required (it is not in `order`).
        for (name, code) in &self.setup.bridges {
            if !sources.contains_key(*name) {
                let file = format!("{name}.luau");
                sources.insert(
                    name.to_string(),
                    Source::Code(file, code.to_string(), Origin::Builtin),
                );
            }
        }
        // A plugin turned off after faults stays off until its files change.
        let mut off = BTreeSet::new();
        for name in &order {
            let Some(Source::Code(_, _, origin)) = sources.get(name) else {
                continue;
            };
            let id = PluginId {
                name: name.clone(),
                origin: origin.clone(),
            };
            match self.faults.off_stamps(&id) {
                Some(was) if was == self.stamps_of(name) => {
                    off.insert(id);
                }
                Some(_) => self.faults.forget(&id),
                None => {}
            }
        }
        for id in &off {
            for (name, source) in sources.iter_mut() {
                if name.split('/').next() == Some(id.name.as_str()) {
                    *source = Source::Off;
                }
            }
        }
        order.retain(|name| !off.iter().any(|id| id.name == *name));
        // Libraries load only when a plugin here requires them.
        if self.setup.folder_only {
            // An unreadable one of the folder's is kept: it fails here, so
            // an approvals hook it had is lost, not gone.
            order.retain(|name| {
                matches!(
                    sources.get(name),
                    Some(
                        Source::Code(_, _, Origin::Folder(_))
                            | Source::Unreadable(_, Origin::Folder(_))
                    )
                )
            });
        }
        let (book, refused, wanted) = self.read_settings(&found, &sources);
        // The plugins with manifests load each after what it needs, in
        // the places they had among the others.
        // A name can be there twice (a folder's plugin over the home's):
        // its first place counts.
        let slots: Vec<usize> = (order.iter().enumerate())
            .filter(|(at, name)| wanted.contains(name) && !order[..*at].contains(name))
            .map(|(at, _)| at)
            .collect();
        let sorted: Vec<&String> = (wanted.iter())
            .filter(|name| order.contains(name))
            .collect();
        if slots.len() == sorted.len() {
            let sorted: Vec<String> = sorted.into_iter().cloned().collect();
            for (at, name) in slots.into_iter().zip(sorted) {
                order[at] = name;
            }
        }
        // A refused plugin does not load, nor do its other files (for a
        // plugin that requires them). It counts as failed: a guard it had
        // is lost, not gone.
        for (module, source) in sources.iter_mut() {
            let plugin = module.split('/').next().unwrap_or_default();
            if refused.iter().any(|r| r == plugin)
                && let Source::Code(_, _, origin) = source
            {
                let why = (book.why_not.get(plugin).cloned())
                    .unwrap_or_else(|| "its plugin.toml is not valid".to_string());
                *source = Source::Unreadable(why, origin.clone());
            }
        }
        order.retain(|name| !refused.contains(name));
        // A lazy plugin waits for its first use, unless it has had one.
        // Only a plugin that would load here counts (not a home library
        // in a folder's runtime). A test runtime loads its plugin at once.
        let lazy: BTreeSet<String> = (book.plugins.iter())
            .filter(|(name, (m, _))| {
                m.schema >= 2 && m.load.lazy && order.contains(name) && !self.setup.testkit
            })
            .map(|(name, _)| name.clone())
            .collect();
        order.retain(|name| !lazy.contains(name) || self.loaded_lazy.contains(name));
        {
            let mut r = self.registry.borrow_mut();
            r.lazy = lazy;
            r.sources = sources;
            r.off = off;
            r.settings = book;
            r.failed.extend(refused);
            r.needs_migrate = migrate;
        }
        // A script that needs another loads it first, from `h7.require`;
        // each loads once, and one that failed is not tried again.
        for name in order {
            let done = {
                let r = self.registry.borrow();
                r.modules.contains_key(&name) || r.failed.contains(&name)
            };
            if done {
                continue;
            }
            let armed = self.gate.arm(self.setup.budgets.load);
            let loaded = load_module(&self.lua, &self.registry, &name);
            let trip = armed.and_then(|a| a.end());
            if let Err(e) = loaded {
                // A file that could not be read; script errors are reported as they happen.
                if self.registry.borrow_mut().failed.insert(name.clone()) {
                    self.error(&format!("{name}.luau"), &e);
                }
            }
            if let Some(trip) = trip {
                // Its notice came as it failed to load.
                let owner = self.plugin_id(&name);
                self.tripped(&owner, trip, None);
            }
        }
        self.adopt_presence(presence_owner);
        // What files spawned while loading runs now.
        self.settle();
        self.settle_lost();
    }

    /// How many approvals hooks are registered, and the plugins whose hook
    /// was lost to faults (see [`Scripts::approvals`]).
    pub fn guards(&self) -> (usize, Vec<String>) {
        let r = self.registry.borrow();
        let lost = r.lost.iter().map(PluginId::label).collect();
        (r.approvals.len(), lost)
    }

    /// Takes on the lost approvals hooks of the runtime this one replaces
    /// (rebuilt with a new `plugins.disabled`): those still off or failing
    /// stay lost.
    pub fn adopt_lost(&mut self, lost: Vec<PluginId>) {
        self.registry.borrow_mut().lost.extend(lost);
        self.settle_lost();
    }

    /// The plugins whose approvals hook was lost, as they are kept.
    pub fn lost_guards(&self) -> Vec<PluginId> {
        self.registry.borrow().lost.iter().cloned().collect()
    }

    /// The plugins with an approvals hook, or one lost: for a runtime
    /// that replaces this one to [`Scripts::adopt_lost`], so a guard
    /// that no longer loads there is lost, not gone.
    pub fn guard_owners(&self) -> Vec<PluginId> {
        let r = self.registry.borrow();
        let hooked = r.approvals.iter().map(|(_, owner, _)| (**owner).clone());
        r.lost.iter().cloned().chain(hooked).collect()
    }

    /// A lost hook stays lost while its plugin is off or fails to load; one
    /// that loaded again, was disabled or was removed is no longer.
    fn settle_lost(&mut self) {
        let mut r = self.registry.borrow_mut();
        let (off, failed) = (r.off.clone(), r.failed.clone());
        r.lost
            .retain(|id| off.contains(id) || failed.contains(&id.name));
    }

    /// Asks every approvals hook about request `req`, in load order, each
    /// within the time left before `until`, and adds what each answered to
    /// `verdicts`. A hook that errors, overruns or answers something it may
    /// not counts as missing; `{verdict = "allow"}` counts as a pass: a
    /// hook can only narrow (see [`h7_core::gate`]).
    pub fn approvals(
        &mut self,
        req: &GateRequest,
        session: Option<&Session>,
        until: Instant,
        verdicts: &mut Verdicts,
    ) {
        let hooks = self.registry.borrow().approvals.clone();
        if hooks.is_empty() {
            return;
        }
        let table = match to_lua(&self.lua, &request_json(req)) {
            Ok(table) => table,
            Err(e) => {
                self.error("h7", &e);
                verdicts
                    .missing
                    .extend(hooks.iter().map(|(_, owner, _)| owner.label()));
                return;
            }
        };
        env::freeze_deep(&table);
        for (script, owner, function) in hooks {
            let label = owner.label();
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || self.registry.borrow().off.contains(&*owner) {
                verdicts.missing.push(label);
                continue;
            }
            let mut answer = None;
            let ran = self.run_sync(&owner, &script, session, Entry::Approval(left), |ctx| {
                let value: Value = function.call((table.clone(), ctx))?;
                answer = Some(narrowing(value)?);
                Ok(())
            });
            // An answer after the deadline counts as none, however it
            // got past the budget.
            let late = Instant::now() > until;
            match answer.filter(|_| ran && !late) {
                Some((narrow, choice, asked_allow)) => {
                    if asked_allow && let Some(log) = &self.setup.log {
                        log(format!(
                            "plugins: the {label} plugin answered allow to an approval; \
                             hooks can only narrow, so it counts as pass"
                        ));
                    }
                    let denied = matches!(narrow, Narrow::Deny { .. });
                    verdicts.answers.push((label, narrow, choice));
                    // A deny wins whatever the others say: they are not
                    // asked, so a slow one cannot make it late.
                    if denied {
                        return;
                    }
                }
                None => verdicts.missing.push(label),
            }
        }
    }

    /// The plugin whose activity shows on Discord, if one of these
    /// scripts showed one.
    pub fn presence_owner(&self) -> Option<String> {
        self.registry.borrow().presence_owner.clone()
    }

    /// Takes over the activity `owner` showed from scripts loaded before
    /// these (a reload, or the runtime a trusted folder replaced): it
    /// stays while `owner` loaded here, and is cleared when it did not
    /// (removed, turned off, failing to load, or no longer asking for
    /// `presence`). An activity these scripts showed as they loaded wins.
    pub fn adopt_presence(&mut self, owner: Option<String>) {
        let Some(owner) = owner else {
            return;
        };
        let mut r = self.registry.borrow_mut();
        if r.presence_owner.is_some() {
            return;
        }
        let kept = r.modules.contains_key(&owner)
            && (r.declared.get(&owner)).is_some_and(|d| d.contains("presence"));
        if kept {
            r.presence_owner = Some(owner);
        } else if let Some(presence) = &self.setup.presence {
            (presence.set)(None);
        }
    }

    /// Commands in the order a name is resolved in: built-ins first.
    /// The lazy plugins that have not loaded yet.
    pub fn lazy(&self) -> BTreeSet<String> {
        let registry = self.registry.borrow();
        registry
            .waiting()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// Whether a lazy plugin loaded since the last call: the events this
    /// runtime listens for may have changed.
    pub fn take_activated(&mut self) -> bool {
        let required = self.note_loaded_lazy();
        std::mem::take(&mut self.activated) || required
    }

    /// Notes the lazy plugins that loaded, by a trigger or another's
    /// `h7.require`, so they load at start from now on. Whether one is new.
    fn note_loaded_lazy(&mut self) -> bool {
        let r = self.registry.borrow();
        let new: Vec<String> = (r.lazy.iter())
            .filter(|name| r.modules.contains_key(*name) && !self.loaded_lazy.contains(*name))
            .cloned()
            .collect();
        drop(r);
        let any = !new.is_empty();
        self.loaded_lazy.extend(new);
        any
    }

    /// Loads lazy plugin `name` now, for `trigger` (a command, key, event
    /// kind or folder), under its own load budget and before the entry
    /// point that needs it is armed. A declared command or key it did not
    /// add is said (`h7/lazy_undeclared`).
    fn activate(&mut self, name: &str, trigger: &str) {
        let armed = self.gate.arm(self.setup.budgets.load);
        let loaded = load_module(&self.lua, &self.registry, name);
        let trip = armed.and_then(|a| a.end());
        if let Err(e) = loaded
            && self.registry.borrow_mut().failed.insert(name.to_string())
        {
            self.error(&format!("{name}.luau"), &e);
        }
        let owner = self.plugin_id(name);
        if let Some(trip) = trip {
            self.tripped(&owner, trip, None);
        }
        self.activated = true;
        {
            let mut r = self.registry.borrow_mut();
            r.stats
                .log(&owner, &format!("loaded on first use: {trigger}"));
            if r.modules.contains_key(name) {
                self.loaded_lazy.insert(name.to_string());
                let declared = (r.settings.plugins.get(name)).map(|(m, _)| Rc::clone(m));
                let file = r.file_of(name);
                if let Some(m) = declared {
                    let mut missing: Vec<String> = (m.commands.keys())
                        .filter(|c| {
                            !(r.commands.iter()).any(|(n, o, _)| n.name == **c && o.name == name)
                        })
                        .map(|c| format!("/{c}"))
                        .collect();
                    missing.extend(
                        (m.keys.keys())
                            .filter(|k| {
                                !(r.keys.iter()).any(|(b, _, o, _)| b.key == **k && o.name == name)
                            })
                            .map(|k| format!("the key {k}")),
                    );
                    for what in missing {
                        r.show(UiPiece::Notice {
                            text: format!(
                                "script {file}: h7/lazy_undeclared: plugin.toml declares {what}, \
                                 but the plugin did not add it"
                            ),
                            level: Level::Warn,
                        });
                    }
                }
            }
        }
        // What it spawned as it loaded runs now.
        self.settle();
    }

    /// Loads the lazy plugins `event` is a trigger for: its kind is in
    /// their `load.events`, or a session opened in a folder whose root
    /// matches their `load.files`.
    fn activate_for(&mut self, event: &impl Serialize) {
        let waiting = self.registry.borrow().waiting();
        if waiting.is_empty() {
            return;
        }
        let Ok(value) = serde_json::to_value(event) else {
            return;
        };
        let text = |name: &str| value.get(name).and_then(|v| v.as_str()).map(str::to_string);
        let kind = text("kind").or_else(|| text("type")).unwrap_or_default();
        let alias = (LEGACY_KINDS.iter()).find_map(|&(new, old)| match kind.as_str() {
            k if k == new => Some(old),
            k if k == old => Some(new),
            _ => None,
        });
        let cwd = (kind == OPENED).then(|| text("cwd")).flatten();
        for (name, m) in waiting {
            let trigger = if lazy::hears(&m, &kind, alias) {
                Some(kind.clone())
            } else {
                (cwd.as_deref())
                    .filter(|cwd| lazy::opens_at(&m, Path::new(cwd)))
                    .map(|cwd| format!("a session in {cwd}"))
            };
            if let Some(trigger) = trigger
                && self
                    .registry
                    .borrow()
                    .waiting()
                    .iter()
                    .any(|(n, _)| *n == name)
            {
                self.activate(&name, &trigger);
            }
        }
    }

    pub fn commands(&self) -> Vec<ScriptCommand> {
        let registry = self.registry.borrow();
        let mut commands: Vec<_> = registry.commands.iter().map(|(c, ..)| c.clone()).collect();
        // A lazy plugin's commands are there before it loads.
        for (name, m) in registry.waiting() {
            for (command, decl) in &m.commands {
                if !commands.iter().any(|c| c.name == *command) {
                    commands.push(ScriptCommand {
                        name: command.clone(),
                        description: decl.description.clone(),
                        script: registry.file_of(&name),
                        builtin: false,
                    });
                }
            }
        }
        commands.sort_by_key(|c| !c.builtin);
        commands
    }

    /// Runs command `name`, a built-in before a user's. False if no script
    /// has it.
    pub fn run_command(&mut self, name: &str, args: &str, session: Option<&Session>) -> bool {
        self.run_command_from(None, name, args, session)
    }

    /// [`Scripts::run_command`] for a command window `window` sent: what it
    /// shows goes to that window, as for a key.
    pub fn run_command_from(
        &mut self,
        window: Option<u64>,
        name: &str,
        args: &str,
        session: Option<&Session>,
    ) -> bool {
        // A lazy plugin loads for a command it declares that nothing here
        // has yet (a second one declaring it waits).
        let lazy = {
            let r = self.registry.borrow();
            let taken = r.commands.iter().any(|(c, ..)| c.name == name);
            (r.waiting().into_iter())
                .find(|(_, m)| !taken && m.commands.contains_key(name))
                .map(|(plugin, _)| plugin)
        };
        if let Some(plugin) = &lazy {
            self.activate(plugin, &format!("/{name}"));
        }
        let found = {
            let registry = self.registry.borrow();
            let mut matching: Vec<_> = registry
                .commands
                .iter()
                .filter(|(c, ..)| c.name == name)
                .collect();
            matching.sort_by_key(|(c, ..)| !c.builtin);
            (matching.first()).map(|(c, owner, f)| (c.script.clone(), Rc::clone(owner), f.clone()))
        };
        let Some((script, owner, function)) = found else {
            // One that loaded for it and did not add it said so: the
            // command is not typed into the chat.
            return lazy.is_some();
        };
        if self.registry.borrow().off.contains(&*owner) {
            return true;
        }
        self.with_ctx(
            &owner,
            &script,
            session,
            Caller {
                window,
                ..Caller::default()
            },
            Entry::Call,
            &function,
            args,
        );
        true
    }

    /// The theme, the motion and the working words scripts set and the
    /// keys they bound, for clients to keep. Without a script that sets
    /// one, an empty one: the client's own, so one a removed script set
    /// does not stay.
    pub fn lasting(&self) -> Vec<Ui> {
        let registry = self.registry.borrow();
        let bindings = registry.bindings();
        let theme = registry.theme.clone().unwrap_or(UiPiece::Theme {
            name: String::new(),
            colors: BTreeMap::new(),
        });
        let motion = registry.motion.clone().unwrap_or(UiPiece::Motion {
            tokens: BTreeMap::new(),
            easings: BTreeMap::new(),
            presets: BTreeMap::new(),
            reduced: false,
            fps: None,
        });
        let words = registry.words.clone().unwrap_or(UiPiece::Words {
            words: Vec::new(),
            every_ms: None,
            style: None,
        });
        [theme, motion, UiPiece::Keys { bindings }, words]
            .into_iter()
            .map(|piece| Ui {
                ui_id: next_ui_id(),
                piece,
                script: String::new(),
            })
            .collect()
    }

    /// The event kinds plugins here listen for: whether one listens for
    /// `*` (every kind but [`OPT_IN_KINDS`]), and the kinds named.
    pub fn wants(&self) -> (bool, BTreeSet<String>) {
        let registry = self.registry.borrow();
        let mut kinds: BTreeSet<String> = (registry.handlers.iter())
            .map(|(kind, ..)| kind.clone())
            .filter(|kind| !bus::is_bus_kind(kind))
            .collect();
        // What loads a lazy plugin: its events, and a session opening.
        for (_, m) in registry.waiting() {
            kinds.extend(m.load.events.iter().cloned());
            if !m.load.files.is_empty() {
                kinds.insert(OPENED.to_string());
            }
        }
        for (new, old) in LEGACY_KINDS {
            if kinds.contains(new) || kinds.contains(old) {
                kinds.extend([new.to_string(), old.to_string()]);
            }
        }
        (kinds.remove("*"), kinds)
    }

    /// [`Scripts::lasting`] of `base` with what `over` sets laid over it:
    /// its theme, motion and working words if it sets them, and its keys
    /// in place of `base`'s keys that are one of them or start or are
    /// started by one (`ctrl+b` and `ctrl+b x`): the folder's keys win.
    pub fn lasting_over(base: &Scripts, over: Option<&Scripts>) -> Vec<Ui> {
        let Some(over) = over else {
            return base.lasting();
        };
        let mut pieces = base.lasting();
        let top = over.registry.borrow();
        for ui in &mut pieces {
            match &mut ui.piece {
                UiPiece::Theme { .. } => {
                    if let Some(theme) = &top.theme {
                        ui.piece = theme.clone();
                    }
                }
                UiPiece::Motion { .. } => {
                    if let Some(motion) = &top.motion {
                        ui.piece = motion.clone();
                    }
                }
                UiPiece::Words { .. } => {
                    if let Some(words) = &top.words {
                        ui.piece = words.clone();
                    }
                }
                UiPiece::Keys { bindings } => {
                    let mine: Vec<KeyBinding> = top.bindings();
                    bindings.retain(|b| !mine.iter().any(|m| keymap::overlaps(&m.key, &b.key)));
                    bindings.extend(mine);
                }
                _ => {}
            }
        }
        pieces
    }

    /// What is wrong in `config.toml [keys]`, one line each.
    pub fn keymap_problems(&self) -> Vec<String> {
        Self::keymap_problems_over(self, None)
    }

    /// [`Scripts::keymap_problems`] for a window with `base`'s actions and
    /// `over`'s: both read the home's `[keys]`, so an id is unknown only
    /// when neither has the action, and a line both say is said once.
    pub fn keymap_problems_over(base: &Scripts, over: Option<&Scripts>) -> Vec<String> {
        let mut problems = Vec::new();
        let mut ids = BTreeSet::new();
        for scripts in std::iter::once(base).chain(over) {
            let registry = scripts.registry.borrow();
            let map = registry.keymap().0;
            ids.extend(map.bindings.into_iter().map(|b| b.action));
            for p in map.problems {
                if !problems.contains(&p) {
                    problems.push(p);
                }
            }
        }
        let user = base.registry.borrow().overrides().0;
        problems.extend(keymap::unknown(&ids, &user, &keymap::Overrides::default()));
        problems
    }

    /// A plugin here binds `key`.
    pub fn binds(&self, key: &str) -> bool {
        let registry = self.registry.borrow();
        let Some((key, plugin)) = registry.route(key) else {
            return false;
        };
        let key = key.as_str();
        let ours = |name: &str| plugin.as_deref().is_none_or(|p| p == name);
        (registry.keys.iter()).any(|(b, _, o, _)| b.key == key && ours(&o.name))
            || (registry.waiting().iter()).any(|(name, m)| ours(name) && m.keys.contains_key(key))
    }

    /// Screen or popup `view` is open here.
    pub fn shows(&self, view: &str) -> bool {
        self.shows_in(None, view)
    }

    /// Window `window` has screen, popup or list `view` open here: its
    /// own, or one every window shares.
    pub fn shows_in(&self, window: Option<u64>, view: &str) -> bool {
        let r = self.registry.borrow();
        let view = view.to_string();
        r.views.contains_key(&(window, view.clone())) || r.views.contains_key(&(None, view))
    }

    /// The files of the scripts loaded now, as [`Ui::script`] names them.
    pub fn loaded(&self) -> BTreeSet<String> {
        let registry = self.registry.borrow();
        registry
            .modules
            .keys()
            .filter_map(|name| match registry.sources.get(name) {
                Some(Source::Code(file, ..)) => Some(file.clone()),
                _ => None,
            })
            .collect()
    }

    /// Runs the script bound to `key`. False if none is.
    pub fn key(&mut self, key: &str, session: Option<&Session>, size: Size) -> bool {
        self.key_from(None, key, session, size)
    }

    /// Runs the script bound to `key`, which window `window` sent: what it
    /// shows (but what lasts) goes to that window alone, and the screens,
    /// popups and lists it opens are that window's. False if none is.
    pub fn key_from(
        &mut self,
        window: Option<u64>,
        key: &str,
        session: Option<&Session>,
        size: Size,
    ) -> bool {
        let Some((key, plugin)) = self.registry.borrow().route(key) else {
            return false;
        };
        let key = key.as_str();
        let ours = |name: &str| plugin.as_deref().is_none_or(|p| p == name);
        let lazy = {
            let r = self.registry.borrow();
            let taken = (r.keys.iter()).any(|(b, _, o, _)| b.key == key && ours(&o.name));
            (r.waiting().into_iter())
                .find(|(name, m)| !taken && ours(name) && m.keys.contains_key(key))
                .map(|(plugin, _)| plugin)
        };
        if let Some(plugin) = &lazy {
            self.activate(plugin, key);
        }
        let found = self
            .registry
            .borrow()
            .keys
            .iter()
            .rev()
            .find(|(b, _, o, _)| b.key == key && ours(&o.name))
            .map(|(_, script, owner, f)| (script.clone(), Rc::clone(owner), f.clone()));
        let Some((script, owner, function)) = found else {
            return lazy.is_some();
        };
        self.with_ctx(
            &owner,
            &script,
            session,
            Caller {
                size: Some(size),
                window,
                ..Caller::default()
            },
            Entry::Key,
            &function,
            (),
        );
        true
    }

    /// Passes `key` (or `tick`) to the open screen or popup `view`. False
    /// if it is not open or takes no keys. `close` says the window closed
    /// it itself (Ctrl+C): the view is gone before its script hears it.
    pub fn view_key(
        &mut self,
        view: &str,
        key: &str,
        session: Option<&Session>,
        size: Size,
    ) -> bool {
        self.view_key_from(None, view, key, session, size, None)
    }

    /// [`Scripts::view_key`] for a key window `window` sent: to its own
    /// view `view`, else to one every window shares. `row` is the row
    /// selected in a list (`ctx.row`).
    pub fn view_key_from(
        &mut self,
        window: Option<u64>,
        view: &str,
        key: &str,
        session: Option<&Session>,
        size: Size,
        row: Option<String>,
    ) -> bool {
        let found = {
            let mut registry = self.registry.borrow_mut();
            let slot = [(window, view.to_string()), (None, view.to_string())]
                .into_iter()
                .find(|slot| registry.views.contains_key(slot));
            let found = (slot.as_ref())
                .and_then(|slot| registry.views.get(slot))
                .map(|v| {
                    let session = v.session.clone().or_else(|| session.cloned());
                    (
                        v.script.clone(),
                        Rc::clone(&v.owner),
                        v.on_key.clone(),
                        session,
                    )
                });
            if key == CLOSED_KEY
                && let Some(slot) = &slot
            {
                registry.views.remove(slot);
            }
            found
        };
        let Some((script, owner, function, session)) = found else {
            return false;
        };
        let Some(function) = function else {
            return key == CLOSED_KEY;
        };
        let entry = Entry::Key;
        self.with_ctx(
            &owner,
            &script,
            session.as_ref(),
            Caller {
                size: Some(size),
                window,
                row,
                ..Caller::default()
            },
            entry,
            &function,
            key,
        );
        true
    }

    /// Passes an event to the scripts listening for its kind (or `*`, but
    /// not for an [`OPT_IN_KINDS`] kind). The kind is the event's `kind`
    /// field, or `type` for core events. Every
    /// handler gets the same read-only table, so none can change what the
    /// next one sees. A renamed kind ([`LEGACY_KINDS`]) also reaches the
    /// handlers of its other name, under that name.
    pub fn dispatch(&mut self, event: &impl Serialize, session: Option<&Session>) {
        self.activate_for(event);
        if self.registry.borrow().handlers.is_empty() {
            return;
        }
        let value = match to_lua(&self.lua, event) {
            Ok(value) => value,
            Err(e) => return self.error("h7", &e),
        };
        let field = |t: &Table, name: &str| t.get::<Option<String>>(name).ok().flatten();
        let (field_name, kind) = match value.as_table() {
            Some(t) => match field(t, "kind") {
                Some(kind) => ("kind", kind),
                None => ("type", field(t, "type").unwrap_or_default()),
            },
            None => ("kind", String::new()),
        };
        let alias = (LEGACY_KINDS.iter()).find_map(|&(new, old)| match kind.as_str() {
            k if k == new => Some(old),
            k if k == old => Some(new),
            _ => None,
        });
        let star = !opt_in(&kind);
        let handlers: Vec<_> = (self.registry.borrow().handlers.iter())
            .filter(|(wanted, ..)| {
                (star && wanted == "*") || *wanted == kind || Some(wanted.as_str()) == alias
            })
            .map(|(wanted, script, owner, f, _)| {
                let aliased = *wanted != kind && wanted != "*";
                (aliased, script.clone(), Rc::clone(owner), f.clone())
            })
            .collect();
        env::freeze_deep(&value);
        let mut renamed = None;
        for (aliased, script, owner, function) in handlers {
            let event = if aliased {
                if renamed.is_none() {
                    let copy = (to_lua(&self.lua, event)).and_then(|v| {
                        if let (Some(t), Some(alias)) = (v.as_table(), alias) {
                            t.set(field_name, alias)?;
                        }
                        Ok(v)
                    });
                    match copy {
                        Ok(copy) => {
                            env::freeze_deep(&copy);
                            renamed = Some(copy);
                        }
                        Err(e) => {
                            self.error("h7", &e);
                            continue;
                        }
                    }
                }
                renamed.clone().unwrap_or(Value::Nil)
            } else {
                value.clone()
            };
            self.call(&owner, &script, &function, session, Entry::Event, event);
        }
    }

    /// Answers pick-list `ui_id` with the chosen index (from 0) or `None`.
    /// False if no pick-list waits under that id.
    pub fn reply(&mut self, ui_id: &str, value: Option<u64>) -> bool {
        let Some(pick) = self.registry.borrow_mut().picks.remove(ui_id) else {
            return false;
        };
        let index = value.map(|i| i + 1);
        self.call(
            &pick.owner,
            &pick.script,
            &pick.function,
            pick.session.as_ref(),
            Entry::Call,
            index,
        );
        true
    }

    /// Hands a model call's answer (or why there is none) to the script
    /// that asked, as `{text = ...}` or `{error = ...}`. False if no call
    /// waits under `id` (its script was reloaded).
    pub fn completed(&mut self, id: u64, result: Result<String, String>) -> bool {
        let Some(waiting) = self.registry.borrow_mut().completions.remove(&id) else {
            return false;
        };
        let answer = match self.lua.create_table() {
            Ok(t) => t,
            Err(e) => {
                self.error(&waiting.script, &e);
                return true;
            }
        };
        let set = match result {
            Ok(text) => answer.set("text", text),
            Err(why) => answer.set("error", why),
        };
        if let Err(e) = set {
            self.error(&waiting.script, &e);
            return true;
        }
        self.call(
            &waiting.owner,
            &waiting.script,
            &waiting.function,
            waiting.session.as_ref(),
            Entry::Call,
            answer,
        );
        true
    }

    /// Calls back the script that started history job `id` with its answer
    /// or `{error}`. False if no script waits for it.
    pub fn scanned(&mut self, id: u64, result: Result<HistoryAnswer, String>) -> bool {
        let Some(waiting) = self.registry.borrow_mut().scans.remove(&id) else {
            return false;
        };
        let answer = match result {
            Ok(HistoryAnswer::Scan(batch)) => api::batch_table(&self.lua, batch),
            Ok(HistoryAnswer::Usage(rows)) => api::usage_table(&self.lua, rows),
            Err(why) => self.lua.create_table_from([("error", why)]),
        };
        match answer {
            Ok(answer) => self.call(
                &waiting.owner,
                &waiting.script,
                &waiting.function,
                waiting.session.as_ref(),
                Entry::Call,
                answer,
            ),
            Err(e) => self.error(&waiting.script, &e),
        }
        true
    }

    /// Answers `h7.plugins.registry` call `id` with what the registry has
    /// (one JSON object a line, as `h7 plugin available` writes them), or
    /// why not: the callback gets `{ plugins = {...} }` or `{ error }`.
    /// False if no call waits under `id` (its script was reloaded).
    pub fn registry_read(
        &mut self,
        id: u64,
        result: std::result::Result<Vec<String>, String>,
    ) -> bool {
        let Some(waiting) = self.registry.borrow_mut().registry_reads.remove(&id) else {
            return false;
        };
        if self.registry.borrow().failed.contains(&waiting.script) {
            return true;
        }
        let answer = (|| {
            let t = self.lua.create_table()?;
            match result {
                Ok(lines) => {
                    let list = self.lua.create_table()?;
                    for line in lines {
                        // Notes from the handler (a fallback branch, say)
                        // are not plugins.
                        let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) else {
                            continue;
                        };
                        if json.get("name").and_then(|n| n.as_str()).is_none() {
                            continue;
                        }
                        list.push(json::decode(&self.lua, &json)?)?;
                    }
                    json::mark_array(&self.lua, &list)?;
                    t.set("plugins", list)?;
                }
                Err(why) => t.set("error", why)?,
            }
            Ok(t)
        })();
        match answer {
            Ok(answer) => self.call(
                &waiting.owner,
                &waiting.script,
                &waiting.function,
                waiting.session.as_ref(),
                Entry::Call,
                answer,
            ),
            Err(e) => self.error(&waiting.script, &e),
        }
        true
    }

    /// Whether a plugin manager waits on a plugin's health.
    pub fn health_asked(&self) -> bool {
        !self.registry.borrow().health_asks.is_empty()
    }

    /// Answers the `h7.plugins.health` calls waiting: each callback gets
    /// `{ name, checks = { {level?, text, code?} } }` (`level` nil for a
    /// check that passed, else "error", "warn" or "info"), or `{ name,
    /// error }` for a plugin not here.
    pub fn answer_health(&mut self) {
        let asks = std::mem::take(&mut self.registry.borrow_mut().health_asks);
        for (name, waiting) in asks {
            // A manager that failed to load after asking gets no answer.
            if self.registry.borrow().failed.contains(&waiting.script) {
                continue;
            }
            let checks = self.health(&name);
            let answer = (|| {
                let t = self.lua.create_table()?;
                t.set("name", name.as_str())?;
                match checks {
                    Some(checks) => {
                        let list = self.lua.create_table()?;
                        for c in checks {
                            let item = self.lua.create_table()?;
                            if let Some(level) = c.level {
                                item.set("level", format!("{level:?}").to_lowercase())?;
                            }
                            item.set("text", c.text)?;
                            if let Some(code) = c.code {
                                item.set("code", code)?;
                            }
                            list.push(item)?;
                        }
                        crate::json::mark_array(&self.lua, &list)?;
                        t.set("checks", list)?;
                    }
                    None => t.set("error", format!("no plugin {name} here"))?,
                }
                Ok(t)
            })();
            match answer {
                Ok(answer) => self.call(
                    &waiting.owner,
                    &waiting.script,
                    &waiting.function,
                    waiting.session.as_ref(),
                    Entry::Call,
                    answer,
                ),
                Err(e) => self.error(&waiting.script, &e),
            }
        }
    }

    /// Hands a run's result (or why there is none) to the script that
    /// asked, as `{code, stdout, stderr}` or `{error}`. False if no run
    /// waits under `id` (its script was reloaded).
    pub fn ran(&mut self, id: u64, result: Result<RunOutput, String>) -> bool {
        let Some(waiting) = self.registry.borrow_mut().runs.remove(&id) else {
            return false;
        };
        let answer = (|| {
            let t = self.lua.create_table()?;
            match result {
                Ok(out) => {
                    t.set("code", out.code)?;
                    t.set("stdout", out.stdout)?;
                    t.set("stderr", out.stderr)?;
                }
                Err(why) => t.set("error", why)?,
            }
            Ok::<_, mlua::Error>(t)
        })();
        match answer {
            Ok(answer) => self.call(
                &waiting.owner,
                &waiting.script,
                &waiting.function,
                waiting.session.as_ref(),
                Entry::Call,
                answer,
            ),
            Err(e) => self.error(&waiting.script, &e),
        }
        true
    }

    /// Hands an HTTP request's response (or its error) to the plugin
    /// that made it, as its future's result. False if no request waits
    /// under `id` (its plugin was reloaded or turned off).
    pub fn fetched(
        &mut self,
        id: u64,
        result: std::result::Result<HttpResponse, error::H7Error>,
    ) -> bool {
        let Some(waiting) = self.registry.borrow_mut().fetches.remove(&id) else {
            return false;
        };
        let values = match result {
            Ok(response) => {
                http::response(&self.lua, response).map(|t| (Value::Table(t), Value::Nil))
            }
            Err(e) => task::failure(&self.lua, &e),
        };
        match values {
            Ok((value, error)) => {
                task::resolve(
                    &mut self.registry.borrow_mut(),
                    &waiting.state,
                    value,
                    error,
                );
            }
            Err(e) => {
                let script = api::script_of(&self.registry.borrow(), &waiting.owner);
                self.error(&script, &e);
            }
        }
        true
    }

    /// What scripts showed since the last call, errors as `error` notices.
    pub fn take_output(&mut self) -> Vec<Ui> {
        self.take_output_for(|| true)
    }

    /// With no sessions in a folder, keep its unaddressed output for the
    /// next session. Pieces for a specific thread or window can go now.
    pub fn take_output_for(&mut self, has_sessions: impl FnOnce() -> bool) -> Vec<Ui> {
        self.settle();
        let r = &mut *self.registry.borrow_mut();
        if r.output.is_empty() || has_sessions() {
            return std::mem::take(&mut r.output);
        }
        if r.routes.is_empty() && r.windows.is_empty() {
            return Vec::new();
        }
        r.output
            .extract_if(.., |ui| {
                r.routes.contains_key(&ui.ui_id) || r.windows.contains_key(&ui.ui_id)
            })
            .collect()
    }

    /// Events emitted here since the last call, in delivery order. Drain
    /// these after each job, even when there are no other runtimes.
    pub fn take_outgoing(&mut self) -> Vec<BusEvent> {
        std::mem::take(&mut self.registry.borrow_mut().outgoing)
    }

    /// Whether a handler here listens for `event`, so the host can skip
    /// copying its payload and collecting output when nobody does.
    pub fn hears_bus(&self, event: &BusEvent) -> bool {
        self.registry.borrow().bus_handlers(event).next().is_some()
    }

    /// Queues an event from another runtime for the same delivery as a
    /// local emit. Only new emits by its handlers can travel on.
    /// At [`bus::MAX_QUEUED`] the incoming event is dropped and logged.
    /// The host does not retry it.
    pub fn deliver_from_elsewhere(&mut self, event: BusEvent) {
        // A folder's event already reached its own folder locally.
        if self.setup.folder.is_some() && matches!(event.from.origin, Origin::Folder(_)) {
            return;
        }
        if bus::full(&self.registry.borrow()) {
            if let Some(log) = &self.setup.log {
                log(format!(
                    "plugins: dropped incoming bus event {} (queue full at {})",
                    event.kind,
                    bus::MAX_QUEUED
                ));
            }
            return;
        }
        self.registry.borrow_mut().bus.push_back(bus::Emitted {
            event,
            script: None,
        });
        self.settle();
    }

    /// When the next timer is due, a store flush needs checking or a
    /// waiting task runs out of time ([`WALL`]). Work left by a bounded scheduler or
    /// fan-out pass is due now.
    pub fn next_timer(&self) -> Option<Instant> {
        let r = self.registry.borrow();
        if !r.ready.is_empty() || !r.bus.is_empty() || !r.outgoing.is_empty() {
            return Some(r.now());
        }
        let timers = r.timers.values().map(|t| t.due);
        timers
            .chain(r.tasks.values().map(|t| t.wall))
            .chain(r.flushes.iter().map(|f| f.due))
            .min()
    }

    /// Resolves completed flushes and runs due timers, oldest due first,
    /// each with a `ctx` about no session. An `h7.every` timer is due again
    /// a period after it was (or after now, when it fell behind). True
    /// for a completed flush or a due timer.
    pub fn run_timers(&mut self) -> bool {
        let now = self.registry.borrow().now();
        // Flushes are on the real clock: the disk is.
        let flushed = store::poll(&self.lua, &mut self.registry.borrow_mut(), Instant::now());
        self.expire_tasks(now);
        let mut due: Vec<(Instant, u64)> = (self.registry.borrow().timers.iter())
            .filter(|(_, t)| t.due <= now)
            .map(|(id, t)| (t.due, *id))
            .collect();
        due.sort();
        let ran = flushed || !due.is_empty();
        for (_, id) in due {
            // One that ran before may have cancelled it.
            let found = {
                let mut r = self.registry.borrow_mut();
                let r = &mut *r;
                match r.timers.get_mut(&id) {
                    // Its last run still waits: this one is skipped.
                    Some(timer) if timer.task.is_some_and(|t| r.tasks.contains_key(&t)) => {
                        if let Some(every) = timer.every {
                            timer.due = (timer.due + every).max(now);
                        }
                        None
                    }
                    Some(timer) => {
                        let found = (
                            timer.script.clone(),
                            Rc::clone(&timer.owner),
                            timer.function.clone(),
                            timer.depth,
                        );
                        match timer.every {
                            Some(every) => timer.due = (timer.due + every).max(now),
                            None => {
                                r.timers.remove(&id);
                            }
                        }
                        Some(found)
                    }
                    None => None,
                }
            };
            let Some((script, owner, function, depth)) = found else {
                continue;
            };
            let parked = self.with_ctx(
                &owner,
                &script,
                None,
                Caller {
                    depth,
                    ..Caller::default()
                },
                Entry::Timer,
                &function,
                (),
            );
            if let Some(timer) = self.registry.borrow_mut().timers.get_mut(&id) {
                timer.task = parked;
            }
        }
        ran
    }

    /// Of what [`Scripts::take_output`] gives, the pieces shown inside
    /// `h7.with`, by `ui_id`: the hub id of the thread each goes to.
    pub fn take_routes(&mut self) -> BTreeMap<String, String> {
        std::mem::take(&mut self.registry.borrow_mut().routes)
    }

    /// Of what [`Scripts::take_output`] gives, the pieces shown for one
    /// window (from its key or command, or inside `h7.window`), by
    /// `ui_id`: that window. They go to it alone.
    pub fn take_windows(&mut self) -> BTreeMap<String, u64> {
        std::mem::take(&mut self.registry.borrow_mut().windows)
    }

    /// Calls a script's function with `(arg, ctx)`, reporting an error.
    fn call(
        &self,
        owner: &Rc<PluginId>,
        script: &str,
        function: &Function,
        session: Option<&Session>,
        entry: Entry,
        arg: impl mlua::IntoLua,
    ) {
        // A plugin turned off meanwhile (by an earlier handler) is not called.
        if self.registry.borrow().off.contains(&**owner) {
            return;
        }
        self.with_ctx(
            owner,
            script,
            session,
            Caller::default(),
            entry,
            function,
            arg,
        );
    }

    /// Runs `function(arg, ctx)`, an entry point of plugin `owner`, as a
    /// task with a fresh `ctx` and its budget, reporting an error. `owner`
    /// is the acting plugin meanwhile. The task's id if it waits (parked).
    #[allow(clippy::too_many_arguments)]
    fn with_ctx(
        &self,
        owner: &Rc<PluginId>,
        script: &str,
        session: Option<&Session>,
        from: Caller,
        entry: Entry,
        function: &Function,
        arg: impl mlua::IntoLuaMulti,
    ) -> Option<u64> {
        if !self.registry.borrow().test_step() {
            return None;
        }
        let ctx = task::EntryCtx {
            session: session.cloned(),
            own: session.cloned(),
            window: from.window,
            row: from.row,
            depth: from.depth,
            ..task::EntryCtx::default()
        };
        let parked = match self.lua.create_thread(function.clone()) {
            Ok(thread) => {
                let id = self.registry.borrow_mut().next_task_id();
                let task = task::Task {
                    owner: Rc::clone(owner),
                    script: script.to_string(),
                    thread,
                    ctx,
                    entry,
                    wall: self.registry.borrow().now() + task::WALL,
                    future: None,
                };
                let lua = &self.lua;
                self.slice(id, task, Some(from.size), |ctx| {
                    let mut args = arg.into_lua_multi(lua)?;
                    args.extend(ctx.map(Value::Table));
                    Ok(args)
                })
            }
            Err(e) => {
                self.error(script, &e);
                None
            }
        };
        self.settle();
        parked
    }

    /// Runs `f`, an approvals hook of plugin `owner`, at once and to its
    /// end (it answers now, so it cannot wait: `:await()` there throws
    /// `h7/not_async`), with a fresh `ctx` and its budget, reporting an
    /// error. True if it ran to the end in time.
    fn run_sync(
        &self,
        owner: &Rc<PluginId>,
        script: &str,
        session: Option<&Session>,
        entry: Entry,
        f: impl FnOnce(mlua::Table) -> mlua::Result<()>,
    ) -> bool {
        let outer = {
            let mut r = self.registry.borrow_mut();
            (
                std::mem::replace(&mut r.running, script.into()),
                std::mem::replace(&mut r.session, session.cloned()),
                r.acting.replace(Rc::clone(owner)),
                std::mem::replace(&mut r.own, session.cloned()),
                r.window.take(),
                r.row.take(),
            )
        };
        let budgets = &self.setup.budgets;
        let budget = match entry {
            Entry::Event => budgets.event,
            Entry::Key => budgets.key,
            Entry::Call | Entry::Timer => budgets.call,
            Entry::Approval(left) => budgets.event.min(left),
        };
        let armed = match entry {
            // The gate waits no longer than this for it.
            Entry::Approval(left) => self.gate.arm_until(budget, left),
            _ => self.gate.arm(budget),
        };
        let outer_entry = armed.is_some();
        let started = Instant::now();
        let result =
            api::context(&self.lua, &self.registry, owner, script, session, None).and_then(f);
        let trip = armed.and_then(|a| a.end());
        if outer_entry {
            self.stats.entered(owner, entry.kind(), started.elapsed());
        }
        {
            let mut r = self.registry.borrow_mut();
            let (running, session, acting, own, window, row) = outer;
            r.running = running;
            r.session = session;
            r.acting = acting;
            r.own = own;
            r.window = window;
            r.row = row;
        }
        let ran = match (trip, result) {
            (Some(trip), _) => {
                self.tripped(owner, trip, Some(budgets.quiet));
                false
            }
            (None, Err(e)) => {
                self.faulted(owner, script, &clean(&e), budgets.quiet);
                false
            }
            (None, Ok(())) => true,
        };
        // What it spawned or woke runs now.
        self.settle();
        ran
    }

    /// Runs one slice of task `id`: its registry state restored, its
    /// budget armed, its thread resumed with `args`. With `ctx` (an entry
    /// point's first slice, with its window's size), `args` also gets a
    /// fresh `ctx` table, made with the entry's state set. Parks it again
    /// if it waits; else it is done, and its future (if any) resolved. The
    /// task's id if it parked.
    fn slice(
        &self,
        id: u64,
        task: task::Task,
        ctx: Option<Option<Size>>,
        args: impl FnOnce(Option<Table>) -> mlua::Result<MultiValue>,
    ) -> Option<u64> {
        let gone = if self.registry.borrow().off.contains(&*task.owner) {
            Some("the plugin is turned off")
        } else if task.thread.status() != ThreadStatus::Resumable {
            // Resumed by other code than H7 meanwhile, and ended.
            Some("the task was resumed by something other than H7")
        } else {
            None
        };
        if let Some(why) = gone {
            if let Some(future) = &task.future {
                let off = error::H7Error::new(error::Code::Cancelled, why);
                let _ = task::cancel_with(&self.lua, &self.registry, future, &off);
            }
            return None;
        }
        // Run from `settle`, after the entry point that started it: what it
        // shows goes to its own thread, not the one of the job under way.
        let route = match (&task.ctx.session, &self.setup.id_of) {
            (Some(session), Some(id_of)) if self.registry.borrow().settling => id_of(session),
            _ => None,
        };
        let outer = {
            let mut r = self.registry.borrow_mut();
            (
                std::mem::replace(&mut r.route, route),
                std::mem::replace(&mut r.resuming, true),
                std::mem::replace(&mut r.running, task.script.clone()),
                std::mem::replace(&mut r.session, task.ctx.session.clone()),
                r.acting.replace(Rc::clone(&task.owner)),
                std::mem::replace(&mut r.own, task.ctx.own.clone()),
                std::mem::replace(&mut r.window, task.ctx.window),
                std::mem::replace(&mut r.row, task.ctx.row.clone()),
                std::mem::replace(&mut r.within, task.ctx.within.clone()),
                r.current_task
                    .replace((id, task.thread.clone(), Rc::clone(&task.owner))),
                std::mem::replace(&mut r.bus_depth, task.ctx.depth),
            )
        };
        let budgets = &self.setup.budgets;
        let budget = match task.entry {
            Entry::Event => budgets.event,
            Entry::Key => budgets.key,
            Entry::Call | Entry::Timer => budgets.call,
            Entry::Approval(left) => budgets.event.min(left),
        };
        let armed = match task.entry {
            // The gate waits no longer than this for it.
            Entry::Approval(left) => self.gate.arm_until(budget, left),
            _ => self.gate.arm(budget),
        };
        let outer_entry = armed.is_some();
        let started = Instant::now();
        let ctx = match ctx {
            Some(size) => api::context(
                &self.lua,
                &self.registry,
                &task.owner,
                &task.script,
                task.ctx.session.as_ref(),
                size,
            )
            .map(Some),
            None => Ok(None),
        };
        let result = ctx
            .and_then(args)
            .and_then(|args| task.thread.resume::<MultiValue>(args));
        let trip = armed.and_then(|a| a.end());
        if outer_entry {
            self.stats
                .entered(&task.owner, task.entry.kind(), started.elapsed());
        }
        {
            let mut r = self.registry.borrow_mut();
            let (
                route,
                resuming,
                running,
                session,
                acting,
                own,
                window,
                row,
                within,
                current,
                bus_depth,
            ) = outer;
            r.bus_depth = bus_depth;
            r.route = route;
            r.resuming = resuming;
            r.running = running;
            r.session = session;
            r.acting = acting;
            r.own = own;
            r.window = window;
            r.row = row;
            r.within = within;
            r.current_task = current;
        }
        // Errors from handlers are told at most every `quiet`; one the
        // user caused (a command, a key) always is.
        let quiet = match task.entry {
            Entry::Event | Entry::Timer | Entry::Approval(_) => budgets.quiet,
            Entry::Key | Entry::Call => Duration::ZERO,
        };
        let failed = |code: error::Code, why: &str| {
            if let Some(future) = &task.future {
                let _ = task::cancel_with(
                    &self.lua,
                    &self.registry,
                    future,
                    &error::H7Error::new(code, why),
                );
            }
        };
        match (trip, result) {
            (Some(trip), _) => {
                let why = format!("took longer than {} ms", trip.budget.as_millis());
                self.tripped(&task.owner, trip, Some(quiet));
                failed(error::Code::DeadlineExceeded, &why);
                None
            }
            (None, Err(e)) => {
                let why = clean(&e);
                self.faulted(&task.owner, &task.script, &why, quiet);
                failed(error::Code::Internal, &why);
                None
            }
            (None, Ok(values)) if task.thread.status() == ThreadStatus::Resumable => {
                if !task::is_await(&self.lua, &values) {
                    let why = "yielded outside a future's :await(); a task waits only on futures";
                    self.faulted(&task.owner, &task.script, why, quiet);
                    failed(error::Code::NotAsync, why);
                    return None;
                }
                // Cancelled meanwhile (its own future): it never resumes.
                if (task.future.as_ref()).is_some_and(|f| f.borrow().result.is_some()) {
                    return None;
                }
                let mut r = self.registry.borrow_mut();
                if Some(id) != r.test_driver() && r.tasks_of(&task.owner) >= task::MAX_PARKED {
                    drop(r);
                    let why = format!(
                        "has more than {} tasks waiting; this one was stopped",
                        task::MAX_PARKED
                    );
                    self.faulted(&task.owner, &task.script, &why, quiet);
                    failed(error::Code::TooMany, &why);
                    return None;
                }
                r.tasks.insert(id, task);
                Some(id)
            }
            (None, Ok(values)) => {
                if let Some(future) = &task.future {
                    // `(value, error)`, as the function returned them.
                    let mut values = values.into_iter();
                    let value = values.next().unwrap_or(Value::Nil);
                    let error = values.next().unwrap_or(Value::Nil);
                    task::resolve(&mut self.registry.borrow_mut(), future, value, error);
                }
                None
            }
        }
    }

    /// Runs what became ready (tasks resumed, tasks spawned, callbacks),
    /// until nothing is, or [`SETTLE_SLICES`] ran: what is left runs on
    /// the next call (`next_timer` says it is due now). Only from the top:
    /// never inside another entry point.
    fn settle(&self) {
        {
            let mut r = self.registry.borrow_mut();
            if r.settling || r.current_task.is_some() {
                return;
            }
            r.settling = true;
        }
        let mut slices = 0;
        // Ready work and bus events take turns, so neither starves.
        let mut bus_turn = false;
        while slices < SETTLE_SLICES {
            slices += 1;
            bus_turn = !bus_turn;
            let (next, emitted) = {
                let mut r = self.registry.borrow_mut();
                if r.ready.is_empty() && r.bus.is_empty() {
                    break;
                }
                if !r.test_step() {
                    // The case failed. Its queue must not run in the next case.
                    r.ready.clear();
                    r.bus.clear();
                    break;
                }
                match (bus_turn || r.ready.is_empty()).then(|| r.bus.pop_front()) {
                    Some(Some(emitted)) => {
                        r.bus_in_flight = true;
                        (None, Some(emitted))
                    }
                    _ => (r.ready.pop_front(), None),
                }
            };
            if let Some(bus::Emitted { event, script }) = emitted {
                // Each handler counts as a slice.
                slices += self.deliver(&event).saturating_sub(1);
                let mut r = self.registry.borrow_mut();
                r.bus_in_flight = false;
                if script.is_some() && !self.setup.testkit {
                    r.outgoing.push(event);
                }
                continue;
            }
            let Some(next) = next else {
                break;
            };
            let (id, args) = match next {
                task::Ready::Start(id) => (id, MultiValue::new()),
                task::Ready::Resume(id, value, error) => {
                    (id, MultiValue::from_vec(vec![value, error]))
                }
                task::Ready::Call(call, args, with_ctx) => {
                    self.call_ready(call, args, with_ctx);
                    continue;
                }
            };
            let Some(task) = self.registry.borrow_mut().tasks.remove(&id) else {
                continue;
            };
            if task.wall <= self.registry.borrow().now() {
                self.expire(task);
                continue;
            }
            self.slice(id, task, None, |_| Ok(args));
        }
        self.registry.borrow_mut().settling = false;
    }

    /// Hands bus event `emitted` to every handler of its kind, each as a
    /// task with its own read-only copy of the payload, and `ctx.from`
    /// and `ctx.depth`.
    /// How many handlers it ran: each counts as a slice.
    fn deliver(&self, emitted: &BusEvent) -> usize {
        let handlers: Vec<_> = self
            .registry
            .borrow()
            .bus_handlers(emitted)
            .map(|(_, script, owner, f, _)| (script.clone(), Rc::clone(owner), f.clone()))
            .collect();
        let count = handlers.len();
        for (script, owner, function) in handlers {
            let thread = match self.lua.create_thread(function) {
                Ok(thread) => thread,
                Err(e) => {
                    self.error(&script, &e);
                    continue;
                }
            };
            let id = self.registry.borrow_mut().next_task_id();
            let task = task::Task {
                owner,
                script,
                thread,
                ctx: task::EntryCtx {
                    depth: emitted.depth,
                    ..task::EntryCtx::default()
                },
                entry: Entry::Event,
                wall: self.registry.borrow().now() + task::WALL,
                future: None,
            };
            let (lua, from, payload, depth) =
                (&self.lua, &emitted.from, &emitted.payload, emitted.depth);
            self.slice(id, task, Some(None), |ctx| {
                let payload = json::decode(lua, payload)?;
                env::freeze_deep(&payload);
                let mut args = MultiValue::from_vec(vec![payload]);
                if let Some(ctx) = ctx {
                    ctx.raw_set("from", bus::from_table(lua, from)?)?;
                    ctx.raw_set("depth", depth)?;
                    args.push_back(Value::Table(ctx));
                }
                Ok(args)
            });
        }
        count
    }

    /// Runs a callback from [`Scripts::settle`] as a task of its own.
    fn call_ready(&self, call: task::DoneCall, args: Vec<Value>, with_ctx: bool) {
        let task::DoneCall {
            function,
            owner,
            script,
            ctx,
        } = call;
        let thread = match self.lua.create_thread(function) {
            Ok(thread) => thread,
            Err(e) => return self.error(&script, &e),
        };
        let id = self.registry.borrow_mut().next_task_id();
        let task = task::Task {
            owner,
            script,
            thread,
            ctx,
            entry: Entry::Call,
            wall: self.registry.borrow().now() + task::WALL,
            future: None,
        };
        let ctx = with_ctx.then_some(None);
        self.slice(id, task, ctx, |ctx| {
            let mut args = MultiValue::from_vec(args);
            args.extend(ctx.map(Value::Table));
            Ok(args)
        });
    }

    /// Drops `task`, past its wall-clock cap; its future gets
    /// `h7/deadline_exceeded`.
    fn expire(&self, task: task::Task) {
        let why = format!(
            "waited longer than {} s and was stopped",
            task::WALL.as_secs()
        );
        self.faulted(&task.owner, &task.script, &why, self.setup.budgets.quiet);
        if let Some(future) = &task.future {
            let _ = task::cancel_with(
                &self.lua,
                &self.registry,
                future,
                &error::H7Error::new(error::Code::DeadlineExceeded, why),
            );
        }
    }

    /// Drops the tasks past their wall-clock cap; their futures get
    /// `h7/deadline_exceeded`.
    fn expire_tasks(&self, now: Instant) {
        let late: Vec<(u64, task::Task)> = {
            let mut r = self.registry.borrow_mut();
            let ids: Vec<u64> = (r.tasks.iter())
                .filter(|(_, t)| t.wall <= now)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| r.tasks.remove(&id).map(|t| (id, t)))
                .collect()
        };
        for (_, task) in late {
            self.expire(task);
        }
        self.settle();
    }

    /// The plugin named `name` (a module name or file), as loaded; else
    /// one from the home folder.
    fn plugin_id(&self, name: &str) -> Rc<PluginId> {
        let name = plugin_of(name);
        let r = self.registry.borrow();
        match r.plugins.get(name) {
            Some(plugin) => Rc::clone(&plugin.id),
            None => Rc::new(PluginId {
                name: name.to_string(),
                origin: Origin::Home,
            }),
        }
    }

    /// The files of plugin `name` and their change times now.
    fn stamps_of(&self, name: &str) -> Stamps {
        self.plugin_stamps.get(name).cloned().unwrap_or_default()
    }

    /// Code ran past its budget: the plugin whose file ran is blamed (a
    /// library that hangs, not its caller), else `acting`. Its notice comes
    /// at most every `quiet`; `None`: none (a file that failed to load
    /// already gave one).
    fn tripped(&self, acting: &Rc<PluginId>, trip: Trip, quiet: Option<Duration>) {
        let id = match &trip.file {
            Some(file) => self.plugin_id(file),
            None => Rc::clone(acting),
        };
        let script = trip.file.clone().unwrap_or_else(|| {
            let r = self.registry.borrow();
            api::script_of(&r, &id)
        });
        let why = format!("took longer than {} ms", trip.budget.as_millis());
        self.stats.overran(&id);
        self.stats.log(&id, &format!("overrun: {script}: {why}"));
        self.test_fault(&script, &why);
        if let Some(log) = &self.setup.log {
            log(format!("plugins: the {} plugin {why}", id.label()));
        }
        let every = quiet.unwrap_or_default();
        match self.faults.timeout(&id, self.stamps_of(&id.name), every) {
            Verdict::Off(_) => self.turn_off(&id, "it ran too long 3 times", &why),
            Verdict::Notice(more) if quiet.is_some() => self.notice(&script, &why, more),
            _ => {}
        }
    }

    /// An entry point of `id` raised an error.
    fn faulted(&self, id: &Rc<PluginId>, script: &str, error: &str, quiet: Duration) {
        self.stats.failed(id);
        self.stats.log(id, &stats::error_line(script, error));
        self.test_fault(script, error);
        match self.faults.error(id, self.stamps_of(&id.name), quiet) {
            Verdict::Off(more) => {
                self.notice(script, error, more);
                self.turn_off(id, "5 errors within a minute", error);
            }
            // An h7.fail not caught: its problem was shown already.
            Verdict::Notice(0)
                if (self.registry.borrow_mut().problems).was_failing(&id.name, error) => {}
            Verdict::Notice(more) => self.notice(script, error, more),
            Verdict::Quiet => {}
        }
    }

    /// An error notice for `script`, saying how many were left out before.
    fn notice(&self, script: &str, text: &str, more: u32) {
        let more = match more {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        self.registry.borrow_mut().show(UiPiece::Notice {
            text: format!("script {script}: {text}{more}"),
            level: Level::Error,
        });
    }

    /// Turns plugin `id` off: everything it registered goes, its open
    /// views close, and the user is told once.
    fn turn_off(&self, id: &PluginId, reason: &str, last: &str) {
        let mut r = self.registry.borrow_mut();
        if self.setup.testkit {
            // Stop this case without tearing down the next case's commands,
            // handlers and modules. The runner clears the flag between cases.
            r.off.insert(id.clone());
            return;
        }
        let entry = match r.sources.get(&id.name) {
            Some(Source::Code(file, ..)) => file.clone(),
            _ => format!("{}.luau", id.name),
        };
        let mine = |owner: &Rc<PluginId>| **owner == *id;
        r.commands.retain(|(_, owner, _)| !mine(owner));
        r.handlers.retain(|(_, _, owner, ..)| !mine(owner));
        r.exports.retain(|export| !mine(&export.owner));
        r.keys.retain(|(_, _, owner, _)| !mine(owner));
        r.picks.retain(|_, pick| !mine(&pick.owner));
        r.completions.retain(|_, pick| !mine(&pick.owner));
        r.runs.retain(|_, pick| !mine(&pick.owner));
        r.fetches.retain(|_, waiting| !mine(&waiting.owner));
        r.timers.retain(|_, timer| !mine(&timer.owner));
        r.tasks.retain(|_, task| !mine(&task.owner));
        let pending = r.take_pending(id);
        let guarded = (r.approvals.iter()).any(|(_, owner, _)| mine(owner));
        r.approvals.retain(|(_, owner, _)| !mine(owner));
        if guarded {
            r.lost.insert(id.clone());
            r.output.push(Ui {
                ui_id: next_ui_id(),
                piece: UiPiece::Notice {
                    text: format!(
                        "approvals guard {} stopped: nothing is auto-allowed until it is fixed, \
                         disabled or removed ({LOST_GUARD})",
                        id.label()
                    ),
                    level: Level::Warn,
                },
                script: String::new(),
            });
        }
        let views: Vec<(Option<u64>, String)> = (r.views.iter())
            .filter(|(_, view)| mine(&view.owner))
            .map(|(slot, _)| slot.clone())
            .collect();
        for slot in views {
            if let Some(view) = r.views.remove(&slot) {
                let (window, key) = slot;
                let ui_id = next_ui_id();
                if let Some(window) = window {
                    r.windows.insert(ui_id.clone(), window);
                }
                r.output.push(Ui {
                    ui_id,
                    piece: UiPiece::Close { key },
                    script: view.script,
                });
            }
        }
        let name = id.name.clone();
        r.asking.remove(&name);
        r.presence_asking.remove(&name);
        r.run_asking.remove(&name);
        r.net_asking.remove(&name);
        r.agents_asking.remove(&name);
        r.history_asking.remove(&name);
        r.bypass_asking.remove(&name);
        r.sessions_asking.remove(&name);
        let gone: Vec<String> = (r.sources.keys())
            .filter(|n| n.split('/').next() == Some(name.as_str()))
            .cloned()
            .collect();
        for module in gone {
            r.modules.remove(&module);
            r.sources.insert(module, Source::Off);
        }
        r.off.insert(id.clone());
        r.dropped.push(id.clone());
        let label = id.label();
        r.output.push(Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice {
                text: format!(
                    "the {} plugin was turned off: {reason} ({last}). It loads again when its files change, or when H7 restarts.",
                    id.label()
                ),
                level: Level::Error,
            },
            script: entry,
        });
        drop(r);
        // Its futures that others may wait on end now.
        let off = error::H7Error::new(
            error::Code::Cancelled,
            format!("the {label} plugin was turned off"),
        );
        for future in pending {
            let _ = task::cancel_with(&self.lua, &self.registry, &future, &off);
        }
    }

    /// The plugins turned off after repeated faults, in this runtime.
    pub fn turned_off(&self) -> Vec<PluginId> {
        self.registry.borrow().off.iter().cloned().collect()
    }

    /// The plugins turned off since the last call: what they showed
    /// should go (see [`Scripts::loaded`]).
    pub fn take_dropped(&mut self) -> Vec<PluginId> {
        std::mem::take(&mut self.registry.borrow_mut().dropped)
    }

    /// The folders scripts load from, earliest first, and where they come
    /// from.
    fn dirs(&self) -> Vec<(PathBuf, Origin)> {
        let mut dirs: Vec<_> = (self.setup.dirs.iter())
            .map(|d| (d.clone(), Origin::Home))
            .collect();
        if let Some(folder) = &self.setup.folder {
            let key = PathBuf::from(h7_core::folder_key(folder));
            dirs.push((folder.join(".h7").join("scripts"), Origin::Folder(key)));
        }
        dirs
    }

    fn error(&self, script: &str, error: &mlua::Error) {
        let first = clean(error);
        self.registry.borrow_mut().show(UiPiece::Notice {
            text: format!("script {script}: {first}"),
            level: Level::Error,
        });
    }
}

const BUILTIN: &str = "builtin.luau";

/// The health code of a plugin whose approvals hook was lost to faults.
pub const LOST_GUARD: &str = "E_APPROVALS_GUARD_LOST";

/// What an approvals hook is given: `{session_id, request_id, tool, input,
/// cwd, mode, agent_id, eligible = {{label, scope}}, offer = {label,
/// scopes} | nil}`.
fn request_json(req: &GateRequest) -> serde_json::Value {
    let eligible: Vec<_> = (req.eligible.iter())
        .map(|e| serde_json::json!({"label": e.label, "scope": e.scope.name()}))
        .collect();
    let offer = req.offer.as_ref().map(|o| {
        let scopes: Vec<&str> = o.scopes.iter().map(|s| s.name()).collect();
        serde_json::json!({"label": o.label, "scopes": scopes})
    });
    serde_json::json!({
        "session_id": req.session_id,
        "request_id": req.request_id,
        "tool": req.tool,
        "input": req.input,
        "cwd": req.cwd.to_string_lossy(),
        "mode": req.mode,
        "agent_id": req.agent_id,
        "eligible": eligible,
        "offer": offer,
    })
}

/// A hook's answer: `nil` passes; a table says `verdict` (`pass`, `ask`,
/// `deny` with a `reason`; `allow` passes) and may say `offer = false`
/// (no "don't ask again") or `offer = {scopes = {...}}` (only these). True
/// as the third value if it answered allow.
fn narrowing(value: Value) -> mlua::Result<(Narrow, OfferChoice, bool)> {
    let table = match value {
        Value::Nil => return Ok((Narrow::Pass, OfferChoice::default(), false)),
        Value::Table(table) => table,
        other => {
            return Err(mlua::Error::runtime(format!(
                "an approvals hook returns nil or a table, not a {}",
                other.type_name()
            )));
        }
    };
    let verdict: Option<String> = table.get("verdict")?;
    let (narrow, allow) = match verdict.as_deref() {
        None | Some("pass") => (Narrow::Pass, false),
        Some("allow") => (Narrow::Pass, true),
        Some("ask") => (Narrow::Ask, false),
        Some("deny") => {
            let reason: Option<String> = table.get("reason")?;
            let reason = reason
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "no reason given".into());
            (Narrow::Deny { reason }, false)
        }
        Some(other) => {
            return Err(mlua::Error::runtime(format!(
                "unknown verdict {other:?}: pass, ask or deny"
            )));
        }
    };
    let choice = match table.get::<Value>("offer")? {
        Value::Nil | Value::Boolean(true) => OfferChoice::default(),
        Value::Boolean(false) => OfferChoice {
            suppress: true,
            scopes: None,
        },
        Value::Table(offer) => {
            let names: Option<Vec<String>> = offer.get("scopes")?;
            let scopes = match names {
                None => None,
                Some(names) => Some(
                    (names.iter())
                        .map(|n| {
                            RuleScope::parse(n).ok_or_else(|| {
                                mlua::Error::runtime(format!("unknown offer scope {n:?}"))
                            })
                        })
                        .collect::<mlua::Result<Vec<_>>>()?,
                ),
            };
            OfferChoice {
                suppress: false,
                scopes,
            }
        }
        other => {
            return Err(mlua::Error::runtime(format!(
                "offer is false or a table, not a {}",
                other.type_name()
            )));
        }
    };
    Ok((narrow, choice, allow))
}

/// Event kinds a `*` handler does not hear: only a handler for the kind
/// itself does. Text as it streams and a subagent's own events
/// (`agent_event`) come many to a turn, and most plugins want the main
/// agent's finished blocks.
pub const OPT_IN_KINDS: [&str; 3] = ["text_delta", "thinking_delta", "agent_event"];

/// Whether only handlers that name `kind` get it, not `*`: the
/// [`OPT_IN_KINDS`] and Claude's hook calls (`claude.pre_tool_use`, ...).
pub fn opt_in(kind: &str) -> bool {
    OPT_IN_KINDS.contains(&kind) || kind.starts_with("claude.")
}

/// The event a session opening sends (`{kind = "opened", cwd}`).
pub const OPENED: &str = "opened";

/// What [`Scripts::settings_if_changed`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPoll {
    /// Nothing changed, or nobody listens.
    Same,
    /// Plugins were told (`settings_changed`, or a notice): what they
    /// showed is waiting in [`Scripts::take_output`].
    Raised,
    /// A `reload = true` setting changed: the scripts reloaded.
    Reloaded,
    /// `[keys]` changed: as [`SettingsPoll::Raised`], and the keys
    /// clients keep ([`Scripts::lasting`]) changed too.
    Rebound,
}

/// Event kinds that were renamed: the new name, then the old one. A
/// handler for either hears both, for one release.
pub const LEGACY_KINDS: [(&str, &str); 2] =
    [("session_opened", "opened"), ("session_closed", "closed")];

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A script file in one of the folders.
struct Found {
    path: PathBuf,
    /// Its module name: `hello`, `motion`, `motion/easings`.
    name: String,
    /// How errors name it: `hello.luau`, `motion/init.luau`.
    file: String,
    /// A loose script or a plugin's `init.luau`: it loads by itself. A
    /// plugin's other files load only when required.
    entry: bool,
    /// A plugin's `src/init.luau`: its manifest is the `plugin.toml` of
    /// the folder above, which must be schema 3.
    src: bool,
    origin: Origin,
    time: Option<SystemTime>,
}

/// The `*.luau` files directly in `dir`, sorted by path.
fn luau_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "luau") && p.is_file())
        .collect();
    files.sort();
    files
}

/// A script file found at `path`, with its change time. `src`: the
/// entry of a plugin with its code in src/.
fn found(
    path: PathBuf,
    name: String,
    file: String,
    entry: bool,
    src: bool,
    origin: &Origin,
) -> Found {
    let time = fs::metadata(&path).and_then(|m| m.modified()).ok();
    Found {
        path,
        name,
        file,
        entry,
        src,
        origin: origin.clone(),
        time,
    }
}

/// The files of plugin folder `plugin`: its `init.luau` and its modules.
/// A schema-3 plugin keeps its code in src/: only its entry is found, so
/// its manifest is read and the plugin refused (this runtime cannot run
/// it, nor one with code in src/ whose manifest is not schema 3).
fn plugin_files(plugin: &Path, origin: &Origin, all: &mut Vec<Found>) {
    let folder = file_name(plugin);
    if !plugin.join("init.luau").is_file() {
        let path = plugin.join("src").join("init.luau");
        let file = format!("{folder}/src/init.luau");
        all.push(found(path, folder, file, true, true, origin));
        return;
    }
    for path in luau_files(plugin) {
        let file = file_name(&path);
        let entry = file == "init.luau";
        let name = if entry {
            folder.clone()
        } else {
            format!("{folder}/{}", module_name(&file))
        };
        all.push(found(
            path,
            name,
            format!("{folder}/{file}"),
            entry,
            false,
            origin,
        ));
    }
}

/// Every script in `dirs`, folder by folder in order: each plugin
/// folder's files, then the loose scripts, which replace a plugin folder
/// of the same name. Then each `dev` plugin folder's files, which replace
/// everything found before of the same plugin. `v2`: the schema 3 folders
/// the v2 runtime runs, which win over a v1 plugin or loose script of
/// their name (h7-server logs it).
fn scan(dirs: &[(PathBuf, Origin)], dev: &[PathBuf], v2: Option<&BTreeSet<PathBuf>>) -> Vec<Found> {
    let runs = |p: &Path| v2.is_some_and(|v2| v2.contains(p));
    let mut all = Vec::new();
    for (dir, origin) in dirs {
        let mut plugins: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.join("init.luau").is_file() || src_plugin(p))
            .filter(|p| !runs(p))
            .collect();
        plugins.sort();
        for plugin in plugins {
            plugin_files(&plugin, origin, &mut all);
        }
        for path in luau_files(dir) {
            let file = file_name(&path);
            let name = module_name(&file).to_string();
            if runs(&dir.join(&name)) {
                continue;
            }
            all.push(found(path, name, file, true, false, origin));
        }
    }
    // A dev folder replaces what was found of its plugin. One the v2
    // runtime runs (a schema 3 folder, when there is a v2 runtime) is
    // its: it loads, reloads or is refused there, and found nothing here.
    for plugin in dev {
        if !(plugin.join("init.luau").is_file() || src_plugin(plugin)) {
            continue;
        }
        let folder = file_name(plugin);
        let inside = format!("{folder}/");
        all.retain(|f| f.name != folder && !f.name.starts_with(&inside));
        if v2.is_some() && harness::is_v2_folder(plugin) {
            continue;
        }
        plugin_files(plugin, &Origin::Dev(plugin.clone()), &mut all);
    }
    all
}

/// A plugin folder laid out as schema 3 has it: `plugin.toml` and
/// `src/init.luau`.
fn src_plugin(folder: &Path) -> bool {
    folder.join("plugin.toml").is_file() && folder.join("src").join("init.luau").is_file()
}

/// The script files and their change times.
/// The `plugin.toml` of each plugin folder's `init.luau`, and its change
/// time.
fn manifest_stamps(found: &[Found]) -> Vec<(PathBuf, Option<SystemTime>)> {
    (found.iter())
        .filter(|f| f.entry && f.path.file_name().is_some_and(|n| n == "init.luau"))
        .filter_map(|f| settings::plugin_folder(&f.path, f.src).map(|d| d.join("plugin.toml")))
        .map(|p| {
            let time = fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, time)
        })
        .collect()
}

fn stamps(found: &[Found]) -> Vec<(PathBuf, Option<SystemTime>)> {
    found.iter().map(|f| (f.path.clone(), f.time)).collect()
}

/// Each plugin's files and their change times, by plugin name: a later
/// folder's plugin replaces an earlier one's.
fn plugin_stamps(found: &[Found]) -> BTreeMap<String, Stamps> {
    let mut by_plugin: BTreeMap<String, (Origin, Stamps)> = BTreeMap::new();
    for f in found {
        let name = f.name.split('/').next().unwrap_or(&f.name).to_string();
        let entry = by_plugin
            .entry(name)
            .or_insert_with(|| (f.origin.clone(), Vec::new()));
        if entry.0 != f.origin {
            *entry = (f.origin.clone(), Vec::new());
        }
        entry.1.push((f.path.clone(), f.time));
    }
    (by_plugin.into_iter())
        .map(|(name, (_, stamps))| (name, stamps))
        .collect()
}
