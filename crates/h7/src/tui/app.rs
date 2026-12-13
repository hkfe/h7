//! The TUI state model.
//!
//! `App::update` is the only way the state changes. It is pure: no I/O, no
//! clock reads (time arrives through `App::new` and `Action::Tick`), no
//! randomness. The runtime turns the returned `Effect`s into client requests
//! and feeds what comes back in as `Action`s.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use h7_protocol::event::{AgentEvent, SessionState, ToolKind};
use h7_protocol::input::{
    CompletionItem, MAX_MENTION_QUERY_CHARS, MentionInfo, MentionItem, MentionRef,
};
use h7_protocol::methods::ROLE_LABEL;
use h7_protocol::methods::{SessionInfo, capability};
use h7_protocol::plugin::{
    ArgKind, BUILTIN_COMMANDS, BUILTIN_PLUGIN, CommandInfo, JobInfo, KeyBinding, PermissionSet,
    PluginInfo, StatusSegment,
};
use h7_protocol::tunnel::{AcceptPolicy, RecentMessage, StoredEnvelope, TunnelActivity};
use h7_protocol::ui::{LiveValue, Region, UiEventParams, UiFocusParams, UiPatchParams, UiSnapshot};
use ratatui::layout::Rect;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use super::card;
use super::glyphs::{ASCII, Caps, Glyphs, UNICODE};
use super::jobs::{JobsStep, JobsView};
use super::keys::{self, Command};
use super::layout::{self, Bottom, Layout};
use super::modes;
use super::plugins::{Catalog, PluginOp, PluginOutcome, PluginsStep, PluginsView};
use super::popup::{self, BUILTIN_TAG, Completion, Entry};
use super::question::{self, QuestionFlow, Step};
use super::rows::Seg;
use super::tools::ToolsConfig;
use super::transcript::{self, Expansion, Item, Transcript, display_width};
use super::tunnel::{self, TunnelBook, TunnelCommand};
use super::ui::{ShownSegment, UiKey, UiState};
use crate::screensaver::Census;

/// How long a failed request's message stays in the status line.
const FAILURE_SHOWN_FOR: Duration = Duration::from_secs(5);

/// Two Ctrl+C presses this close together quit.
const DOUBLE_CTRL_C: Duration = Duration::from_secs(2);

/// How long the approval keys (`y`, `n`, Esc, `v`) are ignored after an
/// approval appears: keys typed ahead of the bar, meant for the input, must
/// not answer it. Measured on the model's clock, which the runtime sets
/// before every key and every batch of notifications.
pub const APPROVAL_GUARD: Duration = Duration::from_secs(1);

/// Wrapped lines one mouse-wheel step scrolls the transcript.
const WHEEL_LINES: usize = 3;

/// The most sent inputs the history keeps; older ones are dropped.
const MAX_HISTORY: usize = 1_000;

/// The status shown while a `Create` is in flight.
const STARTING: &str = "starting a session";

/// The status shown when a command is entered with no session.
const NO_SESSION_FOR_COMMAND: &str = "no session — start one first (/new)";

/// The status shown when Enter is pressed in a session that has exited.
pub const EXITED_MESSAGE: &str = "session has exited — /new starts a new one";

/// The most lines the input box grows to.
pub const MAX_INPUT_LINES: u16 = 8;

/// The most completion candidates the status line lists.
const MAX_LISTED_CANDIDATES: usize = 8;

/// How often the screensaver asks for a fresh session list while it shows,
/// so its count follows sessions other windows start, close or run
/// (`session.state` reaches subscribers only).
pub const SAVER_REFRESH: Duration = Duration::from_secs(5);

/// The most hints the `hints` live value holds.
pub const MAX_HINTS: usize = 3;

/// A key and what it does, as the `hints` live value spells it (`esc stop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint {
    pub key: &'static str,
    pub word: &'static str,
}

const fn hint(key: &'static str, word: &'static str) -> Hint {
    Hint { key, word }
}

/// `/plugins`' hints: the question's keys, else the tab's main keys (the
/// note line lists the rest).
fn plugins_hints(view: &PluginsView) -> Vec<Hint> {
    use super::plugins::{Confirm, Tab};
    match (&view.confirm, view.tab) {
        (Some(Confirm::Approve { .. }), _) => vec![hint("y", "approve"), hint("n", "not now")],
        (Some(Confirm::Remove(_)), _) => vec![hint("y", "remove"), hint("n", "keep")],
        _ if view.filtering => vec![hint("enter", "done"), hint("esc", "clear")],
        _ if view.detail => vec![hint("esc", "back")],
        (None, Tab::Installed) => vec![
            hint("tab", "browse"),
            hint("enter", "details"),
            hint("esc", "close"),
        ],
        (None, Tab::Browse) => vec![
            hint("tab", "installed"),
            hint("i", "install"),
            hint("esc", "close"),
        ],
    }
}

/// The commands the TUI runs itself, with what the popup says they do: the
/// way to every feature that has no key by default. A listed command of
/// the same name (the server's `/help`, a plugin's) is hidden behind it.
pub const TUI_COMMANDS: [(&str, &str); 10] = [
    ("help", "show the keys and the commands"),
    ("sessions", "switch session"),
    ("new", "start a new session"),
    ("close", "close this session (asks y/n)"),
    ("panels", "focus the next plugin panel"),
    (
        "tell",
        "message another session: /tell <session|@role> <text>",
    ),
    ("inbox", "the messages waiting in this session"),
    (
        "tunnel",
        "recent messages between sessions; /tunnel accept open|ask|closed",
    ),
    ("jobs", "the plugins' durable jobs: details, cancel"),
    (
        "plugins",
        "install, approve, enable, disable, update and remove plugins",
    ),
];

/// The status when the server has no AgentTunnel.
const NO_TUNNEL: &str = "this server has no tunnel (an older h7 server)";

/// Whether `name` is one of `TUI_COMMANDS`.
fn is_tui_command(name: &str) -> bool {
    TUI_COMMANDS.iter().any(|(n, _)| *n == name)
}

/// The status shown after the server connection drops.
pub const DISCONNECTED_MESSAGE: &str = "server connection closed — press any key to quit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Switcher {
        /// An index into the sessions the filter leaves (`switcher_ranked`).
        selected: usize,
        /// `/` started it: what the sessions are matched against.
        filter: Option<String>,
    },
    /// `/permissions` or `/model` without an argument: the inline picker
    /// of the backend's modes or models; Enter runs `/<command> <tag>` at once.
    Pick {
        /// The session the picker was opened for.
        session_id: String,
        /// `permissions` or `model`.
        command: String,
        entries: Vec<Entry>,
        selected: usize,
    },
    Approval {
        approval_id: String,
    },
    /// The agent's questions (`AskUserQuestion`), answered in the inline
    /// picker one at a time.
    Question(Box<QuestionFlow>),
    /// Ctrl+Up: `item` is the transcript item the cursor is on.
    Browse {
        item: usize,
    },
    Help,
    /// `/tunnel`: the last messages between sessions, newest first.
    Tunnel {
        lines: Vec<String>,
    },
    Screensaver,
    /// `/jobs`: the plugins' durable jobs in the inline list.
    Jobs(Box<JobsView>),
    /// `/plugins`: installed plugins and the registries' plugins, two tabs.
    Plugins(Box<PluginsView>),
}

/// Why the session's permission modes (or models) are wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModesFor {
    /// `/permissions`: show the picker.
    Picker,
    /// Shift+Tab: switch to the next one.
    Cycle,
    /// `/model`: show the picker of the backend's models.
    Models,
}

impl ModesFor {
    /// The command whose values these are.
    fn command(self) -> &'static str {
        match self {
            ModesFor::Picker | ModesFor::Cycle => "permissions",
            ModesFor::Models => "model",
        }
    }
}

/// The completion input that asks for a command's values: `/permissions `.
fn values_asked(command: &str) -> String {
    format!("/{command} ")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Key(KeyEvent),
    Paste(String),
    /// New terminal size: (columns, rows).
    Resize(u16, u16),
    Mouse(MouseEvent),
    FocusGained,
    FocusLost,
    Tick(Instant),
    Sessions(Vec<SessionInfo>),
    Event {
        session_id: String,
        seq: u64,
        event: AgentEvent,
    },
    /// An event of the session's live channel (`session.live`): never
    /// recorded, no seq.
    Live {
        session_id: String,
        event: AgentEvent,
    },
    /// The live tail a subscription answered with, taken when the session's
    /// log ended at `last_seq`.
    LiveTail {
        session_id: String,
        last_seq: u64,
        events: Vec<AgentEvent>,
    },
    State {
        session_id: String,
        state: SessionState,
    },
    /// A `Create` succeeded: the id from `SessionCreateResult`.
    Created {
        session_id: String,
    },
    /// A request failed; `effect` is the one that asked for it.
    RequestFailed {
        effect: Effect,
        message: String,
    },
    Disconnected,
    /// The connection closed and the runtime tries to connect again (the
    /// server has the `resume` capability): `reconnecting` on the rule.
    Reconnecting,
    /// Connected again to a server: follow the session from where it was.
    Reconnected,
    /// A `Resume` was answered: the session's backend is back.
    Resumed {
        session_id: String,
    },
    /// The server's `command.list` answer.
    Commands {
        commands: Vec<CommandInfo>,
        keys: Vec<KeyBinding>,
        /// The `@` providers of the plugins (`input_hooks`).
        mentions: Vec<MentionInfo>,
    },
    /// The server's `command.complete` answer for the input as it was asked.
    Completions {
        session_id: String,
        input: String,
        candidates: Vec<String>,
        /// The candidates with labels and details (`input_hooks`).
        items: Vec<CompletionItem>,
    },
    /// The server's `mention.complete` answer to query number `generation`.
    Mentions {
        generation: u64,
        items: Vec<MentionItem>,
    },
    /// A plugin's pre-send hook refused what `effect` sent (`MESSAGE_REFUSED`).
    Refused {
        effect: Box<Effect>,
        reason: String,
    },
    /// The paths under `root` (`Effect::Walk`'s answer).
    Walked {
        root: PathBuf,
        paths: Vec<String>,
    },
    /// A plugin waits for approval of the permissions it asks for.
    PluginApprovalNeeded(Box<PluginInfo>),
    /// The server's commands changed (`command.changed`): fetch them again.
    CommandsChanged,
    /// A `status.updated` notification: the plugin segments of a session.
    Status {
        session_id: String,
        segments: Vec<StatusSegment>,
    },
    /// The panels the server shows this window (`ui.attach`).
    UiSnapshot(UiSnapshot),
    /// A change to the panels (`ui.patch`).
    UiPatch(UiPatchParams),
    /// A `command.run` the server accepted.
    CommandRan {
        name: String,
    },
    /// A tunnel message moved (`tunnel.activity`).
    TunnelActivity(TunnelActivity),
    /// `/tell` was accepted: `to` as typed.
    TunnelSent {
        to: String,
    },
    /// The messages of a session's inbox (`/inbox`).
    Inbox {
        session_id: String,
        messages: Vec<StoredEnvelope>,
    },
    /// The last messages between sessions (`/tunnel`).
    TunnelRecent(Vec<RecentMessage>),
    /// `/tunnel accept`: the session's policy now.
    TunnelPolicy {
        accept: AcceptPolicy,
    },
    /// The server's `plugin.jobs` answer.
    Jobs(Vec<JobInfo>),
    /// A `plugin.job_cancel` the server accepted.
    JobCancelled,
    /// The server's `plugin.list` answer, for `/plugins`.
    PluginsListed(Vec<PluginInfo>),
    /// The local plugin catalog for `/plugins`, or why it could not be read.
    PluginCatalog(Result<Box<Catalog>, String>),
    /// A `/plugins` op ended.
    PluginOpDone(Box<PluginOutcome>),
}

/// What the runtime must do. A successful `Create` comes back as
/// `Action::Created`, any failed request as `Action::RequestFailed` carrying
/// the effect. After `Close` the runtime fetches the session list again and
/// feeds it back as `Action::Sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Send {
        session_id: String,
        text: String,
        /// The accepted mentions still in `text` (`input_hooks`).
        mentions: Vec<MentionRef>,
    },
    Create {
        text: Option<String>,
    },
    Interrupt {
        session_id: String,
    },
    Approve {
        session_id: String,
        approval_id: String,
        approved: bool,
    },
    /// Allows a question approval with the answers by question text
    /// (`session.answer`).
    Answer {
        session_id: String,
        approval_id: String,
        answers: BTreeMap<String, String>,
    },
    Subscribe {
        session_id: String,
        from_seq: u64,
    },
    Unsubscribe {
        session_id: String,
    },
    Close {
        session_id: String,
    },
    /// Bring a suspended session's backend back now (`session.resume`).
    Resume {
        session_id: String,
    },
    RefreshSessions,
    /// Fetch the plugin commands (`command.list`).
    ListCommands,
    /// Run `/name args` in the session (`command.run`).
    RunCommand {
        session_id: String,
        name: String,
        args: String,
    },
    /// Complete the last word of `args` of `/name` (`command.complete`).
    Complete {
        session_id: String,
        name: String,
        args: String,
    },
    /// List the paths under `root` for `@` mentions, off the UI thread.
    Walk {
        root: PathBuf,
    },
    /// Ask the plugins' `@` providers (`mention.complete`). The runtime waits
    /// `MENTION_DEBOUNCE` first and drops it if a newer one came meanwhile.
    MentionComplete {
        session_id: String,
        query: String,
        generation: u64,
    },
    /// Answer a plugin's request for permissions (`plugin.approve`).
    ApprovePlugin {
        name: String,
        permissions: PermissionSet,
        approved: bool,
    },
    /// Fetch the plugins (`plugin.list`); each one waiting for approval is asked about.
    ListPlugins,
    /// Fetch the plugins' durable jobs (`plugin.jobs`) for `/jobs`.
    ListJobs,
    /// Fetch every plugin (`plugin.list`) for `/plugins`.
    PluginsList,
    /// Read the local plugin catalog (lock, cached indexes, plugin folders) for `/plugins`.
    PluginCatalog,
    /// A `/plugins` op: files on this machine, then the server.
    PluginOp(PluginOp),
    /// Ask a durable job to end cancelled (`plugin.job_cancel`).
    CancelJob {
        id: String,
    },
    /// Fetch the plugin panels (`ui.attach`).
    AttachUi,
    /// Report what the user did in a panel (`ui.event`).
    UiEvent(UiEventParams),
    /// Say whether the window has the focus and what it shows (`ui.focus`).
    ReportFocus(UiFocusParams),
    /// `/tell`: a turn message from the user (`tunnel.send`).
    TunnelSend {
        to: String,
        body: String,
    },
    /// `/inbox`: the session's messages (`tunnel.inbox`).
    TunnelInbox {
        session_id: String,
    },
    /// `/tunnel`: the last messages between sessions (`tunnel.recent`).
    TunnelRecent,
    /// `/tunnel accept`: who may start turns in the session (`tunnel.policy`).
    TunnelPolicy {
        session_id: String,
        accept: AcceptPolicy,
    },
    Quit,
}

/// The facts the status line shows.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusFacts<'a> {
    pub session_id: Option<&'a str>,
    pub backend: Option<&'a str>,
    pub model: Option<&'a str>,
    /// The session's permission mode, as the backend names it.
    pub mode: Option<&'a str>,
    pub state: Option<SessionState>,
    /// Messages waiting behind the turn in flight.
    pub queued: u32,
    /// Token totals of the active session since it started.
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Position of the active session in the list, from 0.
    pub active_index: Option<usize>,
    pub session_count: usize,
    /// What plugins show for the active session, drawn after the facts.
    pub segments: &'a [StatusSegment],
}

/// What the session on screen is doing (spec §0.1): the status rule says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Thinking,
    Writing,
    Tool {
        verb: String,
        subject: String,
    },
    /// In an `h7_ask`: waiting on another session's (or a plugin's) reply.
    /// `secs`: how long so far, if this client saw the ask begin.
    Asking {
        peer: String,
        secs: Option<u64>,
    },
    Waiting,
    Stopping,
    /// A suspended session's backend is coming back (`session.resume`).
    Resuming,
    /// The connection to the server closed; the runtime tries again.
    Reconnecting,
}

/// The approval waiting for an answer in the active session.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalPrompt<'a> {
    pub id: &'a str,
    pub tool: &'a str,
    /// One-line summary of the input.
    pub summary: String,
    /// The whole input, pretty-printed JSON.
    pub full_input: String,
    /// Whether the user asked to see the whole input (`v`).
    pub show_full: bool,
    pub kind: ToolKind,
    pub input: &'a Value,
    /// What the call acts on: the command, the path, the URL, the tool.
    pub subject: Vec<Seg>,
    /// The session backend's display name (`Claude`).
    pub agent: String,
    /// Which pending approval this is (1 = the oldest) and how many wait.
    pub index: usize,
    pub count: usize,
    /// How long its keys are still locked (zero once they answer).
    pub guard_left: Duration,
    /// Whether the card is only its key row because the full input is shown
    /// and there is room for it (`show_full` and a box of three rows).
    pub compact: bool,
}

/// A plugin waiting for its permissions to be approved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPrompt<'a> {
    pub name: &'a str,
    /// What it asks to do, as one line.
    pub asks: String,
    /// How long its keys are still locked (zero once they answer).
    pub guard_left: Duration,
}

/// Rows of the input box for an input of `lines` lines: 1 to `MAX_INPUT_LINES`.
pub fn input_height(lines: usize) -> u16 {
    u16::try_from(lines)
        .unwrap_or(MAX_INPUT_LINES)
        .clamp(1, MAX_INPUT_LINES)
}

/// Cells the transcript's content is wrapped to in an area `columns` wide:
/// what is left after the inset, the gutter and the right inset, at most the
/// reading width. Scroll offsets count rows wrapped to this width, so the
/// view must wrap to it too.
pub fn transcript_width(columns: u16) -> u16 {
    u16::try_from(super::rows::content_width(columns)).unwrap_or(u16::MAX)
}

/// Columns of the input prompt (`› `) drawn left of the input text.
pub const INPUT_PROMPT_WIDTH: u16 = 3;

/// Columns the input text is wrapped to in a terminal of `columns` columns:
/// all but the prompt, at least 1. The view passes this to
/// `App::input_layout` and `App::input_rows`.
pub fn input_width(columns: u16) -> u16 {
    columns.saturating_sub(INPUT_PROMPT_WIDTH).max(1)
}

/// One session as the client sees it.
#[derive(Debug, Clone)]
struct Session {
    info: SessionInfo,
    /// Events up to this seq were already in the log when this client first
    /// saw the session: they are replayed, not live (and not timed). Fixed
    /// at the first listing, so a refresh never turns live events into replay.
    replay_until: u64,
    transcript: Transcript,
    /// Wrapped lines between the bottom of the transcript and the bottom of
    /// the view.
    scroll: usize,
    /// Whether the view sticks to the bottom as lines arrive.
    follow: bool,
    input_tokens: u64,
    output_tokens: u64,
    /// Requested and not yet resolved, oldest first.
    approvals: Vec<PendingApproval>,
    /// An interrupt was sent and the turn has not ended yet.
    interrupting: bool,
    /// The plugin status segments, from `status.updated`.
    segments: Vec<StatusSegment>,
    /// Messages sent while a turn ran, oldest first, until the agent starts
    /// them (their `UserMessage` arrives).
    queued: Vec<String>,
    /// A `Resume` was sent and the backend is not back yet.
    resuming: bool,
}

impl Session {
    fn new(info: SessionInfo, tools: ToolsConfig) -> Self {
        Session {
            replay_until: info.last_seq,
            transcript: Transcript::with_cwd(info.cwd.clone()).with_tools(tools),
            info,
            scroll: 0,
            follow: true,
            input_tokens: 0,
            output_tokens: 0,
            approvals: Vec::new(),
            interrupting: false,
            segments: Vec::new(),
            queued: Vec::new(),
            resuming: false,
        }
    }
}

#[derive(Debug, Clone)]
struct PendingApproval {
    id: String,
    tool: String,
    kind: ToolKind,
    input: Value,
    /// The questions of a question tool (`AskUserQuestion`).
    questions: Option<Vec<question::Question>>,
}

/// A status-line message; `until` is when a `Tick` clears it (never, if None).
#[derive(Debug, Clone)]
struct Status {
    text: String,
    until: Option<Instant>,
}

/// A cached walk of one directory (`@` mentions).
#[derive(Debug, Clone)]
struct WalkCache {
    root: PathBuf,
    at: Instant,
    entries: Arc<[Entry]>,
    /// The last query ranked and its ranking: a key or a frame with the same
    /// query does not rank the walk again.
    memo: Arc<Mutex<Option<(String, Ranked)>>>,
}

/// What `popup::rank` returns.
type Ranked = Vec<(usize, Vec<usize>)>;

/// How long a walk is reused before the popup asks for a fresh one.
const WALK_MAX_AGE: Duration = Duration::from_secs(10);

/// Files listed under the plugins' mention items, at most.
const FILES_WITH_MENTIONS: usize = 50;

/// Accepted mentions kept for the next send, at most (the oldest go first).
const MAX_ACCEPTED_MENTIONS: usize = 16;

/// What picking a popup entry puts in the input instead of its label: a
/// rich item's value, or a plugin's `@value` mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    text: String,
    /// The mention to send with the message while `text` is still in it.
    mention: Option<MentionRef>,
}

/// The completion popup: what `App::popup` says the view should list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupModel {
    /// The card's title.
    pub title: String,
    pub entries: Arc<[Entry]>,
    /// From `popup::rank`; never empty.
    pub ranked: Vec<(usize, Vec<usize>)>,
    /// An index into `ranked`.
    pub selected: usize,
    pub completion: Completion,
    /// Where the token being completed starts, in the input's bytes.
    start: usize,
    /// What picking entry `i` puts in the input, when not its label.
    picks: Vec<Option<Pick>>,
}

impl PopupModel {
    /// Only a hint about the argument (a `string` or a `rest`): it takes no
    /// keys.
    pub fn is_hint(&self) -> bool {
        self.entries.iter().all(|e| e.disabled.is_some())
    }

    /// The highlighted entry and its ranking, unless it cannot be picked.
    fn picked(&self) -> Option<(&Entry, &[usize])> {
        let (index, matched) = self.ranked.get(self.selected)?;
        let entry = self.entries.get(*index)?;
        entry
            .disabled
            .is_none()
            .then_some((entry, matched.as_slice()))
    }
}

#[derive(Debug, Clone)]
pub struct App {
    cwd: PathBuf,
    /// Ctrl+R: searching the input history.
    search: Option<HistorySearch>,
    /// The popup's highlighted row, for the input text it was set at.
    popup_selected: (String, usize),
    /// The input text Esc closed the popup at: it stays closed until the
    /// text changes.
    popup_dismissed: Option<String>,
    /// The paths of the last walk of a session directory, ready to rank.
    walk: Option<WalkCache>,
    /// The directory being walked.
    walk_asked: Option<PathBuf>,
    /// Values an enum argument is missing from `command.list`, fetched from
    /// the server: (the input asked at, the candidates).
    /// (session id, the input asked at, the candidates): per session, as
    /// each agent has its own models and modes.
    arg_values: Option<(String, String, Vec<String>)>,
    /// (session id, input) being fetched for `arg_values`.
    arg_asked: Option<(String, String)>,
    /// The rich candidates of a plugin's `string` or `rest` argument, from
    /// `command.complete` (`input_hooks`): (session id, input asked at, items).
    arg_items: Option<(String, String, Vec<CompletionItem>)>,
    /// The plugins' `@` providers, from the last `command.list`.
    mention_providers: Vec<MentionInfo>,
    /// (session id, query) of the newest `mention.complete` asked.
    mention_asked: Option<(String, String)>,
    /// Bumped on every mention query; an answer to an older one is dropped.
    mention_generation: u64,
    /// The answer to the newest mention query: (session id, query, items).
    mention_items: Option<(String, String, Vec<MentionItem>)>,
    /// Mentions picked from the popup, sent while their `@value` is in the text.
    accepted_mentions: Vec<MentionRef>,
    /// What to do with the modes once they arrive: the picker or Shift+Tab
    /// asked while the session's modes were not known yet.
    modes_wanted: Option<(String, ModesFor)>,
    /// The last command typed and sent, as (name, arguments, input text): a
    /// failure puts the text back in the input.
    typed_command: Option<(String, String, String)>,
    /// Whether the window has the user's attention, for plugins (`ui.focus`).
    focus: WindowFocus,
    /// What `ui.focus` last said: (focused, the active session).
    focus_sent: Option<(bool, Option<String>)>,
    capabilities: Vec<String>,
    /// What `tunnel.activity` told about sessions (the switcher's badges).
    tunnel: TunnelBook,
    /// The commands for completion and help, from the last `command.list`.
    commands: Vec<CommandInfo>,
    /// The plugin key bindings, from the last `command.list`.
    keys: Vec<KeyBinding>,
    /// The bindable keys and their actions (`[keys]` in `config.toml`).
    keymap: keys::Keymap,
    /// Plugins waiting for approval, oldest first.
    plugin_prompts: Vec<PluginInfo>,
    /// Plugins whose prompt was put off (Esc) until the server asks again.
    plugin_later: HashSet<String>,
    idle_after: Option<Duration>,
    /// The `--session` id, tried when the first session list arrives.
    preferred: Option<String>,
    /// A session the server asked this window to show that no list has shown
    /// yet: switched to when one does.
    switch_pending: Option<String>,
    /// What plugins show: panels, overlays, focus and toasts.
    ui: UiState,
    /// In the server's order.
    sessions: Vec<Session>,
    active: Option<String>,
    /// Whether the first session list has been seen.
    picked: bool,
    /// A `Create` is in flight (until `Created` or its failure). The first
    /// session list does not pick a session meanwhile.
    awaiting_create: bool,
    /// A session from `Created` that no list has shown yet: kept (and its
    /// events applied) until a list shows it.
    unlisted: Option<String>,
    input: Input,
    mode: Mode,
    /// The mode to return to when the screensaver ends.
    before_screensaver: Mode,
    /// When the screensaver last asked for a session list.
    saver_listed: Instant,
    status: Option<Status>,
    /// The time of the last `Tick` (or of `new`): the model's clock.
    now: Instant,
    /// When the model was made: the spinner counts frames from it.
    born: Instant,
    last_activity: Instant,
    last_ctrl_c: Option<Instant>,
    /// When the approval shown in Approval mode appeared (see
    /// `APPROVAL_GUARD`).
    approval_shown: Instant,
    /// The plugin shown in the bar and since when (the plugin bar's own
    /// `APPROVAL_GUARD`; typing over it restarts it).
    plugin_shown: Option<(String, Instant)>,
    /// The session Ctrl+W asked to close, awaiting y/n.
    confirm_close: Option<String>,
    /// Approvals answered here whose resolution has not arrived yet, as
    /// (session id, approval id).
    answered: HashSet<(String, String)>,
    show_full_input: bool,
    disconnected: bool,
    /// The connection closed and the runtime is connecting again.
    reconnecting: bool,
    /// (columns, rows) from the last `Resize`.
    size: (u16, u16),
    /// How the tool tree folds itself (`[tools]` in `config.toml`).
    tools: ToolsConfig,
    /// What the terminal can show.
    caps: Caps,
    /// The `git_branch` live value: (directory, when read, branch).
    git_branch: Arc<Mutex<Option<GitBranch>>>,
}

/// The git branch of a directory as last read, for the `git_branch` live
/// value: read again after `GIT_BRANCH_FOR` or for another directory.
#[derive(Debug, Clone)]
struct GitBranch {
    dir: PathBuf,
    at: Instant,
    branch: Option<String>,
}

const GIT_BRANCH_FOR: Duration = Duration::from_secs(5);

impl App {
    pub fn new(
        cwd: PathBuf,
        capabilities: Vec<String>,
        idle_after: Option<Duration>,
        now: Instant,
    ) -> Self {
        App {
            cwd,
            search: None,
            popup_selected: (String::new(), 0),
            popup_dismissed: None,
            walk: None,
            walk_asked: None,
            arg_values: None,
            arg_asked: None,
            modes_wanted: None,
            arg_items: None,
            mention_providers: Vec::new(),
            mention_asked: None,
            mention_generation: 0,
            mention_items: None,
            accepted_mentions: Vec::new(),
            typed_command: None,
            focus: WindowFocus::default(),
            focus_sent: None,
            capabilities,
            tunnel: TunnelBook::default(),
            commands: Vec::new(),
            keys: Vec::new(),
            keymap: keys::Keymap::default(),
            plugin_prompts: Vec::new(),
            plugin_later: HashSet::new(),
            idle_after,
            preferred: None,
            switch_pending: None,
            ui: UiState::default(),
            sessions: Vec::new(),
            active: None,
            picked: false,
            awaiting_create: false,
            unlisted: None,
            git_branch: Arc::default(),
            input: Input::default(),
            mode: Mode::Normal,
            before_screensaver: Mode::Normal,
            saver_listed: now,
            status: None,
            now,
            born: now,
            last_activity: now,
            last_ctrl_c: None,
            approval_shown: now,
            plugin_shown: None,
            confirm_close: None,
            answered: HashSet::new(),
            show_full_input: false,
            disconnected: false,
            reconnecting: false,
            size: (80, 24),
            caps: Caps::default(),
            tools: ToolsConfig::default(),
        }
    }

    /// Attaches to this session (`--session`) instead of the most recent one
    /// for the working directory, when the first session list has it.
    pub fn with_session(mut self, session_id: Option<String>) -> Self {
        self.preferred = session_id;
        self
    }

    pub fn update(&mut self, action: Action) -> Vec<Effect> {
        match &action {
            Action::FocusGained => self.focus.reported = Some(true),
            Action::FocusLost => self.focus.reported = Some(false),
            Action::Key(_)
            | Action::Paste(_)
            | Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_),
                ..
            }) => self.focus.input_at = Some(self.now),
            _ => {}
        }
        let mut effects = self.apply(action);
        effects.extend(self.report_focus());
        effects
    }

    /// What `ui.focus` should say now, when it differs from what it last said.
    fn report_focus(&mut self) -> Option<Effect> {
        if !self.has_capability(capability::UI_FOCUS) || self.disconnected {
            return None;
        }
        let now = (self.focus.focused(self.now), self.active.clone());
        if self.focus_sent.as_ref() == Some(&now) {
            return None;
        }
        self.focus_sent = Some(now.clone());
        Some(Effect::ReportFocus(UiFocusParams {
            focused: now.0,
            session_id: now.1,
        }))
    }

    fn apply(&mut self, action: Action) -> Vec<Effect> {
        let effects = match action {
            Action::Key(key) => self.key(key),
            Action::Paste(text) => {
                if let Mode::Question(flow) = &mut self.mode {
                    flow.paste(&text);
                    return Vec::new();
                }
                let typing = matches!(self.mode, Mode::Normal | Mode::Approval { .. });
                if self.activity() && typing && !self.ui.paste(&text, self.active.as_deref()) {
                    self.input.paste(&text);
                }
                Vec::new()
            }
            Action::Resize(columns, rows) => {
                self.size = (columns, rows);
                self.clamp_scroll();
                Vec::new()
            }
            Action::Mouse(mouse) => {
                if self.activity() {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => self.scroll_by(true, WHEEL_LINES),
                        MouseEventKind::ScrollDown => self.scroll_by(false, WHEEL_LINES),
                        MouseEventKind::Down(MouseButton::Left) => {
                            return self.click(mouse.column, mouse.row);
                        }
                        _ => {}
                    }
                }
                Vec::new()
            }
            Action::FocusGained => {
                self.activity();
                Vec::new()
            }
            Action::FocusLost => Vec::new(),
            Action::Created { session_id } => self.created(session_id),
            Action::Tick(now) => {
                let mut effects = self.tick(now);
                effects.extend(self.ui.tick(now).into_iter().map(Effect::UiEvent));
                effects
            }
            Action::UiSnapshot(snapshot) => {
                self.ui.snapshot(snapshot);
                self.clamp_scroll();
                Vec::new()
            }
            Action::UiPatch(patch) => {
                let switches = self.ui.patch(patch.ops, self.now);
                self.clamp_scroll();
                let mut effects = Vec::new();
                for id in switches {
                    effects.extend(self.server_switch(id));
                }
                effects
            }
            Action::TunnelActivity(activity) => {
                self.tunnel.note(&activity);
                Vec::new()
            }
            Action::TunnelSent { to } => {
                let until = self.now + FAILURE_SHOWN_FOR;
                let text = format!("sent to {}", self.peer_name(&to));
                self.set_status(&text, Some(until));
                Vec::new()
            }
            Action::Inbox {
                session_id,
                messages,
            } => {
                self.tunnel.read_all(&session_id);
                if messages.is_empty() {
                    let until = self.now + FAILURE_SHOWN_FOR;
                    self.set_status("no messages in this session's inbox", Some(until));
                } else if self.mode == Mode::Normal {
                    self.mode = Mode::Pick {
                        session_id,
                        command: "inbox".into(),
                        entries: tunnel::inbox_entries(&messages, &self.roles()),
                        selected: 0,
                    };
                }
                Vec::new()
            }
            Action::TunnelRecent(messages) => {
                let width = usize::from(self.size.0.saturating_sub(8)).clamp(20, 120);
                let lines = tunnel::recent_lines(&messages, &self.roles(), width, self.glyphs());
                if self.mode == Mode::Normal {
                    self.mode = Mode::Tunnel { lines };
                }
                Vec::new()
            }
            Action::TunnelPolicy { accept } => {
                let until = self.now + FAILURE_SHOWN_FOR;
                let text = format!(
                    "this session accepts messages: {}",
                    tunnel::policy_word(accept)
                );
                self.set_status(&text, Some(until));
                Vec::new()
            }
            // A switch changed what the list says about the session (its mode
            // or model): ask for it again.
            Action::CommandRan { name } => {
                if self
                    .typed_command
                    .as_ref()
                    .is_some_and(|(n, _, _)| *n == name)
                {
                    self.typed_command = None;
                }
                if matches!(name.as_str(), "permissions" | "model") {
                    vec![Effect::RefreshSessions]
                } else {
                    Vec::new()
                }
            }
            Action::Sessions(list) => {
                let first = !self.picked;
                let mut effects = self.sessions_listed(list);
                if let Some(id) = self.switch_pending.take() {
                    if self.sessions.iter().any(|s| s.info.id == id) {
                        effects.extend(self.switch_to(&id));
                    } else {
                        self.switch_pending = Some(id);
                    }
                }
                if first && self.has_capability(capability::UI) {
                    self.ui.attaching();
                    effects.push(Effect::AttachUi);
                }
                if first && self.has_capability(capability::COMMANDS) {
                    effects.push(Effect::ListCommands);
                }
                if first && self.has_capability(capability::PLUGIN_APPROVALS) {
                    effects.push(Effect::ListPlugins);
                }
                effects
            }
            Action::Commands {
                commands,
                keys,
                mentions,
            } => {
                self.arg_values = None;
                self.arg_asked = None;
                self.arg_items = None;
                self.commands = commands
                    .into_iter()
                    .filter(|c| !is_tui_command(&c.name))
                    .collect();
                self.keys = keys;
                self.mention_providers = mentions;
                // The list can arrive after `@query` was typed: ask the
                // providers now, or the popup waits for the next key.
                self.mention_fetch()
            }
            Action::Mentions { generation, items } => {
                // Only the answer to the newest query; typing on made the rest stale.
                if generation == self.mention_generation
                    && let Some((session_id, query)) = self.mention_asked.clone()
                {
                    self.mention_items = Some((session_id, query, items));
                }
                Vec::new()
            }
            Action::Refused { effect, reason } => self.refused(*effect, &reason),
            Action::CommandsChanged => vec![Effect::ListCommands],
            Action::Completions {
                session_id,
                input,
                candidates,
                items,
            } => {
                // Asked for the permissions picker or Shift+Tab: the backend's
                // modes, kept for the popup's `/permissions ` too.
                if let Some((_, wanted)) = self.modes_wanted.take_if(|(s, wanted)| {
                    *s == session_id && input == values_asked(wanted.command())
                }) {
                    self.arg_values = Some((session_id.clone(), input, candidates.clone()));
                    // A late answer must not take over another screen or
                    // switch a session that is no longer the active one.
                    if self.mode != Mode::Normal || self.active.as_deref() != Some(&session_id) {
                        return Vec::new();
                    }
                    return self.modes_known(&session_id, wanted, &candidates);
                }
                // Asked for the popup: its values, not an edit of the input.
                if self
                    .arg_asked
                    .as_ref()
                    .is_some_and(|(s, i)| *s == session_id && *i == input)
                {
                    self.arg_asked = None;
                    if self.has_capability(capability::INPUT_HOOKS) {
                        self.arg_items = Some((session_id.clone(), input.clone(), items));
                    }
                    self.arg_values = Some((session_id, input, candidates));
                } else {
                    self.completions(&input, &candidates);
                }
                Vec::new()
            }
            Action::Walked { root, paths } => {
                // Only the answer to the walk asked for.
                if self.walk_asked.as_ref() != Some(&root) {
                    return Vec::new();
                }
                self.walk_asked = None;
                let entries: Vec<Entry> = paths
                    .into_iter()
                    .map(|path| Entry {
                        label: path,
                        detail: String::new(),
                        tag: String::new(),
                        current: false,
                        disabled: None,
                        danger: false,
                        lead: Vec::new(),
                        tag_tone: None,
                    })
                    .collect();
                self.walk = Some(WalkCache {
                    root,
                    at: self.now,
                    entries: entries.into(),
                    memo: Arc::default(),
                });
                Vec::new()
            }
            Action::PluginApprovalNeeded(info) => {
                self.plugin_later.remove(&info.name);
                match self.plugin_prompts.iter_mut().find(|p| p.name == info.name) {
                    Some(known) => *known = *info,
                    None => self.plugin_prompts.push(*info),
                }
                Vec::new()
            }
            Action::Status {
                session_id,
                segments,
            } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id) {
                    session.segments = segments;
                }
                Vec::new()
            }
            Action::Event {
                session_id,
                seq,
                event,
            } => {
                self.event(&session_id, seq, &event);
                Vec::new()
            }
            Action::Live { session_id, event } => {
                let now = self.now;
                self.live_change(&session_id, |t| {
                    t.apply_unrecorded(&event, now);
                });
                Vec::new()
            }
            Action::LiveTail {
                session_id,
                last_seq,
                events,
            } => {
                let now = self.now;
                self.live_change(&session_id, |t| t.set_tail(last_seq, events, now));
                Vec::new()
            }
            Action::State { session_id, state } => self.state(&session_id, state),
            Action::Jobs(jobs) => {
                if let Mode::Jobs(view) = &mut self.mode {
                    view.listed(jobs);
                }
                Vec::new()
            }
            Action::JobCancelled => {
                if matches!(self.mode, Mode::Jobs(_)) {
                    vec![Effect::ListJobs]
                } else {
                    Vec::new()
                }
            }
            Action::PluginsListed(plugins) => {
                // The bar no longer asks about a plugin that waits for nothing.
                self.plugin_prompts.retain(|prompt| {
                    plugins.iter().all(|p| {
                        p.name != prompt.name
                            || p.state == h7_protocol::plugin::PluginState::NeedsApproval
                    })
                });
                if let Mode::Plugins(view) = &mut self.mode {
                    view.listed(plugins);
                }
                Vec::new()
            }
            Action::PluginCatalog(catalog) => {
                if let Mode::Plugins(view) = &mut self.mode {
                    match catalog {
                        Ok(catalog) => view.catalogued(*catalog),
                        Err(error) => {
                            view.catalog_loaded = true;
                            view.error = Some(error);
                        }
                    }
                }
                Vec::new()
            }
            Action::PluginOpDone(outcome) => {
                let Mode::Plugins(view) = &mut self.mode else {
                    return Vec::new();
                };
                view.finished(*outcome, self.now, APPROVAL_GUARD);
                self.plugins_refresh()
            }
            Action::RequestFailed { effect, message } => {
                if matches!(effect, Effect::PluginsList)
                    && let Mode::Plugins(view) = &mut self.mode
                {
                    view.error = Some(message);
                    view.loaded = true;
                    return Vec::new();
                }
                // `/jobs` says it in its own note.
                if matches!(effect, Effect::ListJobs | Effect::CancelJob { .. })
                    && let Mode::Jobs(view) = &mut self.mode
                {
                    view.error = Some(message);
                    view.loaded = true;
                    return Vec::new();
                }
                // The popup goes on with the files: a provider that cannot
                // answer is not worth a line in the status bar on every key.
                // Nor is a focus report: plugins see the window as unfocused.
                if let Effect::MentionComplete { .. } | Effect::ReportFocus(_) = effect {
                    return Vec::new();
                }
                // A failed fetch for the popup can be asked again.
                if let Effect::Complete {
                    session_id,
                    name,
                    args,
                } = &effect
                    && self
                        .arg_asked
                        .as_ref()
                        .is_some_and(|(s, i)| s == session_id && *i == format!("/{name} {args}"))
                {
                    self.arg_asked = None;
                }
                if let Effect::Walk { root } = &effect
                    && self.walk_asked.as_ref() == Some(root)
                {
                    self.walk_asked = None;
                }
                if matches!(&effect, Effect::Complete { name, .. } if name == "permissions" || name == "model")
                {
                    self.modes_wanted = None;
                }
                // Only the failed request is undone.
                let message = match &effect {
                    Effect::RunCommand { name, .. } => format!("/{name}: {message}"),
                    _ => message,
                };
                if let Effect::RunCommand { name, args, .. } = &effect
                    && self
                        .typed_command
                        .as_ref()
                        .is_some_and(|(n, a, _)| n == name && a == args)
                    && let Some((_, _, text)) = self.typed_command.take()
                    && self.input.is_empty()
                {
                    self.input.set_text(text);
                }
                match effect {
                    // Say another client answered first: show that prompt
                    // again rather than hide it until a resolution that
                    // might not come.
                    Effect::Approve {
                        session_id,
                        approval_id,
                        ..
                    }
                    | Effect::Answer {
                        session_id,
                        approval_id,
                        ..
                    } => {
                        self.answered.remove(&(session_id, approval_id));
                    }
                    Effect::Create { .. } => self.awaiting_create = false,
                    Effect::Resume { session_id } => {
                        if let Some(session) =
                            self.sessions.iter_mut().find(|s| s.info.id == session_id)
                        {
                            session.resuming = false;
                        }
                    }
                    // The prompt is gone: the server asks again with what it
                    // wants now (a stale set), or not at all.
                    _ => {}
                }
                let until = self.now + FAILURE_SHOWN_FOR;
                self.set_status(&message, Some(until));
                Vec::new()
            }
            Action::Reconnecting => {
                self.reconnecting = true;
                Vec::new()
            }
            Action::Reconnected => {
                self.reconnecting = false;
                // A new connection: the server knows nothing of this window yet.
                self.focus_sent = None;
                self.reconnected()
            }
            Action::Resumed { session_id } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id) {
                    session.resuming = false;
                    session.info.suspended = false;
                }
                Vec::new()
            }
            Action::Disconnected => {
                self.reconnecting = false;
                self.cancel_close();
                self.set_status(DISCONNECTED_MESSAGE, None);
                self.disconnected = true;
                if self.mode == Mode::Screensaver {
                    self.leave_screensaver();
                }
                Vec::new()
            }
        };
        self.settle_mode();
        self.track_plugin_bar();
        effects
    }

    /// Notes when the plugin bar's plugin first appeared, for its guard.
    fn track_plugin_bar(&mut self) {
        let shown = self.plugin_prompt().map(|p| p.name.to_owned());
        match (shown, &self.plugin_shown) {
            (None, _) => self.plugin_shown = None,
            (Some(name), Some((known, _))) if *known == name => {}
            (Some(name), _) => self.plugin_shown = Some((name, self.now)),
        }
    }

    /// Whether the plugin bar appeared, or was typed over, less than
    /// `APPROVAL_GUARD` ago.
    fn plugin_guarded(&self) -> bool {
        self.plugin_shown
            .as_ref()
            .is_some_and(|(_, at)| self.now.saturating_duration_since(*at) < APPROVAL_GUARD)
    }

    /// Records user activity at the model's clock. Returns false when the
    /// activity only ended the screensaver (and is consumed).
    fn activity(&mut self) -> bool {
        self.last_activity = self.now;
        if self.mode == Mode::Screensaver {
            self.leave_screensaver();
            return false;
        }
        true
    }

    fn leave_screensaver(&mut self) {
        let mut mode = std::mem::replace(&mut self.before_screensaver, Mode::Normal);
        self.clamp_switcher(&mut mode);
        self.mode = mode;
    }

    /// Takes the time: ends a timed status, starts the screensaver after
    /// the idle time and, while it shows, keeps its session count fresh.
    fn tick(&mut self, now: Instant) -> Vec<Effect> {
        self.now = now;
        if self
            .status
            .as_ref()
            .and_then(|s| s.until)
            .is_some_and(|until| now >= until)
        {
            self.status = None;
        }
        let idle = self
            .idle_after
            .is_some_and(|after| now.saturating_duration_since(self.last_activity) >= after);
        if idle
            && self.mode != Mode::Screensaver
            && !self.disconnected
            && self.active_pending().is_none()
        {
            self.before_screensaver = std::mem::replace(&mut self.mode, Mode::Screensaver);
            self.saver_listed = now;
            return vec![Effect::RefreshSessions];
        }
        if self.mode == Mode::Screensaver
            && !self.disconnected
            && now.saturating_duration_since(self.saver_listed) >= SAVER_REFRESH
        {
            self.saver_listed = now;
            return vec![Effect::RefreshSessions];
        }
        Vec::new()
    }

    fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        // Windows reports releases as well as presses: only presses and
        // repeats are keys.
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        if self.disconnected {
            return vec![Effect::Quit];
        }
        if !self.activity() {
            return Vec::new();
        }
        if self.mode == Mode::Normal
            && let Some(session_id) = self.confirm_close.clone()
        {
            self.cancel_close();
            let yes = matches!(key.code, KeyCode::Char('y' | 'Y'))
                && !key.modifiers.contains(KeyModifiers::CONTROL);
            return if yes {
                vec![Effect::Close { session_id }]
            } else {
                Vec::new()
            };
        }
        if matches!(self.mode, Mode::Normal | Mode::Approval { .. }) {
            // Before the approval keys and the plugin bar: an overlay takes
            // every key, so a `y` or an `a` lands in the picker's query.
            // Ctrl+C only closes it on the way: interrupt always wins.
            let session = self.active.clone();
            match self.ui.key(&key, session.as_deref(), self.now) {
                UiKey::Handled(events) => {
                    return events.into_iter().map(Effect::UiEvent).collect();
                }
                UiKey::Passed(events) => {
                    let mut effects: Vec<Effect> =
                        events.into_iter().map(Effect::UiEvent).collect();
                    effects.extend(self.key_after_ui(key));
                    return effects;
                }
                UiKey::Unhandled => {}
            }
        }
        self.key_after_ui(key)
    }

    /// The rest of `key`, once plugin panels and overlays have passed on it.
    fn key_after_ui(&mut self, key: KeyEvent) -> Vec<Effect> {
        if matches!(self.mode, Mode::Question(_)) {
            return self.question_key(&key);
        }
        if matches!(self.mode, Mode::Jobs(_)) {
            return self.jobs_key(&key);
        }
        if matches!(self.mode, Mode::Plugins(_)) {
            return self.plugins_key(&key);
        }
        if let Some(effects) = self.plugin_key(&key) {
            return effects;
        }
        let command = keys::map(&key, &self.mode, &self.keymap);
        let answer = matches!(
            command,
            Some(Command::Approve | Command::Deny | Command::ToggleInput)
        );
        if answer && self.approval_guarded() {
            // Typed ahead of the bar, most likely for the input: the letter
            // goes on into it, and nothing is answered.
            if let Some(c) = keys::typed_char(&key) {
                self.input.insert_char(c);
                self.typed_during_approval();
            }
            return Vec::new();
        }
        let Some(command) = command else {
            return Vec::new();
        };
        let mut effects = self.command(command);
        if self
            .popup_dismissed
            .as_deref()
            .is_some_and(|text| text != self.input.text())
        {
            self.popup_dismissed = None;
        }
        effects.extend(self.popup_fetch());
        effects.extend(self.walk_fetch());
        effects.extend(self.mention_fetch());
        effects
    }

    /// Typing into the input while an approval is shown restarts its guard,
    /// so the keys answer only after `APPROVAL_GUARD` without typing: a `y`
    /// in the middle of a word ("any") never answers.
    fn typed_during_approval(&mut self) {
        if matches!(self.mode, Mode::Approval { .. }) {
            self.approval_shown = self.now;
        }
    }

    /// Whether an approval is shown and appeared, or was typed over, less
    /// than `APPROVAL_GUARD` ago.
    fn approval_guarded(&self) -> bool {
        matches!(self.mode, Mode::Approval { .. })
            && self.now.saturating_duration_since(self.approval_shown) < APPROVAL_GUARD
    }

    fn command(&mut self, command: Command) -> Vec<Effect> {
        if self.search.is_some() {
            if self.mode != Mode::Normal {
                self.search = None;
            } else if let Some(effects) = self.search_command(&command) {
                return effects;
            }
        }
        if matches!(
            command,
            Command::Up | Command::Down | Command::Complete | Command::Escape | Command::Submit
        ) && let Some(popup) = self.popup().filter(|p| !p.is_hint())
            && let Some(effects) = self.popup_command(&command, &popup)
        {
            return effects;
        }
        match command {
            Command::LineStart => {
                self.input.home();
                Vec::new()
            }
            Command::LineEnd => {
                self.input.end();
                Vec::new()
            }
            Command::KillToStart => {
                self.input.kill_to_start();
                Vec::new()
            }
            Command::KillToEnd => {
                self.input.kill_to_end();
                Vec::new()
            }
            Command::KillWordBack => {
                self.input.kill_word_back();
                Vec::new()
            }
            Command::HistorySearch => {
                self.input.held = self.input.submit_text_raw();
                self.search = Some(HistorySearch {
                    query: String::new(),
                    hit: None,
                    draft: self.input.text().to_owned(),
                });
                Vec::new()
            }
            Command::Submit => self.submit(),
            Command::Complete => self.complete(),
            Command::CycleMode => self.want_modes(ModesFor::Cycle),
            Command::Bound(name) => self.bound(&name),
            Command::Insert(c) => {
                if matches!(self.mode, Mode::Browse { .. }) {
                    self.mode = Mode::Normal;
                }
                self.input.insert_char(c);
                self.typed_during_approval();
                Vec::new()
            }
            Command::Newline => {
                self.input.newline();
                self.typed_during_approval();
                Vec::new()
            }
            Command::Backspace => {
                self.input.backspace();
                Vec::new()
            }
            Command::Delete => {
                self.input.delete();
                Vec::new()
            }
            Command::Left => {
                self.input.left();
                Vec::new()
            }
            Command::Right => {
                self.input.right();
                Vec::new()
            }
            Command::Home => {
                self.input.home();
                Vec::new()
            }
            Command::End => {
                if self.following() {
                    self.input.end();
                } else {
                    self.jump_to_bottom();
                }
                Vec::new()
            }
            Command::Bottom => {
                self.jump_to_bottom();
                Vec::new()
            }
            Command::WordLeft => {
                self.input.word_left();
                Vec::new()
            }
            Command::WordRight => {
                self.input.word_right();
                Vec::new()
            }
            Command::Up => {
                self.input.up();
                Vec::new()
            }
            Command::Down => {
                self.input.down();
                Vec::new()
            }
            Command::Escape => {
                if let Some(session_id) = self.running_session() {
                    return self.interrupt(session_id);
                }
                // A session still starting has nothing to interrupt yet; the
                // input is kept rather than cleared by an early Esc.
                let starting = self
                    .active_entry()
                    .is_some_and(|s| s.info.state == SessionState::Starting);
                if !starting {
                    self.input.clear();
                }
                Vec::new()
            }
            Command::CtrlC => self.ctrl_c(),
            Command::CtrlD => {
                if self.input.is_empty() {
                    vec![Effect::Quit]
                } else {
                    Vec::new()
                }
            }
            Command::CloseSession => {
                if let Some(id) = self.active.clone() {
                    self.set_status(&close_question(&id), None);
                    self.confirm_close = Some(id);
                }
                Vec::new()
            }
            Command::PageUp => {
                self.scroll_by(true, self.page());
                Vec::new()
            }
            Command::PageDown => {
                self.scroll_by(false, self.page());
                Vec::new()
            }
            Command::Help => {
                self.mode = Mode::Help;
                Vec::new()
            }
            Command::ExpandAll => {
                if let Some(session) = self.active_entry_mut() {
                    session.transcript.toggle_all();
                }
                self.clamp_scroll();
                Vec::new()
            }
            Command::Browse => {
                let newest = self
                    .active_entry()
                    .and_then(|s| s.transcript.newest_target());
                if let Some(item) = newest {
                    self.mode = Mode::Browse { item };
                    self.reveal(item);
                }
                Vec::new()
            }
            Command::Toggle => {
                if let Mode::Browse { item } = self.mode {
                    if let Some(session) = self.active_entry_mut() {
                        session.transcript.toggle(item);
                    }
                    self.clamp_scroll();
                    self.reveal(item);
                }
                Vec::new()
            }
            Command::PrevPrompt => {
                self.jump_to_prompt(true);
                Vec::new()
            }
            Command::NextPrompt => {
                self.jump_to_prompt(false);
                Vec::new()
            }
            Command::FocusPanels => {
                self.ui.focus_next(self.active.as_deref());
                Vec::new()
            }
            Command::Dismiss | Command::Back => {
                self.mode = Mode::Normal;
                Vec::new()
            }
            Command::SwitcherNew => {
                self.mode = Mode::Normal;
                self.create(None)
            }
            Command::SwitcherClose => match &self.mode {
                Mode::Switcher { selected, filter } => self
                    .switcher_session(*selected, filter.as_deref())
                    .map(|s| Effect::Close {
                        session_id: s.info.id.clone(),
                    })
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            Command::FilterStart => {
                if let Mode::Switcher { selected, filter } = &mut self.mode {
                    filter.get_or_insert_with(String::new);
                    *selected = 0;
                }
                Vec::new()
            }
            Command::FilterChar(c) => {
                if let Mode::Switcher {
                    selected,
                    filter: Some(filter),
                } = &mut self.mode
                {
                    filter.push(c);
                    *selected = 0;
                }
                Vec::new()
            }
            Command::FilterBackspace => {
                if let Mode::Switcher {
                    selected,
                    filter: Some(filter),
                } = &mut self.mode
                {
                    filter.pop();
                    *selected = 0;
                }
                Vec::new()
            }
            Command::FilterClear => {
                if let Mode::Switcher { selected, filter } = &mut self.mode {
                    *filter = None;
                    *selected = 0;
                }
                Vec::new()
            }
            Command::Approve => self.answer(true),
            Command::Deny => self.answer(false),
            Command::ToggleInput => {
                self.show_full_input = !self.show_full_input;
                Vec::new()
            }
            Command::NewSession => self.create(None),
            Command::PrevSession | Command::NextSession => {
                let count = self.sessions.len();
                let Some(at) = self.active_index().filter(|_| count > 1) else {
                    return Vec::new();
                };
                let next = if command == Command::PrevSession {
                    (at + count - 1) % count
                } else {
                    (at + 1) % count
                };
                let id = self.sessions[next].info.id.clone();
                self.switch_to(&id)
            }
            Command::OpenSwitcher => {
                self.mode = Mode::Switcher {
                    selected: self.active_index().unwrap_or(0),
                    filter: None,
                };
                // Sessions other clients started or closed are only in a
                // fresh list (`session.state` reaches subscribers only).
                vec![Effect::RefreshSessions]
            }
            Command::SelectPrev | Command::SelectNext => {
                let last = match &self.mode {
                    Mode::Switcher { filter, .. } => self
                        .switcher_ranked(filter.as_deref())
                        .len()
                        .saturating_sub(1),
                    _ => 0,
                };
                match self.mode {
                    Mode::Pick {
                        ref entries,
                        ref mut selected,
                        ..
                    } => {
                        let count = entries.len().max(1);
                        *selected = if command == Command::SelectPrev {
                            selected.checked_sub(1).unwrap_or(count - 1)
                        } else {
                            (*selected + 1) % count
                        };
                    }
                    Mode::Switcher {
                        ref mut selected, ..
                    } => {
                        *selected = if command == Command::SelectPrev {
                            selected.saturating_sub(1)
                        } else {
                            (*selected + 1).min(last)
                        };
                    }
                    Mode::Browse { item } => {
                        let next = self.active_entry().and_then(|s| {
                            if command == Command::SelectPrev {
                                s.transcript.target_before(item)
                            } else {
                                s.transcript.target_after(item)
                            }
                        });
                        if let Some(next) = next {
                            self.mode = Mode::Browse { item: next };
                            self.reveal(next);
                        }
                    }
                    _ => {}
                }
                Vec::new()
            }
            Command::SwitchTo => {
                if let Mode::Pick {
                    command,
                    entries,
                    selected,
                    ..
                } = &self.mode
                    && command == "inbox"
                {
                    // A message's row opens the session that sent it.
                    let id = entries
                        .get(*selected)
                        .filter(|e| e.disabled.is_none())
                        .map(|e| e.tag.clone());
                    self.mode = Mode::Normal;
                    return match id {
                        Some(id) if self.sessions.iter().any(|s| s.info.id == id) => {
                            self.switch_to(&id)
                        }
                        _ => Vec::new(),
                    };
                }
                if let Mode::Pick {
                    session_id,
                    command,
                    entries,
                    selected,
                } = &self.mode
                {
                    let effects = entries
                        .get(*selected)
                        .map(|entry| Effect::RunCommand {
                            session_id: session_id.clone(),
                            name: command.clone(),
                            // A mode's row carries the backend's name as its tag;
                            // a model's row is its name.
                            args: if entry.tag.is_empty() {
                                entry.label.clone()
                            } else {
                                entry.tag.clone()
                            },
                        })
                        .into_iter()
                        .collect();
                    self.mode = Mode::Normal;
                    return effects;
                }
                let Mode::Switcher { selected, filter } = &self.mode else {
                    return Vec::new();
                };
                let id = self
                    .switcher_session(*selected, filter.as_deref())
                    .map(|s| s.info.id.clone());
                self.mode = Mode::Normal;
                match id {
                    Some(id) => self.switch_to(&id),
                    None => Vec::new(),
                }
            }
        }
    }

    /// Asks the server to stop the turn; the phase reads `Stopping` until it
    /// ends.
    fn interrupt(&mut self, session_id: String) -> Vec<Effect> {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id) {
            session.interrupting = true;
        }
        vec![Effect::Interrupt { session_id }]
    }

    /// Ctrl+C: interrupts a running turn; otherwise quits when the previous
    /// press was less than 2 s ago. The clock is the last `Tick` (the model
    /// reads no clock of its own), so "2 s" is as precise as the tick rate.
    fn ctrl_c(&mut self) -> Vec<Effect> {
        if let Some(session_id) = self.running_session() {
            self.last_ctrl_c = None;
            return self.interrupt(session_id);
        }
        let again = self
            .last_ctrl_c
            .is_some_and(|at| self.now.saturating_duration_since(at) < DOUBLE_CTRL_C);
        if again {
            return vec![Effect::Quit];
        }
        self.last_ctrl_c = Some(self.now);
        self.set_status("press Ctrl+C again to quit", Some(self.now + DOUBLE_CTRL_C));
        Vec::new()
    }

    /// Answers the approval shown in Approval mode. The prompt is hidden at
    /// once; the session's `ApprovalResolved` removes it for good.
    fn answer(&mut self, approved: bool) -> Vec<Effect> {
        let Mode::Approval { approval_id } = &self.mode else {
            return Vec::new();
        };
        let Some(session_id) = self.active.clone() else {
            return Vec::new();
        };
        let approval_id = approval_id.clone();
        self.answered
            .insert((session_id.clone(), approval_id.clone()));
        self.show_full_input = false;
        self.mode = Mode::Normal;
        vec![Effect::Approve {
            session_id,
            approval_id,
            approved,
        }]
    }

    /// A key while the agent's questions are shown: the arrows move, Space
    /// ticks (or starts typing on `Other…`), Enter answers, Esc dismisses
    /// all of them; Ctrl+C interrupts as anywhere.
    /// A key in `/plugins`: the view reads it; Esc on the list closes it.
    /// Approving is this key, the user's own: nothing else answers it.
    fn plugins_key(&mut self, key: &KeyEvent) -> Vec<Effect> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.command(Command::CtrlC);
        }
        let now = self.now;
        let Mode::Plugins(view) = &mut self.mode else {
            return Vec::new();
        };
        match view.key(key, now) {
            PluginsStep::Stay => Vec::new(),
            PluginsStep::Close => {
                self.mode = Mode::Normal;
                self.settle_mode();
                Vec::new()
            }
            PluginsStep::Run(op) => {
                if let PluginOp::Approve { name, .. } = &op {
                    // Answered here: the bar does not ask again.
                    self.plugin_prompts.retain(|p| &p.name != name);
                    self.plugin_later.remove(name);
                }
                vec![Effect::PluginOp(op)]
            }
        }
    }

    /// `/plugins` asks for the plugins and the catalog again.
    fn plugins_refresh(&self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.has_capability(capability::PLUGINS) {
            effects.push(Effect::PluginsList);
        }
        effects.push(Effect::PluginCatalog);
        effects
    }

    /// A key in `/jobs`: the view reads it; Esc on the list closes it.
    fn jobs_key(&mut self, key: &KeyEvent) -> Vec<Effect> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.command(Command::CtrlC);
        }
        let Mode::Jobs(view) = &mut self.mode else {
            return Vec::new();
        };
        match view.key(key) {
            JobsStep::Stay => Vec::new(),
            JobsStep::Close => {
                self.mode = Mode::Normal;
                self.settle_mode();
                Vec::new()
            }
            JobsStep::Cancel(id) => vec![Effect::CancelJob { id }],
        }
    }

    fn question_key(&mut self, key: &KeyEvent) -> Vec<Effect> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.command(Command::CtrlC);
        }
        let Mode::Question(flow) = &mut self.mode else {
            return Vec::new();
        };
        let typing = flow.typing.is_some();
        let step = match key.code {
            KeyCode::Up => {
                flow.up();
                Step::Stay
            }
            KeyCode::Down => {
                flow.down();
                Step::Stay
            }
            KeyCode::Enter => flow.enter(),
            KeyCode::Esc => flow.escape(),
            KeyCode::Backspace => {
                flow.backspace();
                Step::Stay
            }
            KeyCode::Char(' ') if !typing => {
                flow.toggle();
                Step::Stay
            }
            _ => {
                if let Some(c) = keys::typed_char(key) {
                    flow.type_char(c);
                }
                Step::Stay
            }
        };
        let (session_id, approval_id) = (flow.session_id.clone(), flow.approval_id.clone());
        let effect = match step {
            Step::Stay => return Vec::new(),
            Step::Done(answers) => Effect::Answer {
                session_id: session_id.clone(),
                approval_id: approval_id.clone(),
                answers,
            },
            Step::Cancel => Effect::Approve {
                session_id: session_id.clone(),
                approval_id: approval_id.clone(),
                approved: false,
            },
        };
        self.answered.insert((session_id, approval_id));
        self.mode = Mode::Normal;
        self.settle_mode();
        vec![effect]
    }

    /// Whether the TUI answers `approval` in the question picker: a question
    /// tool's, and the server takes answers (`questions`). Otherwise it is
    /// an ordinary approval.
    fn asks_inline(&self, approval: &PendingApproval) -> bool {
        approval.questions.is_some() && self.has_capability(capability::QUESTIONS)
    }

    /// The active session, if a turn is running in it.
    fn running_session(&self) -> Option<String> {
        self.active_entry()
            .filter(|s| s.info.state == SessionState::Running)
            .map(|s| s.info.id.clone())
    }

    /// Wrapped lines in one page: the transcript's height.
    fn page(&self) -> usize {
        usize::from(self.transcript_height().max(1))
    }

    /// Scrolls the active transcript `lines` wrapped lines up or down (a
    /// page, or a mouse-wheel step), never past the top. Scrolled up, the
    /// view stops following; back at the bottom, it follows again.
    fn scroll_by(&mut self, up: bool, lines: usize) {
        let max = self.max_scroll();
        let Some(session) = self.active_entry_mut() else {
            return;
        };
        if up {
            session.scroll = session.scroll.saturating_add(lines).min(max);
        } else {
            session.scroll = session.scroll.saturating_sub(lines);
        }
        session.follow = session.scroll == 0;
    }

    /// Scrolls the least that shows item `index` whole (or its start, when it
    /// is taller than the view), a row clear of the pinned prompt at the top.
    fn reveal(&mut self, target: usize) {
        let index = transcript::target_item(target);
        let width = self.transcript_columns();
        let height = usize::from(self.transcript_height());
        let Some(session) = self.active_entry_mut() else {
            return;
        };
        let spans = session.transcript.item_spans(width);
        let Some(&(start, len)) = spans.get(index) else {
            return;
        };
        let total = session.transcript.scroll_rows(width);
        let max = total.saturating_sub(height);
        // The view shows rows `top..top + height` from the top of the range.
        let top = max.saturating_sub(session.scroll);
        let end = start + len;
        let want = if start < top + 2 || len + 2 > height {
            Some(start.saturating_sub(1))
        } else if end > top + height {
            Some(end - height)
        } else {
            None
        };
        if let Some(want) = want {
            session.scroll = max.saturating_sub(want.min(max));
            session.follow = session.scroll == 0;
        }
    }

    /// A left click at `x`, `y`: on a row of a call or a `Worked` line, opens
    /// or closes it (browse mode moves its cursor there).
    fn click(&mut self, x: u16, y: u16) -> Vec<Effect> {
        if !matches!(self.mode, Mode::Normal | Mode::Browse { .. }) {
            return Vec::new();
        }
        let layout = self.layout_in(Rect::new(0, 0, self.size.0, self.size.1));
        let at = ratatui::layout::Position::new(x, y);
        for (area, region) in [
            (layout.statusline, Region::Statusline),
            (layout.header, Region::Header),
        ] {
            if area.contains(at) {
                let command = super::widgets::segment_at(area, &self.bar(region), x, self.glyphs())
                    .and_then(|s| s.segment.command);
                return match command {
                    Some(command) => self.segment_command(&command),
                    None => Vec::new(),
                };
            }
        }
        if !layout.transcript.contains(at) {
            return Vec::new();
        }
        let Some(target) = super::view::target_at(self, layout.transcript, y) else {
            return Vec::new();
        };
        if let Some(session) = self.active_entry_mut() {
            session.transcript.toggle(target);
        }
        if let Mode::Browse { item } = &mut self.mode {
            *item = target;
        }
        self.clamp_scroll();
        Vec::new()
    }

    /// A bar segment's command, clicked: run as if typed, with what is in
    /// the input left there. One no command matches says so in the status line.
    fn segment_command(&mut self, line: &str) -> Vec<Effect> {
        let known = self.known_commands();
        let Some((name, args)) = command_of(line, &known) else {
            let until = self.now + FAILURE_SHOWN_FOR;
            let name = line.split_whitespace().next().unwrap_or(line);
            self.set_status(&format!("no command {name}"), Some(until));
            return Vec::new();
        };
        let kept = std::mem::take(&mut self.input);
        let effects = self.command_input(name, args);
        self.input = kept;
        effects
    }

    /// Alt+Up / Alt+Down: scrolls so the previous or next user prompt is the
    /// top row of the view; past the last one, to the bottom.
    fn jump_to_prompt(&mut self, previous: bool) {
        let width = self.transcript_columns();
        let height = usize::from(self.transcript_height());
        let Some(session) = self.active_entry_mut() else {
            return;
        };
        let spans = session.transcript.item_spans(width);
        let total = session.transcript.scroll_rows(width);
        let max = total.saturating_sub(height);
        let top = max.saturating_sub(session.scroll);
        // The row of each prompt's text: its item starts with a blank row
        // unless it is the first.
        let mut prompts = session
            .transcript
            .items()
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, Item::User { .. }))
            .map(|(i, _)| spans[i].0 + usize::from(i != 0));
        let target = if previous {
            prompts.rfind(|&row| row < top)
        } else {
            prompts.find(|&row| row > top)
        };
        match target {
            Some(row) => {
                session.scroll = max.saturating_sub(row.min(max));
                session.follow = session.scroll == 0;
            }
            None if !previous => {
                session.scroll = 0;
                session.follow = true;
            }
            None => {}
        }
    }

    fn jump_to_bottom(&mut self) {
        if let Some(session) = self.active_entry_mut() {
            session.scroll = 0;
            session.follow = true;
        }
    }

    /// Keeps the scroll offset within the transcript after a resize.
    fn clamp_scroll(&mut self) {
        let max = self.max_scroll();
        if let Some(session) = self.active_entry_mut() {
            session.scroll = session.scroll.min(max);
            if session.scroll == 0 {
                session.follow = true;
            }
        }
    }

    /// The furthest the active transcript scrolls up: its wrapped lines
    /// beyond one screenful.
    fn max_scroll(&mut self) -> usize {
        let width = self.transcript_columns();
        let height = usize::from(self.transcript_height());
        self.active_entry_mut()
            .map_or(0, |s| s.transcript.scroll_rows(width))
            .saturating_sub(height)
    }

    /// Sends the input, or creates a session with it when there is none.
    fn submit(&mut self) -> Vec<Effect> {
        // Commands see the pastes, not their tokens.
        let full = self.input.submit_text();
        if full.trim().is_empty() {
            return Vec::new();
        }
        let command = if self.has_capability(capability::COMMANDS) {
            command_of(&full, &self.known_commands())
        } else {
            None
        };
        if let Some((name, args)) = command {
            return self.command_input(name, args);
        }
        if self
            .active_entry()
            .is_some_and(|s| s.info.state == SessionState::Exited)
        {
            // Nothing would answer; the input stays for a new session.
            let until = self.now + FAILURE_SHOWN_FOR;
            self.set_status(EXITED_MESSAGE, Some(until));
            return Vec::new();
        }
        let text = self.input.take();
        self.send_text(text)
    }

    /// `/name args` typed and sent: `TUI_COMMANDS` are the TUI's own,
    /// anything else runs in the active session.
    fn command_input(&mut self, name: String, args: String) -> Vec<Effect> {
        if is_tui_command(&name) {
            self.input.take();
            return match name.as_str() {
                "help" => {
                    self.mode = Mode::Help;
                    vec![Effect::ListCommands]
                }
                "sessions" => self.command(Command::OpenSwitcher),
                "new" => self.create(None),
                "close" => self.command(Command::CloseSession),
                "tell" | "inbox" | "tunnel" => self.tunnel_command(&name, &args),
                "jobs" => {
                    self.mode = Mode::Jobs(Box::default());
                    vec![Effect::ListJobs]
                }
                "plugins" => {
                    let mut view = PluginsView::default();
                    if !self.has_capability(capability::PLUGINS) {
                        view.loaded = true;
                        view.error =
                            Some("the server runs without plugins (H7_DISABLE_PLUGINS=1?)".into());
                    }
                    self.mode = Mode::Plugins(Box::new(view));
                    self.plugins_refresh()
                }
                _ => self.command(Command::FocusPanels),
            };
        }
        let Some(session_id) = self.active.clone() else {
            let until = self.now + FAILURE_SHOWN_FOR;
            self.set_status(NO_SESSION_FOR_COMMAND, Some(until));
            return Vec::new();
        };
        let typed = self.input.take();
        if name == "permissions" && args.is_empty() {
            return self.want_modes(ModesFor::Picker);
        }
        if name == "model" && args.is_empty() {
            return self.want_modes(ModesFor::Models);
        }
        self.typed_command = Some((name.clone(), args.clone(), typed));
        if let Some(session) = self.active_entry_mut() {
            session.scroll = 0;
            session.follow = true;
        }
        vec![Effect::RunCommand {
            session_id,
            name,
            args,
        }]
    }

    /// `/tell`, `/inbox` and `/tunnel`.
    fn tunnel_command(&mut self, name: &str, args: &str) -> Vec<Effect> {
        let until = self.now + FAILURE_SHOWN_FOR;
        if !self.has_capability(capability::TUNNEL) {
            self.set_status(NO_TUNNEL, Some(until));
            return Vec::new();
        }
        if name == "tell" {
            let Some((to, body)) = tunnel::parse_tell(args) else {
                self.set_status("usage: /tell <session|@role> <text>", Some(until));
                return Vec::new();
            };
            // A prefix of a session id this window lists stands for the session.
            let to =
                match self.sessions.iter().find(|s| {
                    !to.starts_with('@') && !to.contains(':') && s.info.id.starts_with(to)
                }) {
                    Some(session) => session.info.id.clone(),
                    None => to.to_owned(),
                };
            return vec![Effect::TunnelSend {
                to,
                body: body.to_owned(),
            }];
        }
        let parsed = if name == "inbox" {
            Ok(None)
        } else {
            tunnel::parse_tunnel(args).map(Some)
        };
        let wanted = match parsed {
            Ok(wanted) => wanted,
            Err(usage) => {
                self.set_status(usage, Some(until));
                return Vec::new();
            }
        };
        if wanted == Some(TunnelCommand::Recent) {
            return vec![Effect::TunnelRecent];
        }
        let Some(session_id) = self.active.clone() else {
            self.set_status(NO_SESSION_FOR_COMMAND, Some(until));
            return Vec::new();
        };
        match wanted {
            Some(TunnelCommand::Accept(accept)) => {
                vec![Effect::TunnelPolicy { session_id, accept }]
            }
            _ => vec![Effect::TunnelInbox { session_id }],
        }
    }

    /// The switcher's tunnel badges for session `id` (`✉2 →3f2a `).
    pub fn tunnel_badges(&self, id: &str) -> String {
        self.tunnel.badges(id, self.glyphs())
    }

    /// The modes (or models) of the active session's backend, when they are
    /// known: from the command list, or fetched earlier for this session.
    fn known_modes(&self, session_id: &str, command: &str) -> Option<Vec<String>> {
        let spec = self
            .commands
            .iter()
            .find(|c| c.name == command)?
            .args
            .first()?;
        if !spec.values.is_empty() {
            return Some(spec.values.clone());
        }
        self.arg_values
            .as_ref()
            .filter(|(s, asked, _)| s == session_id && *asked == values_asked(command))
            .map(|(_, _, values)| values.clone())
    }

    /// The picker or Shift+Tab: with the modes at hand it acts at once, else
    /// it asks the server for them (once) and acts on the answer.
    fn want_modes(&mut self, wanted: ModesFor) -> Vec<Effect> {
        let Some(session_id) = self.active.clone() else {
            let until = self.now + FAILURE_SHOWN_FOR;
            self.set_status(NO_SESSION_FOR_COMMAND, Some(until));
            return Vec::new();
        };
        let command = wanted.command();
        if let Some(values) = self.known_modes(&session_id, command) {
            return self.modes_known(&session_id, wanted, &values);
        }
        let listed = self.commands.iter().any(|c| c.name == command);
        if !listed || !self.has_capability(capability::COMPLETION) {
            return self.modes_known(&session_id, wanted, &[]);
        }
        // One ask in flight: a second request only changes what is done.
        let asking = self
            .modes_wanted
            .replace((session_id.clone(), wanted))
            .is_some_and(|(s, _)| s == session_id);
        if asking {
            return Vec::new();
        }
        vec![Effect::Complete {
            session_id,
            name: command.into(),
            args: String::new(),
        }]
    }

    /// Acts on the backend's `values` (its modes, in its order): the picker
    /// opens on the current one, Shift+Tab switches to the next; a backend
    /// without modes says so for 5 s.
    fn modes_known(
        &mut self,
        session_id: &str,
        wanted: ModesFor,
        values: &[String],
    ) -> Vec<Effect> {
        let Some(session) = self.sessions.iter().find(|s| s.info.id == session_id) else {
            return Vec::new();
        };
        let current = session.info.mode.as_deref().unwrap_or("default");
        let model = session.info.model.clone();
        let backend = session.info.backend.clone();
        if values.is_empty() {
            let until = self.now + FAILURE_SHOWN_FOR;
            let why = if wanted == ModesFor::Models {
                modes::NO_MODELS
            } else {
                modes::NO_MODES
            };
            self.set_status(&format!("{backend} {why}"), Some(until));
            return Vec::new();
        }
        match wanted {
            ModesFor::Picker | ModesFor::Models => {
                let entries = if wanted == ModesFor::Models {
                    modes::model_entries(values, model.as_deref())
                } else {
                    modes::entries(values, Some(current), &modes::display_name(&backend))
                };
                let selected = entries.iter().position(|e| e.current).unwrap_or(0);
                self.mode = Mode::Pick {
                    session_id: session_id.to_owned(),
                    command: wanted.command().to_owned(),
                    entries,
                    selected,
                };
                Vec::new()
            }
            ModesFor::Cycle => modes::next(values, Some(current))
                .map(|mode| Effect::RunCommand {
                    session_id: session_id.to_owned(),
                    name: "permissions".into(),
                    args: mode,
                })
                .into_iter()
                .collect(),
        }
    }

    /// The keys the open popup takes; None leaves the key to the input.
    fn popup_command(&mut self, command: &Command, popup: &PopupModel) -> Option<Vec<Effect>> {
        let text = self.input.text().to_owned();
        let count = popup.ranked.len();
        match command {
            Command::Up | Command::Down => {
                let next = if *command == Command::Up {
                    popup.selected.checked_sub(1).unwrap_or(count - 1)
                } else {
                    (popup.selected + 1) % count
                };
                self.popup_selected = (text, next);
                Some(Vec::new())
            }
            Command::Escape => {
                self.popup_dismissed = Some(text);
                Some(Vec::new())
            }
            Command::Complete => {
                let (entry, _) = popup.picked()?;
                let index = popup.ranked.get(popup.selected).map(|(i, _)| *i)?;
                match popup.picks.get(index).cloned().flatten() {
                    Some(pick) => {
                        self.popup_pick(popup, &pick.text);
                        if let Some(mention) = pick.mention {
                            self.accepted_mentions.retain(|m| *m != mention);
                            self.accepted_mentions.push(mention);
                            let over = self
                                .accepted_mentions
                                .len()
                                .saturating_sub(MAX_ACCEPTED_MENTIONS);
                            self.accepted_mentions.drain(..over);
                        }
                    }
                    None => self.popup_pick(popup, &entry.label),
                }
                let refresh = matches!(popup.completion, Completion::Commands { .. });
                Some(if refresh {
                    vec![Effect::ListCommands]
                } else {
                    Vec::new()
                })
            }
            _ => None,
        }
    }

    /// Replaces the token being completed with `label` and a space.
    fn popup_pick(&mut self, popup: &PopupModel, label: &str) {
        // The whole token, also the part after the cursor.
        let cursor = self.input.cursor;
        let start = popup.start.min(cursor);
        let end = cursor
            + self.input.text[cursor..]
                .find(char::is_whitespace)
                .unwrap_or(self.input.text.len() - cursor);
        // A space already follows: step over it rather than add another.
        let spaced = self.input.text[end..].starts_with(' ');
        let inserted = if spaced {
            label.to_owned()
        } else {
            format!("{label} ")
        };
        self.input.text.replace_range(start..end, &inserted);
        self.input.cursor = start + inserted.len() + usize::from(spaced);
        self.input.browsing = None;
        self.popup_selected = (String::new(), 0);
    }

    /// The completion popup for the input, if one is open: the commands
    /// matching `/pre`, or the values of the argument being typed.
    pub fn popup(&self) -> Option<PopupModel> {
        if !self.popup_open() {
            return None;
        }
        let text = self.input.text();
        let completion = popup::completion_at(text, self.input.cursor)?;
        // Paths are listed here; everything else is the server's.
        if !matches!(completion, Completion::Path { .. })
            && !self.has_capability(capability::COMMANDS)
        {
            return None;
        }
        let facts = self.status_facts();
        // Rich items and mentions: kept in the order given, picked as `picks` says.
        let mut keep_order = false;
        let mut picks: Vec<Option<Pick>> = Vec::new();
        let mut file_matches: Ranked = Vec::new();
        let (title, entries, query) = match &completion {
            Completion::Commands { query } => (
                "Commands".to_owned(),
                self.command_entries().into(),
                query.clone(),
            ),
            Completion::Arg {
                command,
                index,
                query,
            } => {
                let info = self.commands.iter().find(|c| c.name == *command)?;
                let spec = info
                    .args
                    .get(*index)
                    .or_else(|| info.args.last().filter(|a| a.kind == ArgKind::Rest))?;
                let title = format!("/{command} {}", spec.name);
                let hint = |spec: &h7_protocol::plugin::ArgSpec| Entry {
                    label: format!("<{}>", spec.name),
                    detail: spec.description.clone(),
                    tag: String::new(),
                    current: false,
                    disabled: Some("type a value".into()),
                    danger: false,
                    lead: Vec::new(),
                    tag_tone: None,
                };
                let entries = match spec.kind {
                    ArgKind::Enum => {
                        let values = if spec.values.is_empty() {
                            let asked = self.popup_asked(command, *index);
                            self.arg_values
                                .as_ref()
                                .filter(|(s, at, _)| {
                                    Some(s.as_str()) == self.active.as_deref() && *at == asked
                                })
                                .map(|(_, _, v)| v.clone())
                                .unwrap_or_default()
                        } else {
                            spec.values.clone()
                        };
                        let now = match spec.name.as_str() {
                            "model" => facts.model,
                            "mode" => facts.mode,
                            _ => None,
                        };
                        if values.is_empty() {
                            vec![hint(spec)]
                        } else {
                            values
                                .into_iter()
                                .map(|value| Entry {
                                    current: now == Some(value.as_str()),
                                    label: value,
                                    detail: String::new(),
                                    tag: String::new(),
                                    disabled: None,
                                    danger: false,
                                    lead: Vec::new(),
                                    tag_tone: None,
                                })
                                .collect()
                        }
                    }
                    ArgKind::Session => self
                        .sessions
                        .iter()
                        .map(|s| Entry {
                            label: s.info.id.clone(),
                            detail: match s.info.model.as_deref() {
                                Some(model) => {
                                    format!("{} {} {model}", s.info.backend, self.glyphs().sep)
                                }
                                None => s.info.backend.clone(),
                            },
                            tag: s
                                .info
                                .cwd
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            current: Some(s.info.id.as_str()) == self.active.as_deref(),
                            disabled: None,
                            danger: false,
                            lead: Vec::new(),
                            tag_tone: None,
                        })
                        .collect(),
                    // The path walker comes later.
                    ArgKind::Path => return None,
                    ArgKind::Rest | ArgKind::String => {
                        let items = self.rich_items(command, *index, query);
                        if items.is_empty() {
                            vec![hint(spec)]
                        } else {
                            // The plugin matched them already: its order stays.
                            keep_order = true;
                            picks = items
                                .iter()
                                .map(|item| {
                                    Some(Pick {
                                        text: item.value.clone(),
                                        mention: None,
                                    })
                                })
                                .collect();
                            items
                                .into_iter()
                                .map(|item| Entry {
                                    label: transcript::sanitize(item.shown()),
                                    detail: transcript::sanitize(&item.detail),
                                    tag: String::new(),
                                    current: false,
                                    disabled: None,
                                    danger: false,
                                    lead: Vec::new(),
                                    tag_tone: None,
                                })
                                .collect()
                        }
                    }
                };
                (title, entries.into(), query.clone())
            }
            Completion::Path { query } => {
                let cache = self.walk.as_ref().filter(|w| w.root == self.mention_root());
                let mentions = self.mention_matches(query);
                if mentions.is_empty() {
                    (
                        "Files".to_owned(),
                        Arc::clone(&cache?.entries),
                        query.clone(),
                    )
                } else {
                    // The plugins' items first, in their order, then the best files.
                    keep_order = true;
                    let files = cache
                        .map(|cache| self.ranked_walk(cache, query))
                        .unwrap_or_default();
                    let mut entries = Vec::new();
                    for item in mentions {
                        entries.push(Entry {
                            label: transcript::sanitize(item.shown()),
                            detail: transcript::sanitize(&item.detail),
                            tag: transcript::sanitize(&item.provider),
                            current: false,
                            disabled: None,
                            danger: false,
                            lead: Vec::new(),
                            tag_tone: None,
                        });
                        picks.push(Some(Pick {
                            text: format!("@{}", item.value),
                            mention: Some(MentionRef {
                                provider: item.provider,
                                value: item.value,
                            }),
                        }));
                    }
                    let cache_entries = cache.map(|c| Arc::clone(&c.entries));
                    for (i, matched) in files.into_iter().take(FILES_WITH_MENTIONS) {
                        if let Some(entry) = cache_entries.as_ref().and_then(|e| e.get(i)) {
                            file_matches.push((entries.len(), matched));
                            entries.push(entry.clone());
                        }
                    }
                    ("Mentions".to_owned(), entries.into(), query.clone())
                }
            }
        };
        let ranked = if keep_order {
            let mut ranked: Ranked = (0..entries.len()).map(|i| (i, Vec::new())).collect();
            for (i, matched) in file_matches {
                if let Some(slot) = ranked.get_mut(i) {
                    slot.1 = matched;
                }
            }
            ranked
        } else if let Completion::Path { .. } = completion
            && let Some(cache) = &self.walk
        {
            self.ranked_walk(cache, &query)
        } else if entries.iter().all(|e| e.disabled.is_some()) {
            (0..entries.len()).map(|i| (i, Vec::new())).collect()
        } else {
            popup::rank(&entries, &query)
        };
        if ranked.is_empty() {
            return None;
        }
        let selected = if self.popup_selected.0 == text {
            self.popup_selected.1.min(ranked.len() - 1)
        } else {
            0
        };
        // A command's label carries its slash, which the query leaves out.
        // A path's `@` is replaced too.
        let slash = usize::from(matches!(
            completion,
            Completion::Commands { .. } | Completion::Path { .. }
        ));
        let start = self.input.cursor - query.len() - slash;
        Some(PopupModel {
            title,
            entries,
            ranked,
            selected,
            completion,
            start,
            picks,
        })
    }

    /// The rich items of argument `index` of `/command` that still fit
    /// `query`: from the newest answer for this argument of this session,
    /// so that the list follows typing while the next answer is on its way.
    fn rich_items(&self, command: &str, index: usize, query: &str) -> Vec<CompletionItem> {
        let Some((session_id, asked, items)) = &self.arg_items else {
            return Vec::new();
        };
        if Some(session_id.as_str()) != self.active.as_deref()
            || !asked.starts_with(&self.popup_asked(command, index))
        {
            return Vec::new();
        }
        items
            .iter()
            .filter(|item| item.value.starts_with(query))
            .cloned()
            .collect()
    }

    /// The plugins' mention items for `@query`: the newest answer, if it was
    /// for this query or one it grew from (then only the items still fitting).
    fn mention_matches(&self, query: &str) -> Vec<MentionItem> {
        let Some((session_id, asked, items)) = &self.mention_items else {
            return Vec::new();
        };
        if Some(session_id.as_str()) != self.active.as_deref() || !query.starts_with(asked.as_str())
        {
            return Vec::new();
        }
        items
            .iter()
            .filter(|item| {
                asked == query
                    || popup::fuzzy(&item.value, query).is_some()
                    || popup::fuzzy(item.shown(), query).is_some()
            })
            .cloned()
            .collect()
    }

    /// Asks the plugins' `@` providers when `@query` is being typed: once per
    /// query, the runtime holding each back a moment while typing goes on.
    fn mention_fetch(&mut self) -> Vec<Effect> {
        let query = match popup::completion_at(self.input.text(), self.input.cursor) {
            Some(Completion::Path { query }) if self.popup_open() => query,
            _ => return Vec::new(),
        };
        if self.mention_providers.is_empty()
            || !self.has_capability(capability::INPUT_HOOKS)
            || query.chars().count() > MAX_MENTION_QUERY_CHARS
        {
            return Vec::new();
        }
        let Some(session_id) = self.active.clone() else {
            return Vec::new();
        };
        let wanted = (session_id.clone(), query.clone());
        if self.mention_asked.as_ref() == Some(&wanted) {
            return Vec::new();
        }
        self.mention_generation += 1;
        self.mention_asked = Some(wanted);
        vec![Effect::MentionComplete {
            session_id,
            query,
            generation: self.mention_generation,
        }]
    }

    /// The accepted mentions whose `@value` is still in `text`; forgets them all.
    fn take_mentions(&mut self, text: &str) -> Vec<MentionRef> {
        self.accepted_mentions
            .drain(..)
            .filter(|m| {
                let token = format!("@{}", m.value);
                text.split_whitespace().any(|word| word == token)
            })
            .collect()
    }

    /// A plugin refused what was sent: the text comes back into the input,
    /// unless something new was typed meanwhile, and the reason shows.
    fn refused(&mut self, effect: Effect, reason: &str) -> Vec<Effect> {
        let text = match effect {
            Effect::Send {
                session_id, text, ..
            } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id)
                    && let Some(at) = session.queued.iter().position(|q| *q == text)
                {
                    session.queued.remove(at);
                }
                Some(text)
            }
            Effect::Create { text } => {
                self.awaiting_create = false;
                if self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.text == self.starting_message())
                {
                    self.status = None;
                }
                text
            }
            _ => None,
        };
        if let Some(text) = text
            && self.input.text().trim().is_empty()
        {
            self.input.set_text(text);
        }
        let until = self.now + FAILURE_SHOWN_FOR;
        self.set_status(reason, Some(until));
        Vec::new()
    }

    /// The walk ranked for `query`, from its memo when the query is the same.
    fn ranked_walk(&self, cache: &WalkCache, query: &str) -> Ranked {
        let mut memo = cache.memo.lock().unwrap_or_else(|e| e.into_inner());
        match memo.as_ref().filter(|(q, _)| q == query) {
            Some((_, ranked)) => ranked.clone(),
            None => {
                let ranked = popup::rank(&cache.entries, query);
                *memo = Some((query.to_owned(), ranked.clone()));
                ranked
            }
        }
    }

    /// Whether a popup may open now (it still needs something to complete).
    fn popup_allowed(&self) -> bool {
        self.has_capability(capability::COMMANDS) && self.popup_open()
    }

    /// The directory `@` completes paths of: the session's, else this one.
    fn mention_root(&self) -> PathBuf {
        self.active_session()
            .map_or_else(|| self.cwd.clone(), |s| s.cwd.clone())
    }

    /// Asks for a walk of the session directory when `@path` is being typed
    /// and the last walk is missing, of another directory or over 10 s old.
    fn walk_fetch(&mut self) -> Vec<Effect> {
        if !self.popup_open()
            || !matches!(
                popup::completion_at(self.input.text(), self.input.cursor),
                Some(Completion::Path { .. })
            )
        {
            return Vec::new();
        }
        let root = self.mention_root();
        let fresh = self.walk.as_ref().is_some_and(|w| {
            w.root == root && self.now.saturating_duration_since(w.at) < WALK_MAX_AGE
        });
        if fresh || self.walk_asked.as_ref() == Some(&root) {
            return Vec::new();
        }
        self.walk_asked = Some(root.clone());
        vec![Effect::Walk { root }]
    }

    /// Whether a popup may open now, whatever it completes.
    fn popup_open(&self) -> bool {
        self.mode == Mode::Normal
            && self.search.is_none()
            && !self.disconnected
            && self.ui.focus().is_none()
            && self.ui.top_overlay(self.active.as_deref()).is_none()
            && self.popup_dismissed.as_deref() != Some(self.input.text())
    }

    /// The popup's rows for command names: `/help`, then the listed commands.
    fn command_entries(&self) -> Vec<Entry> {
        let tag = |plugin: &str| {
            if plugin == BUILTIN_PLUGIN {
                BUILTIN_TAG.to_owned()
            } else {
                plugin.to_owned()
            }
        };
        let mut entries: Vec<Entry> = TUI_COMMANDS
            .iter()
            .map(|(name, detail)| Entry {
                label: format!("/{name}"),
                detail: (*detail).into(),
                tag: BUILTIN_TAG.into(),
                current: false,
                disabled: None,
                danger: false,
                lead: Vec::new(),
                tag_tone: None,
            })
            .collect();
        entries.extend(self.commands.iter().map(|c| Entry {
            label: format!("/{}", c.name),
            detail: c.description.clone(),
            tag: tag(&c.plugin),
            current: false,
            disabled: None,
            danger: false,
            lead: Vec::new(),
            tag_tone: None,
        }));
        entries
    }

    /// Whether the view has room for the popup card above the rule.
    fn popup_fits(&self) -> bool {
        let layout = self.layout_in(Rect::new(0, 0, self.size.0, self.size.1));
        layout.rule.y.saturating_sub(layout.transcript.y) > 4 && layout.transcript.width > 2
    }

    /// The input a fetch for the values of argument `index` of `/command`
    /// asks at: the words before it.
    fn popup_asked(&self, command: &str, index: usize) -> String {
        let text = &self.input.text()[..self.input.cursor];
        let args = text
            .strip_prefix('/')
            .and_then(|rest| rest.split_once(char::is_whitespace))
            .map_or("", |(_, args)| args);
        let done: Vec<&str> = args.split_whitespace().take(index).collect();
        let before = if done.is_empty() {
            String::new()
        } else {
            format!("{} ", done.join(" "))
        };
        format!("/{command} {before}")
    }

    /// Asks the server for the values of an enum argument the command list
    /// did not carry (the models and modes of the session's agent), once.
    fn popup_fetch(&mut self) -> Vec<Effect> {
        let Some(PopupModel {
            completion: Completion::Arg { command, index, .. },
            ..
        }) = self.popup()
        else {
            // Not completing an argument any more: nothing is awaited.
            self.arg_asked = None;
            return Vec::new();
        };
        let Some(session_id) = self.active.clone() else {
            return Vec::new();
        };
        let info = self.commands.iter().find(|c| c.name == command);
        let missing = info
            .and_then(|c| c.args.get(index))
            .is_some_and(|a| a.kind == ArgKind::Enum && a.values.is_empty());
        // A plugin's free-text argument may have a `complete` function: its
        // items are asked for as the word grows (`input_hooks`).
        let rich = self.has_capability(capability::INPUT_HOOKS)
            && info.is_some_and(|c| {
                c.plugin != BUILTIN_PLUGIN
                    && c.args
                        .get(index)
                        .or_else(|| c.args.last().filter(|a| a.kind == ArgKind::Rest))
                        .is_some_and(|a| matches!(a.kind, ArgKind::String | ArgKind::Rest))
            });
        if !(missing || rich) || !self.has_capability(capability::COMPLETION) {
            return Vec::new();
        }
        let asked = if rich {
            self.input.text()[..self.input.cursor].to_owned()
        } else {
            self.popup_asked(&command, index)
        };
        if self
            .arg_values
            .as_ref()
            .is_some_and(|(s, at, _)| *s == session_id && *at == asked)
            || self
                .arg_asked
                .as_ref()
                .is_some_and(|(s, at)| *s == session_id && *at == asked)
        {
            return Vec::new();
        }
        let args = asked
            .strip_prefix(&format!("/{command} "))
            .unwrap_or_default()
            .to_owned();
        self.arg_asked = Some((session_id.clone(), asked));
        vec![Effect::Complete {
            session_id,
            name: command,
            args,
        }]
    }

    /// Tab: completes the `/prefix` in the input to a command name, and
    /// refreshes the list.
    fn complete(&mut self) -> Vec<Effect> {
        if !self.has_capability(capability::COMMANDS) {
            return Vec::new();
        }
        let text = self.input.text();
        let Some(prefix) = text.strip_prefix('/') else {
            return Vec::new();
        };
        if prefix.starts_with('/') {
            return Vec::new();
        }
        if let Some((name, args)) = prefix.split_once(char::is_whitespace) {
            return self.complete_args(name.to_owned(), args.to_owned());
        }
        let names: Vec<&str> = TUI_COMMANDS
            .iter()
            .map(|(name, _)| *name)
            .chain(self.commands.iter().map(|c| c.name.as_str()))
            .filter(|name| name.starts_with(prefix))
            .collect();
        let refresh = vec![Effect::ListCommands];
        match names.as_slice() {
            [] => {}
            [only] => {
                let completed = format!("/{only} ");
                self.input.set_text(completed);
            }
            [first, rest @ ..] => {
                let mut common = first.chars().count();
                for name in rest {
                    common = common.min(
                        first
                            .chars()
                            .zip(name.chars())
                            .take_while(|(a, b)| a == b)
                            .count(),
                    );
                }
                let common: String = first.chars().take(common).collect();
                let listing = names
                    .iter()
                    .map(|name| format!("/{name}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                self.input.set_text(format!("/{common}"));
                let until = self.now + FAILURE_SHOWN_FOR;
                self.set_status(&listing, Some(until));
            }
        }
        refresh
    }

    /// Tab after `/name `: asks the server to complete the last word.
    fn complete_args(&self, name: String, args: String) -> Vec<Effect> {
        let known = self.commands.iter().any(|c| c.name == name);
        match &self.active {
            Some(session_id) if known && self.has_capability(capability::COMPLETION) => {
                vec![Effect::Complete {
                    session_id: session_id.clone(),
                    name,
                    args,
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Applies completion candidates to the last word of `asked`, if the input
    /// is still that.
    fn completions(&mut self, asked: &str, candidates: &[String]) {
        if self.input.text() != asked {
            return;
        }
        let base = asked.trim_end_matches(|c: char| !c.is_whitespace());
        match candidates {
            [] => {}
            [only] => {
                let space = if only.ends_with('/') { "" } else { " " };
                self.input.set_text(format!("{base}{only}{space}"));
            }
            [first, rest @ ..] => {
                let mut common = first.chars().count();
                for candidate in rest {
                    common = common.min(
                        first
                            .chars()
                            .zip(candidate.chars())
                            .take_while(|(a, b)| a == b)
                            .count(),
                    );
                }
                let common: String = first.chars().take(common).collect();
                self.input.set_text(format!("{base}{common}"));
                let mut listing = candidates
                    .iter()
                    .take(MAX_LISTED_CANDIDATES)
                    .map(|c| transcript::sanitize(c).replace('\n', " "))
                    .collect::<Vec<_>>()
                    .join(" ");
                if candidates.len() > MAX_LISTED_CANDIDATES {
                    listing.push_str(&format!(" {}", self.glyphs().ellipsis));
                }
                let until = self.now + FAILURE_SHOWN_FOR;
                self.set_status(&listing, Some(until));
            }
        }
    }

    /// A key a plugin may have bound: runs its command in the active session.
    /// The keymap's keys never get here: the user's bindings come first.
    fn bound(&mut self, name: &str) -> Vec<Effect> {
        if self.keymap.get(name).is_some() {
            return Vec::new();
        }
        let Some(binding) = self.keys.iter().find(|b| b.key == name).cloned() else {
            return Vec::new();
        };
        // The server refuses these bindings: a plugin's arguments to `/permissions`
        // could pick a mode plugins may not. Ignored here too.
        if BUILTIN_COMMANDS.contains(&binding.command.as_str()) {
            return Vec::new();
        }
        let Some(session_id) = self.active.clone() else {
            let until = self.now + FAILURE_SHOWN_FOR;
            self.set_status(NO_SESSION_FOR_COMMAND, Some(until));
            return Vec::new();
        };
        vec![Effect::RunCommand {
            session_id,
            name: binding.command,
            args: binding.args,
        }]
    }

    /// The plugin approval keys: `a`, `d` and Esc, while the bar shows and
    /// the input is empty (so that typing is never taken for an answer).
    /// None when the key is not one of them. While a turn runs, Esc is the
    /// interrupt, not "later".
    fn plugin_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        if self.mode != Mode::Normal || !self.input.is_empty() || self.plugin_prompt().is_none() {
            return None;
        }
        let approved = match (key.code, keys::typed_char(key)) {
            (KeyCode::Esc, _) if self.running_session().is_some() => return None,
            (KeyCode::Esc, _) if key.modifiers.is_empty() => None,
            (_, Some('a')) => Some(true),
            (_, Some('d')) => Some(false),
            _ => return None,
        };
        if approved.is_some() && self.plugin_guarded() {
            // Typed ahead of the bar, most likely for the input: the letter
            // goes into it, nothing is answered, and the guard restarts.
            if let Some(c) = keys::typed_char(key) {
                self.input.insert_char(c);
                if let Some((_, at)) = &mut self.plugin_shown {
                    *at = self.now;
                }
            }
            return Some(Vec::new());
        }
        let name = self.plugin_prompt()?.name.to_owned();
        let Some(index) = self.plugin_prompts.iter().position(|p| p.name == name) else {
            return Some(Vec::new());
        };
        let info = self.plugin_prompts.remove(index);
        let Some(approved) = approved else {
            // Later: back when the server asks about it again.
            self.plugin_later.insert(info.name.clone());
            self.plugin_prompts.insert(index, info);
            return Some(Vec::new());
        };
        Some(vec![Effect::ApprovePlugin {
            name: info.name,
            permissions: info.permissions.unwrap_or_default(),
            approved,
        }])
    }

    /// Sends `text` to the active session, or starts one with it.
    fn send_text(&mut self, text: String) -> Vec<Effect> {
        match self.active.clone() {
            Some(session_id) => {
                if let Some(session) = self.active_entry_mut() {
                    session.scroll = 0;
                    session.follow = true;
                    if session.info.state == SessionState::Running {
                        session.queued.push(text.clone());
                    }
                }
                let mentions = self.take_mentions(&text);
                vec![Effect::Send {
                    session_id,
                    text,
                    mentions,
                }]
            }
            None => {
                // A new session: nothing was asked of its providers.
                self.accepted_mentions.clear();
                self.create(Some(text))
            }
        }
    }

    fn create(&mut self, text: Option<String>) -> Vec<Effect> {
        self.awaiting_create = true;
        let starting = self.starting_message();
        self.set_status(&starting, None);
        vec![Effect::Create { text }]
    }

    /// A `Create` succeeded: switches to the new session. A session no list
    /// has shown yet gets a placeholder entry (so its events are kept) and
    /// the list is fetched again.
    fn created(&mut self, id: String) -> Vec<Effect> {
        self.awaiting_create = false;
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.text == self.starting_message())
        {
            self.status = None;
        }
        let listed = self.sessions.iter().any(|s| s.info.id == id);
        if !listed {
            self.sessions.push(Session::new(
                SessionInfo {
                    id: id.clone(),
                    backend: String::new(),
                    cwd: self.cwd.clone(),
                    state: SessionState::Starting,
                    created_at_ms: 0,
                    last_seq: 0,
                    queued: 0,
                    pending_approvals: 0,
                    model: None,
                    mode: None,
                    labels: Default::default(),
                    suspended: false,
                    resumable: false,
                    creator: Default::default(),
                    mode_origin: Default::default(),
                },
                self.tools,
            ));
            self.unlisted = Some(id.clone());
        }
        let mut effects = self.switch_to(&id);
        if !listed {
            effects.push(Effect::RefreshSessions);
        }
        effects
    }

    /// Takes a fresh session list: keeps what is known about sessions still
    /// listed, drops the rest, and on the first list picks the session to
    /// attach to. A list never switches to a new session by itself: a
    /// created session arrives as `Action::Created`.
    fn sessions_listed(&mut self, list: Vec<SessionInfo>) -> Vec<Effect> {
        let mut known: Vec<Session> = std::mem::take(&mut self.sessions);
        self.sessions = list
            .into_iter()
            .map(
                |info| match known.iter().position(|s| s.info.id == info.id) {
                    Some(index) => {
                        let mut session = known.swap_remove(index);
                        // The list does not carry what the event stream already
                        // told us about the model.
                        let model = info.model.clone().or(session.info.model.take());
                        session.info = info;
                        session.info.model = model;
                        session
                    }
                    None => Session::new(info, self.tools),
                },
            )
            .collect();
        // A created session missing from a list fetched before it existed
        // stays, at the end, until a list shows it.
        if let Some(id) = self.unlisted.take()
            && !self.sessions.iter().any(|s| s.info.id == id)
            && let Some(index) = known.iter().position(|s| s.info.id == id)
        {
            self.sessions.push(known.swap_remove(index));
            self.unlisted = Some(id);
        }
        if let Some(active) = &self.active
            && !self.sessions.iter().any(|s| &s.info.id == active)
        {
            self.active = None;
        }
        if let Some(closing) = &self.confirm_close
            && !self.sessions.iter().any(|s| &s.info.id == closing)
        {
            self.cancel_close();
        }
        let mut mode = std::mem::replace(&mut self.mode, Mode::Normal);
        self.clamp_switcher(&mut mode);
        self.mode = mode;

        if self.picked {
            return Vec::new();
        }
        self.picked = true;
        // Enter (or Ctrl+N) before the first list: the created session will
        // be the one, not an older one from this list.
        if self.active.is_some() || self.awaiting_create {
            return Vec::new();
        }
        match self.initial_session() {
            Some(id) => self.switch_to(&id),
            None => Vec::new(),
        }
    }

    /// The `--session` id if listed, else the most recent live session for
    /// this working directory.
    fn initial_session(&mut self) -> Option<String> {
        if let Some(preferred) = self.preferred.take() {
            if self.sessions.iter().any(|s| s.info.id == preferred) {
                return Some(preferred);
            }
            let until = self.now + FAILURE_SHOWN_FOR;
            self.set_status(&format!("no session {preferred}"), Some(until));
        }
        self.sessions
            .iter()
            .filter(|s| s.info.cwd == self.cwd && s.info.state != SessionState::Exited)
            .max_by_key(|s| s.info.created_at_ms)
            .map(|s| s.info.id.clone())
    }

    /// Makes `id` the active session: unsubscribes from the old one (when the
    /// server can) and subscribes to the new one after the last event seen.
    fn switch_to(&mut self, id: &str) -> Vec<Effect> {
        if self.active.as_deref() == Some(id) {
            return Vec::new();
        }
        let mut effects = Vec::new();
        // The cursor is an index into the transcript being left.
        if matches!(self.mode, Mode::Browse { .. }) {
            self.mode = Mode::Normal;
        }
        if let Some(old) = self.active.take()
            && self.has_capability(capability::UNSUBSCRIBE)
        {
            effects.push(Effect::Unsubscribe { session_id: old });
        }
        let from_seq = self
            .sessions
            .iter()
            .find(|s| s.info.id == id)
            .map_or(0, |s| s.transcript.last_seq());
        effects.push(Effect::Subscribe {
            session_id: id.to_owned(),
            from_seq,
        });
        effects.extend(self.wake(id));
        self.active = Some(id.to_owned());
        self.show_full_input = false;
        self.cancel_close();
        effects
    }

    /// Opening a suspended session brings its backend back now, so the
    /// first message does not wait for it (when the server can).
    fn wake(&mut self, id: &str) -> Option<Effect> {
        let resume = self.has_capability(capability::RESUME);
        let session = self.sessions.iter_mut().find(|s| s.info.id == id)?;
        if !resume
            || !session.info.suspended
            || session.resuming
            || session.info.state == SessionState::Exited
        {
            return None;
        }
        session.resuming = true;
        Some(Effect::Resume {
            session_id: id.to_owned(),
        })
    }

    /// After a reconnection: the list again, the active session from its
    /// last event (and woken if the server suspended it), and what the
    /// first list fetched.
    fn reconnected(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::RefreshSessions];
        if let Some(id) = self.active.clone() {
            let from_seq = self
                .sessions
                .iter()
                .find(|s| s.info.id == id)
                .map_or(0, |s| s.transcript.last_seq());
            effects.push(Effect::Subscribe {
                session_id: id.clone(),
                from_seq,
            });
        }
        if self.has_capability(capability::UI) {
            effects.push(Effect::AttachUi);
        }
        if self.has_capability(capability::COMMANDS) {
            effects.push(Effect::ListCommands);
        }
        effects
    }

    /// Applies an event to its session's transcript and bookkeeping.
    /// A live change of a session's transcript: a scrolled-up view keeps
    /// showing the same lines, as for a recorded event (see [`App::event`]).
    fn live_change(&mut self, session_id: &str, change: impl FnOnce(&mut Transcript)) {
        let width = self.transcript_columns();
        let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id) else {
            return;
        };
        let before = (!session.follow).then(|| session.transcript.scroll_rows(width));
        let dropped = session.transcript.dropped();
        change(&mut session.transcript);
        if let Some(before) = before
            && session.transcript.dropped() == dropped
        {
            let after = session.transcript.scroll_rows(width);
            session.scroll = session.scroll.saturating_add(after).saturating_sub(before);
        }
    }

    fn event(&mut self, session_id: &str, seq: u64, event: &AgentEvent) {
        let width = self.transcript_columns();
        let height = usize::from(self.transcript_height());
        let roles = matches!(event, AgentEvent::Tunnel { .. }).then(|| self.roles());
        let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == session_id) else {
            return;
        };
        if let Some(roles) = roles {
            session.transcript.set_roles(roles);
        }
        // A scrolled-up view keeps showing the same lines: it moves up by
        // as many lines as the event adds.
        // Only items that changed are wrapped again (see
        // `Transcript::line_count`).
        let before = (!session.follow).then(|| session.transcript.scroll_rows(width));
        let dropped = session.transcript.dropped();
        // What the session listing already counted is a replay: it has no
        // duration to time.
        let applied = if seq > session.replay_until {
            session.transcript.apply_live(seq, event, self.now)
        } else {
            session.transcript.apply(seq, event)
        };
        if !applied {
            return;
        }
        if let AgentEvent::UserMessage { text, .. } = event
            && let Some(at) = session.queued.iter().position(|q| q.trim() == text.trim())
        {
            // Entries before it never echoed: they are not waiting any more.
            session.queued.drain(..=at);
        }
        let moved = session.transcript.dropped() - dropped;
        if moved > 0
            && self.active.as_deref() == Some(session_id)
            && let Mode::Browse { item } = &mut self.mode
        {
            // The oldest items went and a notice took the top when there
            // was none: the cursor moves with its item, or leaves if the
            // item is gone.
            let first = usize::from(dropped > 0);
            match transcript::shift_target(*item, first, moved, usize::from(dropped == 0)) {
                Some(target) => *item = target,
                None => self.mode = Mode::Normal,
            }
        }
        if let Some(before) = before {
            let after = session.transcript.scroll_rows(width);
            if session.transcript.dropped() == dropped {
                session.scroll = session.scroll.saturating_add(after).saturating_sub(before);
            } else {
                // The transcript was full and dropped its oldest items. The
                // offset counts from the bottom, so lines gone from the top
                // leave it as it is, unless the view was showing them: then
                // it shows the new top. (The lines this one event added are
                // not accounted for.)
                session.scroll = session.scroll.min(after.saturating_sub(height));
                session.follow = session.scroll == 0;
            }
        }
        match event {
            AgentEvent::SessionStarted {
                model: Some(model), ..
            } => session.info.model = Some(model.clone()),
            // The backend's own word on its mode: the status follows it at
            // once, before the list says so.
            AgentEvent::ModeChanged { mode } => session.info.mode = Some(mode.clone()),
            AgentEvent::SessionSuspended { .. } => session.info.suspended = true,
            AgentEvent::SessionResumed { .. } => {
                session.info.suspended = false;
                session.resuming = false;
            }
            // The cost is not shown anywhere in the TUI.
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                ..
            } => {
                session.input_tokens = session.input_tokens.saturating_add(*input_tokens);
                session.output_tokens = session.output_tokens.saturating_add(*output_tokens);
            }
            AgentEvent::ApprovalRequested {
                id,
                tool,
                kind,
                input,
            } => {
                let questions = (tool == question::QUESTION_TOOL)
                    .then(|| question::parse(input))
                    .flatten();
                session.approvals.push(PendingApproval {
                    id: id.clone(),
                    tool: transcript::sanitize(tool),
                    kind: *kind,
                    input: input.clone(),
                    questions,
                });
            }
            AgentEvent::ApprovalResolved { id, .. } => {
                session.approvals.retain(|a| &a.id != id);
                self.answered.remove(&(session_id.to_owned(), id.clone()));
            }
            AgentEvent::TurnCompleted { .. } => session.interrupting = false,
            AgentEvent::SessionExited { .. } => {
                session.info.state = SessionState::Exited;
                session.interrupting = false;
                for approval in session.approvals.drain(..) {
                    self.answered.remove(&(session_id.to_owned(), approval.id));
                }
            }
            _ => {}
        }
    }

    /// A session's new state; the list is fetched again so the queue length
    /// shown stays current.
    fn state(&mut self, session_id: &str, state: SessionState) -> Vec<Effect> {
        match self.sessions.iter_mut().find(|s| s.info.id == session_id) {
            Some(session) if session.info.state != state => {
                session.info.state = state;
                if state != SessionState::Running {
                    session.interrupting = false;
                }
                if state == SessionState::Exited
                    || (state == SessionState::Idle && session.info.queued == 0)
                {
                    session.queued.clear();
                }
                vec![Effect::RefreshSessions]
            }
            _ => Vec::new(),
        }
    }

    /// Puts the mode in step with the active session's pending approval:
    /// Normal and Approval follow it, and a new approval ends the
    /// screensaver. The switcher and help are left alone.
    fn settle_mode(&mut self) {
        let pending = self.active_pending().map(|a| {
            let questions = if self.asks_inline(a) {
                a.questions.clone()
            } else {
                None
            };
            (a.id.clone(), questions)
        });
        let session_id = self.active.clone().unwrap_or_default();
        let before = self.mode.clone();
        let asking = |approval_id: &str, questions| {
            Mode::Question(Box::new(QuestionFlow::new(
                &session_id,
                approval_id,
                questions,
            )))
        };
        match (&self.mode, pending) {
            // Already asking these: what was picked so far stays.
            (Mode::Question(flow), Some((approval_id, Some(_))))
                if flow.approval_id == approval_id && flow.session_id == session_id => {}
            (
                Mode::Normal | Mode::Approval { .. } | Mode::Browse { .. } | Mode::Question(_),
                Some((approval_id, Some(questions))),
            ) => {
                self.mode = asking(&approval_id, questions);
            }
            (Mode::Screensaver, Some((approval_id, Some(questions)))) => {
                self.last_activity = self.now;
                self.mode = asking(&approval_id, questions);
            }
            (
                Mode::Normal | Mode::Approval { .. } | Mode::Browse { .. } | Mode::Question(_),
                Some((approval_id, None)),
            ) => {
                self.mode = Mode::Approval { approval_id };
            }
            (Mode::Screensaver, Some((approval_id, None))) => {
                self.last_activity = self.now;
                self.mode = Mode::Approval { approval_id };
            }
            (Mode::Approval { .. } | Mode::Question(_), None) => self.mode = Mode::Normal,
            _ => {}
        }
        if self.mode != before && matches!(self.mode, Mode::Approval { .. }) {
            // A different approval: its keys wait (`APPROVAL_GUARD`), its
            // input starts folded, and a pending Ctrl+W question gives way
            // to it.
            self.approval_shown = self.now;
            self.show_full_input = false;
            self.cancel_close();
        }
    }

    /// Drops a pending Ctrl+W question, and its status line if still shown.
    fn cancel_close(&mut self) {
        if let Some(id) = self.confirm_close.take()
            && self
                .status
                .as_ref()
                .is_some_and(|s| s.text == close_question(&id))
        {
            self.status = None;
        }
    }

    /// Shows `text` in the status line until `until` (or until replaced).
    /// Nothing replaces the disconnection notice.
    fn set_status(&mut self, text: &str, until: Option<Instant>) {
        if self.disconnected {
            return;
        }
        self.status = Some(Status {
            text: self.glyphs().text(text),
            until,
        });
    }

    fn active_entry_mut(&mut self) -> Option<&mut Session> {
        let id = self.active.as_deref()?;
        self.sessions.iter_mut().find(|s| s.info.id == id)
    }

    // ----- read-only accessors for the view -----

    /// The sessions the switcher lists: indices into `sessions()`, the ones
    /// whose id, backend, model or directory match `filter` (all of them
    /// without one), best match first.
    pub fn switcher_ranked(&self, filter: Option<&str>) -> Vec<usize> {
        let query = filter.unwrap_or("").trim();
        if query.is_empty() {
            return (0..self.sessions.len()).collect();
        }
        let entries: Vec<Entry> = self
            .sessions
            .iter()
            .map(|s| Entry {
                label: format!(
                    "{} {} {} {}",
                    s.info.id,
                    s.info.backend,
                    s.info.model.as_deref().unwrap_or(""),
                    s.info.cwd.display()
                ),
                detail: String::new(),
                tag: String::new(),
                current: false,
                disabled: None,
                danger: false,
                lead: Vec::new(),
                tag_tone: None,
            })
            .collect();
        popup::rank(&entries, query)
            .into_iter()
            .map(|(i, _)| i)
            .collect()
    }

    fn switcher_session(&self, selected: usize, filter: Option<&str>) -> Option<&Session> {
        let index = *self.switcher_ranked(filter).get(selected)?;
        self.sessions.get(index)
    }

    /// Keeps a switcher selection inside what the filter leaves.
    fn clamp_switcher(&self, mode: &mut Mode) {
        if let Mode::Switcher { selected, filter } = mode {
            let last = self
                .switcher_ranked(filter.as_deref())
                .len()
                .saturating_sub(1);
            *selected = (*selected).min(last);
        }
    }

    /// What the preview pane of the switcher shows of a session: its
    /// transcript (empty until this client has loaded it) and token total.
    /// Never its cost.
    pub fn session_preview(&self, id: &str) -> Option<(&[Item], u64)> {
        let s = self.sessions.iter().find(|s| s.info.id == id)?;
        Some((
            s.transcript.items(),
            s.input_tokens.saturating_add(s.output_tokens),
        ))
    }

    /// The current mode.
    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    /// All sessions, in the server's order.
    pub fn sessions(&self) -> Vec<&SessionInfo> {
        self.sessions.iter().map(|s| &s.info).collect()
    }

    /// Index of the active session in `sessions()`.
    pub fn active_index(&self) -> Option<usize> {
        let id = self.active.as_deref()?;
        self.sessions.iter().position(|s| s.info.id == id)
    }

    /// The active session's info.
    pub fn active_session(&self) -> Option<&SessionInfo> {
        self.active_entry().map(|s| &s.info)
    }

    /// The model's clock: the time of the last tick.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// What the session on screen is doing.
    pub fn phase(&self) -> Phase {
        if self.reconnecting {
            return Phase::Reconnecting;
        }
        let Some(session) = self.active_entry() else {
            return Phase::Idle;
        };
        let state = session.info.state;
        if state == SessionState::Exited {
            return Phase::Idle;
        }
        if self.active_pending().is_some() {
            return Phase::Waiting;
        }
        if session.interrupting && state == SessionState::Running {
            return Phase::Stopping;
        }
        if state == SessionState::Starting {
            return Phase::Starting;
        }
        if session.resuming {
            return Phase::Resuming;
        }
        if state != SessionState::Running {
            return Phase::Idle;
        }
        if let Some(Item::Tool {
            name,
            kind,
            subject,
            input,
            started,
            ..
        }) = session.transcript.running_tool()
        {
            if *kind == ToolKind::Tunnel && name.ends_with("h7_ask") {
                let to = input.get("to").and_then(Value::as_str).unwrap_or("?");
                return Phase::Asking {
                    peer: self.peer_name(to),
                    secs: started.map(|at| self.now.saturating_duration_since(at).as_secs()),
                };
            }
            return Phase::Tool {
                verb: super::tools::verb_ing(*kind, name),
                subject: {
                    let text: String = subject.iter().map(|seg| seg.text.as_str()).collect();
                    if *kind == ToolKind::Edit {
                        super::tools::spell_move(&text, self.glyphs())
                    } else {
                        text
                    }
                },
            };
        }
        if session.transcript.writing() {
            return Phase::Writing;
        }
        Phase::Thinking
    }

    /// Session id -> role label of every session that has one.
    fn roles(&self) -> HashMap<String, String> {
        self.sessions
            .iter()
            .filter_map(|s| Some((s.info.id.clone(), s.info.labels.get(ROLE_LABEL)?.clone())))
            .collect()
    }

    /// How a tunnel target an agent named (`@role`, a session id or a
    /// prefix of one, `session:<id>`, `plugin:x`) reads: `reviewer·3f2a`.
    pub fn peer_name(&self, to: &str) -> String {
        // `@role`: the one session with that role, if there is exactly one.
        if let Some(role) = to.strip_prefix('@') {
            let mut with_role = self
                .sessions
                .iter()
                .filter(|s| s.info.labels.get(ROLE_LABEL).is_some_and(|r| r == role));
            if let (Some(session), None) = (with_role.next(), with_role.next()) {
                return transcript::peer_label(
                    &format!("session:{}", session.info.id),
                    &self.roles(),
                );
            }
        }
        let id = to.strip_prefix("session:").unwrap_or(to);
        let known = (!to.starts_with('@') && !to.contains(':') || to.starts_with("session:"))
            .then(|| {
                self.sessions
                    .iter()
                    .find(|s| !id.is_empty() && s.info.id.starts_with(id))
            })
            .flatten();
        match known {
            Some(session) => {
                transcript::peer_label(&format!("session:{}", session.info.id), &self.roles())
            }
            None => transcript::sanitize(to),
        }
    }

    /// Whether the session on screen is doing anything.
    pub fn is_working(&self) -> bool {
        self.phase() != Phase::Idle
    }

    /// How long the turn on screen has run, if this client saw it begin.
    pub fn turn_elapsed(&self) -> Option<Duration> {
        let started = self.active_entry()?.transcript.turn_started()?;
        Some(self.now.saturating_duration_since(started))
    }

    /// Frame of the spinner: one per 100 ms of the model's clock, and still
    /// under reduced motion.
    pub fn spin_frame(&self) -> u64 {
        if self.caps.reduced_motion {
            return 0;
        }
        let millis = self.now.saturating_duration_since(self.born).as_millis();
        u64::try_from(millis / 100).unwrap_or(0)
    }

    /// Whether anything on screen moves between frames: a spinner turns while
    /// the session works, unless motion is reduced, or it only waits for the
    /// user and no running tool row spins.
    pub fn animating(&self) -> bool {
        if self.caps.reduced_motion {
            return false;
        }
        if matches!(self.mode, Mode::Switcher { .. })
            && self
                .sessions
                .iter()
                .any(|s| s.info.state == SessionState::Running && s.info.pending_approvals == 0)
        {
            return true;
        }
        match self.phase() {
            Phase::Idle => false,
            Phase::Waiting => self
                .active_entry()
                .is_some_and(|s| s.transcript.running_tool().is_some()),
            _ => true,
        }
    }

    /// What a tick changes on screen while something works: the spinner
    /// frame, or when nothing animates the elapsed seconds.
    pub fn working_step(&self) -> u64 {
        if self.animating() {
            self.spin_frame()
        } else if self.is_working() {
            self.turn_elapsed().map_or(0, |d| d.as_secs())
        } else {
            0
        }
    }

    /// Whether event `seq` of a session arrived live, not in a replay.
    pub fn is_live(&self, session_id: &str, seq: u64) -> bool {
        self.sessions
            .iter()
            .find(|s| s.info.id == session_id)
            .is_some_and(|s| seq > s.replay_until)
    }

    /// Whether the terminal asked for less motion.
    pub fn reduced_motion(&self) -> bool {
        self.caps.reduced_motion
    }

    /// Terminal capabilities.
    pub fn caps(&self) -> Caps {
        self.caps
    }

    /// What the screensaver's caption counts: the sessions that have not
    /// exited, those waiting for an approval, and the others whose agent is
    /// starting or at work.
    pub fn saver_census(&self) -> Census {
        let mut census = Census::default();
        for s in self
            .sessions
            .iter()
            .filter(|s| s.info.state != SessionState::Exited)
        {
            census.sessions += 1;
            let waiting = s.info.pending_approvals > 0
                || s.approvals
                    .iter()
                    .any(|a| !self.is_answered(&s.info.id, &a.id));
            if waiting {
                census.waiting += 1;
            } else if matches!(s.info.state, SessionState::Running | SessionState::Starting) {
                census.running += 1;
            }
        }
        census
    }

    /// The active session's transcript items (empty without one).
    pub fn transcript(&self) -> &[Item] {
        self.active_entry().map_or(&[], |s| s.transcript.items())
    }

    /// What the active transcript shows open, and the browse cursor.
    pub fn expansion(&self) -> Expansion<'_> {
        let selected = match self.mode {
            Mode::Browse { item } => Some(item),
            _ => None,
        };
        match self.active_entry() {
            Some(session) => session.transcript.expansion(selected),
            None => Expansion::none(),
        }
    }

    /// Wrapped lines the transcript is scrolled up from the bottom.
    pub fn scroll_offset(&self) -> usize {
        self.active_entry().map_or(0, |s| s.scroll)
    }

    /// Whether the transcript follows new lines (not scrolled up).
    pub fn following(&self) -> bool {
        self.active_entry().is_none_or(|s| s.follow)
    }

    /// The input's lines (at least one). For the tests: the view draws
    /// `input_rows`, which are wrapped.
    #[cfg(test)]
    pub fn input_lines(&self) -> Vec<&str> {
        self.input.lines()
    }

    /// Rows the queued-message preview takes above the status rule: two
    /// messages and a `+N more` row at most.
    pub fn queued_rows(&self) -> u16 {
        let n = self.active_entry().map_or(0, |s| s.queued.len());
        let shown = n.min(2) + usize::from(n > 2);
        u16::try_from(shown).unwrap_or(3)
    }

    /// The messages queued behind the running turn of the active session.
    pub fn queued(&self) -> &[String] {
        self.active_entry().map_or(&[], |s| s.queued.as_slice())
    }

    /// The history search in progress: (query, whether it found an entry).
    pub fn history_search(&self) -> Option<(&str, bool)> {
        self.search
            .as_ref()
            .map(|s| (s.query.as_str(), s.hit.is_some()))
    }

    /// What a key does while the history search is on, or `None` to let it
    /// end the search and act as usual.
    fn search_command(&mut self, command: &Command) -> Option<Vec<Effect>> {
        let search = self.search.as_mut()?;
        match command {
            Command::Insert(c) => {
                search.query.push(*c);
                let from = self.input.history.len();
                self.search_from(from);
            }
            Command::Backspace => {
                search.query.pop();
                let from = self.input.history.len();
                self.search_from(from);
            }
            Command::HistorySearch => {
                let from = search.hit.unwrap_or(self.input.history.len());
                self.search_from(from);
            }
            Command::Escape => {
                if let Some(search) = self.search.take() {
                    self.input.set_text(search.draft);
                }
            }
            Command::Submit => self.search = None,
            _ => {
                self.search = None;
                return None;
            }
        }
        Some(Vec::new())
    }

    /// Shows the newest history entry before index `from` that holds the
    /// query, or the draft when the query is empty or nothing holds it.
    fn search_from(&mut self, from: usize) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let needle = search.query.to_lowercase();
        let found = if needle.is_empty() {
            None
        } else {
            self.input.history[..from.min(self.input.history.len())]
                .iter()
                .rposition(|entry| entry.to_lowercase().contains(&needle))
        };
        match found {
            Some(index) => {
                search.hit = Some(index);
                let entry = self.input.history[index].clone();
                self.input.set_text(entry);
            }
            None if needle.is_empty() => {
                search.hit = None;
                let draft = search.draft.clone();
                self.input.set_text(draft);
            }
            // Nothing older: the entry shown stays.
            None => {}
        }
    }

    /// The input's whole text (the view draws `input_rows`).
    pub fn input_text(&self) -> &str {
        self.input.text()
    }

    /// The input cursor: (line, column in display cells). For the tests: the
    /// view takes the cursor of the wrapped input from `input_layout`.
    #[cfg(test)]
    pub fn cursor(&self) -> (usize, usize) {
        self.input.cursor()
    }

    /// The directory this client runs in.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// What the status line shows.
    pub fn status_facts(&self) -> StatusFacts<'_> {
        let session = self.active_entry();
        StatusFacts {
            session_id: session.map(|s| s.info.id.as_str()),
            backend: session.map(|s| s.info.backend.as_str()),
            model: session.and_then(|s| s.info.model.as_deref()),
            mode: session.and_then(|s| s.info.mode.as_deref()),
            state: session.map(|s| s.info.state),
            queued: session.map_or(0, |s| s.info.queued),
            input_tokens: session.map_or(0, |s| s.input_tokens),
            output_tokens: session.map_or(0, |s| s.output_tokens),
            active_index: self.active_index(),
            session_count: self.sessions.len(),
            segments: session.map_or(&[], |s| s.segments.as_slice()),
        }
    }

    /// The commands for completion and help, from the last `command.list`.
    pub fn commands(&self) -> &[CommandInfo] {
        &self.commands
    }

    /// The first unanswered approval of the active session. The approval bar
    /// is one row (`summary`); when `show_full` is set (`v`), the view draws
    /// `full_input` as an overlay above the bar, not inside it.
    pub fn pending_approval(&self) -> Option<ApprovalPrompt<'_>> {
        let approval = self.active_pending().filter(|a| !self.asks_inline(a))?;
        let session = self.active_entry()?;
        Some(ApprovalPrompt {
            id: &approval.id,
            tool: &approval.tool,
            summary: transcript::summarize(&approval.input),
            full_input: serde_json::to_string_pretty(&approval.input)
                .unwrap_or_else(|_| approval.input.to_string()),
            show_full: self.show_full_input,
            kind: approval.kind,
            input: &approval.input,
            subject: card::target(
                approval.kind,
                &approval.tool,
                &approval.input,
                &session.info.cwd,
            ),
            agent: card::agent_name(&session.info.backend),
            index: 1,
            count: session
                .approvals
                .iter()
                .filter(|a| !self.is_answered(&session.info.id, &a.id))
                .count(),
            guard_left: self.approval_guard_left(),
            compact: self.show_full_input && self.details_fit(),
        })
    }

    /// The plugin bar: the first plugin waiting for approval and not put off.
    /// A tool approval of the active session is shown first, so then none.
    pub fn plugin_prompt(&self) -> Option<PluginPrompt<'_>> {
        if self.active_pending().is_some() {
            return None;
        }
        let info = self
            .plugin_prompts
            .iter()
            .find(|p| !self.plugin_later.contains(&p.name))?;
        let asks = info
            .permissions
            .as_ref()
            .map(PermissionSet::describe)
            .unwrap_or_default()
            .join("; ");
        Some(PluginPrompt {
            name: &info.name,
            asks: transcript::sanitize(&asks).replace('\n', " "),
            guard_left: self.plugin_guard_left(),
        })
    }

    /// Rows the card needs at `width`: a tool's or a plugin's approval, else
    /// none. The layout clamps it.
    pub fn card_rows(&self, width: u16) -> u16 {
        if let Some(prompt) = self.pending_approval() {
            card::card_height(&prompt, width, self.glyphs())
        } else if let Some(prompt) = self.plugin_prompt() {
            card::plugin_card_height(&prompt, width, self.glyphs())
        } else {
            0
        }
    }

    /// Whether the transcript keeps `MIN_TRANSCRIPT_ROWS` above a one-row
    /// card: the full input then has a box to be drawn in.
    fn details_fit(&self) -> bool {
        let (columns, rows) = self.size;
        let below = self.bar_rows(Region::Header)
            + self.bar_rows(Region::Statusline)
            + self.input_layout(self.input_cols(columns)).0
            + layout::RULE_ROWS
            + 1;
        rows.saturating_sub(below) >= layout::MIN_TRANSCRIPT_ROWS
    }

    /// How long the pending approval's keys stay locked.
    fn approval_guard_left(&self) -> Duration {
        if matches!(self.mode, Mode::Approval { .. }) {
            APPROVAL_GUARD.saturating_sub(self.now.saturating_duration_since(self.approval_shown))
        } else {
            Duration::ZERO
        }
    }

    /// How long the plugin approval's keys stay locked.
    fn plugin_guard_left(&self) -> Duration {
        self.plugin_shown
            .as_ref()
            .map_or(Duration::ZERO, |(_, at)| {
                APPROVAL_GUARD.saturating_sub(self.now.saturating_duration_since(*at))
            })
    }

    fn is_answered(&self, session: &str, approval: &str) -> bool {
        self.answered
            .iter()
            .any(|(s, id)| s == session && id == approval)
    }

    /// Whether the approval bar row is on screen: a tool's or a plugin's.
    pub fn approval_bar(&self) -> bool {
        self.pending_approval().is_some() || self.plugin_prompt().is_some()
    }

    /// The plugin key bindings, from the last `command.list`.
    pub fn keys(&self) -> &[KeyBinding] {
        &self.keys
    }

    /// The bindable keys and their actions.
    pub fn keymap(&self) -> &keys::Keymap {
        &self.keymap
    }

    /// Takes the keymap of `[keys]` in `config.toml`, at start and when the
    /// file changes.
    pub fn set_keymap(&mut self, keymap: keys::Keymap) {
        self.keymap = keymap;
    }

    /// Shows `text` in the status line for a while, as a failed request
    /// does: a local notice, such as a theme file with a mistake.
    pub fn flash(&mut self, text: &str) {
        let until = self.now + FAILURE_SHOWN_FOR;
        self.set_status(text, Some(until));
    }

    /// The status-line message, if any.
    pub fn status_message(&self) -> Option<&str> {
        self.status.as_ref().map(|s| s.text.as_str())
    }

    /// Whether Ctrl+W is waiting for y/n. For the tests: on screen the
    /// question is the status message.
    #[cfg(test)]
    pub fn confirming_close(&self) -> bool {
        self.confirm_close.is_some()
    }

    /// Whether the server connection has closed.
    pub fn disconnected(&self) -> bool {
        self.disconnected
    }

    /// Terminal (columns, rows) from the last `Resize` (80×24 before one).
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Rows of the input box now, at the last known width (1–8). For the
    /// tests: the view asks `input_layout` at the width it draws.
    #[cfg(test)]
    pub fn input_height(&self) -> u16 {
        self.input_layout(self.input_cols(self.size.0)).0
    }

    /// Rows of the transcript now (see `transcript_height`), counting the
    /// input's wrapped rows at the last known width.
    pub fn transcript_height(&self) -> u16 {
        self.layout_in(Rect::new(0, 0, self.size.0, self.size.1))
            .transcript
            .height
    }

    /// Columns the transcript is wrapped to, with the panels beside it.
    fn transcript_columns(&self) -> u16 {
        self.layout_in(Rect::new(0, 0, self.size.0, self.size.1))
            .transcript
            .width
    }

    /// What plugins show: panels, overlays, focus and toasts.
    pub fn ui(&self) -> &UiState {
        &self.ui
    }

    /// The screen laid out in `area` (the view passes the frame's area; the
    /// model uses its size).
    pub fn layout_in(&self, area: Rect) -> Layout {
        let bottom = Bottom {
            input_rows: self.input_layout(self.input_cols(area.width)).0,
            card_rows: self.card_rows(area.width),
            queued_rows: self.queued_rows(),
            header_rows: self.bar_rows(Region::Header),
            statusline_rows: self.bar_rows(Region::Statusline),
        };
        layout::compute(area, bottom, &self.ui.demand(self.active.as_deref()))
    }

    /// Whether the active session runs in bypass: the input row then always
    /// says so, whatever plugins draw.
    pub fn bypass(&self) -> bool {
        self.active_entry()
            .and_then(|s| s.info.mode.as_deref())
            .is_some_and(modes::is_bypass)
    }

    /// Columns the input text wraps to in a `columns`-wide terminal: after
    /// the prompt, and before the bypass tag while it shows.
    pub fn input_cols(&self, columns: u16) -> u16 {
        let tag = if self.bypass() {
            // The tag, a column before it and the inset after it.
            u16::try_from(modes::BYPASS_TAG.len()).unwrap_or(0) + 2
        } else {
            0
        };
        input_width(columns).saturating_sub(tag).max(1)
    }

    /// A bar region's segments as drawn, every plugin's merged, live values
    /// filled in. Empty: the bar takes no rows.
    /// The theme preview a plugin asked for since the last call (`Some(None)`: end it).
    pub fn take_theme_request(&mut self) -> Option<Option<String>> {
        self.ui.take_theme_request()
    }

    pub fn bar(&self, region: Region) -> Vec<ShownSegment> {
        self.ui
            .bar(region, self.active.as_deref(), |v| self.live_value(v))
    }

    fn bar_rows(&self, region: Region) -> u16 {
        if self.bar(region).is_empty() {
            0
        } else {
            layout::BAR_ROWS
        }
    }

    /// What a live value says now; `None` (or empty) hides its segment.
    pub fn live_value(&self, value: LiveValue) -> Option<String> {
        let session = self.active_entry();
        let info = session.map(|s| &s.info);
        Some(match value {
            LiveValue::SessionId => info?.id.clone(),
            LiveValue::SessionName => {
                let info = info?;
                info.labels
                    .get(ROLE_LABEL)
                    .cloned()
                    .unwrap_or_else(|| info.id.chars().take(8).collect())
            }
            LiveValue::Cwd => info.map_or(&self.cwd, |i| &i.cwd).display().to_string(),
            LiveValue::CwdName => info
                .map_or(&self.cwd, |i| &i.cwd)
                .file_name()?
                .to_string_lossy()
                .into_owned(),
            LiveValue::Model => info?.model.clone()?,
            LiveValue::Mode => modes::label(info?.mode.as_deref().unwrap_or("default")).to_owned(),
            LiveValue::Backend => info?.backend.clone(),
            LiveValue::State => match info?.state {
                SessionState::Starting => "starting",
                SessionState::Idle => "idle",
                SessionState::Running => "running",
                SessionState::Exited => "exited",
            }
            .to_owned(),
            LiveValue::GitBranch => {
                let dir = info.map_or(&self.cwd, |i| &i.cwd);
                self.git_branch_of(dir)?
            }
            LiveValue::Sessions => self.sessions.len().to_string(),
            LiveValue::Running => self
                .sessions
                .iter()
                .filter(|s| s.info.state == SessionState::Running)
                .count()
                .to_string(),
            LiveValue::Queued => match info?.queued {
                0 => return None,
                n => n.to_string(),
            },
            LiveValue::Status => {
                let parts: Vec<&str> = session?
                    .segments
                    .iter()
                    .map(|s| s.text.as_str())
                    .filter(|t| !t.is_empty())
                    .collect();
                parts.join(&format!(" {} ", self.glyphs().sep))
            }
            LiveValue::Hints => {
                let hints: Vec<String> = self
                    .hints()
                    .into_iter()
                    .take(MAX_HINTS)
                    .map(|h| {
                        let key = if h.key == "↑↓" {
                            self.glyphs().updown
                        } else {
                            h.key
                        };
                        format!("{key} {}", h.word)
                    })
                    .collect();
                hints.join(&format!(" {} ", self.glyphs().sep))
            }
            LiveValue::Version => env!("CARGO_PKG_VERSION").to_owned(),
            LiveValue::Unknown => return None,
        })
    }

    /// The git branch of `dir`, read at most every `GIT_BRANCH_FOR`.
    fn git_branch_of(&self, dir: &Path) -> Option<String> {
        let mut cache = self
            .git_branch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fresh = cache.as_ref().is_some_and(|c| {
            c.dir == dir && self.now.saturating_duration_since(c.at) < GIT_BRANCH_FOR
        });
        if !fresh {
            *cache = Some(GitBranch {
                dir: dir.to_owned(),
                at: self.now,
                branch: super::ui::git_branch(dir),
            });
        }
        cache.as_ref().and_then(|c| c.branch.clone())
    }

    /// The status shown while a `Create` is in flight.
    fn starting_message(&self) -> String {
        format!("{STARTING}{}", self.glyphs().ellipsis)
    }

    /// Sets what the terminal can show (glyph set, colour depth, motion).
    /// How the tool trees of sessions from now on fold themselves.
    pub fn set_tools(&mut self, tools: ToolsConfig) {
        self.tools = tools;
    }

    pub fn set_caps(&mut self, caps: Caps) {
        self.caps = caps;
        self.input.ascii = caps.ascii;
    }

    /// The glyphs to draw with.
    pub fn glyphs(&self) -> &'static Glyphs {
        Glyphs::for_caps(self.caps)
    }

    /// Whether one Ctrl+C was pressed and a second within `DOUBLE_CTRL_C`
    /// quits.
    pub fn quit_armed(&self) -> bool {
        self.last_ctrl_c
            .is_some_and(|at| self.now.saturating_duration_since(at) < DOUBLE_CTRL_C)
    }

    /// Whether the input's first word is exactly a command H7 runs.
    pub fn exact_command(&self) -> bool {
        self.has_capability(capability::COMMANDS)
            && command_of(self.input.text(), &self.known_commands()).is_some()
    }

    /// The names H7 runs as commands: its own, then the listed ones.
    fn known_commands(&self) -> Vec<&str> {
        TUI_COMMANDS
            .iter()
            .map(|(name, _)| *name)
            .chain(self.commands.iter().map(|c| c.name.as_str()))
            .collect()
    }

    /// Whether the input is `/word` (the cursor at its end) and no command
    /// matches it: the popup shows `NO_MATCH` and Enter sends the text.
    pub fn no_command_match(&self) -> bool {
        if !self.popup_allowed() || self.input.cursor != self.input.text().len() {
            return false;
        }
        let Some(Completion::Commands { query }) =
            popup::completion_at(self.input.text(), self.input.cursor)
        else {
            return false;
        };
        !query.is_empty() && popup::rank(&self.command_entries(), &query).is_empty()
    }

    /// Key hints for the current state, most important first, for the
    /// `hints` live value (core draws no footer); never more than `MAX_HINTS`.
    /// None while an approval waits: its own keys are on screen.
    pub fn hints(&self) -> Vec<Hint> {
        let hints = match &self.mode {
            Mode::Switcher { .. } => vec![
                hint("↑↓", "choose"),
                hint("/", "filter"),
                hint("esc", "back"),
            ],
            Mode::Pick { .. } => vec![
                hint("↑↓", "choose"),
                hint("enter", "switch"),
                hint("esc", "cancel"),
            ],
            Mode::Question(flow) if flow.typing.is_some() => {
                vec![hint("enter", "send"), hint("esc", "back")]
            }
            Mode::Question(flow) if flow.current().multi => vec![
                hint("space", "tick"),
                hint("enter", "confirm"),
                hint("esc", "dismiss"),
            ],
            Mode::Question(_) => vec![
                hint("↑↓", "choose"),
                hint("enter", "pick"),
                hint("esc", "dismiss"),
            ],
            Mode::Jobs(view) if view.confirm.is_some() => {
                vec![hint("y", "cancel the job"), hint("n", "keep it")]
            }
            Mode::Jobs(view) if view.detail => vec![hint("c", "cancel"), hint("esc", "back")],
            Mode::Jobs(_) => vec![
                hint("↑↓", "choose"),
                hint("enter", "details"),
                hint("c", "cancel"),
                hint("esc", "close"),
            ],
            Mode::Plugins(view) => plugins_hints(view),
            Mode::Help | Mode::Tunnel { .. } => vec![hint("esc", "close")],
            Mode::Browse { .. } => vec![hint("enter", "expand"), hint("esc", "back")],
            Mode::Screensaver => Vec::new(),
            Mode::Normal | Mode::Approval { .. } => {
                if self.approval_bar() {
                    Vec::new()
                } else if self.quit_armed() {
                    vec![hint("ctrl+c", "again to quit")]
                } else if self.popup().is_some_and(|p| !p.is_hint()) && self.popup_fits() {
                    vec![
                        hint("tab", "complete"),
                        if self.exact_command() {
                            hint("enter", "run")
                        } else {
                            hint("enter", "send")
                        },
                        hint("esc", "close"),
                    ]
                } else if self.scroll_offset() > 0 {
                    vec![hint("end", "jump to latest")]
                } else if !self.input.is_empty() {
                    if self.exact_command() {
                        vec![hint("enter", "run"), hint("tab", "complete")]
                    } else {
                        vec![hint("enter", "send"), hint("shift+enter", "new line")]
                    }
                } else if self.status_facts().state == Some(SessionState::Running) {
                    let never_asks = self.status_facts().mode.is_some_and(modes::is_bypass);
                    vec![
                        hint("esc", "stop"),
                        if never_asks || self.keymap.get("ctrl+o") != Some(keys::Action::ExpandAll)
                        {
                            hint("shift+tab", "change permissions")
                        } else {
                            hint("ctrl+o", "show details")
                        },
                    ]
                } else {
                    let mut idle = vec![hint("/", "commands"), hint("/sessions", "switch")];
                    if self.keymap.get("f1") == Some(keys::Action::Help) {
                        idle.push(hint("f1", "help"));
                    }
                    idle
                }
            }
        };
        hints.into_iter().take(MAX_HINTS).collect()
    }

    /// The server asked this window to show `id`: now if listed, else after
    /// the next list.
    fn server_switch(&mut self, id: String) -> Vec<Effect> {
        if self.sessions.iter().any(|s| s.info.id == id) {
            return self.switch_to(&id);
        }
        self.switch_pending = Some(id);
        vec![Effect::RefreshSessions]
    }

    /// The input box laid out in `width` cells (pass
    /// `input_width(columns)`): (rows, cursor row, cursor column). Lines
    /// longer than `width` wrap by display cells, never inside a grapheme;
    /// a cursor at the end of a full row sits at the start of the next.
    /// Rows are 1 to `MAX_INPUT_LINES`; beyond that the input scrolls so the
    /// cursor row is visible, and the cursor row is counted from the first
    /// visible row. `input_rows(width)` gives the text of those rows.
    pub fn input_layout(&self, width: u16) -> (u16, u16, u16) {
        let (rows, (row, column)) = self.input.wrapped(width);
        let height = input_height(rows.len());
        let top = input_top(row, height);
        let cursor_row = u16::try_from(row - top).unwrap_or(height - 1);
        let cursor_column = u16::try_from(column).unwrap_or(u16::MAX);
        (height, cursor_row, cursor_column)
    }

    /// The visible rows of the input box in `width` cells, as many as
    /// `input_layout(width).0`.
    pub fn input_rows(&self, width: u16) -> Vec<String> {
        let (rows, (row, _)) = self.input.wrapped(width);
        let height = input_height(rows.len());
        let top = input_top(row, height);
        rows.into_iter()
            .skip(top)
            .take(usize::from(height))
            .collect()
    }

    /// Whether the server advertised `name`.
    pub fn has_capability(&self, name: &str) -> bool {
        self.capabilities.iter().any(|c| c == name)
    }

    // ----- internals -----

    fn active_entry(&self) -> Option<&Session> {
        let id = self.active.as_deref()?;
        self.sessions.iter().find(|s| s.info.id == id)
    }

    fn active_pending(&self) -> Option<&PendingApproval> {
        let session = self.active_entry()?;
        session
            .approvals
            .iter()
            .find(|a| !self.is_answered(&session.info.id, &a.id))
    }
}

/// The Ctrl+W question for session `id`.
fn close_question(id: &str) -> String {
    format!("close session {id}? y/n")
}

/// The first visible input row: the fewest rows scrolled so that `cursor_row`
/// is among the `height` visible ones.
fn input_top(cursor_row: usize, height: u16) -> usize {
    cursor_row.saturating_sub(usize::from(height).saturating_sub(1))
}

/// Ctrl+R: the query, the history entry shown for it and the draft to bring
/// back on Esc.
#[derive(Debug, Clone)]
struct HistorySearch {
    query: String,
    hit: Option<usize>,
    draft: String,
}

/// A paste over this many lines, or this many characters, becomes a token.
pub const PASTE_LINES: usize = 5;
pub const PASTE_CHARS: usize = 1000;

/// How long a key, paste or click counts as proof of focus, in a terminal
/// that has not reported focus changes (it may never).
pub const INPUT_FOCUS: Duration = Duration::from_secs(30);

/// Whether the window has the user's attention. The terminal's own focus
/// reports win once one came in; until then, recent input stands for focus,
/// and without either the window counts as unfocused, so that a plugin
/// notifies rather than stays quiet.
#[derive(Debug, Clone, Default)]
struct WindowFocus {
    /// The last focus change the terminal reported.
    reported: Option<bool>,
    /// The last key, paste or click.
    input_at: Option<Instant>,
}

impl WindowFocus {
    fn focused(&self, now: Instant) -> bool {
        match self.reported {
            Some(focused) => focused,
            None => self
                .input_at
                .is_some_and(|at| now.saturating_duration_since(at) < INPUT_FOCUS),
        }
    }
}

/// The input box: a text buffer with a cursor and a history of sent inputs.
#[derive(Debug, Clone, Default)]
struct Input {
    /// Whether tokens are spelled in ASCII (set from the terminal's caps).
    ascii: bool,
    text: String,
    /// Byte offset into `text`, always on a grapheme boundary.
    cursor: usize,
    /// Sent inputs, oldest first.
    history: Vec<String>,
    /// The history entry shown, while browsing it.
    browsing: Option<usize>,
    /// What was typed before browsing started, restored after the newest entry.
    draft: String,
    /// Large pastes, as (token text in `text`, the pasted text). The token
    /// moves and deletes as one grapheme and is sent as the paste.
    pastes: Vec<(String, String)>,
    /// The draft a Ctrl+R search will bring back on Esc (see `draft`).
    held: String,
}

/// Shown instead of the popup when `/word` matches no command.
pub const NO_MATCH: &str = "no matching command · enter sends this as a message";

/// `(name, args)` when the first word of `input` is exactly `/` + a registered command
/// (`known`: client built-ins, then the listed commands); otherwise None and the line is text.
/// The args are trimmed.
pub fn command_of(input: &str, known: &[&str]) -> Option<(String, String)> {
    let rest = input.strip_prefix('/')?;
    let (name, args) = match rest.split_once(char::is_whitespace) {
        Some((name, args)) => (name, args.trim()),
        None => (rest, ""),
    };
    known
        .contains(&name)
        .then(|| (name.to_owned(), args.to_owned()))
}

impl Input {
    /// Replaces the text, the cursor at its end.
    fn set_text(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
        self.browsing = None;
    }

    fn text(&self) -> &str {
        &self.text
    }

    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The lines of the input; an empty input has one empty line.
    #[cfg(test)]
    fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }

    /// (line, column in display cells) of the cursor.
    fn cursor(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = before.matches('\n').count();
        (line, display_width(&before[line_start..]))
    }

    /// Inserts text at the cursor; `\r\n` and `\r` become `\n` (terminals
    /// paste line breaks as `\r`), and the rest is sanitised
    /// (`transcript::sanitize`).
    fn insert_str(&mut self, text: &str) {
        let text = transcript::sanitize(&text.replace("\r\n", "\n").replace('\r', "\n"));
        self.text.insert_str(self.cursor, &text);
        // A combining mark typed after a letter joins its grapheme: the
        // cursor goes to the end of that grapheme.
        self.cursor = self.boundary_at_or_after(self.cursor + text.len());
        self.browsing = None;
    }

    fn insert_char(&mut self, c: char) {
        self.insert_str(c.encode_utf8(&mut [0; 4]));
    }

    fn newline(&mut self) {
        self.insert_str("\n");
    }

    /// Inserts pasted text; a large paste becomes one token (`[paste 1 ·
    /// 120 lines]`) that stands for it until the input is sent.
    fn paste(&mut self, text: &str) {
        let content = transcript::sanitize(&text.replace("\r\n", "\n").replace('\r', "\n"));
        let lines = content.lines().count();
        let chars = content.chars().count();
        if lines <= PASTE_LINES && chars <= PASTE_CHARS {
            self.insert_str(&content);
            return;
        }
        let size = if lines > PASTE_LINES {
            format!("{lines} lines")
        } else {
            format!("{chars} chars")
        };
        // Pastes whose token was deleted are forgotten, and the number is the
        // smallest not used by a token still in the text.
        // A saved draft (history browsing, Ctrl+R) keeps its pastes.
        let (draft, held) = (&self.draft, &self.held);
        let text = &self.text;
        self.pastes.retain(|(token, _)| {
            [text, draft, held]
                .iter()
                .any(|t| t.contains(token.as_str()))
        });
        let used: Vec<usize> = self
            .pastes
            .iter()
            .filter_map(|(t, _)| t.strip_prefix("[paste ")?.split(' ').next()?.parse().ok())
            .collect();
        let number = (1..).find(|n| !used.contains(n)).unwrap_or(1);
        let sep = if self.ascii { ASCII.sep } else { UNICODE.sep };
        let token = format!("[paste {number} {sep} {size}]");
        self.insert_str(&token);
        self.pastes.push((token, content));
    }

    /// The text as typed, tokens included.
    fn submit_text_raw(&self) -> String {
        self.text.clone()
    }

    /// The text with every paste token replaced by its paste.
    /// Done in one pass over the text, so a paste is never scanned for
    /// tokens. (A typed string identical to a live token still counts as it.)
    fn submit_text(&self) -> String {
        let mut out = String::new();
        let mut at = 0;
        for (start, end, index) in self.token_ranges() {
            if start < at {
                continue;
            }
            out.push_str(&self.text[at..start]);
            out.push_str(&self.pastes[index].1);
            at = end;
        }
        out.push_str(&self.text[at..]);
        out
    }

    /// The paste tokens in the text, by position: (start, end, index into
    /// `pastes`).
    fn token_ranges(&self) -> Vec<(usize, usize, usize)> {
        let mut ranges: Vec<_> = self
            .pastes
            .iter()
            .enumerate()
            .flat_map(|(index, (token, _))| {
                self.text
                    .match_indices(token.as_str())
                    .map(move |(start, _)| (start, start + token.len(), index))
            })
            .collect();
        ranges.sort_unstable();
        ranges
    }

    /// Deletes back to the start of the cursor's line.
    fn kill_to_start(&mut self) {
        let start = self.line_start(self.cursor);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.browsing = None;
    }

    /// Deletes to the end of the cursor's line; at its end, the line break.
    fn kill_to_end(&mut self) {
        let mut end = self.line_end(self.cursor);
        if end == self.cursor && end < self.text.len() {
            end += 1;
        }
        self.text.replace_range(self.cursor..end, "");
        self.browsing = None;
    }

    /// Deletes the word before the cursor (and the spaces between).
    fn kill_word_back(&mut self) {
        let end = self.cursor;
        self.word_left();
        self.text.replace_range(self.cursor..end, "");
        self.browsing = None;
    }

    fn backspace(&mut self) {
        let start = self.prev_boundary(self.cursor);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.browsing = None;
    }

    fn delete(&mut self) {
        let end = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..end, "");
        self.browsing = None;
    }

    fn left(&mut self) {
        self.cursor = self.prev_boundary(self.cursor);
    }

    fn right(&mut self) {
        self.cursor = self.next_boundary(self.cursor);
    }

    /// To the start of the cursor's line.
    fn home(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    /// To the end of the cursor's line.
    fn end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    fn word_left(&mut self) {
        while self.cursor > 0 && self.grapheme_before().is_some_and(is_space) {
            self.left();
        }
        while self.cursor > 0 && self.grapheme_before().is_some_and(|g| !is_space(g)) {
            self.left();
        }
    }

    fn word_right(&mut self) {
        let len = self.text.len();
        while self.cursor < len && self.grapheme_after().is_some_and(is_space) {
            self.right();
        }
        while self.cursor < len && self.grapheme_after().is_some_and(|g| !is_space(g)) {
            self.right();
        }
    }

    /// Older history entry when the input is one line (or a history entry is
    /// shown), else the line above.
    fn up(&mut self) {
        if self.browsing.is_none() && self.text.contains('\n') {
            let start = self.line_start(self.cursor);
            if start > 0 {
                self.move_to_line_above_or_below(start - 1);
            }
            return;
        }
        let index = match self.browsing {
            Some(index) => index.saturating_sub(1),
            None if self.history.is_empty() => return,
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
        };
        self.show(index);
    }

    /// Newer history entry (or back to the draft) when the input is one line
    /// (or a history entry is shown), else the line below.
    fn down(&mut self) {
        if self.browsing.is_none() && self.text.contains('\n') {
            let end = self.line_end(self.cursor);
            if end < self.text.len() {
                self.move_to_line_above_or_below(end + 1);
            }
            return;
        }
        match self.browsing {
            None => {}
            Some(index) if index + 1 < self.history.len() => self.show(index + 1),
            Some(_) => {
                self.text = std::mem::take(&mut self.draft);
                self.cursor = self.text.len();
                self.browsing = None;
            }
        }
    }

    /// Empties the input without recording it.
    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.browsing = None;
        self.pastes.clear();
        self.held.clear();
    }

    /// Empties the input and returns its text, adding it to the history
    /// unless it is blank or repeats the newest entry.
    fn take(&mut self) -> String {
        let text = self.submit_text();
        self.clear();
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
            if self.history.len() > MAX_HISTORY {
                let excess = self.history.len() - MAX_HISTORY;
                self.history.drain(..excess);
            }
        }
        text
    }

    /// The input wrapped to `width` cells (0 counts as 1): every row, and the
    /// cursor's (row, column in cells). Rows break between graphemes; a
    /// grapheme wider than `width` gets a row of its own.
    fn wrapped(&self, width: u16) -> (Vec<String>, (usize, usize)) {
        let width = usize::from(width.max(1));
        let mut rows = Vec::new();
        let mut cursor = (0, 0);
        let mut line_start = 0;
        for line in self.text.split('\n') {
            let mut row = String::new();
            let mut used = 0;
            for (offset, grapheme) in line.grapheme_indices(true) {
                let w = display_width(grapheme);
                if used + w > width && used > 0 {
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
                if line_start + offset == self.cursor {
                    cursor = (rows.len(), used);
                }
                row.push_str(grapheme);
                used += w;
            }
            if line_start + line.len() == self.cursor {
                if used >= width {
                    // At the end of a full row: the next row, which is empty.
                    rows.push(std::mem::take(&mut row));
                    used = 0;
                }
                cursor = (rows.len(), used);
            }
            rows.push(row);
            line_start += line.len() + 1;
        }
        (rows, cursor)
    }

    fn show(&mut self, index: usize) {
        if let Some(entry) = self.history.get(index) {
            self.text = entry.clone();
            self.cursor = self.text.len();
            self.browsing = Some(index);
        }
    }

    /// Moves the cursor onto the line holding byte `target`, at the display
    /// column it has now (or the end of that line, if shorter), never inside
    /// a grapheme.
    fn move_to_line_above_or_below(&mut self, target: usize) {
        let (_, column) = self.cursor();
        let start = self.line_start(target);
        let end = self.line_end(target);
        let mut position = start;
        let mut used = 0;
        for (offset, grapheme) in self.text[start..end].grapheme_indices(true) {
            let w = display_width(grapheme);
            if used + w > column {
                break;
            }
            used += w;
            position = start + offset + grapheme.len();
        }
        // Never inside a paste token.
        if let Some((token_start, _, _)) = self
            .token_ranges()
            .into_iter()
            .find(|&(s, e, _)| s < position && position < e)
        {
            position = token_start;
        }
        self.cursor = position;
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |i| at + i)
    }

    fn prev_boundary(&self, at: usize) -> usize {
        if let Some((start, _, _)) = self
            .token_ranges()
            .into_iter()
            .find(|&(start, end, _)| start < at && at <= end)
        {
            return start;
        }
        self.text[..at]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, at: usize) -> usize {
        if let Some((_, end, _)) = self
            .token_ranges()
            .into_iter()
            .find(|&(start, end, _)| start <= at && at < end)
        {
            return end;
        }
        self.text[at..]
            .graphemes(true)
            .next()
            .map_or(self.text.len(), |g| at + g.len())
    }

    /// The first grapheme boundary at or after byte `at`.
    fn boundary_at_or_after(&self, at: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .find(|&i| i >= at)
            .unwrap_or(self.text.len())
    }

    fn grapheme_before(&self) -> Option<&str> {
        self.text[..self.cursor].graphemes(true).next_back()
    }

    fn grapheme_after(&self) -> Option<&str> {
        self.text[self.cursor..].graphemes(true).next()
    }
}

fn is_space(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Input {
        let mut input = Input::default();
        input.insert_str(text);
        input
    }

    /// The cursor sits on a grapheme boundary.
    fn assert_on_boundary(input: &Input) {
        let text = input.text();
        let ok = input.cursor == text.len()
            || text.grapheme_indices(true).any(|(i, _)| i == input.cursor);
        assert!(ok, "cursor {} inside a grapheme of {text:?}", input.cursor);
    }

    #[test]
    fn a_paste_token_moves_and_deletes_as_one_grapheme() {
        let mut input = typed("a");
        input.paste(&"x\n".repeat(10));
        input.insert_char('b');
        assert_eq!(input.text(), "a[paste 1 \u{b7} 10 lines]b");
        input.left();
        input.left();
        assert_eq!(input.cursor(), (0, 1));
        input.right();
        input.delete();
        assert_eq!(input.text(), "a[paste 1 \u{b7} 10 lines]");
        assert_eq!(input.submit_text(), format!("a{}", "x\n".repeat(10)));
        // Words and kills treat it as one too.
        input.kill_word_back();
        assert_eq!(input.text(), "");
    }

    #[test]
    fn vertical_moves_never_land_inside_a_paste_token() {
        let mut input = Input::default();
        input.paste(&"x\n".repeat(10));
        input.newline();
        input.insert_str("zzzzz");
        input.up();
        assert_eq!(input.cursor(), (0, 0), "snapped out of the token");
        input.delete();
        assert_eq!(input.text(), "\nzzzzz", "the token went whole");
        // Down from the middle of a line onto the token's line lands inside
        // the token's width: snapped to its start.
        let mut input = Input::default();
        input.insert_str("abcde\n");
        input.paste(&"x\n".repeat(10));
        input.up();
        input.home();
        input.right();
        input.right();
        input.right();
        assert_eq!(input.cursor(), (0, 3));
        input.down();
        assert_eq!(input.cursor(), (1, 0));
        input.delete();
        assert_eq!(input.text(), "abcde\n", "the token went whole");
    }

    #[test]
    fn a_paste_in_a_saved_draft_survives_another_paste() {
        let mut input = Input::default();
        input.insert_str("old");
        assert_eq!(input.take(), "old");
        input.paste(&"d\n".repeat(10));
        input.up();
        assert_eq!(input.text(), "old");
        input.paste(&"e\n".repeat(10));
        assert_eq!(input.text(), "old[paste 2 \u{b7} 10 lines]");
        assert_eq!(input.pastes.len(), 2, "the draft keeps its paste");
    }

    #[test]
    fn expansion_is_one_pass_and_numbers_follow_visible_tokens() {
        let mut input = Input::default();
        let tricky = format!("{}[paste 2 \u{b7} 10 lines]", "x\n".repeat(10));
        input.paste(&tricky);
        input.insert_char(' ');
        input.paste(&"y\n".repeat(10));
        assert_eq!(
            input.text(),
            "[paste 1 \u{b7} 11 lines] [paste 2 \u{b7} 10 lines]"
        );
        assert_eq!(
            input.submit_text(),
            format!("{tricky} {}", "y\n".repeat(10)),
            "a paste is not scanned for tokens"
        );
        // Delete the first token: the next one is numbered 1 again.
        input.home();
        input.delete();
        input.end();
        input.paste(&"z\n".repeat(10));
        assert!(
            input.text().ends_with("[paste 1 \u{b7} 10 lines]"),
            "{}",
            input.text()
        );
    }

    #[test]
    fn typing_inserts_at_the_cursor() {
        let mut input = typed("helo");
        input.left();
        input.insert_char('l');
        assert_eq!(input.text(), "hello");
        assert_eq!(input.cursor(), (0, 4));
        input.end();
        input.insert_char('!');
        assert_eq!(input.text(), "hello!");
        assert_eq!(input.cursor(), (0, 6));
    }

    #[test]
    fn newline_splits_lines_and_the_cursor_follows() {
        let mut input = typed("ab");
        input.left();
        input.newline();
        assert_eq!(input.lines(), ["a", "b"]);
        assert_eq!(input.cursor(), (1, 0));
        input.end();
        assert_eq!(input.cursor(), (1, 1));
        input.home();
        input.left();
        assert_eq!(input.cursor(), (0, 1));
    }

    #[test]
    fn backspace_and_delete_remove_whole_graphemes() {
        let mut input = typed("ae\u{301}👍🏽b");
        input.backspace();
        assert_eq!(input.text(), "ae\u{301}👍🏽");
        input.backspace();
        assert_eq!(input.text(), "ae\u{301}");
        input.home();
        input.delete();
        assert_eq!(input.text(), "e\u{301}");
        input.delete();
        assert_eq!(input.text(), "");
        input.delete();
        input.backspace();
        assert_eq!(input.text(), "");
        assert_eq!(input.cursor(), (0, 0));
    }

    #[test]
    fn backspace_at_a_line_start_joins_lines() {
        let mut input = typed("a\nb");
        input.home();
        input.backspace();
        assert_eq!(input.text(), "ab");
        assert_eq!(input.cursor(), (0, 1));
    }

    #[test]
    fn left_and_right_step_over_graphemes_and_stop_at_the_ends() {
        let mut input = typed("你e\u{301}");
        assert_eq!(input.cursor(), (0, 3));
        input.left();
        assert_eq!(input.cursor(), (0, 2));
        assert_on_boundary(&input);
        input.left();
        input.left();
        assert_eq!(input.cursor(), (0, 0));
        input.right();
        assert_eq!(input.cursor(), (0, 2));
        input.right();
        input.right();
        assert_eq!(input.cursor(), (0, 3));
    }

    #[test]
    fn home_and_end_stay_on_the_cursor_line() {
        let mut input = typed("one\ntwo\nthree");
        input.up();
        assert_eq!(input.cursor(), (1, 3));
        input.home();
        assert_eq!(input.cursor(), (1, 0));
        input.end();
        assert_eq!(input.cursor(), (1, 3));
    }

    #[test]
    fn word_movement_skips_spaces_then_a_word() {
        let mut input = typed("cargo test  -p h7");
        input.word_left();
        assert_eq!(input.cursor(), (0, 15));
        input.word_left();
        assert_eq!(input.cursor(), (0, 12));
        input.word_left();
        input.word_left();
        assert_eq!(input.cursor(), (0, 0));
        input.word_left();
        assert_eq!(input.cursor(), (0, 0));
        input.word_right();
        assert_eq!(input.cursor(), (0, 5));
        input.word_right();
        assert_eq!(input.cursor(), (0, 10));
        input.word_right();
        input.word_right();
        input.word_right();
        assert_eq!(input.cursor(), (0, 17));
    }

    #[test]
    fn paste_inserts_many_lines_and_normalises_line_ends() {
        let mut input = typed("[]");
        input.left();
        input.insert_str("a\r\nb\rc\nd");
        assert_eq!(input.text(), "[a\nb\nc\nd]");
        assert_eq!(input.cursor(), (3, 1));
    }

    #[test]
    fn up_and_down_on_several_lines_move_between_them() {
        let mut input = typed("long line\nab");
        input.up();
        assert_eq!(input.cursor(), (0, 2));
        input.end();
        input.down();
        assert_eq!(input.cursor(), (1, 2));
        // The column is a display column: a wide character is not split.
        let mut input = typed("你好\nabc");
        input.end();
        input.left();
        input.up();
        assert_eq!(input.cursor(), (0, 2));
    }

    #[test]
    fn history_browses_sent_inputs_and_restores_the_draft() {
        let mut input = Input::default();
        for sent in ["first", "second"] {
            input.insert_str(sent);
            assert_eq!(input.take(), sent);
        }
        assert!(input.is_empty());
        input.insert_str("dra");
        input.up();
        assert_eq!(input.text(), "second");
        assert_eq!(input.cursor(), (0, 6));
        input.up();
        assert_eq!(input.text(), "first");
        input.up();
        assert_eq!(input.text(), "first");
        input.down();
        assert_eq!(input.text(), "second");
        input.down();
        assert_eq!(input.text(), "dra");
        input.down();
        assert_eq!(input.text(), "dra");
    }

    #[test]
    fn history_skips_blank_and_repeated_inputs() {
        let mut input = Input::default();
        for sent in ["same", "same", "   "] {
            input.insert_str(sent);
            input.take();
        }
        input.up();
        assert_eq!(input.text(), "same");
        input.up();
        assert_eq!(input.text(), "same");
        input.down();
        assert_eq!(input.text(), "");
    }

    #[test]
    fn clear_empties_without_recording() {
        let mut input = typed("gone");
        input.clear();
        assert!(input.is_empty());
        assert_eq!(input.cursor(), (0, 0));
        input.up();
        assert!(input.is_empty());
    }

    #[test]
    fn inserting_before_a_combining_mark_moves_past_the_joined_grapheme() {
        // A lone combining mark is a grapheme of its own; a letter typed
        // before it joins it, and the cursor must not stop between the two.
        let mut input = typed("\u{301}");
        input.home();
        input.insert_char('e');
        assert_eq!(input.text(), "e\u{301}");
        assert_on_boundary(&input);
        assert_eq!(input.cursor, input.text().len());
    }

    #[test]
    fn the_cursor_never_leaves_a_grapheme_boundary() {
        let mut input = typed("a👍🏽 e\u{301}\n你 x");
        let moves: [fn(&mut Input); 9] = [
            Input::left,
            Input::right,
            Input::word_left,
            Input::word_right,
            Input::home,
            Input::end,
            Input::up,
            Input::down,
            Input::backspace,
        ];
        for round in 0..40 {
            moves[round % moves.len()](&mut input);
            assert_on_boundary(&input);
            if round % 7 == 0 {
                input.insert_char('\u{301}');
                assert_on_boundary(&input);
            }
        }
    }
}

#[cfg(test)]
mod model_tests {
    use crossterm::event::{MouseButton, MouseEventKind};
    use h7_protocol::event::ToolKind;
    use serde_json::json;

    use super::*;

    const CWD: &str = "/work/h7";

    fn info(id: &str, cwd: &str, created_at_ms: u64, state: SessionState) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            backend: "claude".into(),
            cwd: PathBuf::from(cwd),
            state,
            created_at_ms,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: None,
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        }
    }

    fn idle(id: &str, created_at_ms: u64) -> SessionInfo {
        info(id, CWD, created_at_ms, SessionState::Idle)
    }

    fn commands_action(commands: Vec<CommandInfo>) -> Action {
        Action::Commands {
            commands,
            keys: Vec::new(),
            mentions: Vec::new(),
        }
    }

    fn app_with(capabilities: &[&str]) -> (App, Instant) {
        let t0 = Instant::now();
        let caps = capabilities.iter().map(|c| (*c).to_owned()).collect();
        let mut app = App::new(PathBuf::from(CWD), caps, Some(Duration::from_secs(300)), t0);
        app.set_keymap(keys::Keymap::classic());
        (app, t0)
    }

    fn app() -> (App, Instant) {
        app_with(&["turns", "approvals", "unsubscribe"])
    }

    fn subscribe(id: &str, from_seq: u64) -> Effect {
        Effect::Subscribe {
            session_id: id.into(),
            from_seq,
        }
    }

    fn event(id: &str, seq: u64, event: AgentEvent) -> Action {
        Action::Event {
            session_id: id.into(),
            seq,
            event,
        }
    }

    fn user(text: &str) -> AgentEvent {
        AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        }
    }

    fn request(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "shell".into(),
            kind: ToolKind::Other,
            input: json!({"command": "echo hi"}),
        }
    }

    fn resolved(id: &str, approved: bool) -> AgentEvent {
        AgentEvent::ApprovalResolved {
            id: id.into(),
            approved,
        }
    }

    fn key(code: KeyCode) -> Action {
        Action::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(c: char) -> Action {
        Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            assert_eq!(app.update(key(KeyCode::Char(c))), []);
        }
    }

    /// An app attached to session "s1" (idle, this cwd) with "s2" also listed.
    fn attached() -> (App, Instant) {
        let (mut app, t0) = app();
        let effects = app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 1)]));
        assert_eq!(effects, [subscribe("s1", 0)]);
        (app, t0)
    }

    // ----- Task 12: readline keys, history search, paste tokens, queue -----

    fn alt_key(code: KeyCode) -> Action {
        Action::Key(KeyEvent::new(code, KeyModifiers::ALT))
    }

    /// Types `text` and presses Enter; the effects of the Enter.
    fn send_msg(app: &mut App, text: &str) -> Vec<Effect> {
        typed(app, text);
        app.update(key(KeyCode::Enter))
    }

    #[test]
    fn kill_keys_edit_the_line() {
        let (mut app, _) = attached();
        typed(&mut app, "hello brave world");
        app.update(alt_key(KeyCode::Backspace));
        assert_eq!(app.input_text(), "hello brave ");
        app.update(ctrl('a'));
        app.update(ctrl('k'));
        assert_eq!(app.input_text(), "");
        typed(&mut app, "abc def");
        app.update(alt_key(KeyCode::Char('b')));
        app.update(ctrl('k'));
        assert_eq!(app.input_text(), "abc ");
        typed(&mut app, "x");
        app.update(ctrl('u'));
        assert_eq!(app.input_text(), "");
        typed(&mut app, "ab");
        app.update(ctrl('a'));
        typed(&mut app, "x");
        app.update(ctrl('e'));
        typed(&mut app, "y");
        assert_eq!(app.input_text(), "xaby");
    }

    #[test]
    fn history_search_previews_and_enter_only_fills_the_input() {
        let (mut app, _) = attached();
        let mut sent = 0;
        for m in ["cargo test", "git status", "cargo fmt"] {
            sent += send_msg(&mut app, m).len();
        }
        assert_eq!(sent, 3);
        app.update(ctrl('r'));
        typed(&mut app, "cargo");
        assert_eq!(app.input_text(), "cargo fmt");
        app.update(ctrl('r'));
        assert_eq!(app.input_text(), "cargo test");
        let effects = app.update(key(KeyCode::Enter));
        assert_eq!(app.input_text(), "cargo test");
        assert!(effects.is_empty(), "enter did not send: {effects:?}");
        assert!(app.history_search().is_none());
    }

    #[test]
    fn escape_ends_history_search_and_restores_the_draft() {
        let (mut app, _) = attached();
        send_msg(&mut app, "cargo test");
        typed(&mut app, "draft");
        app.update(ctrl('r'));
        typed(&mut app, "cargo");
        assert_eq!(app.input_text(), "cargo test");
        assert_eq!(app.history_search().map(|s| s.0), Some("cargo"));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.input_text(), "draft");
        assert!(app.history_search().is_none());
    }

    #[test]
    fn a_large_paste_becomes_one_token_and_is_sent_whole() {
        let (mut app, _) = attached();
        let text: String = (0..120).map(|i| format!("line {i}\n")).collect();
        let effects = app.update(Action::Paste(text.clone()));
        assert!(effects.is_empty());
        assert_eq!(app.input_text(), "[paste 1 \u{b7} 120 lines]");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.input_text(), "", "the token goes whole");
        app.update(Action::Paste(text.clone()));
        let effects = app.update(key(KeyCode::Enter));
        assert_eq!(effects, [send("s1", &text)]);
        assert_eq!(app.input_text(), "");
    }

    #[test]
    fn a_small_paste_stays_text() {
        let (mut app, _) = attached();
        app.update(Action::Paste("one\ntwo".into()));
        assert_eq!(app.input_text(), "one\ntwo");
    }

    #[test]
    fn messages_sent_while_running_preview_until_they_start() {
        let (mut app, _) = attached();
        send_msg(&mut app, "first");
        assert_eq!(app.queued_rows(), 0, "idle: nothing queues");
        running(&mut app, "s1");
        send_msg(&mut app, "then bump the changelog");
        assert_eq!(app.queued_rows(), 1);
        app.update(event(
            "s1",
            1,
            AgentEvent::UserMessage {
                text: "then bump the changelog".into(),
                turn: Some(2),
            },
        ));
        assert_eq!(app.queued_rows(), 0);
    }

    #[test]
    fn queued_rows_show_two_and_a_count() {
        let (mut app, _) = attached();
        running(&mut app, "s1");
        for m in ["a", "b", "c", "d"] {
            send_msg(&mut app, m);
        }
        assert_eq!(app.queued_rows(), 3);
    }

    fn turn_events(first: u64, id: &str) -> Vec<Action> {
        vec![
            event(id, first, user("go")),
            event(
                id,
                first + 1,
                AgentEvent::Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_usd: Some(0.01),
                    context_tokens: None,
                    context_window: None,
                },
            ),
            event(
                id,
                first + 2,
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: None,
                    turn: None,
                },
            ),
        ]
    }

    /// When the active session's turn in progress was seen to begin live.
    fn turn_started(app: &App) -> Option<Instant> {
        app.active_entry()?.transcript.turn_started()
    }

    #[test]
    fn events_above_the_listed_seq_are_live_and_timed_the_rest_are_replayed() {
        let (mut app, t0) = app();
        let mut listed = idle("s1", 2);
        listed.last_seq = 3;
        app.update(Action::Sessions(vec![listed.clone()]));
        // Replay: seqs 1..=3 were in the log already.
        let mut actions = turn_events(1, "s1").into_iter();
        app.update(actions.next().unwrap());
        assert_eq!(turn_started(&app), None, "a replayed turn is not timed");
        actions.for_each(|action| drop(app.update(action)));
        // Live: a refresh in between does not turn the next events to replay.
        listed.last_seq = 50;
        app.update(Action::Sessions(vec![listed]));
        let mut actions = turn_events(4, "s1").into_iter();
        app.update(actions.next().unwrap());
        assert_eq!(turn_started(&app), Some(t0), "a live turn is timed");
        tick(&mut app, t0, 5_000);
        actions.for_each(|action| drop(app.update(action)));
        assert_eq!(turn_started(&app), None, "and the clock stops at its end");
    }

    #[test]
    fn a_session_created_here_is_all_live() {
        let (mut app, t0) = app();
        app.update(Action::Created {
            session_id: "n1".into(),
        });
        let mut actions = turn_events(1, "n1").into_iter();
        app.update(actions.next().unwrap());
        assert_eq!(turn_started(&app), Some(t0));
    }
    // ----- Step 4: sessions -----

    #[test]
    fn the_first_list_attaches_to_the_session_asked_for() {
        let (app, _) = app();
        let mut app = app.with_session(Some("old".into()));
        let effects = app.update(Action::Sessions(vec![idle("new", 9), idle("old", 1)]));
        assert_eq!(effects, [subscribe("old", 0)]);
        assert_eq!(app.status_facts().session_id, Some("old"));
        assert_eq!(app.active_index(), Some(1));
    }

    #[test]
    fn a_missing_session_asked_for_falls_back_to_the_most_recent() {
        let (app, _) = app();
        let mut app = app.with_session(Some("gone".into()));
        let effects = app.update(Action::Sessions(vec![idle("a", 1)]));
        assert_eq!(effects, [subscribe("a", 0)]);
        assert!(app.status_message().is_some_and(|m| m.contains("gone")));
    }

    #[test]
    fn otherwise_the_most_recent_live_session_for_this_cwd_is_attached() {
        let (mut app, _) = app();
        let effects = app.update(Action::Sessions(vec![
            idle("older", 1),
            info("elsewhere", "/other", 9, SessionState::Idle),
            info("dead", CWD, 8, SessionState::Exited),
            info("newer", CWD, 5, SessionState::Running),
            idle("oldest", 0),
        ]));
        assert_eq!(effects, [subscribe("newer", 0)]);
    }

    #[test]
    fn with_no_session_for_this_cwd_none_is_attached() {
        let (mut app, _) = app();
        let effects = app.update(Action::Sessions(vec![info(
            "elsewhere",
            "/other",
            9,
            SessionState::Idle,
        )]));
        assert_eq!(effects, []);
        assert_eq!(app.active_session(), None);
        assert_eq!(app.status_facts().session_count, 1);
        assert_eq!(app.status_facts().active_index, None);
        // A later refresh does not pick one on its own.
        assert_eq!(app.update(Action::Sessions(vec![idle("x", 1)])), []);
        assert_eq!(app.active_session(), None);
    }

    #[test]
    fn events_update_only_their_session() {
        let (mut app, _) = attached();
        assert_eq!(app.update(event("s1", 1, user("mine"))), []);
        assert_eq!(app.update(event("s2", 1, user("theirs"))), []);
        assert_eq!(app.update(event("nope", 1, user("lost"))), []);
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "mine".into(),
                turn: None
            }]
        );
        assert_eq!(app.update(ctrl('s')), [Effect::RefreshSessions]);
        assert_eq!(app.update(key(KeyCode::Down)), []);
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            [
                Effect::Unsubscribe {
                    session_id: "s1".into()
                },
                subscribe("s2", 1)
            ]
        );
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "theirs".into(),
                turn: None
            }]
        );
    }

    #[test]
    fn state_changes_update_only_their_session() {
        let (mut app, _) = attached();
        let effects = app.update(Action::State {
            session_id: "s2".into(),
            state: SessionState::Running,
        });
        assert_eq!(effects, [Effect::RefreshSessions]);
        assert_eq!(app.status_facts().state, Some(SessionState::Idle));
        assert_eq!(app.sessions()[1].state, SessionState::Running);
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        assert_eq!(app.status_facts().state, Some(SessionState::Running));
        // No change, nothing to refresh.
        let effects = app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        assert_eq!(effects, []);
    }

    #[test]
    fn usage_accumulates_once_per_event() {
        let (mut app, _) = attached();
        let usage = |i, o, cost| AgentEvent::Usage {
            input_tokens: i,
            output_tokens: o,
            cost_usd: cost,
            context_tokens: None,
            context_window: None,
        };
        app.update(event("s1", 1, usage(100, 20, Some(0.01))));
        app.update(event("s1", 2, usage(50, 5, None)));
        app.update(event("s1", 2, usage(50, 5, None)));
        app.update(event("s1", 3, usage(1, 1, Some(0.02))));
        app.update(event("s2", 1, usage(999, 999, Some(9.0))));
        let facts = app.status_facts();
        assert_eq!((facts.input_tokens, facts.output_tokens), (151, 26));
    }

    #[test]
    fn the_model_comes_from_the_list_or_session_started() {
        let (mut app, _) = attached();
        assert_eq!(app.status_facts().model, None);
        app.update(event(
            "s1",
            1,
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("opus".into()),
                backend_session_id: None,
            },
        ));
        assert_eq!(app.status_facts().model, Some("opus"));
        assert_eq!(app.status_facts().backend, Some("claude"));
        let mut s1 = idle("s1", 2);
        s1.queued = 2;
        s1.model = Some("sonnet".into());
        app.update(Action::Sessions(vec![s1, idle("s2", 1)]));
        assert_eq!(app.status_facts().model, Some("sonnet"));
        assert_eq!(app.status_facts().queued, 2);
        // The transcript survives a refresh.
        assert_eq!(app.transcript().len(), 1);
    }

    /// The status said bypass while Claude, which had refused the switch,
    /// stayed in auto: the backend's word on its mode wins at once.
    #[test]
    fn the_mode_follows_what_the_backend_reports() {
        let (mut app, _) = attached();
        let mut s1 = idle("s1", 2);
        s1.mode = Some("bypassPermissions".into());
        app.update(Action::Sessions(vec![s1, idle("s2", 1)]));
        assert_eq!(app.status_facts().mode, Some("bypassPermissions"));
        app.update(event(
            "s1",
            1,
            AgentEvent::ModeChanged {
                mode: "auto".into(),
            },
        ));
        assert_eq!(app.status_facts().mode, Some("auto"));
        assert!(
            app.transcript().is_empty(),
            "the bypass tag says it, not a row"
        );
    }

    #[test]
    fn an_approval_for_the_active_session_enters_approval_mode() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "a1".into()
            }
        );
        let prompt = app.pending_approval();
        assert!(prompt.is_some());
        if let Some(prompt) = prompt {
            assert_eq!((prompt.id, prompt.tool), ("a1", "shell"));
            assert_eq!(prompt.summary, "echo hi");
            assert!(prompt.full_input.contains("\"command\": \"echo hi\""));
            assert!(!prompt.show_full);
        }
        app.update(event("s1", 2, resolved("a1", true)));
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.pending_approval(), None);
    }

    #[test]
    fn an_approval_for_another_session_waits_until_it_is_active() {
        let (mut app, _) = attached();
        app.update(event("s2", 4, request("b1")));
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.pending_approval(), None);
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "b1".into()
            }
        );
    }

    #[test]
    fn approvals_queue_in_request_order() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(event("s1", 2, request("a2")));
        app.update(event("s1", 3, resolved("a1", false)));
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "a2".into()
            }
        );
        app.update(event("s1", 4, AgentEvent::SessionExited { code: None }));
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.status_facts().state, Some(SessionState::Exited));
    }

    #[test]
    fn switching_without_the_unsubscribe_capability_only_subscribes() {
        let (mut app, _) = app_with(&["turns"]);
        app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 1)]));
        app.update(event("s2", 1, user("x")));
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        assert_eq!(app.update(key(KeyCode::Enter)), [subscribe("s2", 1)]);
    }

    #[test]
    fn switching_to_the_active_session_does_nothing() {
        let (mut app, _) = attached();
        app.update(ctrl('s'));
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 0,
                filter: None
            }
        );
        assert_eq!(app.update(key(KeyCode::Enter)), []);
        assert_eq!(app.mode(), &Mode::Normal);
    }

    fn created(id: &str) -> Action {
        Action::Created {
            session_id: id.into(),
        }
    }

    fn failed(effect: Effect, message: &str) -> Action {
        Action::RequestFailed {
            effect,
            message: message.into(),
        }
    }

    fn unsubscribe(id: &str) -> Effect {
        Effect::Unsubscribe {
            session_id: id.into(),
        }
    }

    #[test]
    fn a_created_session_becomes_active() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![]));
        typed(&mut app, "hello");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            [Effect::Create {
                text: Some("hello".into())
            }]
        );
        assert_eq!(app.input_text(), "");
        assert!(app.status_message().is_some(), "starting…");
        let effects = app.update(created("mine"));
        assert_eq!(effects, [subscribe("mine", 0), Effect::RefreshSessions]);
        assert_eq!(app.status_facts().session_id, Some("mine"));
        assert_eq!(app.status_message(), None);
    }

    #[test]
    fn a_new_session_replaces_the_active_one_when_created() {
        let (mut app, _) = attached();
        assert_eq!(app.update(ctrl('n')), [Effect::Create { text: None }]);
        // A list never picks a new session by itself, even one for this cwd.
        assert_eq!(
            app.update(Action::Sessions(vec![
                idle("s1", 2),
                idle("s2", 1),
                idle("s3", 3)
            ])),
            []
        );
        assert_eq!(app.status_facts().session_id, Some("s1"));
        assert_eq!(
            app.update(created("s3")),
            [unsubscribe("s1"), subscribe("s3", 0)],
            "already listed: no refresh needed"
        );
        assert_eq!(app.status_facts().session_id, Some("s3"));
        assert_eq!(app.status_message(), None);
    }

    #[test]
    fn a_created_session_not_yet_listed_still_works() {
        let (mut app, _) = attached();
        app.update(ctrl('n'));
        assert_eq!(
            app.update(created("s3")),
            [
                unsubscribe("s1"),
                subscribe("s3", 0),
                Effect::RefreshSessions
            ]
        );
        assert_eq!(app.status_facts().session_id, Some("s3"));
        // Its events are kept before the list shows it ...
        app.update(event("s3", 1, user("first")));
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "first".into(),
                turn: None
            }]
        );
        // ... a list fetched before it existed does not drop it ...
        assert_eq!(
            app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 1)])),
            []
        );
        assert_eq!(app.status_facts().session_id, Some("s3"));
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "first".into(),
                turn: None
            }]
        );
        // ... and the list that shows it takes over its info.
        app.update(Action::Sessions(vec![
            idle("s1", 2),
            idle("s2", 1),
            info("s3", CWD, 3, SessionState::Running),
        ]));
        assert_eq!(app.status_facts().session_id, Some("s3"));
        assert_eq!(app.status_facts().state, Some(SessionState::Running));
        assert_eq!(app.status_facts().session_count, 3);
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "first".into(),
                turn: None
            }]
        );
        // Once listed, it leaves with the list like any other.
        app.update(Action::Sessions(vec![idle("s1", 2)]));
        assert_eq!(app.active_session(), None);
    }

    #[test]
    fn enter_before_any_list_then_created_attaches_to_the_created_session() {
        let (mut app, _) = app();
        typed(&mut app, "hi");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            [Effect::Create {
                text: Some("hi".into())
            }]
        );
        assert_eq!(
            app.update(created("new")),
            [subscribe("new", 0), Effect::RefreshSessions]
        );
        // The first list arrives later and has an older session for this
        // cwd: the created session stays active.
        let effects = app.update(Action::Sessions(vec![
            idle("existing", 9),
            info("new", CWD, 5, SessionState::Starting),
        ]));
        assert_eq!(effects, []);
        assert_eq!(app.status_facts().session_id, Some("new"));
    }

    #[test]
    fn the_first_list_does_not_pick_while_a_create_is_pending() {
        let (mut app, _) = app();
        typed(&mut app, "hi");
        app.update(key(KeyCode::Enter));
        assert_eq!(app.update(Action::Sessions(vec![idle("existing", 9)])), []);
        assert_eq!(app.active_session(), None);
        assert_eq!(
            app.update(created("new")),
            [subscribe("new", 0), Effect::RefreshSessions]
        );
    }

    #[test]
    fn a_failed_create_then_a_list_with_a_new_session_does_not_switch() {
        let (mut app, t0) = attached();
        app.update(ctrl('n'));
        tick(&mut app, t0, 1_000);
        assert_eq!(
            app.update(failed(Effect::Create { text: None }, "spawn failed")),
            []
        );
        assert_eq!(app.status_message(), Some("spawn failed"));
        let effects = app.update(Action::Sessions(vec![
            idle("s1", 2),
            idle("s2", 1),
            idle("s9", 9),
        ]));
        assert_eq!(effects, []);
        assert_eq!(app.status_facts().session_id, Some("s1"));
        tick(&mut app, t0, 6_000);
        assert_eq!(app.status_message(), None, "the starting status is gone");
        // Without a session, the next Enter creates again.
        let (mut fresh, _) = self::app();
        fresh.update(Action::Sessions(vec![]));
        typed(&mut fresh, "x");
        fresh.update(key(KeyCode::Enter));
        fresh.update(failed(
            Effect::Create {
                text: Some("x".into()),
            },
            "no",
        ));
        assert_eq!(fresh.update(Action::Sessions(vec![idle("other", 1)])), []);
        assert_eq!(fresh.active_session(), None);
    }

    #[test]
    fn an_active_session_that_leaves_the_list_is_dropped() {
        let (mut app, _) = attached();
        assert_eq!(app.update(Action::Sessions(vec![idle("s2", 1)])), []);
        assert_eq!(app.active_session(), None);
        assert_eq!(app.transcript(), []);
    }

    // ----- Step 5: keys -----

    fn with(code: KeyCode, modifiers: KeyModifiers) -> Action {
        Action::Key(KeyEvent::new(code, modifiers))
    }

    fn released(code: KeyCode) -> Action {
        let mut key = KeyEvent::new(code, KeyModifiers::NONE);
        key.kind = KeyEventKind::Release;
        Action::Key(key)
    }

    fn tick(app: &mut App, t0: Instant, millis: u64) -> Vec<Effect> {
        app.update(Action::Tick(t0 + Duration::from_millis(millis)))
    }

    fn running(app: &mut App, id: &str) {
        app.update(Action::State {
            session_id: id.into(),
            state: SessionState::Running,
        });
    }

    fn send(id: &str, text: &str) -> Effect {
        Effect::Send {
            session_id: id.into(),
            text: text.into(),
            mentions: Vec::new(),
        }
    }

    /// Normal mode: each key's effect on the input (text, cursor) and the
    /// effects it emits, applied in order to one app.
    #[test]
    fn normal_mode_editing_keys() {
        let (mut app, _) = attached();
        let none = KeyModifiers::NONE;
        let table: Vec<(Action, &str, (usize, usize))> = vec![
            (key(KeyCode::Char('a')), "a", (0, 1)),
            (key(KeyCode::Char('b')), "ab", (0, 2)),
            (key(KeyCode::Left), "ab", (0, 1)),
            (with(KeyCode::Enter, KeyModifiers::SHIFT), "a\nb", (1, 0)),
            (with(KeyCode::Enter, KeyModifiers::ALT), "a\n\nb", (2, 0)),
            (ctrl('j'), "a\n\n\nb", (3, 0)),
            (key(KeyCode::Backspace), "a\n\nb", (2, 0)),
            (key(KeyCode::Backspace), "a\nb", (1, 0)),
            (key(KeyCode::Delete), "a\n", (1, 0)),
            (key(KeyCode::Backspace), "a", (0, 1)),
            (key(KeyCode::Char(' ')), "a ", (0, 2)),
            (key(KeyCode::Char('c')), "a c", (0, 3)),
            (with(KeyCode::Left, KeyModifiers::CONTROL), "a c", (0, 2)),
            (with(KeyCode::Left, KeyModifiers::CONTROL), "a c", (0, 0)),
            (with(KeyCode::Right, KeyModifiers::CONTROL), "a c", (0, 1)),
            (key(KeyCode::End), "a c", (0, 3)),
            (key(KeyCode::Home), "a c", (0, 0)),
            (key(KeyCode::Right), "a c", (0, 1)),
            (
                with(KeyCode::Char('Z'), KeyModifiers::SHIFT),
                "aZ c",
                (0, 2),
            ),
            (with(KeyCode::Tab, none), "aZ c", (0, 2)),
        ];
        for (action, text, cursor) in table {
            let label = format!("{action:?}");
            assert_eq!(app.update(action), [], "{label}");
            assert_eq!(app.input_text(), text, "{label}");
            assert_eq!(app.cursor(), cursor, "{label}");
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
        }
    }

    #[test]
    fn enter_sends_the_input_and_up_recalls_it() {
        let (mut app, _) = attached();
        assert_eq!(app.update(key(KeyCode::Enter)), [], "empty input");
        typed(&mut app, "  ");
        assert_eq!(app.update(key(KeyCode::Enter)), [], "blank input");
        app.update(key(KeyCode::Esc));
        typed(&mut app, "hi");
        assert_eq!(app.update(key(KeyCode::Enter)), [send("s1", "hi")]);
        assert_eq!(app.input_text(), "");
        assert_eq!(app.update(key(KeyCode::Up)), []);
        assert_eq!(app.input_text(), "hi");
        assert_eq!(app.update(key(KeyCode::Down)), []);
        assert_eq!(app.input_text(), "");
    }

    #[test]
    fn released_keys_do_nothing() {
        let (mut app, _) = attached();
        typed(&mut app, "hi");
        assert_eq!(app.update(released(KeyCode::Enter)), []);
        assert_eq!(app.update(released(KeyCode::Char('x'))), []);
        assert_eq!(app.input_text(), "hi");
    }

    #[test]
    fn paste_inserts_all_its_lines() {
        let (mut app, _) = attached();
        assert_eq!(app.update(Action::Paste("one\r\ntwo".into())), []);
        assert_eq!(app.input_lines(), ["one", "two"]);
        assert_eq!(app.cursor(), (1, 3));
    }

    #[test]
    fn esc_interrupts_a_running_turn_or_clears_the_input() {
        let (mut app, _) = attached();
        typed(&mut app, "draft");
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert_eq!(app.input_text(), "");
        typed(&mut app, "kept");
        running(&mut app, "s1");
        assert_eq!(
            app.update(key(KeyCode::Esc)),
            [Effect::Interrupt {
                session_id: "s1".into()
            }]
        );
        assert_eq!(app.input_text(), "kept");
    }

    #[test]
    fn ctrl_c_interrupts_a_running_turn() {
        let (mut app, _) = attached();
        running(&mut app, "s1");
        let interrupt = Effect::Interrupt {
            session_id: "s1".into(),
        };
        assert_eq!(app.update(ctrl('c')), std::slice::from_ref(&interrupt));
        assert_eq!(app.update(ctrl('c')), [interrupt]);
    }

    #[test]
    fn ctrl_c_quits_when_pressed_twice_within_two_seconds() {
        let (mut app, t0) = attached();
        assert_eq!(app.update(ctrl('c')), []);
        assert!(app.status_message().is_some_and(|m| m.contains("Ctrl+C")));
        tick(&mut app, t0, 2_000);
        assert_eq!(app.update(ctrl('c')), [], "two seconds later is too late");
        tick(&mut app, t0, 3_900);
        assert_eq!(app.update(ctrl('c')), [Effect::Quit]);
        // Without a session at all it quits too.
        let (mut fresh, _) = self::app();
        fresh.update(ctrl('c'));
        assert_eq!(fresh.update(ctrl('c')), [Effect::Quit]);
    }

    #[test]
    fn ctrl_d_quits_only_with_an_empty_input() {
        let (mut app, _) = attached();
        typed(&mut app, "x");
        assert_eq!(app.update(ctrl('d')), []);
        assert_eq!(app.input_text(), "x");
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.update(ctrl('d')), [Effect::Quit]);
    }

    #[test]
    fn ctrl_w_closes_the_active_session_after_y() {
        let (mut app, _) = attached();
        assert_eq!(app.update(ctrl('w')), []);
        assert!(app.confirming_close());
        assert!(app.status_message().is_some_and(|m| m.contains("y/n")));
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [Effect::Close {
                session_id: "s1".into()
            }]
        );
        assert!(!app.confirming_close());
        assert_eq!(app.status_message(), None);
        assert_eq!(app.input_text(), "", "the y is not typed");
    }

    #[test]
    fn ctrl_w_is_cancelled_by_any_other_key() {
        let (mut app, _) = attached();
        for answer in [
            key(KeyCode::Char('n')),
            key(KeyCode::Esc),
            key(KeyCode::Enter),
        ] {
            app.update(ctrl('w'));
            assert_eq!(app.update(answer), []);
            assert!(!app.confirming_close());
            assert_eq!(app.status_message(), None);
            assert_eq!(app.input_text(), "");
        }
        // With no session there is nothing to close.
        let (mut fresh, _) = self::app();
        fresh.update(Action::Sessions(vec![]));
        assert_eq!(fresh.update(ctrl('w')), []);
        assert!(!fresh.confirming_close());
    }

    #[test]
    fn ctrl_n_starts_a_session_and_f1_shows_help() {
        let (mut app, _) = attached();
        assert_eq!(app.update(ctrl('n')), [Effect::Create { text: None }]);
        assert_eq!(app.update(key(KeyCode::F(1))), []);
        assert_eq!(app.mode(), &Mode::Help);
        // Any key closes help and does nothing else.
        assert_eq!(app.update(key(KeyCode::Char('q'))), []);
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.input_text(), "");
    }

    /// "s1" with ten user messages, in a 20x6 terminal: a 4-line
    /// transcript showing 19 wrapped lines (no header or status line).
    fn scrollable() -> (App, Instant) {
        let (mut app, t0) = attached();
        app.update(Action::Resize(20, 6));
        for seq in 1..=10 {
            app.update(event("s1", seq, user(&format!("m{seq}"))));
        }
        assert_eq!(app.transcript_height(), 4);
        assert_eq!(transcript::wrap(app.transcript(), 20).len(), 19);
        (app, t0)
    }

    /// "s1" with a finished shell call of `lines` lines of output, in a
    /// 40x12 terminal.
    fn with_output(lines: usize) -> (App, Instant) {
        let (mut app, t0) = attached();
        app.update(Action::Resize(40, 12));
        let out = (1..=lines)
            .map(|n| format!("l{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let call = AgentEvent::ToolCall {
            id: "c1".into(),
            name: "Bash".into(),
            kind: h7_protocol::event::ToolKind::Shell,
            input: serde_json::json!({"command": "x"}),
        };
        let result = AgentEvent::ToolResult {
            id: "c1".into(),
            output: serde_json::json!(out),
            is_error: false,
        };
        app.update(event("s1", 1, call));
        app.update(event("s1", 2, result));
        (app, t0)
    }

    #[test]
    fn browse_does_nothing_without_a_target() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, user("hi")));
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
        )));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn a_click_on_a_call_opens_it_and_another_closes_it() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let (mut app, _) = with_output(5);
        let width = app.transcript_columns();
        let rows = |app: &mut App| {
            app.active_entry_mut()
                .map(|s| s.transcript.scroll_rows(width))
                .unwrap_or(0)
        };
        let closed = rows(&mut app);
        let area = app.layout_in(Rect::new(0, 0, 40, 12)).transcript;
        let at = (area.y..area.bottom())
            .find(|&y| super::super::view::target_at(&app, area, y) == Some(0))
            .expect("the call's row is on screen");
        let click = |app: &mut App, row: u16| {
            app.update(Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 5,
                row,
                modifiers: KeyModifiers::NONE,
            }))
        };
        click(&mut app, at);
        let open = rows(&mut app);
        assert_eq!(open, closed + 6, "the result line and five lines");
        // A row of the open call closes it again; a row of nothing does nothing.
        let rows_of_the_call: Vec<u16> = (area.y..area.bottom())
            .filter(|&y| super::super::view::target_at(&app, area, y) == Some(0))
            .collect();
        let (head, child) = (rows_of_the_call[0], *rows_of_the_call.last().unwrap());
        assert!(child > head);
        click(&mut app, area.y);
        assert_eq!(rows(&mut app), open);
        click(&mut app, child);
        assert_eq!(rows(&mut app), closed);
    }

    #[test]
    fn browse_is_left_by_an_approval_and_has_two_hints() {
        let (mut app, _) = with_output(5);
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
        )));
        assert_eq!(app.mode(), &Mode::Browse { item: 0 });
        let hints: Vec<_> = app.hints().iter().map(|h| (h.key, h.word)).collect();
        assert_eq!(hints, [("enter", "expand"), ("esc", "back")]);
        app.update(event(
            "s1",
            3,
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "Bash".into(),
                kind: h7_protocol::event::ToolKind::Shell,
                input: serde_json::json!({"command": "y"}),
            },
        ));
        assert!(
            matches!(app.mode(), Mode::Approval { .. }),
            "{:?}",
            app.mode()
        );
    }

    #[test]
    fn expanding_keeps_the_scroll_offset_inside_the_new_range() {
        let (mut app, _) = with_output(30);
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
        )));
        // Open: the call, its result line and 30 rows.
        let width = app.transcript_columns();
        assert_eq!(
            app.active_entry_mut()
                .map(|s| s.transcript.scroll_rows(width)),
            Some(32)
        );
        for _ in 0..9 {
            app.update(Action::Key(KeyEvent::new(
                KeyCode::PageUp,
                KeyModifiers::NONE,
            )));
        }
        let far = app.scroll_offset();
        assert!(far > 0);
        // Closing again shrinks the range: the offset follows it down.
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
        )));
        // Collapsed again it fits the view: nothing to scroll.
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
    }

    #[test]
    fn browse_follows_its_item_through_eviction_and_leaves_on_a_switch() {
        let (mut app, _) = with_output(5);
        let seq = std::cell::Cell::new(10u64);
        let next = || {
            seq.set(seq.get() + 1);
            seq.get()
        };
        let note = |app: &mut App, n: usize| {
            for _ in 0..n {
                app.update(event(
                    "s1",
                    next(),
                    AgentEvent::Notice {
                        level: h7_protocol::event::NoticeLevel::Info,
                        text: "n".into(),
                    },
                ));
            }
        };
        // Fill the transcript: the tool is item 0, collapsible.
        note(&mut app, transcript::MAX_ITEMS - 1);
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
        )));
        assert_eq!(app.mode(), &Mode::Browse { item: 0 });
        // One more: the oldest 1000 go, including the tool.
        note(&mut app, 1);
        assert_eq!(app.mode(), &Mode::Normal, "its item was dropped");
        // A collapsible item that survives moves with its number.
        let call = |id: &str| AgentEvent::ToolCall {
            id: id.into(),
            name: "Bash".into(),
            kind: h7_protocol::event::ToolKind::Shell,
            input: serde_json::json!({"command": "x"}),
        };
        let done = |id: &str| AgentEvent::ToolResult {
            id: id.into(),
            output: serde_json::json!("a\nb\nc"),
            is_error: false,
        };
        let room = transcript::MAX_ITEMS - app.transcript().len() - 1;
        note(&mut app, room);
        app.update(event("s1", next(), call("late")));
        app.update(event("s1", next(), done("late")));
        assert_eq!(app.transcript().len(), transcript::MAX_ITEMS);
        app.update(Action::Key(KeyEvent::new(
            KeyCode::Up,
            KeyModifiers::CONTROL,
        )));
        let Mode::Browse { item } = *app.mode() else {
            panic!("{:?}", app.mode());
        };
        assert_eq!(item, transcript::MAX_ITEMS - 1);
        note(&mut app, 1);
        assert_eq!(
            app.mode(),
            &Mode::Browse {
                item: transcript::MAX_ITEMS - 1 - 1000
            }
        );
        assert!(matches!(
            app.transcript()[transcript::MAX_ITEMS - 1 - 1000],
            Item::Tool { .. }
        ));
        // Switching session leaves browse.
        app.update(Action::Sessions(vec![
            info("s1", "/work", 1, SessionState::Idle),
            info("s2", "/work", 2, SessionState::Idle),
        ]));
        app.update(Action::Created {
            session_id: "s2".into(),
        });
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn a_plugin_cannot_bind_ctrl_o() {
        assert_eq!(
            keys::Keymap::default().get("ctrl+o"),
            Some(keys::Action::ExpandAll)
        );
    }

    #[test]
    fn page_up_scrolls_a_page_and_stops_following() {
        let (mut app, _) = scrollable();
        assert!(app.following());
        assert_eq!(app.update(key(KeyCode::PageUp)), []);
        assert_eq!(app.scroll_offset(), 4);
        assert!(!app.following());
        // New lines do not move a scrolled view: the offset grows with them.
        app.update(event("s1", 11, user("new")));
        assert_eq!(app.scroll_offset(), 6);
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.scroll_offset(), 2);
        assert!(!app.following());
        app.update(key(KeyCode::PageDown));
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
        // Following, new lines keep the bottom in view.
        app.update(event("s1", 12, user("newer")));
        assert_eq!(app.scroll_offset(), 0);
    }

    /// The transcript drops its oldest items when it is full. A view
    /// scrolled up to them ends up at the new top; one scrolled up only a
    /// little stays where it is.
    #[test]
    fn a_scrolled_view_stays_inside_a_transcript_that_drops_its_oldest_items() {
        use transcript::MAX_ITEMS;
        let width = 20;
        for at_the_top in [true, false] {
            let (mut app, _) = attached();
            // Tall, so that a few pages reach the top.
            app.update(Action::Resize(width, 3_000));
            for seq in 1..=MAX_ITEMS as u64 {
                app.update(event("s1", seq, user("m")));
            }
            let height = usize::from(app.transcript_height());
            let lines = transcript::wrap(app.transcript(), width).len();
            let pages = if at_the_top { lines / height + 1 } else { 1 };
            for _ in 0..pages {
                app.update(key(KeyCode::PageUp));
            }
            let before = app.scroll_offset();
            assert_eq!(before, if at_the_top { lines - height } else { height });

            // The item that makes the transcript drop its oldest ones.
            app.update(event("s1", MAX_ITEMS as u64 + 1, user("m")));
            let lines = transcript::wrap(app.transcript(), width).len();
            assert!(app.transcript().len() < MAX_ITEMS);
            assert!(!app.following(), "top: {at_the_top}");
            if at_the_top {
                assert_eq!(app.scroll_offset(), lines - height);
            } else {
                // Still the same lines, give or take the new item's two.
                let offset = app.scroll_offset();
                assert!((before..=before + 2).contains(&offset), "{offset}");
            }
        }
    }

    #[test]
    fn scrolling_stops_at_the_top() {
        let (mut app, _) = scrollable();
        for _ in 0..10 {
            app.update(key(KeyCode::PageUp));
        }
        assert_eq!(app.scroll_offset(), 15);
        // A taller terminal shows more, so the top is nearer.
        app.update(Action::Resize(20, 12));
        assert_eq!(app.scroll_offset(), 9);
        app.update(Action::Resize(20, 40));
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
    }

    #[test]
    fn a_short_transcript_does_not_scroll() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, user("one")));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
    }

    #[test]
    fn end_jumps_to_the_bottom_and_resumes_following() {
        let (mut app, _) = scrollable();
        typed(&mut app, "ab");
        app.update(key(KeyCode::Home));
        app.update(key(KeyCode::PageUp));
        app.update(key(KeyCode::PageUp));
        assert_eq!(app.update(key(KeyCode::End)), []);
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
        assert_eq!(app.cursor(), (0, 0), "End went to the transcript");
        // Following already, End moves the input cursor.
        app.update(key(KeyCode::End));
        assert_eq!(app.cursor(), (0, 2));
        // Ctrl+End always goes to the bottom.
        app.update(key(KeyCode::PageUp));
        app.update(key(KeyCode::Home));
        app.update(with(KeyCode::End, KeyModifiers::CONTROL));
        assert!(app.following());
        assert_eq!(app.cursor(), (0, 0));
    }

    #[test]
    fn sending_returns_to_the_bottom() {
        let (mut app, _) = scrollable();
        app.update(key(KeyCode::PageUp));
        typed(&mut app, "x");
        app.update(key(KeyCode::Enter));
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
    }

    /// Sessions other clients started or closed are only in a fresh list.
    #[test]
    fn opening_the_switcher_asks_for_a_fresh_session_list() {
        let (mut app, _) = attached();
        assert_eq!(app.update(ctrl('s')), [Effect::RefreshSessions]);
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 0,
                filter: None
            }
        );
        // Not again for what happens inside it.
        assert_eq!(app.update(key(KeyCode::Down)), []);
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert_eq!(app.update(ctrl('s')), [Effect::RefreshSessions]);
    }

    #[test]
    fn the_switcher_filter_picks_among_the_matches() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![
            idle("s1", 3),
            idle("s2", 2),
            idle("s3", 1),
        ]));
        app.update(ctrl('s'));
        app.update(key(KeyCode::Char('/')));
        // `x` and `n` edit the filter now, they do not close or create.
        for c in "s3".chars() {
            assert_eq!(app.update(key(KeyCode::Char(c))), []);
        }
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 0,
                filter: Some("s3".into())
            }
        );
        // Selection 0 of the matches is the third session.
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Subscribe { session_id, .. } if session_id == "s3")),
            "{effects:?}"
        );
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn backspace_edits_the_switcher_filter_and_esc_clears_then_closes() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![idle("s1", 3), idle("s2", 2)]));
        app.update(ctrl('s'));
        app.update(key(KeyCode::Char('/')));
        app.update(key(KeyCode::Char('s')));
        app.update(key(KeyCode::Char('9')));
        assert!(app.switcher_ranked(Some("s9")).is_empty());
        // Nothing matches: Enter does nothing but close.
        let mut closed = app.clone();
        assert_eq!(closed.update(key(KeyCode::Enter)), []);
        assert_eq!(closed.mode(), &Mode::Normal);
        app.update(key(KeyCode::Backspace));
        assert_eq!(app.switcher_ranked(Some("s")).len(), 2);
        app.update(key(KeyCode::Esc));
        assert!(matches!(app.mode(), Mode::Switcher { filter: None, .. }));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn switcher_keys_move_switch_create_close_and_return() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![
            idle("s1", 3),
            idle("s2", 2),
            idle("s3", 1),
        ]));
        assert_eq!(app.update(ctrl('s')), [Effect::RefreshSessions]);
        let table: Vec<(Action, usize)> = vec![
            (key(KeyCode::Up), 0),
            (key(KeyCode::Down), 1),
            (key(KeyCode::Char('j')), 2),
            (key(KeyCode::Char('j')), 2),
            (key(KeyCode::Char('k')), 1),
            (key(KeyCode::Char('z')), 1),
        ];
        for (action, selected) in table {
            let label = format!("{action:?}");
            assert_eq!(app.update(action), [], "{label}");
            assert_eq!(
                app.mode(),
                &Mode::Switcher {
                    selected,
                    filter: None
                },
                "{label}"
            );
        }
        assert_eq!(
            app.update(key(KeyCode::Char('x'))),
            [Effect::Close {
                session_id: "s2".into()
            }]
        );
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 1,
                filter: None
            }
        );
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert_eq!(app.mode(), &Mode::Normal);
        app.update(ctrl('s'));
        assert_eq!(
            app.update(key(KeyCode::Char('n'))),
            [Effect::Create { text: None }]
        );
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.input_text(), "", "keys in the switcher are not typed");
    }

    #[test]
    fn approval_keys_answer_the_pending_approval() {
        let approve = |approval_id: &str, approved| Effect::Approve {
            session_id: "s1".into(),
            approval_id: approval_id.into(),
            approved,
        };
        for (answer, approved) in [
            (key(KeyCode::Char('y')), true),
            (key(KeyCode::Char('n')), false),
            (key(KeyCode::Esc), false),
        ] {
            let (mut app, _) = attached();
            app.update(event("s1", 1, request("a1")));
            past_guard(&mut app);
            let label = format!("{answer:?}");
            assert_eq!(app.update(answer), [approve("a1", approved)], "{label}");
            // Answered here: the prompt goes away before the resolution.
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
            assert_eq!(app.pending_approval(), None, "{label}");
            assert_eq!(app.input_text(), "", "{label}");
            app.update(event("s1", 2, resolved("a1", approved)));
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
        }
    }

    // ----- the agent's questions -----

    fn ask(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: question::QUESTION_TOOL.into(),
            kind: ToolKind::Other,
            input: json!({"questions": [
                {
                    "question": "What should the project be?",
                    "header": "Project",
                    "multiSelect": false,
                    "options": [
                        {"label": "Generative art", "description": "Patterns"},
                        {"label": "A game", "description": "Small"},
                    ],
                },
                {
                    "question": "Which tools?",
                    "header": "Stack",
                    "multiSelect": true,
                    "options": [
                        {"label": "plain JS", "description": "No build"},
                        {"label": "TypeScript", "description": "Types"},
                    ],
                },
            ]}),
        }
    }

    /// Attached to "s1" in permission mode `mode`, with a server that takes answers.
    fn asked_in(mode: &str) -> App {
        let (mut app, _) = app_with(&["turns", "approvals", "unsubscribe", "questions"]);
        let mut s1 = idle("s1", 2);
        s1.mode = Some(mode.into());
        app.update(Action::Sessions(vec![s1]));
        app.update(event("s1", 1, ask("q1")));
        app
    }

    fn flow(app: &App) -> &QuestionFlow {
        match app.mode() {
            Mode::Question(flow) => flow,
            other => panic!("no questions: {other:?}"),
        }
    }

    #[test]
    fn questions_open_the_picker_not_the_approval_card() {
        let app = asked_in("default");
        assert_eq!(flow(&app).approval_id, "q1");
        assert_eq!(flow(&app).current().header, "Project");
        assert_eq!(app.pending_approval(), None);
        assert!(!app.approval_bar());
        assert_eq!(app.card_rows(80), 0);
    }

    #[test]
    fn questions_are_asked_in_bypass_and_auto_too() {
        for mode in ["bypassPermissions", "auto", "acceptEdits"] {
            let app = asked_in(mode);
            assert!(matches!(app.mode(), Mode::Question(_)), "{mode}");
        }
    }

    #[test]
    fn answering_every_question_sends_the_answers() {
        let mut app = asked_in("default");
        // No guard: the first key already counts, and y is not an answer.
        app.update(key(KeyCode::Down));
        assert_eq!(app.update(key(KeyCode::Enter)), []);
        assert_eq!(flow(&app).at, 1);
        app.update(key(KeyCode::Char(' ')));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Char(' ')));
        let effects = app.update(key(KeyCode::Enter));
        assert_eq!(
            effects,
            [Effect::Answer {
                session_id: "s1".into(),
                approval_id: "q1".into(),
                answers: BTreeMap::from([
                    (
                        "What should the project be?".to_owned(),
                        "A game".to_owned()
                    ),
                    ("Which tools?".to_owned(), "plain JS, TypeScript".to_owned()),
                ]),
            }]
        );
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.input_text(), "", "nothing was typed into the input");
        app.update(event("s1", 2, resolved("q1", true)));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn other_lets_the_user_type_an_answer() {
        let mut app = asked_in("default");
        app.update(key(KeyCode::Up)); // Other…
        app.update(key(KeyCode::Enter));
        for c in "a zine".chars() {
            app.update(key(KeyCode::Char(c)));
        }
        app.update(Action::Paste("!".into()));
        assert_eq!(flow(&app).typing.as_deref(), Some("a zine!"));
        app.update(key(KeyCode::Enter));
        let effects = app.update(key(KeyCode::Enter));
        let [Effect::Answer { answers, .. }] = effects.as_slice() else {
            panic!("{effects:?}")
        };
        assert_eq!(answers["What should the project be?"], "a zine!");
        assert_eq!(answers["Which tools?"], "plain JS");
        assert_eq!(app.input_text(), "");
    }

    #[test]
    fn esc_dismisses_the_questions_with_a_deny() {
        let mut app = asked_in("bypassPermissions");
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
        assert_eq!(
            app.update(key(KeyCode::Esc)),
            [Effect::Approve {
                session_id: "s1".into(),
                approval_id: "q1".into(),
                approved: false,
            }]
        );
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn a_server_without_answers_shows_questions_as_an_approval() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, ask("q1")));
        assert!(
            matches!(app.mode(), Mode::Approval { .. }),
            "{:?}",
            app.mode()
        );
        assert!(app.pending_approval().is_some());
    }

    #[test]
    fn v_toggles_the_full_input_and_the_next_approval_follows() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(event("s1", 2, request("a2")));
        past_guard(&mut app);
        assert_eq!(app.update(key(KeyCode::Char('v'))), []);
        assert!(app.pending_approval().is_some_and(|p| p.show_full));
        app.update(key(KeyCode::Char('v')));
        assert!(app.pending_approval().is_some_and(|p| !p.show_full));
        app.update(key(KeyCode::Char('v')));
        app.update(key(KeyCode::Char('y')));
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "a2".into()
            }
        );
        assert!(app.pending_approval().is_some_and(|p| !p.show_full));
        // The answer keys are not typed into the input.
        assert_eq!(app.input_text(), "");
    }

    fn approve(session_id: &str, approval_id: &str, approved: bool) -> Effect {
        Effect::Approve {
            session_id: session_id.into(),
            approval_id: approval_id.into(),
            approved,
        }
    }

    fn approval_mode(id: &str) -> Mode {
        Mode::Approval {
            approval_id: id.into(),
        }
    }

    /// Moves the model's clock `millis` ms on.
    fn later(app: &mut App, millis: u64) -> Vec<Effect> {
        let now = app.now + Duration::from_millis(millis);
        app.update(Action::Tick(now))
    }

    /// Moves the model's clock past the approval keys' guard.
    fn past_guard(app: &mut App) {
        later(app, 1_000);
    }

    #[test]
    fn enter_never_answers_an_approval() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        past_guard(&mut app);
        for enter in [
            key(KeyCode::Enter),
            with(KeyCode::Enter, KeyModifiers::SHIFT),
            with(KeyCode::Enter, KeyModifiers::ALT),
            with(KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            let label = format!("{enter:?}");
            assert_eq!(app.update(enter), [], "{label}");
            assert_eq!(app.mode(), &approval_mode("a1"), "{label}");
        }
    }

    #[test]
    fn approval_keys_do_nothing_for_a_second_after_the_bar_appears() {
        let (mut app, _) = attached();
        typed(&mut app, "next ");
        app.update(event("s1", 1, request("a1")));
        later(&mut app, 999);
        for answer in [
            key(KeyCode::Char('y')),
            key(KeyCode::Char('n')),
            key(KeyCode::Esc),
            key(KeyCode::Char('v')),
        ] {
            let label = format!("{answer:?}");
            assert_eq!(app.update(answer), [], "{label}");
            assert_eq!(app.mode(), &approval_mode("a1"), "{label}");
        }
        assert!(app.pending_approval().is_some_and(|p| !p.show_full));
        // What was typed meanwhile is kept in the input, not lost.
        assert_eq!(app.input_text(), "next ynv");
        // The typing restarted the guard: the keys answer a full second
        // after the last letter.
        later(&mut app, 999);
        assert_eq!(app.update(key(KeyCode::Char('y'))), []);
        assert_eq!(app.input_text(), "next ynvy");
        later(&mut app, 1000);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
        assert_eq!(app.input_text(), "next ynvy");
    }

    #[test]
    fn typing_on_past_the_guard_never_answers_mid_word() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        // Still typing a sentence well after the bar appeared.
        later(&mut app, 1500);
        typed(&mut app, "an");
        later(&mut app, 100);
        assert_eq!(app.update(key(KeyCode::Char('y'))), []);
        later(&mut app, 100);
        assert_eq!(app.update(key(KeyCode::Char('n'))), []);
        assert_eq!(app.mode(), &approval_mode("a1"));
        assert_eq!(app.input_text(), "anyn");
        // A deliberate y after a pause answers.
        later(&mut app, 1000);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
    }

    #[test]
    fn the_next_approval_starts_its_own_guard() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(event("s1", 2, request("a2")));
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
        assert_eq!(app.mode(), &approval_mode("a2"));
        // A second y right after the first does not answer a2.
        assert_eq!(app.update(key(KeyCode::Char('y'))), []);
        assert_eq!(app.mode(), &approval_mode("a2"));
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('n'))),
            [approve("s1", "a2", false)]
        );
    }

    #[test]
    fn other_keys_type_into_the_input_while_an_approval_waits() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        past_guard(&mut app);
        typed(&mut app, "ok");
        app.update(with(KeyCode::Enter, KeyModifiers::SHIFT));
        typed(&mut app, "b");
        app.update(key(KeyCode::Backspace));
        app.update(Action::Paste("pasted".into()));
        assert_eq!(app.input_text(), "ok\npasted");
        assert_eq!(app.mode(), &approval_mode("a1"));
    }

    #[test]
    fn a_failed_answer_brings_the_prompt_back() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        past_guard(&mut app);
        app.update(key(KeyCode::Char('y')));
        assert_eq!(app.mode(), &Mode::Normal);
        app.update(failed(approve("s1", "a1", true), "approval not pending"));
        assert_eq!(app.mode(), &approval_mode("a1"));
        assert_eq!(app.status_message(), Some("approval not pending"));
    }

    #[test]
    fn a_failed_answer_restores_only_that_prompt() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(event("s1", 2, request("a2")));
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('n'))),
            [approve("s1", "a2", false)]
        );
        assert_eq!(app.mode(), &Mode::Normal);
        // Some other request failing restores nothing.
        app.update(failed(send("s1", "hi"), "send failed"));
        assert_eq!(app.mode(), &Mode::Normal);
        assert_eq!(app.status_message(), Some("send failed"));
        // The second answer failing brings back the second prompt only.
        app.update(failed(approve("s1", "a2", false), "busy"));
        assert_eq!(app.mode(), &approval_mode("a2"));
        past_guard(&mut app);
        app.update(key(KeyCode::Char('y')));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn the_same_approval_id_in_two_sessions_is_answered_separately() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(event("s2", 1, request("a1")));
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
        assert_eq!(app.mode(), &Mode::Normal);
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
        assert_eq!(app.status_facts().session_id, Some("s2"));
        assert_eq!(app.mode(), &approval_mode("a1"), "s2's a1 is unanswered");
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('n'))),
            [approve("s2", "a1", false)]
        );
        // Resolving s2's a1 does not bring back s1's.
        app.update(event("s2", 2, resolved("a1", false)));
        app.update(ctrl('s'));
        app.update(key(KeyCode::Up));
        app.update(key(KeyCode::Enter));
        assert_eq!(app.status_facts().session_id, Some("s1"));
        assert_eq!(app.mode(), &Mode::Normal, "s1's a1 is still answered");
    }

    #[test]
    fn ctrl_s_from_approval_mode_opens_the_switcher_and_esc_returns() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        assert_eq!(app.update(ctrl('s')), [Effect::RefreshSessions]);
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 0,
                filter: None
            }
        );
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert_eq!(app.mode(), &approval_mode("a1"));
        // Switching to a session without an approval leaves Approval mode.
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    // ----- Step 6: idle -----

    #[test]
    fn idle_time_starts_the_screensaver() {
        let (mut app, t0) = attached();
        assert_eq!(tick(&mut app, t0, 299_999), []);
        assert_eq!(app.mode(), &Mode::Normal);
        // It asks for a fresh list at once, for its count.
        assert_eq!(tick(&mut app, t0, 300_000), [Effect::RefreshSessions]);
        assert_eq!(app.mode(), &Mode::Screensaver);
    }

    #[test]
    fn the_screensaver_counts_every_session_and_those_at_work_or_waiting() {
        let (mut app, _) = attached();
        let census = |sessions, running, waiting| Census {
            sessions,
            running,
            waiting,
        };
        assert_eq!(app.saver_census(), census(2, 0, 0));
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        assert_eq!(app.saver_census(), census(2, 1, 0));
        // A running session that waits for an approval counts as waiting.
        app.update(event("s1", 1, request("a1")));
        assert_eq!(app.saver_census(), census(2, 0, 1));
        app.update(event("s1", 2, resolved("a1", true)));
        assert_eq!(app.saver_census(), census(2, 1, 0));
        // Other sessions are known from the list; exited ones do not count.
        let mut waiting = info("s3", CWD, 3, SessionState::Running);
        waiting.pending_approvals = 1;
        app.update(Action::Sessions(vec![
            info("s1", CWD, 2, SessionState::Running),
            info("s2", CWD, 1, SessionState::Exited),
            waiting,
            info("s4", CWD, 4, SessionState::Starting),
        ]));
        assert_eq!(app.saver_census(), census(3, 2, 1));
    }

    #[test]
    fn the_screensaver_keeps_its_count_fresh_while_it_shows() {
        let (mut app, t0) = attached();
        assert_eq!(tick(&mut app, t0, 300_000), [Effect::RefreshSessions]);
        assert_eq!(tick(&mut app, t0, 304_999), []);
        assert_eq!(tick(&mut app, t0, 305_000), [Effect::RefreshSessions]);
        assert_eq!(tick(&mut app, t0, 305_250), []);
        // A session another window started shows up in the count.
        app.update(Action::Sessions(vec![
            idle("s1", 2),
            idle("s2", 1),
            info("s3", CWD, 3, SessionState::Running),
        ]));
        assert_eq!(app.mode(), &Mode::Screensaver);
        assert_eq!(app.saver_census().sessions, 3);
        assert_eq!(app.saver_census().running, 1);
        // Back from it, no more lists.
        app.update(key(KeyCode::Enter));
        assert_eq!(app.mode(), &Mode::Normal);
        let mut later = Vec::new();
        for millis in (305_250..309_000).step_by(250) {
            later.extend(tick(&mut app, t0, millis));
        }
        assert_eq!(later, []);
    }

    #[test]
    fn no_screensaver_when_idle_is_disabled() {
        let t0 = Instant::now();
        let mut app = App::new(PathBuf::from(CWD), Vec::new(), None, t0);
        tick(&mut app, t0, 10_000_000);
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn no_screensaver_while_an_approval_waits() {
        let (mut app, t0) = attached();
        app.update(event("s1", 1, request("a1")));
        tick(&mut app, t0, 1_000_000);
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "a1".into()
            }
        );
        // An approval for another session does not keep it away.
        let (mut app, t0) = attached();
        app.update(event("s2", 1, request("b1")));
        tick(&mut app, t0, 1_000_000);
        assert_eq!(app.mode(), &Mode::Screensaver);
    }

    #[test]
    fn a_key_leaves_the_screensaver_and_is_consumed() {
        for leave in [
            key(KeyCode::Enter),
            key(KeyCode::Char('x')),
            ctrl('c'),
            Action::Paste("pasted".into()),
            mouse(MouseEventKind::Moved),
            mouse(MouseEventKind::Down(MouseButton::Left)),
            mouse(MouseEventKind::ScrollUp),
            Action::FocusGained,
        ] {
            let (mut app, t0) = scrollable();
            typed(&mut app, "draft");
            tick(&mut app, t0, 300_000);
            assert_eq!(app.mode(), &Mode::Screensaver);
            let label = format!("{leave:?}");
            assert_eq!(app.update(leave), [], "{label}");
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
            assert_eq!(app.input_text(), "draft", "{label}");
            assert_eq!(app.scroll_offset(), 0, "{label}");
            // The idle timer starts again from the last tick.
            tick(&mut app, t0, 599_999);
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
            tick(&mut app, t0, 600_000);
            assert_eq!(app.mode(), &Mode::Screensaver, "{label}");
        }
    }

    #[test]
    fn a_released_key_does_not_leave_the_screensaver() {
        let (mut app, t0) = attached();
        tick(&mut app, t0, 300_000);
        app.update(released(KeyCode::Enter));
        assert_eq!(app.mode(), &Mode::Screensaver);
    }

    #[test]
    fn activity_resets_the_idle_timer() {
        for activity in [
            key(KeyCode::Char('a')),
            Action::Paste("p".into()),
            mouse(MouseEventKind::Moved),
            mouse(MouseEventKind::ScrollDown),
            Action::FocusGained,
        ] {
            let (mut app, t0) = attached();
            tick(&mut app, t0, 200_000);
            let label = format!("{activity:?}");
            app.update(activity);
            tick(&mut app, t0, 499_999);
            assert_eq!(app.mode(), &Mode::Normal, "{label}");
            tick(&mut app, t0, 500_000);
            assert_eq!(app.mode(), &Mode::Screensaver, "{label}");
        }
    }

    #[test]
    fn events_are_applied_during_the_screensaver() {
        let (mut app, t0) = attached();
        tick(&mut app, t0, 300_000);
        app.update(event("s1", 1, user("while away")));
        assert_eq!(app.mode(), &Mode::Screensaver);
        assert_eq!(
            app.transcript(),
            [Item::User {
                text: "while away".into(),
                turn: None
            }]
        );
        // An approval for the active session ends it.
        app.update(event("s1", 2, request("a1")));
        assert_eq!(
            app.mode(),
            &Mode::Approval {
                approval_id: "a1".into()
            }
        );
    }

    #[test]
    fn the_screensaver_returns_to_the_mode_it_interrupted() {
        let (mut app, t0) = attached();
        app.update(key(KeyCode::F(1)));
        tick(&mut app, t0, 300_000);
        assert_eq!(app.mode(), &Mode::Screensaver);
        app.update(key(KeyCode::Char('x')));
        assert_eq!(app.mode(), &Mode::Help);
    }

    // ----- Step 7: failures -----

    fn suspended(id: &str, created_at_ms: u64) -> SessionInfo {
        SessionInfo {
            suspended: true,
            resumable: true,
            ..idle(id, created_at_ms)
        }
    }

    #[test]
    fn opening_a_suspended_session_resumes_it_and_says_so_until_it_is_back() {
        let (mut app, _) = app_with(&["turns", "approvals", "unsubscribe", "resume"]);
        let effects = app.update(Action::Sessions(vec![suspended("s1", 2), idle("s2", 1)]));
        let resume = Effect::Resume {
            session_id: "s1".into(),
        };
        assert_eq!(effects, [subscribe("s1", 0), resume.clone()]);
        assert_eq!(app.phase(), Phase::Resuming);
        assert!(app.animating());
        app.update(event(
            "s1",
            1,
            AgentEvent::SessionResumed {
                backend_session_id: None,
                fresh: false,
            },
        ));
        assert_eq!(app.phase(), Phase::Idle);
        assert!(!app.sessions()[0].suspended);

        // The server stops again: the session is suspended once more, and
        // opening it again resumes it again.
        app.update(event(
            "s1",
            2,
            AgentEvent::SessionSuspended {
                reason: "server_stop".into(),
            },
        ));
        assert!(app.sessions()[0].suspended);
        assert_eq!(app.wake("s1"), Some(resume));
        assert_eq!(app.wake("s1"), None, "asked once");
    }

    #[test]
    fn a_failed_or_answered_resume_stops_the_spinner() {
        let (mut app, _) = app_with(&["turns", "resume"]);
        app.update(Action::Sessions(vec![suspended("s1", 2)]));
        assert_eq!(app.phase(), Phase::Resuming);
        app.update(failed(
            Effect::Resume {
                session_id: "s1".into(),
            },
            "boom",
        ));
        assert_eq!(app.phase(), Phase::Idle);
        assert_eq!(app.status_message(), Some("boom"));

        let (mut app, _) = app_with(&["turns", "resume"]);
        app.update(Action::Sessions(vec![suspended("s1", 2)]));
        app.update(Action::Resumed {
            session_id: "s1".into(),
        });
        assert_eq!(app.phase(), Phase::Idle);
        assert!(!app.sessions()[0].suspended);
    }

    #[test]
    fn without_the_capability_a_suspended_session_is_only_followed() {
        let (mut app, _) = app();
        let effects = app.update(Action::Sessions(vec![suspended("s1", 2)]));
        assert_eq!(effects, [subscribe("s1", 0)]);
        assert_eq!(app.phase(), Phase::Idle);
    }

    #[test]
    fn a_reconnection_follows_the_session_from_its_last_event() {
        let (mut app, _) = app_with(&["turns", "unsubscribe", "resume", "commands"]);
        app.update(Action::Sessions(vec![idle("s1", 2)]));
        app.update(event("s1", 1, user("hi")));
        app.update(event("s1", 2, user("again")));
        assert_eq!(app.update(Action::Reconnecting), []);
        assert_eq!(app.phase(), Phase::Reconnecting);
        assert!(!app.disconnected());
        assert_eq!(
            app.update(Action::Reconnected),
            [
                Effect::RefreshSessions,
                subscribe("s1", 2),
                Effect::ListCommands
            ]
        );
        assert_eq!(app.phase(), Phase::Idle);
        // A reconnection that gave up is a disconnection.
        app.update(Action::Reconnecting);
        app.update(Action::Disconnected);
        assert!(app.disconnected());
        assert_ne!(app.phase(), Phase::Reconnecting);
    }

    #[test]
    fn disconnection_is_sticky_and_the_next_key_quits() {
        let (mut app, t0) = attached();
        assert_eq!(app.update(Action::Disconnected), []);
        assert!(app.disconnected());
        assert_eq!(app.status_message(), Some(DISCONNECTED_MESSAGE));
        tick(&mut app, t0, 3_600_000);
        assert_eq!(app.mode(), &Mode::Normal, "no screensaver over it");
        app.update(failed(Effect::RefreshSessions, "late failure"));
        assert_eq!(app.status_message(), Some(DISCONNECTED_MESSAGE));
        assert_eq!(app.update(released(KeyCode::Char('a'))), []);
        assert_eq!(app.update(key(KeyCode::Char('a'))), [Effect::Quit]);
    }

    #[test]
    fn disconnection_ends_the_screensaver_and_quits_from_any_mode() {
        let (mut app, t0) = attached();
        tick(&mut app, t0, 300_000);
        app.update(Action::Disconnected);
        assert_eq!(app.mode(), &Mode::Normal);
        let (mut app, _) = attached();
        app.update(event("s1", 1, request("a1")));
        app.update(Action::Disconnected);
        assert_eq!(app.update(key(KeyCode::Char('y'))), [Effect::Quit]);
    }

    #[test]
    fn a_failed_request_is_shown_for_five_seconds() {
        let (mut app, t0) = attached();
        tick(&mut app, t0, 1_000);
        assert_eq!(app.update(failed(send("s1", "x"), "no such session")), []);
        assert_eq!(app.status_message(), Some("no such session"));
        tick(&mut app, t0, 5_999);
        assert_eq!(app.status_message(), Some("no such session"));
        tick(&mut app, t0, 6_000);
        assert_eq!(app.status_message(), None);
    }

    // ----- Fix round 1 -----

    fn mouse(kind: MouseEventKind) -> Action {
        Action::Mouse(MouseEvent {
            kind,
            column: 3,
            row: 2,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn the_mouse_wheel_scrolls_three_lines() {
        let (mut app, _) = scrollable();
        assert_eq!(app.update(mouse(MouseEventKind::ScrollUp)), []);
        assert_eq!(app.scroll_offset(), 3);
        assert!(!app.following());
        app.update(mouse(MouseEventKind::ScrollUp));
        assert_eq!(app.scroll_offset(), 6);
        // Other mouse events do not scroll.
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            assert_eq!(app.update(mouse(kind)), [], "{kind:?}");
            assert_eq!(app.scroll_offset(), 6, "{kind:?}");
        }
        app.update(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.scroll_offset(), 3);
        assert!(!app.following());
        app.update(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.scroll_offset(), 0);
        assert!(app.following());
        app.update(mouse(MouseEventKind::ScrollDown));
        assert_eq!(app.scroll_offset(), 0);
        // Stops at the top, like paging.
        for _ in 0..10 {
            app.update(mouse(MouseEventKind::ScrollUp));
        }
        assert_eq!(app.scroll_offset(), 15);
        assert_eq!(app.input_text(), "");
    }

    #[test]
    fn enter_on_an_exited_session_keeps_the_input() {
        let (mut app, _) = attached();
        app.update(event("s1", 1, AgentEvent::SessionExited { code: Some(0) }));
        typed(&mut app, "hello");
        assert_eq!(app.update(key(KeyCode::Enter)), []);
        assert_eq!(app.input_text(), "hello");
        assert_eq!(
            app.status_message(),
            Some("session has exited — /new starts a new one")
        );
        assert_eq!(app.update(ctrl('n')), [Effect::Create { text: None }]);
    }

    #[test]
    fn esc_while_the_session_is_starting_does_nothing() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![info(
            "s1",
            CWD,
            1,
            SessionState::Starting,
        )]));
        typed(&mut app, "draft");
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert_eq!(app.input_text(), "draft");
    }

    #[test]
    fn a_pending_ctrl_w_is_cancelled_by_an_arriving_approval() {
        let (mut app, _) = attached();
        app.update(ctrl('w'));
        assert!(app.confirming_close());
        app.update(event("s1", 1, request("a1")));
        assert!(!app.confirming_close());
        assert_eq!(app.status_message(), None);
        assert_eq!(app.mode(), &approval_mode("a1"));
        // The y answers the approval, not the close question.
        past_guard(&mut app);
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            [approve("s1", "a1", true)]
        );
    }

    /// A switch to another session (here: one this UI started earlier) takes
    /// the Ctrl+W question away with the session it was about.
    #[test]
    fn a_pending_ctrl_w_is_cancelled_by_a_switch_to_another_session() {
        let (mut app, _) = attached();
        app.update(ctrl('w'));
        assert!(app.confirming_close());
        app.update(Action::Created {
            session_id: "s2".into(),
        });
        assert!(!app.confirming_close());
        assert_eq!(app.status_message(), None);
        typed(&mut app, "y");
        assert_eq!(app.input_text(), "y", "the y is typed, not an answer");
    }

    #[test]
    fn disconnection_cancels_a_pending_ctrl_w() {
        let (mut app, _) = attached();
        app.update(ctrl('w'));
        app.update(Action::Disconnected);
        assert!(!app.confirming_close());
        assert_eq!(app.status_message(), Some(DISCONNECTED_MESSAGE));
        assert_eq!(app.update(key(KeyCode::Char('y'))), [Effect::Quit]);
    }

    #[test]
    fn a_pending_ctrl_w_is_cancelled_when_its_session_leaves_the_list() {
        let (mut app, _) = attached();
        app.update(ctrl('w'));
        assert!(app.confirming_close());
        app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 1)]));
        assert!(app.confirming_close(), "still listed");
        app.update(Action::Sessions(vec![idle("s2", 1)]));
        assert!(!app.confirming_close());
        assert_eq!(app.status_message(), None);
        typed(&mut app, "y");
        assert_eq!(app.input_text(), "y", "the y is typed, not an answer");
    }

    #[test]
    fn the_switcher_selection_is_clamped_when_the_list_shrinks() {
        let (mut app, _) = app();
        app.update(Action::Sessions(vec![
            idle("s1", 3),
            idle("s2", 2),
            idle("s3", 1),
        ]));
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Down));
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 2,
                filter: None
            }
        );
        app.update(Action::Sessions(vec![idle("s1", 3), idle("s2", 2)]));
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 1,
                filter: None
            }
        );
        app.update(Action::Sessions(vec![]));
        assert_eq!(
            app.mode(),
            &Mode::Switcher {
                selected: 0,
                filter: None
            }
        );
        assert_eq!(app.update(key(KeyCode::Enter)), []);
        assert_eq!(app.update(key(KeyCode::Char('x'))), []);
    }

    #[test]
    fn token_totals_saturate() {
        let (mut app, _) = attached();
        let usage = AgentEvent::Usage {
            input_tokens: u64::MAX,
            output_tokens: u64::MAX - 1,
            cost_usd: None,
            context_tokens: None,
            context_window: None,
        };
        app.update(event("s1", 1, usage.clone()));
        app.update(event("s1", 2, usage));
        let facts = app.status_facts();
        assert_eq!(
            (facts.input_tokens, facts.output_tokens),
            (u64::MAX, u64::MAX)
        );
    }

    #[test]
    fn text_typed_or_pasted_is_sanitised() {
        let (mut app, _) = attached();
        app.update(Action::Paste("a\tb\u{1b}[0m\r\nc\rd\u{85}".into()));
        assert_eq!(app.input_text(), "a    b\u{FFFD}[0m\nc\nd\u{FFFD}");
        app.update(key(KeyCode::Char('\u{7}')));
        assert_eq!(app.input_text(), "a    b\u{FFFD}[0m\nc\nd\u{FFFD}\u{FFFD}");
        assert_eq!(app.cursor(), (2, 3));
    }

    #[test]
    fn input_layout_wraps_long_lines_by_display_cells() {
        let (mut app, _) = attached();
        assert_eq!(app.input_layout(10), (1, 0, 0));
        assert_eq!(app.input_rows(10), [""]);
        typed(&mut app, "abcdefghijkl");
        assert_eq!(app.input_layout(10), (2, 1, 2));
        assert_eq!(app.input_rows(10), ["abcdefghij", "kl"]);
        app.update(key(KeyCode::Home));
        assert_eq!(app.input_layout(10), (2, 0, 0));
        // A full row with the cursor at its end puts the cursor on a new row.
        let (mut app, _) = attached();
        typed(&mut app, "abcdefghij");
        assert_eq!(app.input_layout(10), (2, 1, 0));
        assert_eq!(app.input_rows(10), ["abcdefghij", ""]);
        app.update(key(KeyCode::Left));
        assert_eq!(app.input_layout(10), (1, 0, 9));
        // Wide characters are not split across rows.
        let (mut app, _) = attached();
        typed(&mut app, "你好世界你");
        assert_eq!(app.input_layout(5), (3, 2, 2));
        assert_eq!(app.input_rows(5), ["你好", "世界", "你"]);
        app.update(key(KeyCode::Left));
        assert_eq!(app.input_layout(5), (3, 2, 0));
        // Newlines and wrapping together.
        let (mut app, _) = attached();
        app.update(Action::Paste("abcdef\nxy".into()));
        assert_eq!(app.input_layout(4), (3, 2, 2));
        assert_eq!(app.input_rows(4), ["abcd", "ef", "xy"]);
    }

    #[test]
    fn input_layout_scrolls_to_keep_the_cursor_visible() {
        let (mut app, _) = attached();
        // Typed with Shift+Enter: a paste this long would become a token.
        for (i, c) in "0123456789".chars().enumerate() {
            if i > 0 {
                app.update(Action::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::SHIFT,
                )));
            }
            typed(&mut app, &c.to_string());
        }
        assert_eq!(app.input_layout(20), (MAX_INPUT_LINES, 7, 1));
        assert_eq!(app.input_rows(20), ["2", "3", "4", "5", "6", "7", "8", "9"]);
        for _ in 0..9 {
            app.update(key(KeyCode::Up));
        }
        assert_eq!(app.cursor(), (0, 1));
        assert_eq!(app.input_layout(20), (MAX_INPUT_LINES, 0, 1));
        assert_eq!(app.input_rows(20)[0], "0");
        assert_eq!(app.input_rows(20).len(), 8);
    }

    #[test]
    fn the_transcript_height_counts_wrapped_input_rows() {
        let (mut app, _) = attached();
        app.update(Action::Resize(20, 9));
        assert_eq!(app.transcript_height(), 7);
        // 30 cells in a 17-cell input (20 columns less the prompt).
        typed(&mut app, &"x".repeat(30));
        assert_eq!(app.input_height(), 2);
        assert_eq!(app.transcript_height(), 6);
        app.update(event("s1", 1, request("a1")));
        assert_eq!(
            app.transcript_height(),
            2,
            "the card takes four rows of ten"
        );
        assert_eq!(input_width(20), 17);
        assert_eq!(input_width(1), 1);
    }

    #[test]
    fn streaming_while_scrolled_up_rewraps_only_the_changed_item() {
        let (mut app, _) = attached();
        app.update(Action::Resize(40, 12));
        for seq in 1..=1_000 {
            app.update(event("s1", seq, user(&format!("message {seq}"))));
        }
        app.update(key(KeyCode::PageUp));
        let offset = app.scroll_offset();
        assert!(offset > 0 && !app.following());
        let before = transcript::wrap(app.transcript(), 40).len();
        transcript::reset_wrap_calls();
        for seq in 1_001..=1_100 {
            app.update(event(
                "s1",
                seq,
                AgentEvent::AssistantText {
                    text: format!("word{seq} "),
                    partial: true,
                },
            ));
            app.update(key(KeyCode::PageUp));
            app.update(key(KeyCode::PageDown));
        }
        let calls = transcript::wrap_calls();
        assert!(calls <= 200, "{calls} items wrapped for 100 chunks");
        // The view still stays on the same lines as they arrive.
        let after = transcript::wrap(app.transcript(), 40).len();
        assert!(after > before + 1, "the streamed text wraps");
        assert_eq!(app.scroll_offset(), offset + after - before);
        assert!(!app.following());
    }

    #[test]
    fn history_keeps_the_newest_thousand_entries() {
        let mut input = Input::default();
        for n in 0..1_005 {
            input.insert_str(&format!("entry {n}"));
            input.take();
        }
        assert_eq!(input.history.len(), 1_000);
        assert_eq!(input.history.first().map(String::as_str), Some("entry 5"));
        assert_eq!(input.history.last().map(String::as_str), Some("entry 1004"));
    }

    /// An app with `capabilities`, attached to session "s1".
    fn attached_with(capabilities: &[&str]) -> App {
        let (mut app, _) = app_with(capabilities);
        let effects = app.update(Action::Sessions(vec![idle("s1", 2)]));
        assert!(effects.contains(&subscribe("s1", 0)), "{effects:?}");
        app
    }

    fn cmd_info(name: &str, description: &str) -> CommandInfo {
        CommandInfo {
            name: name.into(),
            description: description.into(),
            plugin: "p".into(),
            args: vec![],
        }
    }

    fn segment(plugin: &str, text: &str) -> StatusSegment {
        StatusSegment {
            plugin: plugin.into(),
            text: text.into(),
        }
    }

    #[test]
    fn only_registered_commands_are_commands() {
        let known = ["help", "model", "permissions", "notes"];
        assert_eq!(
            command_of("/notes add x", &known),
            Some(("notes".into(), "add x".into()))
        );
        assert_eq!(
            command_of("/notes  add milk ", &known),
            Some(("notes".into(), "add milk".into()))
        );
        assert_eq!(command_of("/usr/bin is missing", &known), None);
        assert_eq!(
            command_of("/compact", &known),
            None,
            "an agent's own command goes to the agent"
        );
        assert_eq!(command_of("//notes", &known), None);
        assert_eq!(command_of("/", &known), None);
        assert_eq!(command_of("/notesx", &known), None);
        assert_eq!(command_of("hello /notes", &known), None);
        assert_eq!(command_of("/Notes", &known), None);
    }

    fn focus_reports(effects: &[Effect]) -> Vec<(bool, Option<&str>)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::ReportFocus(p) => Some((p.focused, p.session_id.as_deref())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_window_reports_its_focus_and_session_when_they_change() {
        let (mut app, t0) = app_with(&["ui", "ui_focus"]);
        let effects = app.update(Action::Sessions(vec![idle("s1", 2)]));
        assert_eq!(
            focus_reports(&effects),
            [(false, Some("s1"))],
            "unknown: unfocused"
        );
        assert_eq!(
            focus_reports(&app.update(Action::Tick(t0))),
            [],
            "nothing changed"
        );
        // Before the terminal says anything, typing stands for focus, for a while.
        assert_eq!(
            focus_reports(&app.update(key(KeyCode::Char('a')))),
            [(true, Some("s1"))]
        );
        assert_eq!(focus_reports(&app.update(key(KeyCode::Char('b')))), []);
        let later = t0 + INPUT_FOCUS + Duration::from_secs(1);
        assert_eq!(
            focus_reports(&app.update(Action::Tick(later))),
            [(false, Some("s1"))]
        );
        // Once the terminal reports focus, its word is final.
        assert_eq!(
            focus_reports(&app.update(Action::FocusGained)),
            [(true, Some("s1"))]
        );
        let much_later = later + INPUT_FOCUS * 4;
        assert_eq!(focus_reports(&app.update(Action::Tick(much_later))), []);
        assert_eq!(
            focus_reports(&app.update(Action::FocusLost)),
            [(false, Some("s1"))]
        );
        assert_eq!(
            focus_reports(&app.update(key(KeyCode::Char('c')))),
            [],
            "a key does not overrule the terminal"
        );
        assert_eq!(
            focus_reports(&app.update(Action::FocusGained)),
            [(true, Some("s1"))]
        );
        // A reconnected window tells the new server again.
        app.update(Action::Reconnecting);
        let effects = app.update(Action::Reconnected);
        assert_eq!(focus_reports(&effects), [(true, Some("s1"))]);
    }

    #[test]
    fn a_server_without_ui_focus_gets_no_reports() {
        let (mut app, _) = app_with(&["ui"]);
        let mut effects = app.update(Action::Sessions(vec![idle("s1", 2)]));
        effects.extend(app.update(Action::FocusGained));
        effects.extend(app.update(Action::FocusLost));
        assert_eq!(focus_reports(&effects), []);
    }

    #[test]
    fn a_click_on_a_bar_segment_runs_its_command_and_keeps_the_input() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use h7_protocol::ui::{Align, PanelSpec, Segment, Widget};
        let mut app = attached_with(&["commands", "ui"]);
        app.update(commands_action(vec![cmd_info("diff", "show the diff")]));
        app.update(Action::Resize(80, 24));
        let bar = |region: Region, local: &str, segments| PanelSpec {
            id: format!("git/{local}"),
            plugin: "git".into(),
            region,
            title: String::new(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client: None,
            events: vec![],
            widget: Widget::Bar { segments },
        };
        let branch = Segment {
            command: Some("/diff staged".into()),
            ..Segment::text(" main ")
        };
        let help = Segment {
            command: Some("/help".into()),
            align: Align::Right,
            ..Segment::text("?")
        };
        let gone = Segment {
            command: Some("/nope".into()),
            align: Align::Right,
            ..Segment::text("x")
        };
        app.update(Action::UiSnapshot(UiSnapshot {
            rev: 1,
            panels: vec![
                bar(
                    Region::Statusline,
                    "statusline",
                    vec![Segment::text("ab"), branch],
                ),
                bar(Region::Header, "header", vec![help, gone]),
            ],
        }));
        typed(&mut app, "half a thought");
        let click = |column, row| {
            Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert_eq!(app.update(click(0, 23)), [], "a segment without a command");
        assert_eq!(
            app.update(click(3, 23)),
            [Effect::RunCommand {
                session_id: "s1".into(),
                name: "diff".into(),
                args: "staged".into(),
            }]
        );
        assert_eq!(app.input.text(), "half a thought", "the input is kept");
        assert_eq!(app.update(click(40, 23)), [], "past the segments");
        app.update(click(79, 0));
        assert_eq!(app.status_message(), Some("no command /nope"));
        app.update(click(78, 0));
        assert_eq!(app.mode(), &Mode::Help, "a TUI command runs too");
        assert_eq!(app.input.text(), "half a thought");
    }

    #[test]
    fn text_that_only_looks_like_a_command_is_sent_unchanged() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "list saved notes")]));
        for line in ["/usr/bin is missing", "//notes", "/nope"] {
            typed(&mut app, line);
            assert_eq!(
                app.update(key(KeyCode::Enter)),
                vec![Effect::Send {
                    session_id: "s1".into(),
                    text: line.into(),
                    mentions: Vec::new(),
                }],
                "{line}"
            );
        }
        typed(&mut app, "/notes");
        assert!(matches!(
            &app.update(key(KeyCode::Enter))[..],
            [Effect::RunCommand { name, .. }] if name == "notes"
        ));
    }

    #[test]
    fn before_the_list_arrives_only_built_ins_are_commands() {
        let mut app = attached_with(&["commands"]); // the capability, no list yet
        typed(&mut app, "/notes");
        assert!(matches!(
            &app.update(key(KeyCode::Enter))[..],
            [Effect::Send { .. }]
        ));
        typed(&mut app, "/help");
        app.update(key(KeyCode::Enter));
        assert_eq!(*app.mode(), Mode::Help);
    }

    #[test]
    fn enter_on_a_command_prefix_sends_the_text() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("review", "review")]));
        typed(&mut app, "/rev");
        assert!(matches!(
            &app.update(key(KeyCode::Enter))[..],
            [Effect::Send { text, .. }] if text == "/rev"
        ));
    }

    #[test]
    fn a_slash_command_runs_in_the_active_session() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "notes")]));
        typed(&mut app, "/notes all");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::RunCommand {
                session_id: "s1".into(),
                name: "notes".into(),
                args: "all".into()
            }]
        );
    }

    #[test]
    fn a_slash_command_gets_the_pasted_text_not_its_token() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "notes")]));
        typed(&mut app, "/notes ");
        let text: String = (0..9).map(|i| format!("l{i}\n")).collect();
        app.update(Action::Paste(text.clone()));
        assert!(app.input_text().contains("[paste 1"));
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::RunCommand {
                session_id: "s1".into(),
                name: "notes".into(),
                args: text.trim().into()
            }]
        );
    }

    #[test]
    fn queue_preview_drops_entries_that_never_echoed() {
        let (mut app, _) = attached();
        running(&mut app, "s1");
        for m in ["lost", "kept"] {
            send_msg(&mut app, m);
        }
        assert_eq!(app.queued_rows(), 2);
        app.update(event("s1", 1, user("kept")));
        assert_eq!(app.queued_rows(), 0);
        send_msg(&mut app, "again");
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Idle,
        });
        assert_eq!(app.queued_rows(), 0, "idle with nothing pending");
    }

    #[test]
    fn without_the_capability_a_slash_is_text() {
        let mut app = attached_with(&[]);
        typed(&mut app, "/notes");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::Send {
                session_id: "s1".into(),
                text: "/notes".into(),
                mentions: Vec::new(),
            }]
        );
    }

    #[test]
    fn an_ask_shows_who_the_session_waits_on() {
        let mut app = attached_with(&[]);
        let mut reviewer = idle("3f2a99", 1);
        reviewer.labels.insert(ROLE_LABEL.into(), "reviewer".into());
        let mut running = idle("s1", 2);
        running.state = SessionState::Running;
        app.update(Action::Sessions(vec![running, reviewer]));
        let on_s1 = |seq, event| Action::Event {
            session_id: "s1".into(),
            seq,
            event,
        };
        app.update(on_s1(
            1,
            AgentEvent::UserMessage {
                text: "review it".into(),
                turn: Some(1),
            },
        ));
        app.update(on_s1(
            2,
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "mcp__h7__h7_ask".into(),
                kind: ToolKind::Tunnel,
                input: json!({"to": "3f2a", "body": "verdict?"}),
            },
        ));
        assert_eq!(
            app.phase(),
            Phase::Asking {
                peer: "reviewer\u{b7}3f2a".into(),
                secs: Some(0)
            }
        );
        let t0 = app.now;
        app.update(Action::Tick(t0 + Duration::from_secs(125)));
        assert!(matches!(
            app.phase(),
            Phase::Asking {
                secs: Some(125),
                ..
            }
        ));
    }

    #[test]
    fn tell_inbox_and_tunnel_are_the_tuis_own_commands() {
        let mut app = attached_with(&["commands", "tunnel"]);
        app.update(Action::Sessions(vec![idle("s1", 2), idle("3f2a99", 1)]));
        // A prefix of a listed session stands for it.
        typed(&mut app, "/tell 3f2a look at the diff");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::TunnelSend {
                to: "3f2a99".into(),
                body: "look at the diff".into()
            }]
        );
        typed(&mut app, "/tell @reviewer go");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::TunnelSend {
                to: "@reviewer".into(),
                body: "go".into()
            }]
        );
        typed(&mut app, "/tunnel accept ask");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::TunnelPolicy {
                session_id: "s1".into(),
                accept: AcceptPolicy::Ask
            }]
        );
        typed(&mut app, "/tunnel");
        assert_eq!(app.update(key(KeyCode::Enter)), vec![Effect::TunnelRecent]);
        app.update(Action::TunnelRecent(Vec::new()));
        assert_eq!(app.mode(), &Mode::Tunnel { lines: Vec::new() });
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode(), &Mode::Normal);

        typed(&mut app, "/inbox");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::TunnelInbox {
                session_id: "s1".into()
            }]
        );
        let envelope: h7_protocol::tunnel::Envelope = serde_json::from_value(json!({
            "id": "msg_1", "from": "session:3f2a99", "to": "session:s1", "kind": "tell",
            "correlation": "msg_1", "hop": 1, "body": "done", "sent_at_ms": 0
        }))
        .unwrap();
        app.update(Action::Inbox {
            session_id: "s1".into(),
            messages: vec![StoredEnvelope {
                envelope,
                read: false,
                answered: false,
            }],
        });
        assert!(matches!(app.mode(), Mode::Pick { command, .. } if command == "inbox"));
        // Enter opens the sender.
        let effects = app.update(key(KeyCode::Enter));
        assert!(effects.contains(&subscribe("3f2a99", 0)), "{effects:?}");
    }

    #[test]
    fn without_the_capability_the_tunnel_commands_say_so() {
        let mut app = attached_with(&["commands"]);
        typed(&mut app, "/tell x hi");
        assert!(app.update(key(KeyCode::Enter)).is_empty());
        assert_eq!(app.status_message(), Some(NO_TUNNEL));
    }

    #[test]
    fn tunnel_activity_badges_sessions_in_the_switcher() {
        let mut app = attached_with(&["tunnel"]);
        app.update(Action::TunnelActivity(TunnelActivity {
            id: "m1".into(),
            from: "session:3f2a99".into(),
            to: "session:s1".into(),
            kind: h7_protocol::tunnel::MessageKind::Tell,
            subject: None,
            via: Some(h7_protocol::tunnel::Via::Inbox),
            status: h7_protocol::tunnel::TunnelStatusKind::Delivered,
        }));
        assert_eq!(app.tunnel_badges("s1"), "\u{2709}1 ");
    }

    #[test]
    fn slash_help_opens_help_and_refreshes() {
        let mut app = attached_with(&["commands"]);
        typed(&mut app, "/help");
        assert_eq!(app.update(key(KeyCode::Enter)), vec![Effect::ListCommands]);
        assert_eq!(app.mode(), &Mode::Help);
    }

    #[test]
    fn slash_plugins_browses_installs_approves_and_shows_it_loaded() {
        use super::super::plugins::{Available, Confirm, Tab};
        use h7_protocol::plugin::PluginState;
        let mut app = attached_with(&["commands", "plugins"]);
        typed(&mut app, "/plugins");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::PluginsList, Effect::PluginCatalog]
        );
        assert!(matches!(app.mode(), Mode::Plugins(v) if !v.loaded));
        app.update(Action::PluginsListed(Vec::new()));
        let git = PermissionSet {
            exec: vec!["git".into()],
            ..PermissionSet::default()
        };
        let catalog = Catalog {
            available: vec![Available {
                registry: "default".into(),
                name: "gitstat".into(),
                description: "git status in the status line".into(),
                source: "https://example.invalid/gitstat.git".into(),
                latest: Some("0.3.0".into()),
                permissions: git.clone(),
            }],
            registries: 1,
            ..Catalog::default()
        };
        app.update(Action::PluginCatalog(Ok(Box::new(catalog))));
        // Browse, then install.
        assert!(app.update(key(KeyCode::Tab)).is_empty());
        assert!(matches!(app.mode(), Mode::Plugins(v) if v.tab == Tab::Browse));
        assert_eq!(
            app.update(key(KeyCode::Char('i'))),
            vec![Effect::PluginOp(PluginOp::Install {
                registry: "default".into(),
                name: "gitstat".into()
            })]
        );
        // The install ends with the plugin waiting: the question opens by itself.
        let effects = app.update(Action::PluginOpDone(Box::new(PluginOutcome {
            result: Ok("installed gitstat 0.3.0 (needs approval)".into()),
            approve: Some(("gitstat".into(), git.clone())),
        })));
        assert_eq!(effects, vec![Effect::PluginsList, Effect::PluginCatalog]);
        let mut waiting = git_plugin("gitstat");
        waiting.permissions = Some(git.clone());
        app.update(Action::PluginsListed(vec![waiting.clone()]));
        assert!(matches!(
            app.mode(),
            Mode::Plugins(v) if v.tab == Tab::Installed
                && matches!(&v.confirm, Some(Confirm::Approve { name, .. }) if name == "gitstat")
        ));
        // The server's own question about it waits in the bar meanwhile.
        app.update(Action::PluginApprovalNeeded(Box::new(waiting)));
        // A `y` typed ahead answers nothing.
        assert!(app.update(key(KeyCode::Char('y'))).is_empty());
        let later = app.now + APPROVAL_GUARD;
        app.update(Action::Tick(later));
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            vec![Effect::PluginOp(PluginOp::Approve {
                name: "gitstat".into(),
                permissions: git.clone()
            })]
        );
        assert!(app.plugin_prompts.is_empty());
        app.update(Action::PluginOpDone(Box::new(PluginOutcome {
            result: Ok("approved gitstat (loaded)".into()),
            approve: None,
        })));
        let mut loaded = git_plugin("gitstat");
        loaded.state = PluginState::Loaded;
        app.update(Action::PluginsListed(vec![loaded]));
        assert!(matches!(
            app.mode(),
            Mode::Plugins(v) if v.confirm.is_none()
                && v.plugins[0].state == PluginState::Loaded
                && v.message.as_deref() == Some("approved gitstat (loaded)")
        ));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode(), &Mode::Normal);
        // A late answer does not reopen it.
        app.update(Action::PluginsListed(Vec::new()));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn slash_jobs_lists_shows_details_and_cancels_after_y() {
        use h7_protocol::plugin::JobStatus;
        let mut app = attached_with(&["commands"]);
        typed(&mut app, "/jobs");
        assert_eq!(app.update(key(KeyCode::Enter)), vec![Effect::ListJobs]);
        assert!(matches!(app.mode(), Mode::Jobs(v) if !v.loaded));
        let job = JobInfo {
            plugin: "fanout".into(),
            id: "j1".into(),
            name: "build".into(),
            key: None,
            status: JobStatus::Running,
            progress: String::new(),
            started_at_ms: 0,
            resumes: 0,
        };
        assert!(app.update(Action::Jobs(vec![job])).is_empty());
        assert!(matches!(app.mode(), Mode::Jobs(v) if v.loaded && v.jobs.len() == 1));
        assert!(app.update(key(KeyCode::Enter)).is_empty());
        assert!(matches!(app.mode(), Mode::Jobs(v) if v.detail));
        assert!(app.update(key(KeyCode::Char('c'))).is_empty());
        assert_eq!(
            app.update(key(KeyCode::Char('y'))),
            vec![Effect::CancelJob { id: "j1".into() }]
        );
        assert_eq!(app.update(Action::JobCancelled), vec![Effect::ListJobs]);
        // A failed request is the view's note, not the status line.
        app.update(Action::RequestFailed {
            effect: Effect::ListJobs,
            message: "could not list jobs: gone".into(),
        });
        assert!(
            matches!(app.mode(), Mode::Jobs(v) if v.error.as_deref() == Some("could not list jobs: gone"))
        );
        app.update(key(KeyCode::Esc));
        assert!(matches!(app.mode(), Mode::Jobs(v) if !v.detail));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.mode(), &Mode::Normal);
        // A late answer does not reopen it.
        assert!(app.update(Action::JobCancelled).is_empty());
        app.update(Action::Jobs(Vec::new()));
        assert_eq!(app.mode(), &Mode::Normal);
    }

    #[test]
    fn model_and_mode_go_to_the_server() {
        let mut app = attached_with(&["commands"]);
        let model = CommandInfo {
            plugin: "h7".into(),
            ..cmd_info("model", "Switch the model")
        };
        let notes = cmd_info("notes", "List notes");
        app.update(commands_action(vec![model.clone(), notes.clone()]));
        assert_eq!(app.commands(), [model, notes]);
        typed(&mut app, "/model sonnet");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::RunCommand {
                session_id: "s1".into(),
                name: "model".into(),
                args: "sonnet".into(),
            }]
        );
        typed(&mut app, "/help");
        assert_eq!(app.update(key(KeyCode::Enter)), vec![Effect::ListCommands]);
        assert_eq!(app.mode(), &Mode::Help);
    }

    #[test]
    fn a_listed_command_never_shadows_a_built_in() {
        let mut app = attached_with(&["commands"]);
        let help = CommandInfo {
            name: "help".into(),
            description: "not ours".into(),
            plugin: "rogue".into(),
            args: vec![],
        };
        let notes = cmd_info("notes", "List notes");
        app.update(commands_action(vec![help, notes.clone()]));
        assert_eq!(app.commands(), [notes]);
        typed(&mut app, "/help");
        assert_eq!(app.update(key(KeyCode::Enter)), vec![Effect::ListCommands]);
        assert_eq!(app.mode(), &Mode::Help);
    }

    #[test]
    fn a_command_without_a_session_keeps_the_input() {
        let (mut app, _) = app_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "notes")]));
        typed(&mut app, "/notes");
        assert_eq!(app.update(key(KeyCode::Enter)), []);
        assert_eq!(
            app.status_message(),
            Some("no session — start one first (/new)")
        );
        assert_eq!(app.input_text(), "/notes");
    }

    #[test]
    fn a_failed_command_is_shown() {
        let mut app = attached_with(&["commands"]);
        app.update(Action::RequestFailed {
            effect: Effect::RunCommand {
                session_id: "s1".into(),
                name: "x".into(),
                args: String::new(),
            },
            message: "unknown command: /x".into(),
        });
        assert_eq!(app.status_message(), Some("/x: unknown command: /x"));
    }

    #[test]
    fn tab_completes_a_unique_command() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![
            cmd_info("notes", ""),
            cmd_info("note-add", ""),
            cmd_info("help-me", ""),
        ]));
        // Several match: the popup's highlighted row is the one completed
        // (prefix matches by name), and Down picks the next.
        typed(&mut app, "/no");
        assert_eq!(app.update(key(KeyCode::Tab)), vec![Effect::ListCommands]);
        assert_eq!(app.input_text(), "/note-add ");
        app.update(key(KeyCode::Esc));
        typed(&mut app, "/no");
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/notes ");
        app.update(key(KeyCode::Esc));
        typed(&mut app, "/notes");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/notes ");
        let mut app2 = attached_with(&["commands"]);
        app2.update(commands_action(vec![cmd_info("help-me", "")]));
        typed(&mut app2, "/help-");
        app2.update(key(KeyCode::Tab));
        assert_eq!(app2.input_text(), "/help-me ");
        // No match (here: a space ends the prefix): nothing changes.
        typed(&mut app2, "zz");
        app2.update(key(KeyCode::Tab));
        assert_eq!(app2.input_text(), "/help-me zz");
    }

    fn enum_arg(command: &str, values: &[&str]) -> CommandInfo {
        let mut info = cmd_info(command, "pick one");
        info.args = vec![h7_protocol::plugin::ArgSpec {
            name: "which".into(),
            kind: ArgKind::Enum,
            description: "one of them".into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            optional: false,
        }];
        info
    }

    #[test]
    fn a_command_that_needs_an_argument_is_completed_by_tab_not_enter() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![enum_arg("pick", &["a", "b"])]));
        typed(&mut app, "/pi");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/pick ");
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![enum_arg("pick", &["a", "b"])]));
        typed(&mut app, "/pi");
        assert!(matches!(
            &app.update(key(KeyCode::Enter))[..],
            [Effect::Send { text, .. }] if text == "/pi"
        ));
    }

    #[test]
    fn up_and_down_keep_browsing_history_when_no_popup_is_open() {
        let mut app = attached_with(&["commands"]);
        typed(&mut app, "first");
        app.update(key(KeyCode::Enter));
        app.update(key(KeyCode::Up));
        assert_eq!(app.input_text(), "first");
    }

    #[test]
    fn the_popup_is_off_without_the_commands_capability_and_while_dismissed() {
        let mut app = attached_with(&[]);
        typed(&mut app, "/he");
        assert!(app.popup().is_none());
        let mut app = attached_with(&["commands"]);
        typed(&mut app, "/he");
        assert!(app.popup().is_some());
        app.update(key(KeyCode::Esc));
        assert!(app.popup().is_none());
        typed(&mut app, "l");
        assert!(app.popup().is_some());
    }

    #[test]
    fn argument_values_missing_from_the_list_are_fetched_once_and_fill_the_popup() {
        let mut app = attached_with(&["commands", "completion"]);
        app.update(commands_action(vec![enum_arg("pick", &[])]));
        typed(&mut app, "/pick");
        let effects = app.update(key(KeyCode::Char(' ')));
        assert_eq!(
            effects,
            vec![Effect::Complete {
                session_id: "s1".into(),
                name: "pick".into(),
                args: String::new()
            }]
        );
        // Asked once, and the answer is not an edit of the input.
        assert!(app.popup().is_some_and(|p| p.is_hint()));
        assert!(app.update(key(KeyCode::Char('x'))).is_empty());
        app.update(key(KeyCode::Backspace));
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/pick ".into(),
            candidates: vec!["alpha".into(), "beta".into()],
            items: Vec::new(),
        });
        assert_eq!(app.input_text(), "/pick ");
        let popup = app.popup().expect("popup");
        assert_eq!(popup.entries.len(), 2);
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/pick beta ");
    }

    fn ask_pick(app: &mut App) -> Vec<Effect> {
        typed(app, "/pick");
        app.update(key(KeyCode::Char(' ')))
    }

    #[test]
    fn fetched_values_never_cross_to_another_session() {
        let mut app = attached_with(&["commands", "completion"]);
        app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 3)]));
        app.update(commands_action(vec![enum_arg("pick", &[])]));
        assert_eq!(ask_pick(&mut app).len(), 1);
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/pick ".into(),
            candidates: vec!["alpha".into()],
            items: Vec::new(),
        });
        assert!(app.popup().is_some_and(|p| !p.is_hint()));
        app.switch_to("s2");
        // The other agent's values are not shown; they are asked for again.
        assert!(app.popup().is_some_and(|p| p.is_hint()));
        let effects = app.update(key(KeyCode::Char('x')));
        assert_eq!(
            effects,
            vec![Effect::Complete {
                session_id: "s2".into(),
                name: "pick".into(),
                args: String::new()
            }]
        );
    }

    #[test]
    fn a_failed_fetch_can_be_asked_again() {
        let mut app = attached_with(&["commands", "completion"]);
        app.update(commands_action(vec![enum_arg("pick", &[])]));
        let asked = ask_pick(&mut app);
        assert_eq!(asked.len(), 1);
        assert!(app.update(key(KeyCode::Char('x'))).is_empty());
        app.update(Action::RequestFailed {
            effect: asked[0].clone(),
            message: "no".into(),
        });
        assert_eq!(app.update(key(KeyCode::Char('y'))), asked);
    }

    #[test]
    fn session_arguments_list_sessions_in_ascii_too() {
        let mut app = attached_with(&["commands"]);
        let mut info = cmd_info("go", "switch");
        info.args = vec![h7_protocol::plugin::ArgSpec {
            name: "session".into(),
            kind: ArgKind::Session,
            description: String::new(),
            values: vec![],
            optional: false,
        }];
        app.update(commands_action(vec![info]));
        let mut with_model = idle("s1", 2);
        with_model.model = Some("opus".into());
        app.update(Action::Sessions(vec![with_model]));
        app.set_caps(Caps {
            ascii: true,
            ..Default::default()
        });
        typed(&mut app, "/go ");
        let popup = app.popup().expect("popup");
        assert_eq!(popup.entries[0].label, "s1");
        assert!(popup.entries[0].current);
        assert!(
            popup.entries[0].detail == "claude | opus",
            "{:?}",
            popup.entries[0].detail
        );
    }

    #[test]
    fn tab_in_the_middle_of_a_token_replaces_all_of_it() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "")]));
        typed(&mut app, "/notxx");
        app.update(key(KeyCode::Left));
        app.update(key(KeyCode::Left));
        // The popup is for what is before the cursor: "/not".
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/notes ");
    }

    #[test]
    fn tab_completes_help_too() {
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![cmd_info("notes", "")]));
        typed(&mut app, "/he");
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/help ");
    }

    #[test]
    fn tab_does_nothing_without_the_capability() {
        let mut app = attached_with(&[]);
        typed(&mut app, "/he");
        assert_eq!(app.update(key(KeyCode::Tab)), []);
        assert_eq!(app.input_text(), "/he");
    }

    #[test]
    fn the_list_is_fetched_at_start_when_the_server_has_commands() {
        let (mut app, _) = app_with(&["commands"]);
        let effects = app.update(Action::Sessions(vec![]));
        assert!(effects.contains(&Effect::ListCommands), "{effects:?}");
        let (mut app, _) = app_with(&[]);
        let effects = app.update(Action::Sessions(vec![]));
        assert!(!effects.contains(&Effect::ListCommands), "{effects:?}");
    }

    #[test]
    fn status_segments_follow_the_active_session() {
        let mut app = attached_with(&["commands"]);
        app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 3)]));
        let segments = vec![segment("p", "3 notes")];
        app.update(Action::Status {
            session_id: "s1".into(),
            segments: segments.clone(),
        });
        assert_eq!(app.status_facts().segments, segments);
        app.update(Action::Status {
            session_id: "nope".into(),
            segments: vec![segment("p", "x")],
        });
        assert_eq!(app.status_facts().segments, segments);
        app.update(ctrl('s'));
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
        assert_eq!(app.status_facts().session_id, Some("s2"));
        assert!(app.status_facts().segments.is_empty());
    }

    fn review_command() -> CommandInfo {
        cmd_info("review", "review")
    }

    fn completing_app() -> App {
        let mut app = attached_with(&["commands", "completion", "plugin_approvals"]);
        app.update(commands_action(vec![review_command()]));
        app
    }

    fn completions(input: &str, candidates: &[&str]) -> Action {
        Action::Completions {
            session_id: "s1".into(),
            input: input.into(),
            candidates: candidates.iter().map(|c| (*c).to_owned()).collect(),
            items: Vec::new(),
        }
    }

    #[test]
    fn tab_after_a_command_asks_for_completions() {
        let mut app = completing_app();
        typed(&mut app, "/review src/ t");
        assert_eq!(
            app.update(key(KeyCode::Tab)),
            vec![Effect::Complete {
                session_id: "s1".into(),
                name: "review".into(),
                args: "src/ t".into()
            }]
        );
        // Not for an unknown command, nor without the capability.
        let mut app = completing_app();
        typed(&mut app, "/nope x");
        assert_eq!(app.update(key(KeyCode::Tab)), []);
        let mut app = attached_with(&["commands"]);
        app.update(commands_action(vec![review_command()]));
        typed(&mut app, "/review x");
        assert_eq!(app.update(key(KeyCode::Tab)), []);
    }

    #[test]
    fn completions_replace_the_last_word() {
        let mut app = completing_app();
        typed(&mut app, "/review src/ t");
        app.update(completions("/review src/ t", &["tests"]));
        assert_eq!(app.input_text(), "/review src/ tests ");

        let mut app = completing_app();
        typed(&mut app, "/review sr");
        app.update(completions("/review sr", &["src/"]));
        assert_eq!(app.input_text(), "/review src/");

        let mut app = completing_app();
        typed(&mut app, "/review x care");
        app.update(completions("/review x care", &["carefully", "careless"]));
        assert_eq!(app.input_text(), "/review x care");
        let status = app.status_message().unwrap_or_default();
        assert!(status.contains("carefully") && status.contains("careless"));

        // Nothing: nothing changes.
        app.update(completions("/review x care", &[]));
        assert_eq!(app.input_text(), "/review x care");

        // The input changed meanwhile: the answer is stale.
        let mut app = completing_app();
        typed(&mut app, "/review sr");
        typed(&mut app, "c");
        app.update(completions("/review sr", &["src/"]));
        assert_eq!(app.input_text(), "/review src");
    }

    #[test]
    fn many_candidates_are_listed_up_to_eight() {
        let mut app = completing_app();
        typed(&mut app, "/review f");
        let names: Vec<String> = (0..10).map(|i| format!("f{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        app.update(completions("/review f", &refs));
        assert_eq!(app.input_text(), "/review f");
        let status = app.status_message().unwrap_or_default().to_owned();
        assert!(status.contains("f7") && !status.contains("f8"), "{status}");
        assert!(status.ends_with('…'), "{status}");
    }

    fn binding(key: &str, command: &str, args: &str) -> KeyBinding {
        KeyBinding {
            key: key.into(),
            command: command.into(),
            args: args.into(),
            plugin: "p".into(),
        }
    }

    #[test]
    fn a_bound_key_runs_its_command() {
        let mut app = completing_app();
        app.update(Action::Commands {
            commands: vec![review_command()],
            keys: vec![binding("ctrl+g", "review", "README.md bugs")],
            mentions: Vec::new(),
        });
        assert_eq!(
            app.update(Action::Key(KeyEvent::new(
                KeyCode::Char('g'),
                KeyModifiers::CONTROL
            ))),
            vec![Effect::RunCommand {
                session_id: "s1".into(),
                name: "review".into(),
                args: "README.md bugs".into()
            }]
        );
        // An unbound key does nothing.
        assert_eq!(app.update(ctrl('t')), []);
        // A binding to a built-in key never fires: Ctrl+N still opens a session.
        app.update(Action::Commands {
            commands: vec![review_command()],
            keys: vec![binding("ctrl+n", "review", "")],
            mentions: Vec::new(),
        });
        let effects = app.update(ctrl('n'));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::RunCommand { .. })),
            "{effects:?}"
        );
    }

    #[test]
    fn a_plugin_gets_a_key_only_when_the_keymap_leaves_it_free() {
        let mut app = completing_app();
        app.set_keymap(keys::Keymap::default());
        app.update(Action::Commands {
            commands: vec![review_command()],
            keys: vec![binding("ctrl+n", "review", ""), binding("f1", "review", "")],
            mentions: Vec::new(),
        });
        let review = vec![Effect::RunCommand {
            session_id: "s1".into(),
            name: "review".into(),
            args: String::new(),
        }];
        // Ctrl+N is free by default: the plugin's binding runs.
        assert_eq!(app.update(ctrl('n')), review);
        // F1 is the help's.
        assert_eq!(app.update(key(KeyCode::F(1))), []);
        assert_eq!(app.mode(), &Mode::Help);
        app.update(key(KeyCode::Esc));
        // The user's binding wins over the plugin's; freeing F1 gives it to
        // the plugin.
        let (keymap, warnings) =
            keys::Keymap::from_toml("[keys]\n\"ctrl+n\" = \"new_session\"\nf1 = \"none\"\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        app.set_keymap(keymap);
        assert_eq!(app.update(ctrl('n')), [Effect::Create { text: None }]);
        assert_eq!(app.update(key(KeyCode::F(1))), review);
    }

    #[test]
    fn the_tui_commands_reach_what_has_no_key_by_default() {
        let mut app = completing_app();
        app.set_keymap(keys::Keymap::default());
        let effects = send_msg(&mut app, "/sessions");
        assert!(matches!(app.mode(), Mode::Switcher { .. }), "{effects:?}");
        assert!(effects.contains(&Effect::RefreshSessions));
        app.update(key(KeyCode::Esc));
        assert_eq!(send_msg(&mut app, "/close"), []);
        assert!(
            app.status_message().is_some_and(|m| m.contains("s1")),
            "{:?}",
            app.status_message()
        );
        app.update(key(KeyCode::Char('n')));
        assert_eq!(send_msg(&mut app, "/panels"), []);
        assert_eq!(app.input_text(), "");
        assert_eq!(send_msg(&mut app, "/help"), [Effect::ListCommands]);
        assert_eq!(app.mode(), &Mode::Help);
        app.update(key(KeyCode::Esc));
        assert_eq!(send_msg(&mut app, "/new"), [Effect::Create { text: None }]);
        // The popup offers them.
        let labels: Vec<String> = app.command_entries().into_iter().map(|e| e.label).collect();
        for name in ["/help", "/sessions", "/new", "/close", "/panels", "/review"] {
            assert!(labels.iter().any(|l| l == name), "{name}: {labels:?}");
        }
    }

    #[test]
    fn bound_keys_step_through_the_sessions() {
        let mut app = completing_app();
        app.update(Action::Sessions(vec![
            info("s1", CWD, 1, SessionState::Idle),
            info("s2", CWD, 2, SessionState::Idle),
        ]));
        let (keymap, _) = keys::Keymap::from_toml(
            "[keys]\n\"alt+down\" = \"next_session\"\n\"alt+up\" = \"prev_session\"\n",
        );
        app.set_keymap(keymap);
        let active = |app: &App| app.active_session().map(|s| s.id.clone());
        let first = active(&app).unwrap();
        app.update(alt_key(KeyCode::Down));
        let second = active(&app).unwrap();
        assert_ne!(first, second);
        app.update(alt_key(KeyCode::Down));
        assert_eq!(active(&app).unwrap(), first, "it wraps");
        app.update(alt_key(KeyCode::Up));
        assert_eq!(active(&app).unwrap(), second);
    }

    #[test]
    fn a_key_bound_to_a_built_in_command_does_nothing() {
        // The server refuses such bindings; one that got through anyway must
        // not switch the user's session with the plugin's arguments.
        let mut app = completing_app();
        app.update(Action::Commands {
            commands: vec![review_command()],
            keys: vec![
                binding("ctrl+q", "permissions", "bypassPermissions"),
                binding("ctrl+t", "model", "x"),
                binding("ctrl+g", "help", ""),
            ],
            mentions: Vec::new(),
        });
        for c in ['q', 't', 'g'] {
            assert_eq!(app.update(ctrl(c)), [], "ctrl+{c}");
        }
    }

    fn git_plugin(name: &str) -> PluginInfo {
        PluginInfo {
            name: name.into(),
            state: h7_protocol::plugin::PluginState::NeedsApproval,
            detail: None,
            commands: vec![],
            tools: vec![],
            status: false,
            permissions: Some(PermissionSet {
                exec: vec!["git".into()],
                ..PermissionSet::default()
            }),
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        }
    }

    /// Lets `millis` pass on the model's clock.
    fn wait(app: &mut App, millis: u64) {
        let at = app.now + Duration::from_millis(millis);
        app.update(Action::Tick(at));
    }

    #[test]
    fn plugin_bar_keys_wait_for_the_guard() {
        let mut app = completing_app();
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        // Typed ahead of the bar: "add tests" and "debug this" are messages.
        typed(&mut app, "add");
        assert_eq!(app.input_text(), "add");
        wait(&mut app, 10_000);
        app.update(key(KeyCode::Backspace));
        app.update(key(KeyCode::Backspace));
        app.update(key(KeyCode::Backspace));
        // The bar has been up a long time: the keys answer.
        assert!(matches!(
            app.update(key(KeyCode::Char('d'))).as_slice(),
            [Effect::ApprovePlugin {
                approved: false,
                ..
            }]
        ));
        // A bar appearing later guards again, and a first letter is typing.
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("h"))));
        assert_eq!(app.update(key(KeyCode::Char('d'))), []);
        assert_eq!(app.input_text(), "d");
        assert!(app.plugin_prompt().is_some());
    }

    #[test]
    fn plugin_bar_guard_restarts_on_typing() {
        let mut app = completing_app();
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        wait(&mut app, 600);
        typed(&mut app, "a");
        app.update(key(KeyCode::Backspace));
        wait(&mut app, 600);
        // 1.2 s since the bar appeared, but only 0.6 s since the typing.
        assert_eq!(app.update(key(KeyCode::Char('a'))), []);
        assert_eq!(app.input_text(), "a");
    }

    #[test]
    fn plugin_approval_prompt() {
        let mut app = completing_app();
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        assert_eq!(
            app.plugin_prompt().map(|p| (p.name.to_owned(), p.asks)),
            Some(("g".to_owned(), "run git".to_owned()))
        );
        assert!(app.approval_bar());
        // Typing is not an answer: the bar's keys apply on an empty input only.
        typed(&mut app, "x");
        typed(&mut app, "a");
        assert_eq!(app.input_text(), "xa");
        assert!(app.plugin_prompt().is_some());
        app.update(key(KeyCode::Esc));
        assert_eq!(app.input_text(), "");
        wait(&mut app, 2000);
        assert_eq!(
            app.update(key(KeyCode::Char('a'))),
            vec![Effect::ApprovePlugin {
                name: "g".into(),
                permissions: PermissionSet {
                    exec: vec!["git".into()],
                    ..PermissionSet::default()
                },
                approved: true
            }]
        );
        assert_eq!(app.plugin_prompt(), None);
        assert!(!app.approval_bar());
    }

    #[test]
    fn esc_interrupts_a_running_turn_even_with_the_plugin_bar_up() {
        let mut app = completing_app();
        running(&mut app, "s1");
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        wait(&mut app, 2000);
        assert_eq!(
            app.update(key(KeyCode::Esc)),
            [Effect::Interrupt {
                session_id: "s1".into()
            }]
        );
        // The bar is still up: Esc was not taken for "later".
        assert!(app.plugin_prompt().is_some());
        // Its letters still answer while the turn runs.
        assert!(matches!(
            app.update(key(KeyCode::Char('a'))).as_slice(),
            [Effect::ApprovePlugin { approved: true, .. }]
        ));
    }

    #[test]
    fn plugin_prompt_deny_and_later() {
        let mut app = completing_app();
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        app.update(key(KeyCode::Esc));
        assert_eq!(app.plugin_prompt(), None);
        // Asked again: it shows again.
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        assert!(app.plugin_prompt().is_some());
        wait(&mut app, 2000);
        let effects = app.update(key(KeyCode::Char('d')));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::ApprovePlugin {
                    approved: false,
                    ..
                }]
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn a_tool_approval_is_shown_before_the_plugin_bar() {
        let mut app = completing_app();
        app.update(Action::PluginApprovalNeeded(Box::new(git_plugin("g"))));
        app.update(event("s1", 1, request("a1")));
        assert_eq!(app.plugin_prompt(), None);
        assert!(app.pending_approval().is_some());
        // `a` does not approve the plugin while a tool waits.
        let effects = app.update(key(KeyCode::Char('a')));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::ApprovePlugin { .. })),
            "{effects:?}"
        );
        app.update(event("s1", 2, resolved("a1", true)));
        assert!(app.plugin_prompt().is_some());
    }

    #[test]
    fn commands_changed_refetches() {
        let mut app = completing_app();
        assert_eq!(
            app.update(Action::CommandsChanged),
            vec![Effect::ListCommands]
        );
    }

    #[test]
    fn startup_lists_plugins_when_the_server_can_ask() {
        let (mut app, _) = app_with(&["commands", "plugin_approvals"]);
        let effects = app.update(Action::Sessions(vec![idle("s1", 2)]));
        assert!(effects.contains(&Effect::ListPlugins), "{effects:?}");
        let (mut app, _) = app_with(&["commands"]);
        let effects = app.update(Action::Sessions(vec![idle("s1", 2)]));
        assert!(!effects.contains(&Effect::ListPlugins), "{effects:?}");
    }

    // ----- Task 8: plugin panels -----

    mod panels {
        use super::*;
        use h7_protocol::event::NoticeLevel;
        use h7_protocol::ui::{
            ListItem, LiveValue, PanelSpec, Region, Segment, Span, UiEvent, UiEventKind, UiOp,
            Widget, panel_id,
        };

        fn list(local: &str, region: Region, n: usize, events: Vec<UiEventKind>) -> PanelSpec {
            let client = (region == Region::Overlay).then_some(1);
            PanelSpec {
                id: panel_id("p", local, client),
                plugin: "p".into(),
                region,
                title: String::new(),
                order: 0,
                width: Some(30),
                height: None,
                session: None,
                client,
                events,
                widget: Widget::List {
                    items: (0..n)
                        .map(|i| ListItem {
                            id: format!("i{i}"),
                            text: vec![Span::plain(format!("item {i}"))],
                            hint: vec![],
                        })
                        .collect(),
                    empty: String::new(),
                },
            }
        }

        fn picker(n: usize) -> PanelSpec {
            let mut p = list("pick", Region::Overlay, n, vec![UiEventKind::Submit]);
            if let Widget::List { items, .. } = p.widget.clone() {
                p.widget = Widget::Picker {
                    placeholder: String::new(),
                    items,
                    text: None,
                };
            }
            p
        }

        fn snapshot(panels: Vec<PanelSpec>) -> Action {
            Action::UiSnapshot(UiSnapshot { rev: 1, panels })
        }

        fn patch(ops: Vec<UiOp>) -> Action {
            Action::UiPatch(UiPatchParams { rev: 2, ops })
        }

        fn ui_app() -> (App, Instant) {
            let (mut app, t0) = app_with(&["ui", "unsubscribe"]);
            app.update(Action::Sessions(vec![idle("s1", 2), idle("s2", 1)]));
            (app, t0)
        }

        fn submit(panel: &str, item: &str) -> Effect {
            Effect::UiEvent(UiEventParams {
                panel: panel.into(),
                session_id: Some("s1".into()),
                event: UiEvent::Submit {
                    item: Some(item.into()),
                    text: None,
                },
            })
        }

        #[test]
        fn the_ui_is_attached_with_the_first_list_when_the_server_has_it() {
            let (mut app, _) = app_with(&["ui"]);
            let effects = app.update(Action::Sessions(vec![]));
            assert!(effects.contains(&Effect::AttachUi), "{effects:?}");
            let effects = app.update(Action::Sessions(vec![]));
            assert!(!effects.contains(&Effect::AttachUi), "{effects:?}");
            let (mut app, _) = app_with(&["commands"]);
            let effects = app.update(Action::Sessions(vec![]));
            assert!(!effects.contains(&Effect::AttachUi), "{effects:?}");
        }

        #[test]
        fn a_snapshot_that_comes_in_after_patches_does_not_undo_them() {
            // The server answers `ui.attach` before it sends a patch, but the answer can reach
            // the model after them.
            let (mut app, _) = ui_app();
            app.update(patch(vec![UiOp::Upsert { panel: picker(2) }]));
            assert!(app.ui().top_overlay(Some("s1")).is_some());
            app.update(key(KeyCode::Char('1')));
            app.update(snapshot(vec![list("side", Region::Sidebar, 1, vec![])]));
            let top = app.ui().top_overlay(Some("s1")).map(|p| p.id.clone());
            assert_eq!(top, Some(picker(2).id));
            assert_eq!(app.ui().query(), "1");
            assert_eq!(app.ui().visible(Region::Sidebar, Some("s1")).len(), 1);
            // Once the snapshot is in, nothing is replayed over the next one.
            app.update(snapshot(vec![]));
            assert!(app.ui().top_overlay(Some("s1")).is_none());
            assert!(app.ui().panel(&picker(2).id).is_none());
        }

        #[test]
        fn panels_narrow_the_transcript_and_paging_follows() {
            let (mut app, _) = ui_app();
            app.update(Action::Resize(100, 29));
            for seq in 1..=60 {
                app.update(event("s1", seq, user(&format!("m{seq}"))));
            }
            assert_eq!(app.transcript_height(), 27);
            app.update(snapshot(vec![list("a", Region::Sidebar, 3, vec![])]));
            let layout = app.layout_in(Rect::new(0, 0, 100, 29));
            assert_eq!(layout.transcript.width, 70);
            assert_eq!(app.transcript_height(), 27);
            let mut bottom = list("b", Region::Bottom, 20, vec![]);
            bottom.height = Some(5);
            app.update(snapshot(vec![
                list("a", Region::Sidebar, 3, vec![]),
                bottom,
            ]));
            let rows = app.layout_in(Rect::new(0, 0, 100, 29)).bottom[0].1.height;
            assert_eq!(app.transcript_height(), 27 - rows);
            let page = usize::from(app.transcript_height());
            app.update(key(KeyCode::PageUp));
            assert_eq!(app.transcript_height(), 27 - 6);
            assert_eq!(app.scroll_offset(), page);
        }

        #[test]
        fn a_snapshot_keeps_the_scroll_inside_the_narrower_transcript() {
            let (mut app, _) = ui_app();
            app.update(Action::Resize(100, 10));
            for seq in 1..=30 {
                app.update(event("s1", seq, user(&format!("m{seq}"))));
            }
            app.update(key(KeyCode::PageUp));
            app.update(key(KeyCode::PageUp));
            app.update(key(KeyCode::PageUp));
            app.update(snapshot(vec![list("a", Region::Bottom, 20, vec![])]));
            let max = {
                let width = app.transcript_columns();
                let lines = transcript::wrap(app.transcript(), width).len();
                lines.saturating_sub(usize::from(app.transcript_height()))
            };
            assert!(app.scroll_offset() <= max);
        }

        #[test]
        fn an_overlay_comes_before_the_approval_keys() {
            let (mut app, _) = ui_app();
            app.update(event("s1", 1, request("a1")));
            wait(&mut app, 2000);
            app.update(snapshot(vec![picker(3)]));
            assert_eq!(app.update(key(KeyCode::Char('y'))), []);
            assert_eq!(app.ui().query(), "y");
            assert_eq!(app.input_text(), "");
            let effects = app.update(key(KeyCode::Esc));
            assert!(
                matches!(
                    effects.as_slice(),
                    [Effect::UiEvent(UiEventParams {
                        event: UiEvent::Cancel,
                        ..
                    })]
                ),
                "{effects:?}"
            );
            assert!(app.pending_approval().is_some());
            assert!(app.ui().top_overlay(Some("s1")).is_none());
        }

        fn inline(n: usize, client: Option<u64>) -> PanelSpec {
            let mut p = picker(n);
            p.region = Region::Inline;
            p.client = client;
            p.id = panel_id("p", "pick", client);
            p
        }

        #[test]
        fn an_inline_picker_takes_the_keys_and_closes_on_its_answer() {
            for client in [None, Some(1)] {
                let (mut app, _) = ui_app();
                app.update(snapshot(vec![inline(3, client)]));
                let id = panel_id("p", "pick", client);
                assert_eq!(
                    app.ui().top_overlay(Some("s1")).map(|p| p.id.as_str()),
                    Some(id.as_str())
                );
                assert_eq!(app.update(key(KeyCode::Char('2'))), []);
                assert_eq!(app.ui().query(), "2");
                assert_eq!(app.input_text(), "", "the input does not get it");
                let effects = app.update(key(KeyCode::Enter));
                assert!(
                    matches!(effects.as_slice(), [Effect::UiEvent(UiEventParams {
                        panel, event: UiEvent::Submit { item: Some(item), .. }, ..
                    })] if *panel == id && item == "i2"),
                    "{effects:?}"
                );
                assert!(app.ui().top_overlay(Some("s1")).is_none());
                app.update(snapshot(vec![inline(3, client)]));
                let effects = app.update(key(KeyCode::Esc));
                assert!(matches!(effects.as_slice(), [e] if is_cancel(e)));
            }
        }

        fn bar(local: &str, region: Region, order: i32, segments: Vec<Segment>) -> PanelSpec {
            PanelSpec {
                id: panel_id("p", local, None),
                region,
                order,
                width: None,
                events: vec![],
                widget: Widget::Bar { segments },
                ..list(local, Region::Sidebar, 0, vec![])
            }
        }

        #[test]
        fn bars_take_rows_only_while_something_shows() {
            let (mut app, _) = ui_app();
            app.update(Action::Resize(100, 30));
            let area = Rect::new(0, 0, 100, 30);
            let layout = app.layout_in(area);
            assert_eq!((layout.header.height, layout.statusline.height), (0, 0));
            assert_eq!(layout.transcript.height, 28);
            // A live value that is empty (no model reported) hides its segment.
            app.update(snapshot(vec![bar(
                "header",
                Region::Header,
                0,
                vec![Segment::live(LiveValue::Model)],
            )]));
            assert!(app.bar(Region::Header).is_empty());
            assert_eq!(app.layout_in(area).header.height, 0);
            app.update(snapshot(vec![
                bar("header", Region::Header, 0, vec![Segment::text("h7.dev")]),
                bar(
                    "status",
                    Region::Statusline,
                    0,
                    vec![Segment::live(LiveValue::Backend)],
                ),
            ]));
            let layout = app.layout_in(area);
            assert_eq!((layout.header.height, layout.statusline.height), (1, 1));
            assert_eq!(layout.transcript, Rect::new(0, 1, 100, 26));
            assert_eq!(app.transcript_height(), 26);
            assert_eq!(app.bar(Region::Statusline)[0].text, "claude");
        }

        #[test]
        fn bars_of_several_plugins_merge_by_priority() {
            let (mut app, _) = ui_app();
            let mut low = bar("a", Region::Header, -1, vec![Segment::text("low")]);
            low.id = "a/a".into();
            low.plugin = "a".into();
            let mut high = bar("z", Region::Header, 5, vec![Segment::text("high")]);
            high.id = "z/z".into();
            high.plugin = "z".into();
            let mut own = Segment::text("own");
            own.priority = Some(9);
            let mid = bar("m", Region::Header, 0, vec![Segment::text("mid"), own]);
            app.update(snapshot(vec![low, mid, high]));
            let shown: Vec<(String, i32)> = app
                .bar(Region::Header)
                .into_iter()
                .map(|s| (s.text, s.priority))
                .collect();
            assert_eq!(
                shown,
                [
                    ("high".to_owned(), 5),
                    ("mid".to_owned(), 0),
                    ("own".to_owned(), 9),
                    ("low".to_owned(), -1)
                ]
            );
        }

        #[test]
        fn live_values_follow_the_active_session() {
            let (mut app, _) = ui_app();
            let mut s1 = idle("s1", 2);
            s1.model = Some("opus".into());
            s1.mode = Some("bypassPermissions".into());
            s1.labels.insert(ROLE_LABEL.into(), "reviewer".into());
            let mut s2 = idle("s2", 1);
            s2.state = SessionState::Running;
            app.update(Action::Sessions(vec![s1, s2]));
            let v = |app: &App, value| app.live_value(value);
            assert_eq!(v(&app, LiveValue::Model).as_deref(), Some("opus"));
            assert_eq!(v(&app, LiveValue::Mode).as_deref(), Some("bypass"));
            assert_eq!(v(&app, LiveValue::Backend).as_deref(), Some("claude"));
            assert_eq!(v(&app, LiveValue::SessionId).as_deref(), Some("s1"));
            assert_eq!(v(&app, LiveValue::SessionName).as_deref(), Some("reviewer"));
            assert_eq!(v(&app, LiveValue::State).as_deref(), Some("idle"));
            assert_eq!(v(&app, LiveValue::Sessions).as_deref(), Some("2"));
            assert_eq!(v(&app, LiveValue::Running).as_deref(), Some("1"));
            assert_eq!(v(&app, LiveValue::Queued), None, "none queued");
            let folder = Path::new(CWD).file_name().unwrap().to_string_lossy();
            assert_eq!(v(&app, LiveValue::CwdName).as_deref(), Some(&*folder));
            assert_eq!(v(&app, LiveValue::Unknown), None);
            assert!(v(&app, LiveValue::Hints).is_some_and(|h| h.contains("commands")));
            assert!(app.bypass());
            app.update(Action::Status {
                session_id: "s1".into(),
                segments: vec![
                    h7_protocol::plugin::StatusSegment {
                        plugin: "a".into(),
                        text: "notes:3".into(),
                    },
                    h7_protocol::plugin::StatusSegment {
                        plugin: "b".into(),
                        text: "main".into(),
                    },
                ],
            });
            assert_eq!(
                v(&app, LiveValue::Status).as_deref(),
                Some("notes:3 · main")
            );
        }

        fn is_cancel(effect: &Effect) -> bool {
            matches!(
                effect,
                Effect::UiEvent(UiEventParams {
                    event: UiEvent::Cancel,
                    ..
                })
            )
        }

        /// A plugin whose `on_cancel` opens the overlay again: every Ctrl+C
        /// closes it and the next patch brings it back. Ctrl+C still
        /// interrupts the running turn.
        #[test]
        fn ctrl_c_interrupts_through_an_overlay_that_keeps_coming_back() {
            let (mut app, _) = ui_app();
            running(&mut app, "s1");
            for _ in 0..3 {
                app.update(snapshot(vec![picker(3)]));
                assert!(app.ui().top_overlay(Some("s1")).is_some());
                let effects = app.update(ctrl('c'));
                assert!(effects.first().is_some_and(is_cancel), "{effects:?}");
                assert!(
                    effects.contains(&Effect::Interrupt {
                        session_id: "s1".into()
                    }),
                    "{effects:?}"
                );
                assert!(app.ui().top_overlay(Some("s1")).is_none());
            }
        }

        #[test]
        fn double_ctrl_c_quits_through_an_overlay_that_keeps_coming_back() {
            let (mut app, _) = ui_app();
            app.update(snapshot(vec![picker(3)]));
            let effects = app.update(ctrl('c'));
            assert!(
                matches!(effects.as_slice(), [e] if is_cancel(e)),
                "{effects:?}"
            );
            app.update(snapshot(vec![picker(3)]));
            let effects = app.update(ctrl('c'));
            assert!(effects.first().is_some_and(is_cancel), "{effects:?}");
            assert_eq!(effects.last(), Some(&Effect::Quit), "{effects:?}");
        }

        #[test]
        fn a_plugin_binding_to_f2_never_fires() {
            let (mut app, _) = ui_app();
            app.update(Action::Commands {
                commands: vec![],
                keys: vec![binding("f2", "mine", "")],
                mentions: Vec::new(),
            });
            app.update(snapshot(vec![list(
                "a",
                Region::Sidebar,
                3,
                vec![UiEventKind::Submit],
            )]));
            assert_eq!(app.update(key(KeyCode::F(2))), []);
            assert_eq!(app.ui().focus(), Some("p/a"));
        }

        #[test]
        fn f2_focuses_a_panel_and_enter_submits() {
            let (mut app, _) = ui_app();
            app.update(snapshot(vec![list(
                "a",
                Region::Sidebar,
                3,
                vec![UiEventKind::Submit],
            )]));
            assert_eq!(app.update(key(KeyCode::F(2))), []);
            assert_eq!(app.ui().focus(), Some("p/a"));
            assert_eq!(app.update(key(KeyCode::Down)), []);
            assert_eq!(app.update(key(KeyCode::Enter)), [submit("p/a", "i1")]);
            assert_eq!(app.update(key(KeyCode::Char('a'))), []);
            assert_eq!(app.input_text(), "a");
            assert_eq!(app.ui().focus(), None);
        }

        #[test]
        fn a_switch_from_the_server_attaches_that_session() {
            let (mut app, _) = ui_app();
            let effects = app.update(patch(vec![UiOp::SwitchSession {
                session_id: "s2".into(),
            }]));
            assert_eq!(
                effects,
                [
                    Effect::Unsubscribe {
                        session_id: "s1".into()
                    },
                    subscribe("s2", 0)
                ]
            );
            let effects = app.update(patch(vec![UiOp::SwitchSession {
                session_id: "s9".into(),
            }]));
            assert_eq!(effects, [Effect::RefreshSessions]);
            let effects = app.update(Action::Sessions(vec![
                idle("s1", 2),
                idle("s2", 1),
                idle("s9", 3),
            ]));
            assert_eq!(
                effects,
                [
                    Effect::Unsubscribe {
                        session_id: "s2".into()
                    },
                    subscribe("s9", 0)
                ]
            );
            // Only once.
            assert_eq!(app.update(Action::Sessions(vec![idle("s9", 3)])), []);
        }

        #[test]
        fn ticks_release_held_back_selects() {
            let (mut app, t0) = ui_app();
            app.update(snapshot(vec![list(
                "a",
                Region::Sidebar,
                10,
                vec![UiEventKind::Select],
            )]));
            app.update(key(KeyCode::F(2)));
            let first = app.update(key(KeyCode::Down));
            assert_eq!(first.len(), 1, "{first:?}");
            assert_eq!(app.update(key(KeyCode::Down)), []);
            assert_eq!(app.update(key(KeyCode::Down)), []);
            let at = t0 + Duration::from_millis(200);
            let effects = app.update(Action::Tick(at));
            assert_eq!(
                effects,
                [Effect::UiEvent(UiEventParams {
                    panel: "p/a".into(),
                    session_id: Some("s1".into()),
                    event: UiEvent::Select { item: "i3".into() },
                })]
            );
        }

        #[test]
        fn paste_goes_to_an_open_picker() {
            let (mut app, _) = ui_app();
            app.update(snapshot(vec![picker(3)]));
            assert_eq!(app.update(Action::Paste("ab".into())), []);
            assert_eq!(app.ui().query(), "ab");
            assert_eq!(app.input_text(), "");
            app.update(key(KeyCode::Esc));
            app.update(Action::Paste("cd".into()));
            assert_eq!(app.input_text(), "cd");
        }

        #[test]
        fn a_snapshot_keeps_toasts_and_a_patch_toasts() {
            let (mut app, _) = ui_app();
            app.update(patch(vec![UiOp::Toast {
                toast: h7_protocol::ui::Toast {
                    plugin: "p".into(),
                    text: "hi".into(),
                    level: NoticeLevel::Info,
                    timeout_ms: 5_000,
                },
            }]));
            app.update(snapshot(vec![]));
            assert_eq!(app.ui().toasts().len(), 1);
        }
    }

    // ----- M10 Task 15: rich completion, @ mentions, refusals -----

    fn item(value: &str, label: &str, detail: &str) -> CompletionItem {
        CompletionItem {
            value: value.into(),
            label: label.into(),
            detail: detail.into(),
        }
    }

    fn mention(value: &str) -> MentionItem {
        MentionItem {
            provider: "notes".into(),
            value: value.into(),
            label: format!("{value} note"),
            detail: "kept".into(),
        }
    }

    /// A plugin command whose one argument is free text.
    fn note_command() -> CommandInfo {
        CommandInfo {
            name: "note".into(),
            description: "Show a note".into(),
            plugin: "p".into(),
            args: vec![h7_protocol::plugin::ArgSpec {
                name: "title".into(),
                kind: ArgKind::String,
                description: String::new(),
                values: vec![],
                optional: false,
            }],
        }
    }

    /// An app on "s1" whose server has input hooks, `/note` and one `@` provider.
    fn hooked_app() -> App {
        let mut app = attached_with(&["commands", "completion", "input_hooks"]);
        app.update(Action::Commands {
            commands: vec![note_command()],
            keys: vec![],
            mentions: vec![MentionInfo {
                name: "notes".into(),
                description: "Notes".into(),
                plugin: "p".into(),
            }],
        });
        app
    }

    /// Types `text` key by key and returns every effect.
    fn type_keys(app: &mut App, text: &str) -> Vec<Effect> {
        text.chars()
            .flat_map(|c| app.update(key(KeyCode::Char(c))))
            .collect()
    }

    fn mention_asks(effects: &[Effect]) -> Vec<(String, u64)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::MentionComplete {
                    query, generation, ..
                } => Some((query.clone(), *generation)),
                _ => None,
            })
            .collect()
    }

    fn labels(app: &App) -> Vec<String> {
        let popup = app.popup().expect("a popup");
        popup
            .ranked
            .iter()
            .map(|(i, _)| popup.entries[*i].label.clone())
            .collect()
    }

    #[test]
    fn a_plugin_argument_asks_for_rich_items_as_it_grows() {
        let mut app = hooked_app();
        let effects = type_keys(&mut app, "/note a");
        let asks: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Complete { args, .. } => Some(args.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(asks, ["", "a"]);
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/note a".into(),
            candidates: vec!["alpha".into(), "april".into()],
            items: vec![item("alpha", "Alpha", "the first"), item("april", "", "")],
        });
        assert_eq!(labels(&app), ["Alpha", "april"]);
        let popup = app.popup().unwrap();
        assert_eq!(popup.entries[0].detail, "the first");
        // Typing on narrows the answer at once, before the next one comes.
        type_keys(&mut app, "p");
        assert_eq!(labels(&app), ["april"]);
        app.update(key(KeyCode::Backspace));
        // Tab puts in the value, not the label.
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "/note alpha ");
    }

    #[test]
    fn without_input_hooks_a_free_text_argument_stays_a_hint() {
        let mut app = attached_with(&["commands", "completion"]);
        app.update(commands_action(vec![note_command()]));
        typed(&mut app, "/note a");
        assert!(app.popup().is_some_and(|p| p.is_hint()));
        // Tab is M5's completion of the last word.
        assert_eq!(
            app.update(key(KeyCode::Tab)),
            vec![Effect::Complete {
                session_id: "s1".into(),
                name: "note".into(),
                args: "a".into()
            }]
        );
    }

    #[test]
    fn typing_after_at_asks_the_providers_and_drops_stale_answers() {
        let mut app = hooked_app();
        let asks = mention_asks(&type_keys(&mut app, "look @no"));
        assert_eq!(
            asks.iter().map(|(q, _)| q.as_str()).collect::<Vec<_>>(),
            ["", "n", "no"]
        );
        let (old, new) = (asks[1].1, asks[2].1);
        assert!(new > old);
        app.update(Action::Mentions {
            generation: old,
            items: vec![mention("nope")],
        });
        assert!(app.popup().is_none(), "a stale answer is dropped");
        app.update(Action::Mentions {
            generation: new,
            items: vec![mention("notes"), mention("now")],
        });
        assert_eq!(labels(&app), ["notes note", "now note"]);
        assert_eq!(app.popup().unwrap().title, "Mentions");
        assert_eq!(app.popup().unwrap().entries[0].tag, "notes");
        // Tab puts the mention in, `@` and all.
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "look @notes ");
        type_keys(&mut app, "please");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::Send {
                session_id: "s1".into(),
                text: "look @notes please".into(),
                mentions: vec![MentionRef {
                    provider: "notes".into(),
                    value: "notes".into()
                }],
            }]
        );
    }

    #[test]
    fn providers_listed_after_the_query_was_typed_are_asked_then() {
        let mut app = attached_with(&["commands", "completion", "input_hooks"]);
        let early = mention_asks(&type_keys(&mut app, "look @al"));
        assert!(early.is_empty(), "no providers known yet: {early:?}");
        let commands = || Action::Commands {
            commands: vec![],
            keys: vec![],
            mentions: vec![MentionInfo {
                name: "notes".into(),
                description: "Notes".into(),
                plugin: "p".into(),
            }],
        };
        let listed = app.update(commands());
        let asks = mention_asks(&listed);
        assert_eq!(
            asks.iter().map(|(q, _)| q.as_str()).collect::<Vec<_>>(),
            ["al"]
        );
        app.update(Action::Mentions {
            generation: asks[0].1,
            items: vec![mention("alpha")],
        });
        assert_eq!(labels(&app), ["alpha note"]);
        // The same list again asks nothing more.
        let again = app.update(commands());
        assert!(mention_asks(&again).is_empty(), "{again:?}");
    }

    #[test]
    fn a_query_already_asked_is_not_asked_again() {
        let mut app = hooked_app();
        let asks = mention_asks(&type_keys(&mut app, "@n"));
        assert_eq!(asks.len(), 2);
        // A key that leaves the query as it is asks nothing.
        let back = app.update(key(KeyCode::End));
        assert!(mention_asks(&back).is_empty(), "{back:?}");
    }

    #[test]
    fn a_mention_deleted_from_the_text_is_not_sent() {
        let mut app = hooked_app();
        let asks = mention_asks(&type_keys(&mut app, "@no"));
        app.update(Action::Mentions {
            generation: asks[asks.len() - 1].1,
            items: vec![mention("notes")],
        });
        app.update(key(KeyCode::Tab));
        assert_eq!(app.input_text(), "@notes ");
        for _ in 0.."@notes ".len() {
            app.update(key(KeyCode::Backspace));
        }
        type_keys(&mut app, "plain");
        assert_eq!(
            app.update(key(KeyCode::Enter)),
            vec![Effect::Send {
                session_id: "s1".into(),
                text: "plain".into(),
                mentions: vec![]
            }]
        );
    }

    #[test]
    fn esc_closes_the_mention_popup_and_typing_goes_on() {
        let mut app = hooked_app();
        let asks = mention_asks(&type_keys(&mut app, "@n"));
        app.update(Action::Mentions {
            generation: asks[1].1,
            items: vec![mention("notes")],
        });
        assert!(app.popup().is_some());
        assert_eq!(app.update(key(KeyCode::Esc)), []);
        assert!(app.popup().is_none());
        assert_eq!(app.input_text(), "@n");
        // A space ends the mention: no more asks.
        assert!(mention_asks(&type_keys(&mut app, " x")).is_empty());
        assert_eq!(app.input_text(), "@n x");
    }

    #[test]
    fn no_providers_or_no_capability_no_asks() {
        let mut app = attached_with(&["commands", "input_hooks"]);
        assert!(mention_asks(&type_keys(&mut app, "mail @x")).is_empty());
        let mut app = attached_with(&["commands", "completion"]);
        app.update(Action::Commands {
            commands: vec![],
            keys: vec![],
            mentions: vec![MentionInfo {
                name: "notes".into(),
                description: String::new(),
                plugin: "p".into(),
            }],
        });
        assert!(mention_asks(&type_keys(&mut app, "mail @x")).is_empty());
        // An address is no mention.
        let mut app = hooked_app();
        assert!(mention_asks(&type_keys(&mut app, "me@x")).is_empty());
    }

    #[test]
    fn a_failed_mention_query_says_nothing() {
        let mut app = hooked_app();
        let asks = mention_asks(&type_keys(&mut app, "@a"));
        app.update(Action::RequestFailed {
            effect: Effect::MentionComplete {
                session_id: "s1".into(),
                query: "a".into(),
                generation: asks[1].1,
            },
            message: "no".into(),
        });
        assert_eq!(app.status_message(), None);
    }

    #[test]
    fn a_refused_message_comes_back_into_an_empty_input() {
        let mut app = hooked_app();
        let sent = send_msg(&mut app, "my password");
        assert_eq!(app.input_text(), "");
        app.update(Action::Refused {
            effect: Box::new(sent[0].clone()),
            reason: "refused by gatekeeper: that looks like a password".into(),
        });
        assert_eq!(app.input_text(), "my password");
        assert_eq!(
            app.status_message(),
            Some("refused by gatekeeper: that looks like a password")
        );
        // Typed again meanwhile: the new text stays.
        app.update(key(KeyCode::Enter));
        type_keys(&mut app, "other");
        app.update(Action::Refused {
            effect: Box::new(sent[0].clone()),
            reason: "no".into(),
        });
        assert_eq!(app.input_text(), "other");
    }

    #[test]
    fn a_refused_first_prompt_comes_back_too() {
        let (mut app, _) = app_with(&["commands", "input_hooks"]);
        app.update(Action::Sessions(vec![]));
        let sent = send_msg(&mut app, "secret plan");
        assert!(
            matches!(sent.as_slice(), [Effect::Create { text: Some(t) }] if t == "secret plan"),
            "{sent:?}"
        );
        app.update(Action::Refused {
            effect: Box::new(sent[0].clone()),
            reason: "refused by g: no".into(),
        });
        assert_eq!(app.input_text(), "secret plan");
        assert_eq!(app.status_message(), Some("refused by g: no"));
    }
}

#[cfg(test)]
mod phase_tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use h7_protocol::event::ToolKind;
    use serde_json::json;

    use super::*;

    fn attached() -> App {
        let mut app = App::new(
            PathBuf::from("/work/h7"),
            vec!["turns".into(), "approvals".into()],
            None,
            Instant::now(),
        );
        app.set_keymap(keys::Keymap::classic());
        let info = SessionInfo {
            id: "s1".into(),
            backend: "claude".into(),
            cwd: PathBuf::from("/work/h7"),
            state: SessionState::Idle,
            created_at_ms: 1,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: None,
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        };
        app.update(Action::Sessions(vec![info]));
        app
    }

    fn event(app: &mut App, seq: u64, event: AgentEvent) {
        app.update(Action::Event {
            session_id: "s1".into(),
            seq,
            event,
        });
    }

    fn state(app: &mut App, state: SessionState) {
        app.update(Action::State {
            session_id: "s1".into(),
            state,
        });
    }

    fn user(app: &mut App, seq: u64) {
        event(
            app,
            seq,
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
        );
        state(app, SessionState::Running);
    }

    fn esc() -> KeyEvent {
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    }

    #[test]
    fn the_phase_follows_activity() {
        let mut app = attached();
        assert_eq!(app.phase(), Phase::Idle);
        assert!(!app.is_working());
        user(&mut app, 1);
        assert_eq!(app.phase(), Phase::Thinking);
        assert!(app.is_working());
        event(
            &mut app,
            2,
            AgentEvent::AssistantText {
                text: "a".into(),
                partial: true,
            },
        );
        assert_eq!(app.phase(), Phase::Writing);
        event(
            &mut app,
            3,
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({"command": "cargo test"}),
            },
        );
        assert_eq!(
            app.phase(),
            Phase::Tool {
                verb: "Running".into(),
                subject: "cargo test".into()
            }
        );
        event(
            &mut app,
            4,
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({}),
            },
        );
        assert_eq!(app.phase(), Phase::Waiting);
        let later = app.now + APPROVAL_GUARD;
        app.update(Action::Tick(later));
        app.key(esc());
        event(
            &mut app,
            5,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        );
        state(&mut app, SessionState::Idle);
        assert_eq!(app.phase(), Phase::Idle);
        assert!(!app.is_working());
    }

    #[test]
    fn stopping_lasts_until_the_turn_ends() {
        let mut app = attached();
        user(&mut app, 1);
        let effects = app.key(esc());
        assert_eq!(
            effects,
            [Effect::Interrupt {
                session_id: "s1".into()
            }]
        );
        assert_eq!(app.phase(), Phase::Stopping);
        event(
            &mut app,
            2,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        );
        assert_ne!(app.phase(), Phase::Stopping);
        state(&mut app, SessionState::Idle);
        assert_eq!(app.phase(), Phase::Idle);
    }

    #[test]
    fn a_starting_session_is_working() {
        let mut app = attached();
        state(&mut app, SessionState::Starting);
        assert_eq!(app.phase(), Phase::Starting);
    }

    #[test]
    fn the_turn_has_a_clock_and_tokens() {
        let mut app = attached();
        assert_eq!(app.turn_elapsed(), None);
        user(&mut app, 1);
        event(
            &mut app,
            2,
            AgentEvent::Usage {
                input_tokens: 10,
                output_tokens: 4,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
        );
        let at = app.now + Duration::from_secs(7);
        app.update(Action::Tick(at));
        assert_eq!(app.turn_elapsed(), Some(Duration::from_secs(7)));
        event(
            &mut app,
            3,
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        );
        assert_eq!(app.turn_elapsed(), None);
    }

    #[test]
    fn the_spinner_frame_follows_the_clock_and_stands_still_when_reduced() {
        let mut app = attached();
        let t0 = app.now;
        app.update(Action::Tick(t0 + Duration::from_millis(250)));
        assert_eq!(app.spin_frame(), 2);
        app.set_caps(Caps {
            reduced_motion: true,
            ..Caps::default()
        });
        assert_eq!(app.spin_frame(), 0);
    }

    #[test]
    fn waiting_alone_does_not_animate_and_replays_are_not_live() {
        let mut app = attached();
        user(&mut app, 1);
        event(
            &mut app,
            2,
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({}),
            },
        );
        assert_eq!(app.phase(), Phase::Waiting);
        assert!(!app.animating());
        let before = app.working_step();
        let at = app.now + Duration::from_millis(300);
        app.update(Action::Tick(at));
        assert_eq!(app.working_step(), before, "no redraw churn");
        assert!(app.is_live("s1", 1));
        assert!(!app.is_live("nope", 1));
    }
}

#[cfg(test)]
mod permissions_tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use h7_protocol::plugin::ArgSpec;

    use super::*;

    const CWD: &str = "/work/h7";

    /// An app attached to session "s1" whose `permissions` command lists
    /// `modes` (empty: the command list carries none) and runs in `current`.
    fn attached_with_permissions(modes: &[&str], current: &str) -> App {
        let mut app = App::new(
            PathBuf::from(CWD),
            ["turns", "approvals", "commands", "completion"]
                .map(String::from)
                .to_vec(),
            None,
            Instant::now(),
        );
        let permissions = CommandInfo {
            name: "permissions".into(),
            description: "choose when the agent asks before acting".into(),
            plugin: "h7".into(),
            args: vec![ArgSpec {
                name: "mode".into(),
                kind: ArgKind::Enum,
                description: "a mode of this agent".into(),
                values: modes.iter().map(|m| (*m).to_owned()).collect(),
                optional: true,
            }],
        };
        app.update(Action::Commands {
            commands: vec![permissions],
            keys: Vec::new(),
            mentions: Vec::new(),
        });
        app.update(Action::Sessions(vec![SessionInfo {
            id: "s1".into(),
            backend: "claude".into(),
            cwd: PathBuf::from(CWD),
            state: SessionState::Idle,
            created_at_ms: 1,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: Some(current.into()),
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        }]));
        app
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> Action {
        Action::Key(KeyEvent::new(code, modifiers))
    }

    fn plain(code: KeyCode) -> Action {
        press(code, KeyModifiers::NONE)
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            app.update(plain(KeyCode::Char(c)));
        }
    }

    fn run(args: &str) -> Effect {
        Effect::RunCommand {
            session_id: "s1".into(),
            name: "permissions".into(),
            args: args.into(),
        }
    }

    const CLAUDE: [&str; 4] = ["default", "acceptEdits", "plan", "bypassPermissions"];

    #[test]
    fn permissions_without_an_argument_opens_the_picker_and_enter_switches_at_once() {
        let mut app = attached_with_permissions(&CLAUDE, "default");
        type_text(&mut app, "/permissions");
        assert!(
            app.update(plain(KeyCode::Enter)).is_empty(),
            "the picker opens locally"
        );
        assert!(matches!(app.mode(), Mode::Pick { selected: 0, .. }));
        assert_eq!(app.input_text(), "", "the command was taken from the input");
        app.update(plain(KeyCode::Down));
        let effects = app.update(plain(KeyCode::Enter));
        assert_eq!(effects, [run("acceptEdits")]);
        assert_eq!(*app.mode(), Mode::Normal, "no confirmation step");
    }

    #[test]
    fn the_picker_starts_on_the_current_mode_and_esc_closes_it() {
        let mut app = attached_with_permissions(&CLAUDE, "plan");
        type_text(&mut app, "/permissions");
        app.update(plain(KeyCode::Enter));
        let Mode::Pick {
            entries, selected, ..
        } = app.mode().clone()
        else {
            panic!("no picker: {:?}", app.mode());
        };
        assert_eq!(selected, 2);
        assert!(entries[2].current);
        assert_eq!(entries.len(), 4);
        assert!(app.update(plain(KeyCode::Esc)).is_empty());
        assert_eq!(*app.mode(), Mode::Normal);
        // Up and Down wrap; the switch goes to the row they land on.
        type_text(&mut app, "/permissions");
        app.update(plain(KeyCode::Enter));
        app.update(plain(KeyCode::Down));
        app.update(plain(KeyCode::Down));
        assert_eq!(app.update(plain(KeyCode::Enter)), [run("default")]);
    }

    #[test]
    fn permissions_with_an_argument_switches_without_the_picker() {
        let mut app = attached_with_permissions(&["default", "plan"], "default");
        type_text(&mut app, "/permissions plan");
        assert_eq!(app.update(plain(KeyCode::Enter)), [run("plan")]);
        assert_eq!(*app.mode(), Mode::Normal);
    }

    #[test]
    fn shift_tab_cycles_and_a_backend_without_modes_says_so() {
        let mut app = attached_with_permissions(&["default", "plan"], "default");
        let back_tab = || press(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.update(back_tab()), [run("plan")]);
        let mut codex = attached_with_permissions(&[], "default");
        // No values listed and none fetched yet: asked once, then the answer.
        let asked = codex.update(back_tab());
        assert_eq!(
            asked,
            [Effect::Complete {
                session_id: "s1".into(),
                name: "permissions".into(),
                args: String::new()
            }]
        );
        let effects = codex.update(Action::Completions {
            session_id: "s1".into(),
            input: "/permissions ".into(),
            candidates: Vec::new(),
            items: Vec::new(),
        });
        assert!(effects.is_empty());
        let message = codex.status_message().expect("a message");
        assert!(
            message.contains(modes::NO_MODES) && message.contains("claude"),
            "{message}"
        );
    }

    #[test]
    fn shift_tab_skips_bypass_and_leaves_it_for_the_first_mode_that_asks() {
        let back_tab = || press(KeyCode::BackTab, KeyModifiers::SHIFT);
        let mut app = attached_with_permissions(&["default", "plan", "bypassPermissions"], "plan");
        assert_eq!(app.update(back_tab()), [run("default")]);
        let mut app = attached_with_permissions(
            &["default", "plan", "bypassPermissions"],
            "bypassPermissions",
        );
        assert_eq!(app.update(back_tab()), [run("default")]);
        // The picker still offers bypass by name.
        type_text(&mut app, "/permissions");
        app.update(plain(KeyCode::Enter));
        assert!(
            matches!(app.mode(), Mode::Pick { entries, .. }
                if entries.iter().any(|e| e.tag == "bypassPermissions")),
            "{:?}",
            app.mode()
        );
    }

    /// The session list as the server answers it after a switch.
    fn listed_in(mode: &str) -> Action {
        Action::Sessions(vec![SessionInfo {
            id: "s1".into(),
            backend: "claude".into(),
            cwd: PathBuf::from(CWD),
            state: SessionState::Idle,
            created_at_ms: 1,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: Some(mode.into()),
            labels: Default::default(),
            suspended: false,
            resumable: false,
            creator: Default::default(),
            mode_origin: Default::default(),
        }])
    }

    #[test]
    fn a_finished_switch_refreshes_the_sessions_and_shift_tab_follows_the_new_mode() {
        let mut app = attached_with_permissions(&["default", "acceptEdits", "plan"], "default");
        let back_tab = || press(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(app.update(back_tab()), [run("acceptEdits")]);
        // The server's answer to the command asks for the list again.
        let done = Action::CommandRan {
            name: "permissions".into(),
        };
        assert_eq!(app.update(done), [Effect::RefreshSessions]);
        app.update(listed_in("acceptEdits"));
        assert_eq!(app.status_facts().mode, Some("acceptEdits"));
        assert_eq!(app.update(back_tab()), [run("plan")]);
        // Any other command leaves the list alone; /model refreshes it.
        let other = Action::CommandRan {
            name: "notes".into(),
        };
        assert!(app.update(other).is_empty());
        let model = Action::CommandRan {
            name: "model".into(),
        };
        assert_eq!(app.update(model), [Effect::RefreshSessions]);
    }

    #[test]
    fn a_failed_command_gives_its_text_back_to_the_input() {
        let mut app = attached_with_permissions(&["default", "plan"], "default");
        type_text(&mut app, "/permissions bogus");
        let effects = app.update(plain(KeyCode::Enter));
        assert_eq!(app.input_text(), "");
        let [effect] = effects.as_slice() else {
            panic!("{effects:?}")
        };
        app.update(Action::RequestFailed {
            effect: effect.clone(),
            message: "no such mode".into(),
        });
        assert_eq!(app.input_text(), "/permissions bogus");
        // What the user typed since is not overwritten.
        let mut app = attached_with_permissions(&["default", "plan"], "default");
        type_text(&mut app, "/permissions bogus");
        let effects = app.update(plain(KeyCode::Enter));
        type_text(&mut app, "next");
        app.update(Action::RequestFailed {
            effect: effects[0].clone(),
            message: "no such mode".into(),
        });
        assert_eq!(app.input_text(), "next");
    }

    #[test]
    fn modes_fetched_from_the_server_open_the_picker_and_cycle() {
        let mut app = attached_with_permissions(&[], "default");
        type_text(&mut app, "/permissions");
        let asked = app.update(plain(KeyCode::Enter));
        assert_eq!(
            asked,
            [Effect::Complete {
                session_id: "s1".into(),
                name: "permissions".into(),
                args: String::new()
            }]
        );
        assert_eq!(*app.mode(), Mode::Normal, "nothing to show yet");
        let effects = app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/permissions ".into(),
            candidates: CLAUDE.map(String::from).to_vec(),
            items: Vec::new(),
        });
        assert!(effects.is_empty());
        assert!(matches!(app.mode(), Mode::Pick { entries, .. } if entries.len() == 4));
        app.update(plain(KeyCode::Esc));
        // Known now: Shift+Tab needs no second fetch.
        let effects = app.update(press(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(effects, [run("acceptEdits")]);
    }

    #[test]
    fn models_fetched_from_the_server_open_the_model_picker() {
        let mut app = attached_with_permissions(&[], "default");
        let model = CommandInfo {
            name: "model".into(),
            description: "switch the model".into(),
            plugin: "h7".into(),
            args: vec![],
        };
        let permissions = app.commands().to_vec();
        app.update(Action::Commands {
            commands: [permissions, vec![model]].concat(),
            keys: Vec::new(),
            mentions: Vec::new(),
        });
        type_text(&mut app, "/model");
        let asked = app.update(plain(KeyCode::Enter));
        assert_eq!(
            asked,
            [Effect::Complete {
                session_id: "s1".into(),
                name: "model".into(),
                args: String::new()
            }]
        );
        // An answer for the permissions does not open the model picker.
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/permissions ".into(),
            candidates: CLAUDE.map(String::from).to_vec(),
            items: Vec::new(),
        });
        assert_eq!(*app.mode(), Mode::Normal);
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/model ".into(),
            candidates: vec!["opus".into(), "sonnet".into()],
            items: Vec::new(),
        });
        let Mode::Pick {
            command, entries, ..
        } = app.mode().clone()
        else {
            panic!("no picker: {:?}", app.mode());
        };
        assert_eq!(command, "model");
        assert_eq!(entries.len(), 2);
        app.update(plain(KeyCode::Down));
        let effects = app.update(plain(KeyCode::Enter));
        assert_eq!(
            effects,
            [Effect::RunCommand {
                session_id: "s1".into(),
                name: "model".into(),
                args: "sonnet".into(),
            }]
        );
        // A backend that lists no models says so.
        type_text(&mut app, "/model");
        app.update(plain(KeyCode::Enter));
        app.update(Action::Completions {
            session_id: "s1".into(),
            input: "/model ".into(),
            candidates: vec![],
            items: Vec::new(),
        });
        assert_eq!(*app.mode(), Mode::Normal);
        assert!(
            app.status_message()
                .is_some_and(|m| m.contains(modes::NO_MODELS)),
            "{:?}",
            app.status_message()
        );
    }

    #[test]
    fn a_failed_fetch_forgets_what_was_wanted() {
        let mut app = attached_with_permissions(&[], "default");
        let back_tab = || press(KeyCode::BackTab, KeyModifiers::SHIFT);
        let effects = app.update(back_tab());
        let Some(effect) = effects.into_iter().next() else {
            panic!("no fetch")
        };
        app.update(Action::RequestFailed {
            effect,
            message: "boom".into(),
        });
        // Asked again, and a late answer for the old ask does nothing.
        assert_eq!(app.update(back_tab()).len(), 1);
    }

    #[test]
    fn a_late_answer_does_not_take_over_another_screen() {
        let mut app = attached_with_permissions(&[], "default");
        assert_eq!(
            app.update(press(KeyCode::BackTab, KeyModifiers::SHIFT))
                .len(),
            1
        );
        app.update(plain(KeyCode::F(1)));
        assert_eq!(*app.mode(), Mode::Help);
        let late = Action::Completions {
            session_id: "s1".into(),
            input: "/permissions ".into(),
            candidates: CLAUDE.map(String::from).to_vec(),
            items: Vec::new(),
        };
        assert!(app.update(late).is_empty());
        assert_eq!(*app.mode(), Mode::Help, "help stays, nothing is switched");
    }

    #[test]
    fn mode_is_gone() {
        let mut app = attached_with_permissions(&["default", "plan"], "default");
        type_text(&mut app, "/mode plan");
        assert!(matches!(
            &app.update(plain(KeyCode::Enter))[..],
            [Effect::Send { .. }]
        ));
    }

    #[test]
    fn the_picker_hints_and_a_dangerous_mode_adds_its_key_while_running() {
        let mut app = attached_with_permissions(&CLAUDE, "default");
        type_text(&mut app, "/permissions");
        app.update(plain(KeyCode::Enter));
        let hints: Vec<_> = app.hints().iter().map(|h| (h.key, h.word)).collect();
        assert_eq!(
            hints,
            [("↑↓", "choose"), ("enter", "switch"), ("esc", "cancel")]
        );
        app.update(plain(KeyCode::Esc));

        let mut app = attached_with_permissions(&CLAUDE, "bypassPermissions");
        app.update(Action::State {
            session_id: "s1".into(),
            state: SessionState::Running,
        });
        let hints: Vec<_> = app.hints().iter().map(|h| (h.key, h.word)).collect();
        assert_eq!(
            hints,
            [("esc", "stop"), ("shift+tab", "change permissions")]
        );
    }

    #[test]
    fn a_plugin_key_bound_to_permissions_does_nothing() {
        let mut app = attached_with_permissions(&CLAUDE, "default");
        app.update(Action::Commands {
            commands: Vec::new(),
            keys: vec![KeyBinding {
                key: "ctrl+q".into(),
                command: "permissions".into(),
                args: "bypassPermissions".into(),
                plugin: "p".into(),
            }],
            mentions: Vec::new(),
        });
        let effects = app.update(press(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(effects.is_empty(), "{effects:?}");
    }
}

#[cfg(test)]
mod mention_tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::*;

    fn plain(code: KeyCode) -> Action {
        Action::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Types `text`, answering each walk request the way the client would.
    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            for effect in app.update(plain(KeyCode::Char(c))) {
                if let Effect::Walk { root } = effect {
                    let paths = popup::walk(&root, popup::WALK_LIMIT);
                    app.update(Action::Walked { root, paths });
                }
            }
        }
    }

    fn in_dir(files: &[&str]) -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        for p in files {
            let path = dir.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let app = App::new(dir.path().to_path_buf(), Vec::new(), None, Instant::now());
        (app, dir)
    }

    #[test]
    fn picking_a_path_inserts_it_plainly() {
        let (mut app, _dir) = in_dir(&["src/main.rs", "README.md"]);
        type_text(&mut app, "look at @ma");
        assert!(app.popup().is_some());
        app.update(plain(KeyCode::Tab));
        assert_eq!(app.input_text(), "look at src/main.rs ");
    }

    #[test]
    fn the_walk_is_asked_once_then_again_when_stale() {
        let (mut app, _dir) = in_dir(&["a.txt"]);
        let first = app.update(plain(KeyCode::Char('@')));
        assert!(
            matches!(first.as_slice(), [Effect::Walk { .. }]),
            "{first:?}"
        );
        // In flight: not asked again.
        assert!(app.update(plain(KeyCode::Char('a'))).is_empty());
        let Effect::Walk { root } = first.into_iter().next().unwrap() else {
            unreachable!()
        };
        app.update(Action::Walked {
            root,
            paths: vec!["a.txt".into()],
        });
        // Fresh: not asked again.
        assert!(app.update(plain(KeyCode::Char('t'))).is_empty());
        let later = app.now() + Duration::from_secs(11);
        app.update(Action::Tick(later));
        let again = app.update(plain(KeyCode::Char('x')));
        assert!(
            matches!(again.as_slice(), [Effect::Walk { .. }]),
            "{again:?}"
        );
    }

    #[test]
    fn the_popup_shares_the_walk_and_ranks_a_query_once() {
        let (mut app, _dir) = in_dir(&["a.txt"]);
        let effects = app.update(plain(KeyCode::Char('@')));
        let Some(Effect::Walk { root }) = effects.into_iter().next() else {
            panic!("no walk");
        };
        let paths = (0..20_000).map(|i| format!("dir/file{i}.rs")).collect();
        app.update(Action::Walked { root, paths });
        let first = app.popup().expect("popup");
        let second = app.popup().expect("popup");
        let cache = app.walk.as_ref().expect("cache");
        assert!(Arc::ptr_eq(&first.entries, &cache.entries));
        assert!(Arc::ptr_eq(&second.entries, &cache.entries));
        let memo = cache.memo.lock().unwrap();
        assert_eq!(memo.as_ref().map(|(q, _)| q.as_str()), Some(""));
    }

    #[test]
    fn a_walk_for_another_root_is_ignored_and_a_failed_walk_is_forgotten() {
        let (mut app, _dir) = in_dir(&["a.txt"]);
        let effects = app.update(plain(KeyCode::Char('@')));
        let Some(Effect::Walk { root }) = effects.into_iter().next() else {
            panic!("no walk");
        };
        let other = root.join("elsewhere");
        app.update(Action::Walked {
            root: other,
            paths: vec!["x".into()],
        });
        assert!(app.walk.is_none());
        assert!(app.walk_asked.is_some());
        app.update(Action::RequestFailed {
            effect: Effect::Walk { root },
            message: "no".into(),
        });
        assert!(app.walk_asked.is_none());
        let again = app.update(plain(KeyCode::Char('a')));
        assert!(
            matches!(again.as_slice(), [Effect::Walk { .. }]),
            "{again:?}"
        );
    }
}
