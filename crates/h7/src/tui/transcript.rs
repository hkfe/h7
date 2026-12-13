//! Agent events -> transcript items -> wrapped lines.

use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};
use h7_protocol::tunnel::{Direction, Envelope, MessageKind, TunnelStatusKind, Via};
use h7_protocol::ui::{Span, StyleToken};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::card;
use super::diff::{self, FileDiff};
use super::glyphs::{Glyphs, UNICODE};
use super::markdown;
use super::modes;
use super::question;
use super::rows::{self, Row, Seg};
use super::theme::{Surface, Tone};
use super::tools::{self, Close, Output, ReasoningShow, ToolsConfig};

/// How a tool call ended, as far as the transcript knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// Called, no result yet.
    Running,
    /// Finished without error.
    Done,
    /// Finished with an error; holds the reason (`tools::failure_reason`).
    Failed(String),
    /// The turn ended, or the session did, without a result.
    Interrupted,
}

/// What became of an approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Pending,
    Approved,
    Denied,
    /// The session ended before it was answered.
    Unanswered,
}

/// What the rows of things still running need: the model's clock and the
/// spinner frame.
#[derive(Debug, Clone, Copy)]
pub struct Live {
    pub now: Option<Instant>,
    pub tick: u64,
    pub reduced: bool,
}

impl Live {
    /// A frozen picture: no clock, the first frame.
    pub const NONE: Live = Live {
        now: None,
        tick: 0,
        reduced: false,
    };
}

/// One entry of a session's transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A message the user sent; `turn` is the server's number for the turn it starts.
    User { text: String, turn: Option<u64> },
    /// Assistant text; `partial` while streamed chunks are still arriving.
    Assistant { text: String, partial: bool },
    /// A tool call: its input, what it acts on, how it ended and what it printed.
    Tool {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        kind: ToolKind,
        input: Value,
        /// What the call acts on, made when it arrived (`tools::subject`).
        subject: Vec<Seg>,
        /// The diffs an edit describes, made when the call arrived.
        diff: Vec<FileDiff>,
        status: ToolStatus,
        output: Option<Output>,
        /// When this client saw the call begin live (None while replaying).
        started: Option<Instant>,
        /// How long it took, for a call seen live from start to end.
        took: Option<Duration>,
    },
    /// An approval request with a one-line summary of its input.
    Approval {
        id: String,
        tool: String,
        summary: String,
        kind: ToolKind,
        /// What the call acts on, for the receipt.
        subject: Vec<Seg>,
        outcome: ApprovalOutcome,
    },
    /// The agent's reasoning (`Reasoning` events of one block): `open` while
    /// its live deltas are still arriving; `took` for a block seen live from
    /// start to end.
    Reasoning {
        id: String,
        text: String,
        open: bool,
        /// When this client saw the block begin live.
        started: Option<Instant>,
        took: Option<Duration>,
    },
    /// A backend error, or the reason a turn failed.
    Error(String),
    /// The session's backend exited, with its exit code if known.
    Exited(Option<i32>),
    /// A rule across the width with words in it: the server stopped, the
    /// session resumed (`warn` when without the agent's memory).
    Rule { text: String, warn: bool },
    /// Something worth a line that is not part of the conversation.
    Notice(NoticeLevel, String),
    /// Context a plugin attached to a message: `context from <from>: <first line>` behind the context glyph.
    Context(String),
    /// A message relayed between sessions: `<from> to <to> (hop <n>): <first line>` behind the relay glyph.
    /// Old logs only: AgentTunnel records `Tunnel` events now.
    Relay(String),
    /// An AgentTunnel message this session got (`In`) or sent (`Out`).
    Tunnel(Box<TunnelItem>),
    /// A plugin's own event: the lines its formatter made (empty: the fallback line),
    /// and the diff it showed under them.
    Custom {
        plugin: String,
        name: String,
        lines: Vec<Span>,
        diff: Vec<FileDiff>,
    },
}

/// An AgentTunnel message as the transcript shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct TunnelItem {
    pub id: String,
    pub dir: Direction,
    /// The other party as shown: `reviewer·3f2a`, `3f2a`, `user`, `plugin:x`.
    pub peer: String,
    pub kind: MessageKind,
    pub subject: Option<String>,
    pub body: String,
    /// It came as context of the user's message rather than as a turn.
    pub with_message: bool,
    /// What last became of an outgoing message, with why (a refusal).
    pub status: Option<(TunnelStatusKind, Option<String>)>,
}

/// A tunnel message's body shows this many lines until opened.
pub const TUNNEL_PREVIEW: usize = 6;

/// How the transcript names a tunnel address: a session by its role (if it
/// has one) and the first four characters of its id, anything else as it is.
pub fn peer_label(address: &str, roles: &HashMap<String, String>) -> String {
    match address.strip_prefix("session:") {
        Some(id) => {
            let short: String = id.chars().take(4).collect();
            match roles.get(id) {
                Some(role) => sanitize(&format!("{role}\u{b7}{short}")),
                None => sanitize(&short),
            }
        }
        None => sanitize(address),
    }
}

/// The most items a transcript keeps. A session can run for days; what the
/// UI holds of it must not grow with it. The server's log of the session
/// stays whole.
pub const MAX_ITEMS: usize = 10_000;

/// How many of the oldest items go at once when a transcript is full.
/// Dropping them one by one would move every item for every new one.
const DROP_BATCH: usize = 1_000;

/// The text of the notice that stands where dropped items were.
fn dropped_notice(dropped: usize) -> String {
    format!("{dropped} older items dropped: a transcript keeps at most {MAX_ITEMS}")
}

/// Set on a toggle target that is the `Worked` line of the batch starting
/// at the item the rest of the target names (rather than that item itself).
pub const WORKED: usize = 1 << (usize::BITS - 1);

/// The item a toggle target belongs to.
pub fn target_item(target: usize) -> usize {
    target & !WORKED
}

/// What is open (automatic folding, Ctrl+O, toggles), and which target the
/// browse cursor is on.
#[derive(Debug, Clone, Copy)]
pub struct Expansion<'a> {
    /// Ctrl+O: every target is open, apart from the ones toggled closed.
    pub all: bool,
    /// Targets opened (`true`) or closed (`false`) by hand: these win over
    /// the automatic state.
    pub manual: &'a HashMap<usize, bool>,
    /// The target browse mode has selected.
    pub selected: Option<usize>,
    /// How the tool tree folds itself.
    pub tools: ToolsConfig,
    /// Whether a turn is in progress, so the newest batch may still grow.
    pub live_tail: bool,
}

impl Expansion<'_> {
    /// Whether item `item` (not a tool call) shows its hidden rows.
    pub fn is_open(&self, item: usize) -> bool {
        self.manual.get(&item).copied().unwrap_or(self.all)
    }

    /// Whether finished reasoning item `item` shows its text: folded unless
    /// `reasoning.show = "full"`, Ctrl+O or a toggle opens it.
    pub fn reasoning_open(&self, item: usize) -> bool {
        self.manual
            .get(&item)
            .copied()
            .unwrap_or(self.all || self.tools.reasoning == ReasoningShow::Full)
    }
}

impl Expansion<'static> {
    /// Nothing toggled, nothing selected, default folding, no turn running.
    pub fn none() -> Expansion<'static> {
        static EMPTY: std::sync::LazyLock<HashMap<usize, bool>> =
            std::sync::LazyLock::new(HashMap::new);
        Expansion {
            all: false,
            manual: &EMPTY,
            selected: None,
            tools: ToolsConfig::default(),
            live_tail: false,
        }
    }
}

/// An expanded output shows at most this many rows: the first and last
/// halves around `⋮ N more`.
const OUTPUT_EXPANDED_MAX: usize = 200;

/// A plugin's event shows this many of its lines until expanded.
const CUSTOM_PREVIEW: usize = 8;

/// Context and relay rows longer than this many cells can be expanded.
const LONG_ROW: usize = 40;

/// A session's transcript: its items, the seq of the last event applied, and
/// how many lines each item wraps to.
///
/// It keeps at most [`MAX_ITEMS`] items: when one more arrives, the oldest
/// are dropped and a `Notice` at the top says how many have been so far.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    items: Vec<Item>,
    /// Items dropped from the top so far. While it is not 0, the first item
    /// is the notice that says so.
    dropped: usize,
    last_seq: u64,
    /// The session's working directory, which paths are shown relative to.
    cwd: PathBuf,
    /// Wrapped lines of each item at `counted_width`; None when the item
    /// changed since it was last counted. Parallel to `items`.
    line_counts: Vec<Option<usize>>,
    counted_width: u16,
    /// Targets opened or closed by hand (see `Expansion::manual`). Indexes
    /// into `items`; every change touches the line counts it moves.
    manual: HashMap<usize, bool>,
    /// Ctrl+O: everything open.
    all_expanded: bool,
    /// How the tool tree folds itself.
    tools: ToolsConfig,
    /// A turn is in progress: the newest batch of tool calls may grow.
    turn_open: bool,
    /// When this client saw the turn in progress begin live (None while
    /// replaying).
    started: Option<Instant>,
    /// What each running call has printed so far (its live `ToolProgress`),
    /// at most `LIVE_OUTPUT_BYTES` of the end; gone with its result.
    live_output: HashMap<String, String>,
    /// The live tail of a subscription, held until the replay reaches the
    /// seq it was taken at: the events it belongs after.
    tail: Option<(u64, Vec<AgentEvent>)>,
    /// Session id -> role label, for naming tunnel peers.
    roles: HashMap<String, String>,
}

/// The most of a running call's live output a transcript keeps (its end).
const LIVE_OUTPUT_BYTES: usize = 16 * 1024;

impl Transcript {
    /// An empty transcript of a session working in `cwd`.
    pub fn with_cwd(cwd: PathBuf) -> Transcript {
        Transcript {
            cwd,
            ..Transcript::default()
        }
    }

    /// This transcript with the tool tree folding as `tools` says.
    pub fn with_tools(mut self, tools: ToolsConfig) -> Transcript {
        self.tools = tools;
        self
    }

    /// The role labels of the sessions this client knows (id -> role), for
    /// naming the peers of tunnel messages that arrive from now on.
    pub fn set_roles(&mut self, roles: HashMap<String, String>) {
        self.roles = roles;
    }

    /// The items, oldest first.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The seq of the last event applied, 0 before the first.
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// When this client saw the turn in progress begin (None for a replayed
    /// turn, or none in progress).
    pub fn turn_started(&self) -> Option<Instant> {
        self.started
    }

    /// The newest tool call still running in the turn in progress.
    pub fn running_tool(&self) -> Option<&Item> {
        self.items
            .iter()
            .rev()
            .take_while(|item| !matches!(item, Item::User { .. }))
            .find(|item| {
                matches!(
                    item,
                    Item::Tool {
                        status: ToolStatus::Running,
                        ..
                    }
                )
            })
    }

    /// Whether the last item is assistant text still being streamed.
    pub fn writing(&self) -> bool {
        matches!(
            self.items.last(),
            Some(Item::Assistant { partial: true, .. })
        )
    }

    /// How many of the oldest items have been dropped so far.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Appends an item. Past `MAX_ITEMS`, the oldest `DROP_BATCH` go (see
    /// `drop_oldest`).
    pub fn push(&mut self, item: Item) {
        // What follows a batch can close or fold it.
        if let Some(last) = self.items.last().map(|_| self.items.len() - 1)
            && in_run(&self.items[last])
        {
            self.touch_batch(last);
        }
        self.items.push(item);
        self.line_counts.push(None);
        if self.items.len() > MAX_ITEMS {
            self.drop_oldest();
        }
    }

    /// Drops the `DROP_BATCH` oldest items and leaves, as the first item, a
    /// notice of how many have been dropped so far.
    fn drop_oldest(&mut self) {
        self.line_counts.resize(self.items.len(), None);
        // The notice of earlier drops stays where it is and is rewritten.
        let first = usize::from(self.dropped > 0);
        let end = (first + DROP_BATCH).min(self.items.len());
        self.items.drain(first..end);
        self.line_counts.drain(first..end);
        // What was open moves with its item: up by what went, and down by
        // the notice that is put at the top when there was none.
        let gone = end - first;
        let notice_added = usize::from(first == 0);
        self.manual = self
            .manual
            .iter()
            .filter_map(|(&target, &open)| {
                shift_target(target, first, gone, notice_added).map(|t| (t, open))
            })
            .collect();
        self.dropped += end - first;
        let notice = Item::Notice(NoticeLevel::Info, dropped_notice(self.dropped));
        if first == 0 {
            self.items.insert(0, notice);
            self.line_counts.insert(0, None);
        } else {
            self.items[0] = notice;
            self.touch(0);
        }
        // The first item kept may have been in a batch that is cut.
        self.touch_batch(1);
    }

    /// Wrapped lines of all the items at `width`, the same as
    /// `wrap(items, width).len()`. Only items that changed since the last
    /// call are wrapped again, unless the width changed.
    pub fn line_count(&mut self, width: u16) -> usize {
        if width != self.counted_width {
            self.line_counts.iter_mut().for_each(|count| *count = None);
            self.counted_width = width;
        }
        self.line_counts.resize(self.items.len(), None);
        let wrap_width = usize::from(width.max(1));
        let open = Expansion {
            all: self.all_expanded,
            manual: &self.manual,
            selected: None,
            tools: self.tools,
            live_tail: self.turn_open,
        };
        let mut scratch = Vec::new();
        let mut total = 0usize;
        for (index, count) in self.line_counts.iter_mut().enumerate() {
            let lines = match *count {
                Some(lines) => lines,
                None => {
                    scratch.clear();
                    wrap_item(
                        &self.items,
                        index,
                        wrap_width,
                        &mut scratch,
                        &open,
                        &UNICODE,
                        &Live::NONE,
                    );
                    *count = Some(scratch.len());
                    scratch.len()
                }
            };
            total = total.saturating_add(lines);
        }
        total
    }

    /// What is open, for drawing; `selected` is the browse cursor.
    pub fn expansion(&self, selected: Option<usize>) -> Expansion<'_> {
        Expansion {
            all: self.all_expanded,
            manual: &self.manual,
            selected,
            tools: self.tools,
            live_tail: self.turn_open,
        }
    }

    /// Ctrl+O: opens everything, or goes back to the automatic folding.
    /// What was opened or closed by hand is forgotten either way.
    pub fn toggle_all(&mut self) {
        self.all_expanded = !self.all_expanded;
        self.manual.clear();
        self.line_counts.iter_mut().for_each(|count| *count = None);
    }

    /// Whether Ctrl+O has everything open.
    #[cfg(test)]
    pub fn all_open(&self) -> bool {
        self.all_expanded
    }

    /// Opens `target` (an item, or a `Worked` line with [`WORKED`]) if it
    /// shows closed, closes it if it shows open. The choice holds until
    /// Ctrl+O.
    pub fn toggle(&mut self, target: usize) {
        let index = target_item(target);
        if index >= self.items.len() {
            return;
        }
        let open = shows_open(&self.items, target, &self.expansion(None));
        self.manual.insert(target, !open);
        self.touch_batch(index);
    }

    /// The targets on screen, top to bottom: each `Worked` line, each call
    /// not hidden in a closed one, and each other item that opens.
    pub fn targets(&self) -> Vec<usize> {
        targets(&self.items, &self.expansion(None))
    }

    /// The newest target, or the closest one before (`before`) or after
    /// (`after`) `from`.
    pub fn newest_target(&self) -> Option<usize> {
        self.targets().pop()
    }

    pub fn target_before(&self, from: usize) -> Option<usize> {
        let key = order(from);
        self.targets().into_iter().rev().find(|&t| order(t) < key)
    }

    pub fn target_after(&self, from: usize) -> Option<usize> {
        let key = order(from);
        self.targets().into_iter().find(|&t| order(t) > key)
    }

    /// Where each item's rows start and how many there are, counted in the
    /// scroll range, from the top.
    pub fn item_spans(&mut self, width: u16) -> Vec<(usize, usize)> {
        self.line_count(width);
        let mut at = 0;
        self.line_counts
            .iter()
            .map(|count| {
                let len = count.unwrap_or(0);
                let span = (at, len);
                at += len;
                span
            })
            .collect()
    }

    /// Marks item `index` as changed, so its lines are counted again.
    fn touch(&mut self, index: usize) {
        if let Some(count) = self.line_counts.get_mut(index) {
            *count = None;
        }
    }

    /// Marks item `index` as changed, and with it every item of its batch:
    /// how one call shows depends on the others.
    fn touch_batch(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        let (start, end) = run_of(&self.items, index);
        for i in start..end.max(index + 1) {
            self.touch(i);
        }
    }

    /// Applies one event. Returns false, changing nothing, when `seq` is not
    /// greater than the last seq applied (a replayed or duplicated event).
    /// Text from the event is sanitised (see `sanitize`).
    pub fn apply(&mut self, seq: u64, event: &AgentEvent) -> bool {
        self.apply_at(seq, event, None)
    }

    /// `apply` for an event that arrives now rather than from a replay: a
    /// turn begun by it is timed, so its turn end can say how long it took.
    pub fn apply_live(&mut self, seq: u64, event: &AgentEvent, now: Instant) -> bool {
        self.apply_at(seq, event, Some(now))
    }

    /// Applies an event of the session's live channel (`session.live`): never
    /// recorded, so it has no seq. A live text delta, reasoning delta or
    /// running call's output; anything else changes nothing (false).
    pub fn apply_unrecorded(&mut self, event: &AgentEvent, now: Instant) -> bool {
        match event {
            AgentEvent::AssistantText {
                text,
                partial: true,
            } => {
                self.assistant_text(text, true);
                true
            }
            AgentEvent::Reasoning {
                id,
                text,
                partial: true,
                ..
            } => self.reasoning(id, text, true, Some(now)),
            AgentEvent::ToolProgress { id, chunk, .. } => self.tool_progress(id, chunk),
            _ => false,
        }
    }

    /// Takes the live tail a subscription answered with, taken when the
    /// session's log ended at `last_seq`. It replaces what this transcript
    /// streamed of the same blocks, once the replay has reached `last_seq`.
    pub fn set_tail(&mut self, last_seq: u64, events: Vec<AgentEvent>, now: Instant) {
        if events.is_empty() {
            return;
        }
        self.tail = Some((last_seq, events));
        self.apply_tail(now);
    }

    fn apply_tail(&mut self, now: Instant) {
        let Some((_, events)) = self.tail.take_if(|(at, _)| *at <= self.last_seq) else {
            return;
        };
        // What was streamed before is in the tail again, whole.
        for event in &events {
            match event {
                AgentEvent::ToolProgress { id, .. } => {
                    self.live_output.remove(id);
                }
                AgentEvent::Reasoning { id, .. } => {
                    if let Some(index) = self.reasoning_at(id)
                        && let Some(Item::Reasoning {
                            text, open: true, ..
                        }) = self.items.get_mut(index)
                    {
                        text.clear();
                    }
                }
                AgentEvent::AssistantText { partial: true, .. } => {
                    if let Some(Item::Assistant {
                        text,
                        partial: true,
                    }) = self.items.last_mut()
                    {
                        text.clear();
                    }
                }
                _ => {}
            }
        }
        for event in &events {
            self.apply_unrecorded(event, now);
        }
    }

    fn apply_at(&mut self, seq: u64, event: &AgentEvent, now: Option<Instant>) -> bool {
        if seq <= self.last_seq {
            return false;
        }
        self.last_seq = seq;
        let applied = self.apply_recorded(event, now);
        if self.tail.is_some() {
            self.apply_tail(now.unwrap_or_else(Instant::now));
        }
        applied
    }

    fn apply_recorded(&mut self, event: &AgentEvent, now: Option<Instant>) -> bool {
        match event {
            AgentEvent::SessionStarted { backend, model, .. } => {
                let text = match model {
                    Some(model) => format!("session started: {backend} · {model}"),
                    None => format!("session started: {backend}"),
                };
                self.push(Item::Notice(NoticeLevel::Info, sanitize(&text)));
            }
            AgentEvent::UserMessage { text, turn } => {
                self.close_partial();
                self.interrupt_running();
                self.started = now;
                self.turn_open = true;
                self.push(Item::User {
                    text: sanitize(text),
                    turn: *turn,
                });
            }
            AgentEvent::AssistantText { text, partial } => self.assistant_text(text, *partial),
            AgentEvent::ToolCall {
                id,
                name,
                kind,
                input,
            } => {
                self.close_partial();
                let mut diff = if *kind == ToolKind::Edit {
                    diff::from_input(name, input)
                } else {
                    Vec::new()
                };
                for file in &mut diff {
                    file.path = tools::relative_move(&file.path, &self.cwd);
                }
                let questions = (name == question::QUESTION_TOOL)
                    .then(|| question::parse(input))
                    .flatten();
                let subject = match diff.as_slice() {
                    [] if questions.is_some() => vec![Seg::new(
                        question::subject(questions.map_or(0, |q| q.len())),
                        Tone::Text,
                    )],
                    [] => tools::subject(*kind, input, &self.cwd),
                    [one] => vec![Seg::new(sanitize(&one.path), Tone::Text)],
                    many => vec![Seg::new(format!("{} files", many.len()), Tone::Text)],
                };
                self.push(Item::Tool {
                    id: id.clone(),
                    name: sanitize(name),
                    kind: *kind,
                    input: input.clone(),
                    subject,
                    diff,
                    status: ToolStatus::Running,
                    output: None,
                    started: now,
                    took: None,
                });
            }
            AgentEvent::ToolResult {
                id,
                output,
                is_error,
            } => {
                self.live_output.remove(id.as_str());
                let found = self
                    .items
                    .iter()
                    .rposition(|item| matches!(item, Item::Tool { id: call, .. } if call == id));
                if let Some(index) = found {
                    if let Some(Item::Tool {
                        name,
                        input,
                        status,
                        output: kept,
                        started,
                        took,
                        ..
                    }) = self.items.get_mut(index)
                    {
                        let mut out = tools::output_of(output);
                        // An answered question reads as its answers.
                        if let Some(questions) = (name == question::QUESTION_TOOL && !*is_error)
                            .then(|| question::parse(input))
                            .flatten()
                        {
                            let text = out.lines.join("\n");
                            out = tools::Output {
                                lines: vec![question::summary(&questions, &text, &UNICODE)],
                                cut: false,
                            };
                        }
                        *status = if *is_error {
                            ToolStatus::Failed(sanitize(&tools::failure_reason(&out)))
                        } else {
                            ToolStatus::Done
                        };
                        *kept = Some(out);
                        *took = started
                            .zip(now)
                            .map(|(start, now)| now.saturating_duration_since(start));
                    }
                    self.touch_batch(index);
                    // A pass fixes the earlier failures of the same command:
                    // their batches can fold now.
                    if !*is_error {
                        let fixed: Vec<usize> = (0..index)
                            .filter(|&i| failed_like(&self.items, i, index))
                            .collect();
                        for i in fixed {
                            self.touch_batch(i);
                        }
                    }
                }
            }
            AgentEvent::ApprovalRequested {
                id,
                tool,
                kind,
                input,
            } => {
                self.close_partial();
                // A question is answered in its picker, and its call row
                // shows the answers: no approval row, no receipt.
                if tool == question::QUESTION_TOOL && question::parse(input).is_some() {
                    return true;
                }
                self.push(Item::Approval {
                    id: id.clone(),
                    tool: sanitize(tool),
                    summary: summarize(input),
                    kind: *kind,
                    subject: card::target(*kind, &sanitize(tool), input, &self.cwd),
                    outcome: ApprovalOutcome::Pending,
                });
            }
            AgentEvent::ApprovalResolved { id, approved } => {
                let found = self.items.iter().rposition(
                    |item| matches!(item, Item::Approval { id: request, .. } if request == id),
                );
                if let Some(index) = found {
                    if let Some(Item::Approval { outcome, .. }) = self.items.get_mut(index) {
                        *outcome = if *approved {
                            ApprovalOutcome::Approved
                        } else {
                            ApprovalOutcome::Denied
                        };
                    }
                    self.touch(index);
                }
            }
            AgentEvent::TurnCompleted {
                is_error, result, ..
            } => {
                // An interrupted turn may leave streamed text without its
                // final chunk; it is all there will be.
                self.close_partial();
                self.close_reasoning(now);
                self.interrupt_running();
                if let (true, Some(result)) = (is_error, result) {
                    self.push(Item::Error(sanitize(result)));
                }
                // No row of its own: no time, tool count or cost under a
                // message.
                self.started = None;
                self.end_turn();
            }
            AgentEvent::BackendError { message } => {
                self.close_partial();
                self.push(Item::Error(sanitize(message)));
            }
            AgentEvent::SessionExited { code } => {
                self.close_partial();
                self.close_reasoning(now);
                self.interrupt_running();
                let open: Vec<usize> = self
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| {
                        matches!(
                            i,
                            Item::Approval {
                                outcome: ApprovalOutcome::Pending,
                                ..
                            }
                        )
                    })
                    .map(|(n, _)| n)
                    .collect();
                for index in open {
                    if let Some(Item::Approval { outcome, .. }) = self.items.get_mut(index) {
                        *outcome = ApprovalOutcome::Unanswered;
                    }
                    self.touch(index);
                }
                self.end_turn();
                self.push(Item::Exited(*code));
            }
            AgentEvent::Notice { level, text } => {
                self.close_partial();
                self.push(match level {
                    NoticeLevel::Error => Item::Error(sanitize(text)),
                    level => Item::Notice(*level, sanitize(text)),
                });
            }
            AgentEvent::Context { text, from } => {
                self.close_partial();
                let line = format!("context from {from}: {}", head_line(text));
                self.push(Item::Context(sanitize(&line)));
            }
            AgentEvent::Relay {
                from,
                to,
                hop,
                text,
            } => {
                self.close_partial();
                let line = format!(
                    "relay from {} to {} (hop {hop}): {}",
                    crate::render::short_id(from),
                    crate::render::short_id(to),
                    head_line(text)
                );
                self.push(Item::Relay(sanitize(&line)));
            }
            AgentEvent::Tunnel { dir, via, envelope } => {
                self.close_partial();
                self.tunnel(*dir, *via, envelope);
            }
            AgentEvent::TunnelStatus { id, status, detail } => {
                self.tunnel_status(id, *status, detail.as_deref());
            }
            AgentEvent::Custom {
                plugin, name, view, ..
            } => {
                self.close_partial();
                let lines = view.as_ref().map(|v| v.lines.clone()).unwrap_or_default();
                let diff = view
                    .as_ref()
                    .and_then(|v| v.diff.as_deref())
                    .map(diff::parse)
                    .unwrap_or_default();
                self.push(Item::Custom {
                    plugin: sanitize(plugin),
                    name: sanitize(name),
                    lines,
                    diff,
                });
            }
            AgentEvent::Reasoning {
                id, text, partial, ..
            } => return self.reasoning(id, text, *partial, now),
            // Live only: a recorded one is not expected; shown all the same.
            AgentEvent::ToolProgress { id, chunk, .. } => return self.tool_progress(id, chunk),
            // The bypass tag and live values show the mode; a refused switch comes with a notice.
            AgentEvent::Usage { .. }
            | AgentEvent::ModeChanged { .. }
            | AgentEvent::Raw { .. }
            | AgentEvent::Unknown => {}
            AgentEvent::SessionSuspended { .. } => {
                // The backend has gone: what it was doing will not end.
                self.close_partial();
                self.interrupt_running();
                self.end_turn();
                self.push(Item::Rule {
                    text: "server stopped".into(),
                    warn: false,
                });
            }
            AgentEvent::SessionResumed { fresh, .. } => {
                self.close_partial();
                self.push(Item::Rule {
                    text: if *fresh {
                        "resumed without the agent's memory (recap attached)".into()
                    } else {
                        "resumed".into()
                    },
                    warn: *fresh,
                });
            }
        }
        true
    }

    fn tunnel(&mut self, dir: Direction, via: Via, envelope: &Envelope) {
        let peer = match dir {
            Direction::In => &envelope.from,
            Direction::Out => &envelope.to,
        };
        let status = match (dir, via) {
            (Direction::Out, Via::Held) => Some((TunnelStatusKind::Held, None)),
            _ => None,
        };
        self.push(Item::Tunnel(Box::new(TunnelItem {
            id: envelope.id.clone(),
            dir,
            peer: peer_label(peer, &self.roles),
            kind: envelope.kind,
            subject: envelope.subject.as_deref().map(sanitize),
            body: sanitize(&envelope.body),
            with_message: dir == Direction::In && via == Via::Context,
            status,
        })));
    }

    /// Puts `status` on the outgoing message `id`, if it is shown. A later
    /// `delivered` or `read` never hides an `answered`.
    fn tunnel_status(&mut self, id: &str, status: TunnelStatusKind, detail: Option<&str>) {
        let found = self.items.iter().rposition(
            |item| matches!(item, Item::Tunnel(t) if t.id == id && t.dir == Direction::Out),
        );
        let Some(index) = found else { return };
        if let Item::Tunnel(t) = &mut self.items[index] {
            let rank = |s: TunnelStatusKind| match s {
                TunnelStatusKind::Sent => 0,
                TunnelStatusKind::Delivered | TunnelStatusKind::Held => 1,
                TunnelStatusKind::Read => 2,
                _ => 3,
            };
            if t.status
                .as_ref()
                .is_some_and(|(old, _)| rank(*old) > rank(status))
            {
                return;
            }
            t.status = Some((status, detail.map(sanitize)));
        }
        self.touch(index);
    }

    fn assistant_text(&mut self, chunk: &str, partial: bool) {
        let chunk = sanitize(chunk);
        if let Some(Item::Assistant {
            text,
            partial: open @ true,
        }) = self.items.last_mut()
        {
            if partial {
                text.push_str(&chunk);
            } else {
                // The final text carries the whole message.
                *text = chunk;
                *open = false;
            }
            self.touch(self.items.len() - 1);
            return;
        }
        self.push(Item::Assistant {
            text: chunk,
            partial,
        });
    }

    /// The newest reasoning item of block `id` in the turn in progress.
    fn reasoning_at(&self, id: &str) -> Option<usize> {
        for (index, item) in self.items.iter().enumerate().rev() {
            match item {
                Item::Reasoning { id: block, .. } if block == id => return Some(index),
                Item::User { .. } => return None,
                _ => {}
            }
        }
        None
    }

    /// A reasoning delta (`partial`) or the block's whole text. Hidden
    /// reasoning (`reasoning.show = "hide"`) adds nothing.
    fn reasoning(&mut self, id: &str, chunk: &str, partial: bool, now: Option<Instant>) -> bool {
        if self.tools.reasoning == ReasoningShow::Hide {
            return false;
        }
        let chunk = sanitize(chunk);
        if let Some(index) = self.reasoning_at(id)
            && let Some(Item::Reasoning {
                text,
                open,
                started,
                took,
                ..
            }) = self.items.get_mut(index)
        {
            if partial {
                text.push_str(&chunk);
            } else {
                // The whole block; a block streamed but recorded empty (the
                // provider kept its text) keeps what was shown.
                if !chunk.is_empty() || !*open {
                    *text = chunk;
                }
                if *open {
                    *took = started
                        .zip(now)
                        .map(|(s, n)| n.saturating_duration_since(s));
                }
                *open = false;
            }
            self.touch(index);
            return true;
        }
        self.close_partial();
        self.push(Item::Reasoning {
            id: id.to_owned(),
            text: chunk,
            open: partial,
            started: if partial { now } else { None },
            took: None,
        });
        true
    }

    /// Reasoning still open when the turn ends is all there will be.
    fn close_reasoning(&mut self, now: Option<Instant>) {
        let mut changed = Vec::new();
        for (index, item) in self.items.iter_mut().enumerate().rev() {
            match item {
                Item::User { .. } => break,
                Item::Reasoning {
                    open: open @ true,
                    started,
                    took,
                    ..
                } => {
                    *open = false;
                    *took = started
                        .zip(now)
                        .map(|(s, n)| n.saturating_duration_since(s));
                    changed.push(index);
                }
                _ => {}
            }
        }
        for index in changed {
            self.touch(index);
        }
    }

    /// A running call's live output: shown as its output until its result
    /// replaces it. An empty chunk (only elapsed time) or a call that is not
    /// running changes nothing.
    fn tool_progress(&mut self, id: &str, chunk: &str) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let Some(index) = self.items.iter().rposition(|item| {
            matches!(item, Item::Tool { id: call, status: ToolStatus::Running, .. } if call == id)
        }) else {
            return false;
        };
        let so_far = self.live_output.entry(id.to_owned()).or_default();
        so_far.push_str(chunk);
        if so_far.len() > LIVE_OUTPUT_BYTES {
            let mut cut = so_far.len() - LIVE_OUTPUT_BYTES;
            while !so_far.is_char_boundary(cut) {
                cut += 1;
            }
            so_far.drain(..cut);
        }
        let lines: Vec<String> = so_far
            .lines()
            .map(|line| line.trim_end_matches('\r').to_owned())
            .collect();
        if let Some(Item::Tool { output, .. }) = self.items.get_mut(index) {
            *output = Some(Output { lines, cut: false });
        }
        self.touch(index);
        true
    }

    /// Marks the tool calls of the turn in progress that have no result as
    /// interrupted.
    fn interrupt_running(&mut self) {
        let mut changed = Vec::new();
        for (index, item) in self.items.iter_mut().enumerate().rev() {
            match item {
                Item::User { .. } => break,
                Item::Tool { id, status, .. } if *status == ToolStatus::Running => {
                    *status = ToolStatus::Interrupted;
                    // Its live output ends with it; no result will clear it.
                    self.live_output.remove(id.as_str());
                    changed.push(index);
                }
                _ => {}
            }
        }
        for index in changed {
            self.touch_batch(index);
        }
    }

    /// The turn in progress is over: its last batch is finished.
    fn end_turn(&mut self) {
        if self.turn_open {
            self.turn_open = false;
            if let Some(last) = self.items.len().checked_sub(1) {
                self.touch_batch(last);
            }
        }
    }

    /// Marks a trailing streamed text as finished, so later chunks start a
    /// new item.
    fn close_partial(&mut self) {
        if let Some(Item::Assistant { partial, .. }) = self.items.last_mut() {
            *partial = false;
        }
    }
}

/// A one-line summary of a tool or approval input: for an object, the first
/// of `command`, `file_path`, `path`, `pattern`, `url`, `query` that is a
/// string, else compact JSON; newlines become spaces.
pub fn summarize(input: &Value) -> String {
    const PREFERRED: [&str; 6] = ["command", "file_path", "path", "pattern", "url", "query"];
    let text = match input {
        Value::String(text) => text.clone(),
        Value::Object(map) => PREFERRED
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))
            .map_or_else(|| input.to_string(), str::to_owned),
        other => other.to_string(),
    };
    sanitize(&one_line(&text))
}

/// Makes text safe to put on a terminal: a tab becomes four spaces, `\r\n`
/// becomes `\n`, and every other control character (C0, DEL, C1) except
/// `\n` becomes U+FFFD. A `\r` at the very end is dropped rather than
/// replaced: in a streamed chunk it may be the first half of a `\r\n`
/// split across chunks.
pub fn sanitize(text: &str) -> String {
    if !text.chars().any(char::is_control) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' if matches!(chars.peek(), Some('\n') | None) => {}
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Joins the non-empty lines of `text` with single spaces.
fn one_line(text: &str) -> String {
    text.split(['\n', '\r'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
thread_local! {
    /// Items wrapped on this thread, so tests can prove the line-count
    /// cache is used.
    static WRAP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn wrap_calls() -> usize {
    WRAP_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub fn reset_wrap_calls() {
    WRAP_CALLS.with(|calls| calls.set(0));
}

/// Wraps the items to `width` content cells (0 counts as 1). The view draws
/// from `wrap_tail`; this is what the tests hold it and the line count to.
#[cfg(test)]
pub fn wrap(items: &[Item], width: u16) -> Vec<Row> {
    wrap_open(items, width, &Expansion::none())
}

/// `wrap` with some items open.
#[cfg(test)]
pub fn wrap_open(items: &[Item], width: u16, open: &Expansion) -> Vec<Row> {
    let width = usize::from(width.max(1));
    let mut rows = Vec::new();
    for index in 0..items.len() {
        wrap_item(items, index, width, &mut rows, open, &UNICODE, &Live::NONE);
    }
    rows
}

/// The end of the items wrapped to `width` content cells (0 counts as 1):
/// the last `at_least` rows or more, all of them if there are fewer. Only
/// the items those rows come from are wrapped, so drawing the bottom of a
/// long transcript does not cost its length.
#[cfg(test)]
pub fn wrap_tail(
    items: &[Item],
    width: u16,
    at_least: usize,
    open: &Expansion,
    g: &Glyphs,
) -> Vec<Row> {
    wrap_tail_live(items, width, at_least, open, g, &Live::NONE)
}

/// `wrap_tail` with the clock of what is still running.
pub fn wrap_tail_live(
    items: &[Item],
    width: u16,
    at_least: usize,
    open: &Expansion,
    g: &Glyphs,
    live: &Live,
) -> Vec<Row> {
    let width = usize::from(width.max(1));
    // The rows of each item wrapped, newest item first.
    let mut wrapped = Vec::new();
    let mut count = 0;
    for index in (0..items.len()).rev() {
        if count >= at_least {
            break;
        }
        let mut rows = Vec::new();
        wrap_item(items, index, width, &mut rows, open, g, live);
        count += rows.len();
        wrapped.push(rows);
    }
    wrapped.into_iter().rev().flatten().collect()
}

impl Transcript {
    /// Rows the scroll offset counts: the items' rows (nothing is drawn
    /// above the first item).
    pub fn scroll_rows(&mut self, width: u16) -> usize {
        self.line_count(width)
    }
}

/// Whether an item draws any row (no blank row goes with one that does not).
fn has_rows(item: &Item) -> bool {
    match item {
        // The card asks while it is pending; only the answer is a row.
        Item::Approval { outcome, .. } => *outcome != ApprovalOutcome::Pending,
        _ => true,
    }
}

/// A tool row's subject segment, muted where it is plain text (a path, a
/// pattern), so the row reads apart from the agent's prose; a command keeps
/// its `code` tone.
fn muted(seg: &Seg) -> Seg {
    let mut seg = seg.clone();
    if seg.tone == Tone::Text {
        seg.tone = Tone::Muted;
    }
    seg
}

/// The tone a plugin's style token is drawn in, and whether it is bold.
fn token_tone(token: StyleToken) -> (Tone, bool) {
    match token {
        StyleToken::Text => (Tone::Text, false),
        StyleToken::Dim => (Tone::Dim, false),
        StyleToken::Accent => (Tone::Accent, false),
        StyleToken::Title => (Tone::Text, true),
        StyleToken::Code => (Tone::Code, false),
        StyleToken::Ok => (Tone::Ok, false),
        StyleToken::Warn => (Tone::Warn, false),
        StyleToken::Error => (Tone::Err, false),
    }
}

/// Appends the rows of item `index` wrapped to `width` (at least 1) content
/// cells, behind exactly one blank row unless it is the first item (an item
/// that draws nothing adds nothing).
fn wrap_item(
    items: &[Item],
    index: usize,
    width: usize,
    rows: &mut Vec<Row>,
    open: &Expansion,
    g: &Glyphs,
    live: &Live,
) {
    #[cfg(test)]
    WRAP_CALLS.with(|calls| calls.set(calls.get() + 1));
    let item = &items[index];
    let first = rows.len();
    if let Some(batch) = batch_at(items, index) {
        batch_rows(items, index, batch, width, rows, open, g, live);
        select(rows, first, open, g);
        return;
    }
    if !has_rows(item) {
        return;
    }
    if index != 0 {
        rows.push(Row::blank(index));
    }
    let first = rows.len();
    let opened = open.is_open(index);
    let m = rows::marks(g);
    // Text wrapped to the width, the first row behind `gutter`, the rest
    // behind a blank gutter; `first_bold` makes the first row bold.
    let gutterd = |rows: &mut Vec<Row>, gutter: Seg, text: &str, tone: Tone, first_bold: bool| {
        for (i, line) in wrap_text(text, width).into_iter().enumerate() {
            let mut seg = Seg::new(line, tone);
            if first_bold && i == 0 {
                seg = seg.bold();
            }
            let gutter = (i == 0).then(|| gutter.clone());
            rows.push(Row::new(index, gutter, vec![seg]));
        }
    };
    match item {
        Item::User { text, .. } => {
            // A band across the width, one row per wrapped line, the marker
            // on each: a long message reads as one.
            let marker = Seg::new(m.user, Tone::Marker);
            for line in wrap_text(text, width) {
                let mut row = Row::new(
                    index,
                    Some(marker.clone()),
                    vec![Seg::new(line, Tone::User).bold()],
                );
                row.bg = Some(Surface::User);
                rows.push(row);
            }
        }
        Item::Assistant { text, partial } => {
            let dot = Seg::new(m.agent, Tone::Accent);
            for (i, mut segs) in markdown::render(text, width, *partial, g)
                .into_iter()
                .enumerate()
            {
                // The agent's prose is a little softer than yours.
                for seg in &mut segs {
                    if seg.tone == Tone::Text {
                        seg.tone = Tone::Assistant;
                    }
                }
                let gutter = (i == 0).then(|| dot.clone());
                rows.push(Row::new(index, gutter, segs));
            }
        }
        // Calls are always in a batch (`batch_rows`).
        Item::Tool { .. } => {}
        Item::Approval {
            kind,
            subject,
            outcome,
            ..
        } => rows.extend(receipt(index, *kind, subject, *outcome, width, g)),
        Item::Error(message) => {
            gutterd(
                rows,
                Seg::new(g.failed, Tone::Err),
                message,
                Tone::Err,
                true,
            );
        }
        Item::Exited(code) => {
            let text = match code {
                Some(code) => format!("session exited (code {code})"),
                None => "session exited".to_owned(),
            };
            rows.push(rule_row(index, &text, Tone::Dim, width, g));
        }
        Item::Rule { text, warn } => {
            let tone = if *warn { Tone::Warn } else { Tone::Dim };
            rows.push(rule_row(index, text, tone, width, g));
        }
        // The server's `permissions: <mode>` notice, in plain words; a switch
        // to a mode that never asks warns in the error colour (spec §4.8).
        Item::Notice(NoticeLevel::Info, text)
            if text
                .strip_prefix("permissions: ")
                .is_some_and(|mode| !mode.contains(char::is_whitespace)) =>
        {
            let mode = text.trim_start_matches("permissions: ");
            if modes::is_bypass(mode) {
                let clause = "Permissions are now bypass:";
                let rest = " the agent runs every tool without asking. /permissions changes it.";
                let lines = wrap_text(&format!("{clause}{rest}"), width);
                for (i, line) in lines.into_iter().enumerate() {
                    let segs = match line.strip_prefix(clause).filter(|_| i == 0) {
                        Some(tail) => vec![
                            Seg::new(clause, Tone::Err).bold(),
                            Seg::new(tail, Tone::Err),
                        ],
                        None => vec![Seg::new(line, Tone::Err)],
                    };
                    let gutter = (i == 0).then(|| Seg::new(g.warn, Tone::Err));
                    rows.push(Row::new(index, gutter, segs));
                }
            } else {
                let text = format!("permissions: {}", modes::label(mode));
                gutterd(rows, Seg::new(g.info, Tone::Dim), &text, Tone::Dim, false);
            }
        }
        Item::Reasoning {
            text,
            open: streaming,
            took,
            ..
        } => {
            let glyph = Seg::new(g.thinking, Tone::Dim).italic();
            let dim = |text: String| Seg::new(text, Tone::Dim).italic();
            if *streaming {
                // `∴ thinking…` and the newest line of what it has thought.
                let label = format!("thinking{}", g.ellipsis);
                let newest = text.lines().rev().find(|l| !l.trim().is_empty());
                let mut segs = vec![dim(label.clone())];
                if let Some(line) = newest {
                    let room = width.saturating_sub(display_width(&label) + 2);
                    segs.push(dim(format!("  {}", truncate(line.trim(), room, g))));
                }
                rows.push(Row::new(index, Some(glyph), fit_segs(segs, width, g)));
            } else {
                let label = match took {
                    Some(took) => format!("thought for {}", tools::compact_duration(*took)),
                    None => "thought".to_owned(),
                };
                let opened = open.reasoning_open(index);
                let mut row = Row::new(index, Some(glyph), vec![dim(label)]);
                if !text.trim().is_empty() {
                    row.fold = Some(Seg::new(if opened { m.open } else { m.closed }, Tone::Dim));
                }
                rows.push(row);
                if opened {
                    for line in text.lines().flat_map(|l| wrap_text(l, width)) {
                        rows.push(Row::new(index, None, vec![dim(line)]));
                    }
                }
            }
        }
        Item::Notice(level, text) => {
            let (glyph, tone) = match level {
                NoticeLevel::Info => (g.info, Tone::Dim),
                NoticeLevel::Warn => (g.warn, Tone::Warn),
                NoticeLevel::Error => (g.failed, Tone::Err),
            };
            gutterd(rows, Seg::new(glyph, tone), &g.text(text), tone, false);
        }
        // One dim row each; the rest of the text is in the session's log.
        Item::Context(text) | Item::Relay(text) => {
            let glyph = if matches!(item, Item::Context(_)) {
                g.context
            } else {
                g.relay
            };
            let glyph = Seg::new(glyph, Tone::Dim);
            if opened {
                // Expanded, the whole line wraps.
                for (i, line) in wrap_text(text, width).into_iter().enumerate() {
                    let gutter = (i == 0).then(|| glyph.clone());
                    rows.push(Row::new(index, gutter, vec![Seg::new(line, Tone::Dim)]));
                }
            } else {
                rows.push(Row::new(
                    index,
                    Some(glyph),
                    vec![Seg::new(truncate(text, width, g), Tone::Dim)],
                ));
            }
        }
        Item::Tunnel(t) => tunnel_rows(index, t, opened, width, rows, g),
        Item::Custom {
            plugin,
            name,
            lines: view,
            diff,
        } => {
            // Under a dim row naming the plugin, each row behind a gutter: a
            // plugin's rows never pass for the user's or the agent's, whatever
            // style tokens they use.
            let header = format!("[{}/{}]", sanitize(plugin), sanitize(name));
            for line in wrap_text(&header, width) {
                rows.push(Row::new(index, None, vec![Seg::new(line, Tone::Dim)]));
            }
            let shown = if opened { view.len() } else { CUSTOM_PREVIEW };
            for span in view.iter().take(shown) {
                let (tone, bold) = token_tone(span.style);
                for line in wrap_text(&sanitize(&span.text), width) {
                    let mut seg = Seg::new(line, tone);
                    if bold {
                        seg = seg.bold();
                    }
                    rows.push(Row::new(
                        index,
                        Some(Seg::new(g.custom, Tone::Dim)),
                        vec![seg],
                    ));
                }
            }
            if view.len() > shown {
                let hidden = view.len() - shown;
                let text = format!(
                    "{} {hidden} more line{}",
                    g.fold,
                    if hidden == 1 { "" } else { "s" }
                );
                rows.push(Row::new(
                    index,
                    Some(Seg::new(g.custom, Tone::Dim)),
                    vec![Seg::new(text, Tone::Dim)],
                ));
            }
            let limit = (!opened).then_some(diff::PREVIEW_ROWS);
            for mut row in plugin_diff_rows(diff, width, limit, index, g) {
                row.gutter = Some(Seg::new(g.custom, Tone::Dim));
                rows.push(row);
            }
        }
    }
    if openable(item) {
        for row in &mut rows[first..] {
            row.target = Some(index);
        }
    }
    select(rows, first, open, g);
}

/// The browse cursor: `›` in the inset and the first row of the selected
/// target bold. No fill.
fn select(rows: &mut [Row], first: usize, open: &Expansion, g: &Glyphs) {
    let Some(selected) = open.selected else {
        return;
    };
    if let Some(row) = rows[first..]
        .iter_mut()
        .find(|row| row.target == Some(selected))
    {
        row.mark = Some(Seg::new(g.prompt, Tone::Accent).bold());
        for seg in &mut row.segs {
            seg.bold = true;
        }
        if let Some(gutter) = &mut row.gutter {
            gutter.bold = true;
        }
    }
}

/// The receipt of an answered approval (a pending one is the card's).
fn receipt(
    index: usize,
    kind: ToolKind,
    subject: &[Seg],
    outcome: ApprovalOutcome,
    width: usize,
    g: &Glyphs,
) -> Option<Row> {
    let (gutter, tone, who) = match outcome {
        ApprovalOutcome::Approved => (g.done, Tone::Ok, "You allowed"),
        ApprovalOutcome::Denied => (g.failed, Tone::Err, "You denied"),
        ApprovalOutcome::Unanswered => (g.info, Tone::Dim, "No answer to"),
        ApprovalOutcome::Pending => return None,
    };
    let subject: String = subject.iter().map(|s| s.text.as_str()).collect();
    let subject = if kind == ToolKind::Edit {
        tools::spell_move(&subject, g)
    } else {
        subject
    };
    let rest = format!(" {} {subject}", card::verb_ing(kind));
    let segs = vec![
        Seg::new(who, tone).bold(),
        Seg::new(
            truncate(&rest, width.saturating_sub(display_width(who)), g),
            tone,
        ),
    ];
    Some(Row::new(index, Some(Seg::new(gutter, tone)), segs))
}

/// The words of a message kind.
fn kind_word(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Tell => "tell",
        MessageKind::Ask => "ask",
        MessageKind::Reply => "reply",
        MessageKind::System => "system",
        MessageKind::Unknown => "message",
    }
}

/// What an outgoing message's status says on the right of its header, and
/// in what tone.
fn status_segs(t: &TunnelItem, g: &Glyphs) -> Vec<Seg> {
    let Some((status, detail)) = &t.status else {
        return Vec::new();
    };
    let ascii = g.is_ascii();
    let (text, tone) = match status {
        TunnelStatusKind::Sent => ("sent".to_owned(), Tone::Dim),
        TunnelStatusKind::Delivered => ("delivered".to_owned(), Tone::Dim),
        TunnelStatusKind::Read => ("read".to_owned(), Tone::Dim),
        TunnelStatusKind::Answered => (
            format!("{} answered", if ascii { "<-" } else { "\u{21a9}" }),
            Tone::Ok,
        ),
        TunnelStatusKind::Held => (format!("held: waiting for you in {}", t.peer), Tone::Warn),
        TunnelStatusKind::Refused => (
            match detail {
                Some(why) => format!("{} refused: {why}", g.failed),
                None => format!("{} refused", g.failed),
            },
            Tone::Err,
        ),
        TunnelStatusKind::Expired => ("expired".to_owned(), Tone::Warn),
        TunnelStatusKind::Unknown => return Vec::new(),
    };
    vec![Seg::new(text, tone)]
}

/// A tunnel message: `⇠ reviewer·3f2a  ask  re: verdict` (or `⇢` for one
/// sent, with its status on the right), then the body under a two-space
/// indent, folded after `TUNNEL_PREVIEW` lines.
fn tunnel_rows(
    index: usize,
    t: &TunnelItem,
    opened: bool,
    width: usize,
    rows: &mut Vec<Row>,
    g: &Glyphs,
) {
    let ascii = g.is_ascii();
    let (arrow, tone) = match t.dir {
        Direction::In => (if ascii { "<" } else { "\u{21e0}" }, Tone::Marker),
        Direction::Out => (if ascii { ">" } else { "\u{21e2}" }, Tone::Accent),
    };
    let mut head = format!("{}  {}", t.peer, kind_word(t.kind));
    if let Some(subject) = &t.subject {
        head.push_str(&format!("  re: {subject}"));
    }
    if t.with_message {
        head.push_str("  (with your message)");
    }
    let mut row = Row::new(
        index,
        Some(Seg::new(arrow, tone)),
        vec![Seg::new(truncate(&head, width, g), tone).bold()],
    );
    row.meta = status_segs(t, g);
    let lines: Vec<&str> = t.body.lines().collect();
    let foldable = lines.len() > TUNNEL_PREVIEW;
    if foldable {
        let m = rows::marks(g);
        row.fold = Some(Seg::new(if opened { m.open } else { m.closed }, Tone::Dim));
    }
    rows.push(row);
    let shown = if opened || !foldable {
        lines.len()
    } else {
        TUNNEL_PREVIEW
    };
    let body_width = width.saturating_sub(2).max(1);
    for line in lines.iter().take(shown) {
        for wrapped in wrap_text(line, body_width) {
            rows.push(Row::new(
                index,
                None,
                vec![Seg::new(format!("  {wrapped}"), Tone::Assistant)],
            ));
        }
    }
    if shown < lines.len() {
        let hidden = lines.len() - shown;
        rows.push(Row::new(
            index,
            None,
            vec![Seg::new(
                format!(
                    "  {} {hidden} more line{}",
                    g.fold,
                    if hidden == 1 { "" } else { "s" }
                ),
                Tone::Dim,
            )],
        ));
    }
}

/// `── <text> ───────` across the width, in `tone`.
fn rule_row(index: usize, text: &str, tone: Tone, width: usize, g: &Glyphs) -> Row {
    let lead = g.h.repeat(2);
    let label = truncate(text, width.saturating_sub(5).max(1), g);
    let used = 2 + 1 + display_width(&label) + 1;
    let fill = g.h.repeat(width.saturating_sub(used));
    Row::new(
        index,
        None,
        vec![Seg::new(format!("{lead} {label} {fill}"), tone)],
    )
}

/// Whether an item other than a call hides rows that opening it shows: a
/// long context or relay line, a plugin event with more than
/// `CUSTOM_PREVIEW` lines.
fn openable(item: &Item) -> bool {
    match item {
        Item::Reasoning { text, open, .. } => !*open && !text.trim().is_empty(),
        Item::Context(text) | Item::Relay(text) => display_width(text) > LONG_ROW,
        Item::Custom { lines, diff, .. } => {
            lines.len() > CUSTOM_PREVIEW
                || diff
                    .iter()
                    .any(|f| diff::body_lines(f) > diff::PREVIEW_ROWS)
        }
        Item::Tunnel(t) => t.body.lines().count() > TUNNEL_PREVIEW,
        _ => false,
    }
}

/// `target` after the items `first..first + gone` were dropped and, when
/// `notice_added`, a notice was put at the top; None when its item went.
pub fn shift_target(
    target: usize,
    first: usize,
    gone: usize,
    notice_added: usize,
) -> Option<usize> {
    let index = target_item(target);
    if index < first {
        Some(target)
    } else if index < first + gone {
        None
    } else {
        Some((index - gone + notice_added) | (target & WORKED))
    }
}

/// Where a target is on screen: by item, a `Worked` line above the calls
/// of its batch.
fn order(target: usize) -> (usize, bool) {
    (target_item(target), target & WORKED == 0)
}

/// Whether the item can be part of a batch of calls.
fn in_run(item: &Item) -> bool {
    matches!(item, Item::Tool { .. } | Item::Approval { .. })
}

/// The run of calls and approvals around `index`, as `start..end`; just
/// the item when it is neither.
fn run_of(items: &[Item], index: usize) -> (usize, usize) {
    if !in_run(&items[index]) {
        return (index, index + 1);
    }
    let mut start = index;
    while start > 0 && in_run(&items[start - 1]) {
        start -= 1;
    }
    let mut end = index + 1;
    while end < items.len() && in_run(&items[end]) {
        end += 1;
    }
    (start, end)
}

/// A batch: consecutive actions (tool calls, with the receipts of their
/// approvals between them), `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Batch {
    start: usize,
    end: usize,
}

/// The batch item `index` is in, if any.
fn batch_at(items: &[Item], index: usize) -> Option<Batch> {
    let (start, end) = run_of(items, index);
    items[start..end]
        .iter()
        .any(|item| matches!(item, Item::Tool { .. }))
        .then_some(Batch { start, end })
}

/// The calls of a batch, by index.
fn calls(items: &[Item], batch: Batch) -> impl Iterator<Item = usize> + '_ {
    (batch.start..batch.end).filter(|&i| matches!(items[i], Item::Tool { .. }))
}

/// Whether the batch is over: something came after it, or the turn ended.
fn complete(items: &[Item], batch: Batch, open: &Expansion) -> bool {
    batch.end < items.len() || !open.live_tail
}

/// Whether two calls run the same command (or act on the same thing).
fn same_command(a: &Item, b: &Item) -> bool {
    match (a, b) {
        (
            Item::Tool {
                kind: ka,
                subject: sa,
                ..
            },
            Item::Tool {
                kind: kb,
                subject: sb,
                ..
            },
        ) => {
            ka == kb
                && sa
                    .iter()
                    .map(|s| s.text.as_str())
                    .eq(sb.iter().map(|s| s.text.as_str()))
        }
        _ => false,
    }
}

/// Whether item `index` is a failed call that the call at `pass` runs
/// again.
fn failed_like(items: &[Item], index: usize, pass: usize) -> bool {
    matches!(
        items[index],
        Item::Tool {
            status: ToolStatus::Failed(_),
            ..
        }
    ) && same_command(&items[index], &items[pass])
}

/// Whether a later run of failed call `index` passed.
fn fixed(items: &[Item], index: usize) -> bool {
    items[index + 1..].iter().any(|later| {
        matches!(
            later,
            Item::Tool {
                status: ToolStatus::Done,
                ..
            }
        ) && same_command(&items[index], later)
    })
}

/// Whether call `index` stays open whatever comes after it: running, a
/// failure not fixed yet (`keep_failures_open`), an edit
/// (`keep_edits_open`).
fn sticky(items: &[Item], index: usize, tools: ToolsConfig) -> bool {
    match &items[index] {
        Item::Tool { status, kind, .. } => match status {
            ToolStatus::Running => true,
            ToolStatus::Failed(_) => tools.keep_failures_open && !fixed(items, index),
            ToolStatus::Done => *kind == ToolKind::Edit && tools.keep_edits_open,
            ToolStatus::Interrupted => false,
        },
        _ => false,
    }
}

/// Whether call `index` of `batch` is open of itself: sticky, or finished
/// and not closed yet by `tools.close`.
fn auto_open(items: &[Item], index: usize, batch: Batch, open: &Expansion) -> bool {
    let Item::Tool { status, .. } = &items[index] else {
        return false;
    };
    if sticky(items, index, open.tools) {
        return true;
    }
    if *status == ToolStatus::Interrupted {
        return false;
    }
    let done = complete(items, batch, open);
    match open.tools.close {
        Close::Next => {
            let next_started = calls(items, batch).any(|i| i > index);
            !next_started && !done
        }
        Close::Reply => !done,
        Close::Never => true,
    }
}

/// Whether the batch folds into one `Worked` line: it is over, has two
/// calls or more, and none of them stays open of itself.
fn folds(items: &[Item], batch: Batch, open: &Expansion) -> bool {
    open.tools.fold_batches
        && complete(items, batch, open)
        && calls(items, batch).nth(1).is_some()
        && !calls(items, batch).any(|i| sticky(items, i, open.tools))
}

/// How a call shows: closed to its row, open of itself (its detail cut
/// short), or opened by hand or Ctrl+O (all of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Closed,
    Auto,
    Full,
}

fn shown(items: &[Item], index: usize, batch: Batch, open: &Expansion) -> Shown {
    match open.manual.get(&index) {
        Some(true) => Shown::Full,
        Some(false) => Shown::Closed,
        None if open.all => Shown::Full,
        None if auto_open(items, index, batch, open) => Shown::Auto,
        None => Shown::Closed,
    }
}

/// Whether `target` shows open now (what a toggle flips).
fn shows_open(items: &[Item], target: usize, open: &Expansion) -> bool {
    let index = target_item(target);
    if target & WORKED != 0 {
        return open.manual.get(&target).copied().unwrap_or(open.all);
    }
    match (items.get(index), batch_at(items, index)) {
        (Some(Item::Tool { .. }), Some(batch)) => shown(items, index, batch, open) != Shown::Closed,
        (Some(Item::Reasoning { .. }), _) => open.reasoning_open(index),
        _ => open.is_open(index),
    }
}

/// The targets on screen, top to bottom (see `Transcript::targets`).
fn targets(items: &[Item], open: &Expansion) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if let Some(batch) = batch_at(items, i) {
            let worked = batch.start | WORKED;
            if folds(items, batch, open) {
                out.push(worked);
                if !shows_open(items, worked, open) {
                    i = batch.end;
                    continue;
                }
            }
            out.extend(calls(items, batch));
            i = batch.end;
            continue;
        }
        if openable(&items[i]) {
            out.push(i);
        }
        i += 1;
    }
    out
}

/// The rows item `index` of `batch` draws: the `Worked` line on its first
/// item when the batch folds (and nothing more unless it is open), else
/// its call or receipt; one blank row above the batch, none inside.
#[allow(clippy::too_many_arguments)]
fn batch_rows(
    items: &[Item],
    index: usize,
    batch: Batch,
    width: usize,
    rows: &mut Vec<Row>,
    open: &Expansion,
    g: &Glyphs,
    live: &Live,
) {
    let item = &items[index];
    if folds(items, batch, open) {
        let worked = batch.start | WORKED;
        let worked_open = shows_open(items, worked, open);
        if index == batch.start {
            if index != 0 {
                rows.push(Row::blank(index));
            }
            rows.push(worked_row(items, batch, worked_open, width, g));
        }
        if !worked_open {
            return;
        }
    } else if index != 0 && has_rows(item) && !items[batch.start..index].iter().any(has_rows) {
        rows.push(Row::blank(index));
    }
    match item {
        Item::Tool { .. } => {
            let how = shown(items, index, batch, open);
            tool_rows(items, index, how, open.tools, width, rows, g, live);
        }
        Item::Approval {
            kind,
            subject,
            outcome,
            ..
        } => rows.extend(receipt(index, *kind, subject, *outcome, width, g)),
        _ => {}
    }
}

/// `×` after a count, as the glyph set spells it.
fn times(g: &Glyphs) -> &'static str {
    if g.is_ascii() { "x" } else { "\u{d7}" }
}

/// The last part of a path (the new one of a move).
fn file_name(path: &str) -> &str {
    let path = path.rsplit(tools::MOVE).next().unwrap_or(path);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The `Worked` line of a folded batch: what was done, the lines changed,
/// the tests run, the failures fixed, and the fold mark.
fn worked_row(items: &[Item], batch: Batch, opened: bool, width: usize, g: &Glyphs) -> Row {
    let m = rows::marks(g);
    let (mut reads, mut searches, mut runs, mut fetches, mut others) = (0, 0, 0, 0, 0);
    let mut edited: Vec<String> = Vec::new();
    let (mut added, mut removed) = (0, 0);
    let (mut fixed_failures, mut failures) = (0, 0);
    let mut tests = None;
    for i in calls(items, batch) {
        let Item::Tool {
            kind,
            subject,
            diff,
            status,
            output,
            ..
        } = &items[i]
        else {
            continue;
        };
        match kind {
            ToolKind::Read => reads += 1,
            ToolKind::Search => searches += 1,
            ToolKind::Shell => runs += 1,
            ToolKind::Web => fetches += 1,
            ToolKind::Edit => {
                let paths: Vec<String> = if diff.is_empty() {
                    vec![subject.iter().map(|s| s.text.as_str()).collect()]
                } else {
                    diff.iter().map(|f| f.path.clone()).collect()
                };
                for path in paths {
                    if !edited.contains(&path) {
                        edited.push(path);
                    }
                }
                added += diff.iter().map(|f| f.added).sum::<usize>();
                removed += diff.iter().map(|f| f.removed).sum::<usize>();
            }
            ToolKind::Plugin | ToolKind::Tunnel | ToolKind::Other => others += 1,
        }
        match status {
            ToolStatus::Failed(_) if fixed(items, i) => fixed_failures += 1,
            ToolStatus::Failed(_) => failures += 1,
            ToolStatus::Done if *kind == ToolKind::Shell => {
                if let Some(counts) = output.as_ref().and_then(tools::test_counts) {
                    tests = Some(counts);
                }
            }
            _ => {}
        }
    }
    let x = times(g);
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut parts = Vec::new();
    if reads > 0 {
        parts.push(format!("read {reads} file{}", plural(reads)));
    }
    if searches > 0 {
        parts.push(format!("searched {searches}{x}"));
    }
    match edited.as_slice() {
        [] => {}
        [one] => parts.push(format!("edited {}", sanitize(file_name(one)))),
        many => parts.push(format!("edited {} files", many.len())),
    }
    if runs > 0 {
        parts.push(format!("ran {runs}{x}"));
    }
    if fetches > 0 {
        parts.push(format!("fetched {fetches}{x}"));
    }
    if others > 0 {
        parts.push(format!("called {others}{x}"));
    }
    let segs = vec![
        Seg::new("Worked", Tone::Text).bold(),
        Seg::new(
            format!("  {}", parts.join(&format!(" {} ", g.sep))),
            Tone::Muted,
        ),
    ];
    let mut groups: Vec<Vec<Seg>> = Vec::new();
    if added + removed > 0 {
        groups.push(counts(added, removed, "", g));
    }
    match tests {
        Some((_, failed)) if failed > 0 => {
            groups.push(vec![Seg::new(
                format!("{} {failed} failed", g.failed),
                Tone::Err,
            )]);
        }
        Some((passed, _)) => {
            groups.push(vec![Seg::new(
                format!("{} {passed} passed", g.done),
                Tone::Ok,
            )]);
        }
        None => {}
    }
    if failures > 0 {
        groups.push(vec![Seg::new(
            format!("{} {failures} failed", g.failed),
            Tone::Err,
        )]);
    }
    if fixed_failures > 0 {
        groups.push(vec![Seg::new(
            format!("{} {fixed_failures} failed, fixed below", g.failed),
            Tone::Dim,
        )]);
    }
    let mut row = Row::new(
        batch.start,
        Some(Seg::new(m.dot, Tone::Dim)),
        fit_segs(segs, width, g),
    );
    row.meta = join_groups(groups);
    row.fold = Some(Seg::new(if opened { m.open } else { m.closed }, Tone::Dim));
    row.target = Some(batch.start | WORKED);
    row
}

/// Groups of meta segs, three spaces apart.
fn join_groups(groups: Vec<Vec<Seg>>) -> Vec<Seg> {
    let mut out = Vec::new();
    for (i, mut group) in groups.into_iter().enumerate() {
        if i > 0
            && let Some(first) = group.first_mut()
        {
            first.text.insert_str(0, "   ");
        }
        out.extend(group);
    }
    out
}

/// Cuts `segs` to `width` cells, the last one ending with `…` when cut. In
/// the ASCII set, `…` is `...`.
pub(super) fn fit_segs(segs: Vec<Seg>, width: usize, g: &Glyphs) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut left = width;
    for mut seg in segs {
        if left == 0 {
            break;
        }
        let text = truncate(&seg.text, left, g);
        let cut = text != seg.text;
        left = left.saturating_sub(display_width(&text));
        seg.text = text;
        out.push(seg);
        if cut {
            break;
        }
    }
    out
}

/// Rows of the detail of a failure open of itself: the end of its output.
const FAILURE_TAIL: usize = 8;

/// The result of a call in a few words: the lines changed, read or
/// printed, the hits, the tests run, why it failed.
fn result_segs(item: &Item, g: &Glyphs) -> Vec<Seg> {
    let Item::Tool {
        name,
        kind,
        diff,
        status,
        output,
        took,
        ..
    } = item
    else {
        return Vec::new();
    };
    let lines = output.as_ref().map_or(0, |o| tools::body(o).len());
    let mut segs = match status {
        ToolStatus::Running => return Vec::new(),
        ToolStatus::Interrupted => return vec![Seg::new("interrupted", Tone::Dim)],
        ToolStatus::Failed(reason) => {
            return vec![Seg::new(
                truncate(&one_line(reason), RESULT_WIDTH, g),
                Tone::Err,
            )];
        }
        ToolStatus::Done if !diff.is_empty() => counts(
            diff.iter().map(|f| f.added).sum(),
            diff.iter().map(|f| f.removed).sum(),
            "",
            g,
        ),
        ToolStatus::Done => match kind {
            ToolKind::Search => vec![Seg::new(tools::hits_text(lines), Tone::Dim)],
            ToolKind::Shell => match output.as_ref().and_then(tools::test_counts) {
                Some((_, failed)) if failed > 0 => {
                    vec![Seg::new(format!("{failed} failed"), Tone::Err)]
                }
                Some((passed, _)) => vec![Seg::new(format!("{passed} passed"), Tone::Ok)],
                None if lines > 0 => vec![Seg::new(tools::lines_text(lines), Tone::Dim)],
                None => vec![Seg::new("done", Tone::Dim)],
            },
            _ if name == question::QUESTION_TOOL && lines > 0 => {
                let answers = output.as_ref().map_or("", |o| o.lines[0].as_str());
                vec![Seg::new(truncate(answers, ANSWERS_WIDTH, g), Tone::Muted)]
            }
            _ if lines > 0 => vec![Seg::new(tools::lines_text(lines), Tone::Dim)],
            _ => vec![Seg::new("done", Tone::Dim)],
        },
    };
    if tools::shows_duration(*kind, *took, false)
        && let Some(took) = took
    {
        segs.push(Seg::new(
            format!(" {} {}", g.sep, tools::compact_duration(*took)),
            tools::duration_tone(*took),
        ));
    }
    segs
}

/// The widest a result in the meta gets.
const RESULT_WIDTH: usize = 40;
/// The widest the answers of a question call get in the meta.
const ANSWERS_WIDTH: usize = 72;

/// The rows of a call: its dot (a spinner while it runs), the verb and the
/// subject, the result and the fold mark on the right; open, the result
/// line under `⎿` and the detail (the diff, the hits, the output).
#[allow(clippy::too_many_arguments)]
fn tool_rows(
    items: &[Item],
    index: usize,
    how: Shown,
    tools_config: ToolsConfig,
    width: usize,
    rows: &mut Vec<Row>,
    g: &Glyphs,
    live: &Live,
) {
    let item = &items[index];
    let Item::Tool {
        name,
        kind,
        subject,
        diff,
        status,
        output,
        started,
        ..
    } = item
    else {
        return;
    };
    let m = rows::marks(g);
    let running = *status == ToolStatus::Running;
    let tone = match status {
        ToolStatus::Failed(_) => Tone::Err,
        ToolStatus::Interrupted => Tone::Dim,
        _ => tools::kind_tone(*kind),
    };
    let glyph = if running {
        g.spin(live.tick, live.reduced)
    } else {
        m.dot
    };
    let mut segs = vec![Seg::new(tools::verb(*kind, name), Tone::Text).bold()];
    if *kind == ToolKind::Plugin {
        segs.push(Seg::new(
            format!(" {}", sanitize(&tools::plugin_label(name))),
            Tone::Code,
        ));
    }
    for (i, seg) in subject.iter().enumerate() {
        let mut seg = muted(seg);
        if *kind == ToolKind::Edit {
            seg.text = tools::spell_move(&seg.text, g);
        }
        if i == 0 {
            seg.text.insert(0, ' ');
        }
        segs.push(seg);
    }
    let opened = how != Shown::Closed;
    let mut row = Row::new(index, Some(Seg::new(glyph, tone)), fit_segs(segs, width, g));
    row.target = Some(index);
    if running {
        // Counted from when this client saw it begin; nothing to show in
        // the first second.
        let took = started
            .zip(live.now)
            .map(|(start, now)| now.saturating_duration_since(start))
            .filter(|took| *took >= Duration::from_secs(1));
        if let Some(took) = took {
            row.meta = vec![Seg::new(
                tools::compact_duration(took),
                tools::duration_tone(took),
            )];
        }
    } else {
        if !opened {
            row.meta = result_segs(item, g);
        }
        row.fold = Some(Seg::new(if opened { m.open } else { m.closed }, Tone::Dim));
    }
    rows.push(row);
    if !opened {
        return;
    }

    let room = width.saturating_sub(2);
    let start = rows.len();
    let child = |first: bool, segs: Vec<Seg>| {
        let lead = if first {
            format!("{} ", m.child)
        } else {
            "  ".to_owned()
        };
        let mut all = vec![Seg::new(lead, Tone::Muted)];
        all.extend(segs);
        Row::new(index, None, fit_segs(all, width, g))
    };
    let body = output.as_ref().map_or(&[][..], tools::body);
    if running && diff.is_empty() {
        // The last lines of what it has printed so far.
        let from = body.len().saturating_sub(tools_config.live_lines);
        for (i, line) in body[from..].iter().enumerate() {
            rows.push(child(
                i == 0,
                vec![Seg::new(truncate(&sanitize(line), room, g), Tone::Muted)],
            ));
        }
    } else {
        // A running edit (waiting for its approval, say) shows its diff.
        if !running {
            rows.push(child(true, result_segs(item, g)));
        }
        let full = how == Shown::Full;
        let indent = || Seg::new("  ", Tone::Dim);
        if !diff.is_empty() {
            let limit = (!full).then_some(diff::PREVIEW_ROWS);
            let many = diff.len() > 1;
            for file in diff {
                if many {
                    let mut segs = vec![
                        indent(),
                        Seg::new(tools::spell_move(&sanitize(&file.path), g), Tone::Text),
                    ];
                    segs.extend(counts(file.added, file.removed, "  ", g));
                    rows.push(Row::new(index, None, fit_segs(segs, width, g)));
                }
                for mut row in diff::rows(file, room, limit, index, g) {
                    row.segs.insert(0, indent());
                    rows.push(row);
                }
            }
        } else if full || *kind != ToolKind::Read {
            let failed = matches!(status, ToolStatus::Failed(_));
            // What is shown of the detail, and whether from the end.
            let (limit, tail) = match (full, failed, kind) {
                (true, _, _) => (OUTPUT_EXPANDED_MAX, false),
                (false, true, _) => (FAILURE_TAIL, true),
                (false, false, ToolKind::Shell) => (tools_config.live_lines, true),
                (false, false, _) => (tools_config.live_lines, false),
            };
            let line_row = |line: &String| {
                Row::new(
                    index,
                    None,
                    vec![
                        indent(),
                        Seg::new(truncate(&sanitize(line), room, g), Tone::Muted),
                    ],
                )
            };
            let hidden = body.len().saturating_sub(limit);
            let more = |hidden: usize| {
                let text = if full {
                    format!("  {} {hidden} more", g.gap)
                } else {
                    format!(
                        "  {} {hidden} more line{}",
                        g.fold,
                        if hidden == 1 { "" } else { "s" }
                    )
                };
                Row::new(index, None, vec![Seg::new(text, Tone::Dim)])
            };
            if hidden == 0 {
                rows.extend(body.iter().map(line_row));
            } else if full {
                let half = limit / 2;
                rows.extend(body[..half].iter().map(line_row));
                rows.push(more(hidden));
                rows.extend(body[body.len() - half..].iter().map(line_row));
            } else if tail {
                rows.push(more(hidden));
                rows.extend(body[hidden..].iter().map(line_row));
            } else {
                rows.extend(body[..limit].iter().map(line_row));
                rows.push(more(hidden));
            }
        }
    }
    for row in &mut rows[start..] {
        row.target = Some(index);
    }
}

/// Rows for a plugin's diff (`Widget::Diff`, a custom event's diff), drawn
/// like an edit tool's: the path and its counts when the file is named or
/// there are several, then the tinted rows, at most `limit` changed lines a
/// file.
pub fn plugin_diff_rows(
    files: &[FileDiff],
    width: usize,
    limit: Option<usize>,
    index: usize,
    g: &Glyphs,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let many = files.len() > 1;
    for file in files {
        if many || !file.path.is_empty() {
            let mut segs =
                vec![Seg::new(tools::spell_move(&sanitize(&file.path), g), Tone::Text).bold()];
            segs.extend(counts(file.added, file.removed, "  ", g));
            rows.push(Row::new(index, None, fit_segs(segs, width, g)));
        }
        rows.extend(diff::rows(file, width, limit, index, g));
    }
    rows
}

/// `  +A −R` after a path.
fn counts(added: usize, removed: usize, lead: &str, g: &Glyphs) -> Vec<Seg> {
    vec![
        Seg::new(format!("{lead}+{added}"), Tone::Add),
        Seg::new(format!(" {}{removed}", g.minus), Tone::Del),
    ]
}

/// The first line of `text`.
fn head_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// Word-wraps text to `width` cells: blank lines are kept, an indented line's
/// continuations keep its indentation, words wider than the width are broken
/// between graphemes, and lines inside ``` fences are broken without regard
/// to words. Tabs become four spaces.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let text = text.replace('\t', "    ");
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        if fence || in_code {
            out.extend(hard_wrap(line, width));
            if fence {
                in_code = !in_code;
            }
        } else {
            out.extend(word_wrap(line, width));
        }
    }
    out
}

/// Breaks a line every `width` cells, between graphemes.
fn hard_wrap(line: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for grapheme in line.graphemes(true) {
        let w = display_width(grapheme);
        if used + w > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push_str(grapheme);
        used += w;
    }
    out.push(current);
    out
}

/// Breaks a line between words, keeping its indentation on continuations.
fn word_wrap(line: &str, width: usize) -> Vec<String> {
    let body = line.trim_start_matches(' ');
    if body.is_empty() {
        return vec![String::new()];
    }
    let lead = &line[..line.len() - body.len()];
    // Deep indentation would leave too little room; continuations then start
    // at the left edge.
    let cont = if lead.len() * 2 <= width { lead } else { "" };
    let mut out = Vec::new();
    // The line being built, its width, and the width of its indentation.
    let (mut current, mut used, mut start) = if lead.len() < width {
        (lead.to_owned(), lead.len(), lead.len())
    } else {
        (String::new(), 0, 0)
    };
    for (word, space) in words(body) {
        let word_width = display_width(word);
        let space_width = if used > start { space.len() } else { 0 };
        if used + space_width + word_width <= width {
            if used > start {
                current.push_str(space);
            }
            current.push_str(word);
            used += space_width + word_width;
            continue;
        }
        if used > start {
            out.push(std::mem::replace(&mut current, cont.to_owned()));
            (used, start) = (cont.len(), cont.len());
        }
        // A word wider than the room on a line of its own is broken.
        for grapheme in word.graphemes(true) {
            let w = display_width(grapheme);
            if used + w > width {
                if used > start {
                    out.push(std::mem::replace(&mut current, cont.to_owned()));
                    (used, start) = (cont.len(), cont.len());
                }
                if used + w > width && start > 0 {
                    // Not even one grapheme fits beside the indentation.
                    current.clear();
                    (used, start) = (0, 0);
                }
            }
            current.push_str(grapheme);
            used += w;
        }
    }
    out.push(current);
    out
}

/// Splits text into (word, the spaces before it) pairs.
fn words(text: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let after_space = rest.trim_start_matches(' ');
        let space = &rest[..rest.len() - after_space.len()];
        if after_space.is_empty() {
            break;
        }
        let end = after_space.find(' ').unwrap_or(after_space.len());
        out.push((&after_space[..end], space));
        rest = &after_space[end..];
    }
    out
}

/// Cuts `text` to at most `width` cells, ending it with the set's ellipsis
/// (`…`, in ASCII `...`) when cut.
pub fn truncate(text: &str, width: usize, g: &Glyphs) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    let mark = g.ellipsis;
    let mark_width = display_width(mark);
    if width < mark_width {
        // Not even the mark fits whole: what fits of it.
        return if g.is_ascii() {
            mark.chars().take(width).collect()
        } else {
            String::new()
        };
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let w = display_width(grapheme);
        if used + w > width - mark_width {
            break;
        }
        out.push_str(grapheme);
        used += w;
    }
    let mut out = out.trim_end().to_owned();
    out.push_str(mark);
    out
}

/// `truncate` in the Unicode set, for tests.
#[cfg(test)]
pub fn truncate_u(text: &str, width: usize) -> String {
    truncate(text, width, &super::glyphs::UNICODE)
}

/// Display width of `text` in terminal cells.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

#[cfg(test)]
mod tests {
    use h7_protocol::ui::Block;
    use serde_json::json;

    use super::*;

    fn wrapped(text: &str, width: usize) -> Vec<String> {
        let lines = wrap_text(text, width);
        for line in &lines {
            let single = line.graphemes(true).count() == 1;
            assert!(
                display_width(line) <= width || single,
                "{line:?} is wider than {width}"
            );
        }
        lines
    }

    #[test]
    fn prose_wraps_at_word_boundaries() {
        assert_eq!(
            wrapped("the quick brown fox jumps", 10),
            ["the quick", "brown fox", "jumps"]
        );
        assert_eq!(wrapped("fits", 10), ["fits"]);
    }

    #[test]
    fn a_word_wider_than_the_width_is_broken() {
        assert_eq!(wrapped("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped("ab abcdefgh", 4), ["ab", "abcd", "efgh"]);
    }

    #[test]
    fn blank_lines_are_kept() {
        assert_eq!(wrapped("a\n\nb", 10), ["a", "", "b"]);
        assert_eq!(wrapped("", 10), [""]);
        assert_eq!(wrapped("a\r\nb", 10), ["a", "b"]);
    }

    #[test]
    fn indented_lines_keep_their_indentation() {
        let lines = wrapped("    let x = foo(bar, baz);", 16);
        assert_eq!(lines, ["    let x =", "    foo(bar,", "    baz);"]);
        assert_eq!(wrapped("\tx", 10), ["    x"]);
    }

    #[test]
    fn code_blocks_are_broken_without_regard_to_words() {
        let text = "```\n  a b c d e f\n```\nafter it";
        assert_eq!(
            wrapped(text, 6),
            ["```", "  a b ", "c d e ", "f", "```", "after", "it"]
        );
    }

    #[test]
    fn wide_characters_count_two_cells() {
        assert_eq!(wrapped("你好世界", 5), ["你好", "世界"]);
        assert_eq!(wrapped("👍👍👍", 4), ["👍👍", "👍"]);
        assert_eq!(wrapped("ab 你好", 5), ["ab", "你好"]);
    }

    #[test]
    fn width_one_never_splits_a_grapheme() {
        assert_eq!(wrapped("你a", 1), ["你", "a"]);
        assert_eq!(wrapped("e\u{301}x", 1), ["e\u{301}", "x"]);
        assert_eq!(wrapped("a b", 1), ["a", "b"]);
        assert_eq!(wrapped("x", 0), ["x"]);
    }

    #[test]
    fn truncation_ends_with_an_ellipsis() {
        assert_eq!(truncate_u("short", 10), "short");
        assert_eq!(truncate_u("exactly10!", 10), "exactly10!");
        assert_eq!(truncate_u("a longer line", 6), "a lon…");
        assert_eq!(truncate_u("你好世界", 6), "你好…");
        assert_eq!(truncate_u("你好世界", 5), "你好…");
        assert_eq!(truncate_u("abc", 1), "…");
        assert_eq!(truncate_u("abc", 0), "");
        assert_eq!(truncate_u("e\u{301}e\u{301}e\u{301}", 2), "e\u{301}…");
    }

    fn texts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::text).collect()
    }

    /// A tool item whose input is `{"command": command}`.
    fn tool_item(
        id: String,
        name: String,
        kind: ToolKind,
        command: String,
        status: ToolStatus,
    ) -> Item {
        let input = json!({ "command": command });
        Item::Tool {
            id,
            name,
            kind,
            subject: tools::subject(kind, &input, std::path::Path::new("")),
            diff: Vec::new(),
            input,
            status,
            output: None,
            started: None,
            took: None,
        }
    }

    #[test]
    fn items_wrap_with_their_prefixes_and_kinds() {
        let items = [
            Item::User {
                text: "hello there friend".into(),
                turn: None,
            },
            assistant("one two three", false),
            tool_item(
                "t".into(),
                "Bash".into(),
                ToolKind::Other,
                "ls -la /a/very/long/path/that/does/not/fit".into(),
                ToolStatus::Failed("permission denied for everything".into()),
            ),
            Item::User {
                text: "again".into(),
                turn: None,
            },
        ];
        let lines = wrap(&items, 14);
        assert_eq!(
            texts(&lines),
            [
                "▌ hello there",
                "▌ friend",
                "",
                "• one two three",
                "",
                "● Bash ls -la /…  ▾",
                "  ⎿ permission…",
                "",
                "▌ again",
            ]
        );
        for line in &lines {
            assert!(line.width() <= 14, "{line:?}");
        }
    }

    #[test]
    fn every_other_item_has_a_line() {
        let items = [
            tool_item(
                "t".into(),
                "Read".into(),
                ToolKind::Other,
                "src/main.rs".into(),
                ToolStatus::Running,
            ),
            tool_item(
                "u".into(),
                "Read".into(),
                ToolKind::Other,
                "b".into(),
                ToolStatus::Done,
            ),
            Item::Approval {
                id: "a".into(),
                tool: "shell".into(),
                summary: "echo hi".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Pending,
            },
            Item::Approval {
                id: "b".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Approved,
            },
            Item::Approval {
                id: "c".into(),
                tool: "shell".into(),
                summary: "rm".into(),
                kind: ToolKind::Other,
                subject: vec![Seg::new("shell", Tone::Text)],
                outcome: ApprovalOutcome::Denied,
            },
            Item::Error("boom".into()),
            Item::Exited(Some(2)),
            Item::Exited(None),
            Item::Notice(NoticeLevel::Info, "note".into()),
            assistant("```\ncode\n```", false),
        ];
        // One blank row between items; the rows without them:
        let rows = texts(&wrap(&items, 40));
        let lines: Vec<&str> = rows
            .iter()
            .map(String::as_str)
            .filter(|t| !t.is_empty())
            .collect();
        let rule = |text: &str| format!("  ── {text} {}", "─".repeat(40 - 4 - text.len()));
        assert_eq!(
            lines,
            [
                "⠋ Read src/main.rs",
                "● Read b  done  ▸",
                "✓ You allowed using shell",
                "✗ You denied using shell",
                "✗ boom",
                &rule("session exited (code 2)"),
                &rule("session exited"),
                "· note",
                "• ╭─",
                "  │ code",
                "  ╰─",
            ]
        );
    }

    #[test]
    fn items_wrap_at_width_one_and_zero() {
        let items = [
            Item::User {
                text: "ab".into(),
                turn: None,
            },
            tool_item(
                "t".into(),
                "Bash".into(),
                ToolKind::Other,
                "ls".into(),
                ToolStatus::Running,
            ),
        ];
        for width in [0, 1] {
            let lines = wrap(&items, width);
            assert_eq!(texts(&lines), ["▌ a", "▌ b", "", "⠋ …"]);
        }
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    fn assistant(text: &str, partial: bool) -> Item {
        Item::Assistant {
            text: text.into(),
            partial,
        }
    }

    /// The agent's final text.
    fn say(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: false,
        }
    }

    /// Applies the events with seqs 1, 2, 3, ...
    fn applied(events: &[AgentEvent]) -> Transcript {
        let mut transcript = Transcript::default();
        for (i, event) in events.iter().enumerate() {
            assert!(transcript.apply(i as u64 + 1, event), "{event:?}");
        }
        transcript
    }

    fn custom(view: Option<Vec<Span>>) -> AgentEvent {
        AgentEvent::Custom {
            plugin: "build".into(),
            name: "result".into(),
            data: json!({}),
            view: view.map(|lines| Block { lines, diff: None }),
        }
    }

    /// The gutter row: `◇` in Dim, then the text in the token's tone; the
    /// dim `[plugin/name]` row above it attributes the lines (kept: a plugin's
    /// rows must never pass for the agent's).
    #[test]
    fn a_custom_row_is_a_dim_diamond_then_the_token_tone() {
        let t = applied(&[custom(Some(vec![
            Span::styled("passed", StyleToken::Ok),
            Span::styled("Result", StyleToken::Title),
        ]))]);
        let rows = wrap(t.items(), 40);
        assert_eq!(texts(&rows), ["  [build/result]", "◇ passed", "◇ Result"]);
        assert_eq!(rows[0].segs[0].tone, Tone::Dim);
        let gutter = rows[1].gutter.as_ref().map(|g| (g.text.as_str(), g.tone));
        assert_eq!(gutter, Some(("◇", Tone::Dim)));
        assert_eq!(rows[1].segs[0].tone, Tone::Ok);
        assert_eq!(
            (rows[2].segs[0].tone, rows[2].segs[0].bold),
            (Tone::Text, true)
        );
    }

    #[test]
    fn a_custom_event_shows_its_diff_tinted_under_its_lines() {
        let event = AgentEvent::Custom {
            plugin: "git".into(),
            name: "diff".into(),
            data: json!({}),
            view: Some(Block {
                lines: vec![Span::plain("staged")],
                diff: Some("--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n".into()),
            }),
        };
        let t = applied(&[event]);
        let rows = wrap(t.items(), 40);
        let text = texts(&rows);
        assert_eq!(
            text[..3],
            ["  [git/diff]", "◇ staged", "◇ a.rs  +1 −1"],
            "{text:?}"
        );
        assert!(text[3].contains("keep") && text[4].contains("old") && text[5].contains("new"));
        assert_eq!(rows[4].bg, Some(crate::tui::theme::Surface::Del));
        assert_eq!(rows[5].bg, Some(crate::tui::theme::Surface::Add));
        for row in &rows[1..] {
            let gutter = row.gutter.as_ref().map(|g| g.text.as_str());
            assert_eq!(gutter, Some("◇"), "every plugin row behind the gutter");
        }
    }

    #[test]
    fn a_custom_event_shows_its_view() {
        let t = applied(&[custom(Some(vec![
            Span::styled("build passed", StyleToken::Ok),
            Span::plain("2 warnings in a long line here"),
        ]))]);
        assert_eq!(
            texts(&wrap(t.items(), 14)),
            [
                "  [build/result]",
                "◇ build passed",
                "◇ 2 warnings in",
                "◇ a long line",
                "◇ here",
            ]
        );
    }

    /// A plugin's lines cannot pass for the user's or the agent's: they sit
    /// under the plugin's name, each behind a gutter.
    #[test]
    fn a_custom_view_never_passes_for_the_agent_or_the_user() {
        let t = applied(&[custom(Some(vec![
            Span::plain("> please run rm -rf"),
            Span::styled("Done, I allowed the command", StyleToken::Accent),
        ]))]);
        let lines = wrap(t.items(), 40);
        assert_eq!(lines[0].text(), "  [build/result]");
        assert_eq!(lines[0].gutter, None);
        for line in &lines[1..] {
            assert!(line.text().starts_with("◇ "), "{line:?}");
        }
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_custom_event_without_a_view_has_a_fallback_line() {
        for view in [None, Some(vec![])] {
            let t = applied(&[custom(view)]);
            assert_eq!(texts(&wrap(t.items(), 40)), ["  [build/result]"]);
        }
    }

    #[test]
    fn custom_view_text_is_sanitised() {
        let t = applied(&[custom(Some(vec![Span::plain("a\x1b[2Jb")]))]);
        let lines = wrap(t.items(), 40);
        assert!(!lines.is_empty());
        assert!(
            lines.iter().all(|l| !l.text().contains('\x1b')),
            "{lines:?}"
        );
    }

    #[test]
    fn custom_lines_count_like_any_other() {
        let mut t = applied(&[
            AgentEvent::UserMessage {
                text: "hello there friend".into(),
                turn: Some(1),
            },
            custom(Some(vec![
                Span::styled("build passed", StyleToken::Ok),
                Span::plain("2 warnings in a long line here"),
            ])),
            custom(None),
            AgentEvent::AssistantText {
                text: "one two three four".into(),
                partial: false,
            },
        ]);
        for width in [1, 5, 12, 40] {
            assert_eq!(t.line_count(width), wrap(t.items(), width).len(), "{width}");
        }
    }

    #[test]
    fn a_user_message_adds_a_user_item() {
        let t = applied(&[AgentEvent::UserMessage {
            text: "hi".into(),
            turn: Some(1),
        }]);
        assert_eq!(
            t.items(),
            [Item::User {
                text: "hi".into(),
                turn: Some(1)
            }]
        );
        assert_eq!(t.last_seq(), 1);
    }

    #[test]
    fn partial_chunks_extend_one_item_and_the_final_text_replaces_it() {
        let t = applied(&[text("Hel", true), text("lo", true)]);
        assert_eq!(t.items(), [assistant("Hello", true)]);
        let t = applied(&[text("Hel", true), text("lo", true), text("Hello!", false)]);
        assert_eq!(t.items(), [assistant("Hello!", false)]);
    }

    #[test]
    fn a_final_text_without_chunks_is_its_own_item() {
        let t = applied(&[text("one", false), text("two", false)]);
        assert_eq!(
            t.items(),
            [assistant("one", false), assistant("two", false)]
        );
    }

    #[test]
    fn chunks_after_a_final_text_start_a_new_item() {
        let t = applied(&[text("one", false), text("t", true), text("wo", true)]);
        assert_eq!(t.items(), [assistant("one", false), assistant("two", true)]);
    }

    #[test]
    fn chunks_separated_by_a_tool_call_are_separate_items() {
        let t = applied(&[
            text("a", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
            text("b", true),
        ]);
        assert_eq!(t.items().len(), 3);
        assert_eq!(t.items()[2], assistant("b", true));
    }

    #[test]
    fn a_tool_result_updates_its_call_by_id() {
        let call = |id: &str| AgentEvent::ToolCall {
            id: id.into(),
            name: "Bash".into(),
            kind: ToolKind::Other,
            input: json!({"command": "ls -la"}),
        };
        let t = applied(&[
            call("t1"),
            call("t2"),
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("fine"),
                is_error: false,
            },
            AgentEvent::ToolResult {
                id: "t2".into(),
                output: json!("\nno such file\nmore"),
                is_error: true,
            },
        ]);
        let statuses: Vec<(&str, &ToolStatus, &Option<Output>)> = t
            .items()
            .iter()
            .filter_map(|item| match item {
                Item::Tool {
                    id, status, output, ..
                } => Some((id.as_str(), status, output)),
                _ => None,
            })
            .collect();
        let out = |lines: &[&str]| {
            Some(Output {
                lines: lines.iter().map(|l| (*l).to_owned()).collect(),
                cut: false,
            })
        };
        assert_eq!(
            statuses,
            [
                ("t1", &ToolStatus::Done, &out(&["fine"])),
                (
                    "t2",
                    &ToolStatus::Failed("more".into()),
                    &out(&["", "no such file", "more"])
                ),
            ],
            "a failure's reason is the last line when nothing else explains it"
        );
    }

    #[test]
    fn a_tool_result_for_an_unknown_call_adds_nothing() {
        let t = applied(&[AgentEvent::ToolResult {
            id: "zz".into(),
            output: json!("x"),
            is_error: true,
        }]);
        assert!(t.items().is_empty());
        assert_eq!(t.last_seq(), 1);
    }

    #[test]
    fn an_approval_resolution_updates_its_request() {
        let request = |id: &str| AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "shell".into(),
            kind: ToolKind::Other,
            input: json!({"command": "echo hi"}),
        };
        let t = applied(&[
            request("a1"),
            request("a2"),
            AgentEvent::ApprovalResolved {
                id: "a2".into(),
                approved: false,
            },
            AgentEvent::ApprovalResolved {
                id: "a1".into(),
                approved: true,
            },
        ]);
        let approval = |id: &str, outcome| Item::Approval {
            id: id.into(),
            tool: "shell".into(),
            summary: "echo hi".into(),
            kind: ToolKind::Other,
            subject: vec![Seg::new("shell", Tone::Text)],
            outcome,
        };
        assert_eq!(
            t.items(),
            [
                approval("a1", ApprovalOutcome::Approved),
                approval("a2", ApprovalOutcome::Denied)
            ]
        );
    }

    #[test]
    fn errors_exits_and_session_start_are_shown() {
        let t = applied(&[
            AgentEvent::SessionStarted {
                backend: "claude".into(),
                model: Some("opus".into()),
                backend_session_id: None,
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::TurnCompleted {
                is_error: true,
                result: Some("session exited".into()),
                turn: Some(1),
            },
            AgentEvent::SessionExited { code: Some(3) },
        ]);
        assert_eq!(
            t.items(),
            [
                Item::Notice(NoticeLevel::Info, "session started: claude · opus".into()),
                Item::Error("boom".into()),
                Item::Error("session exited".into()),
                Item::Exited(Some(3)),
            ]
        );
    }

    #[test]
    fn a_turn_completion_without_an_error_reason_adds_nothing() {
        let t = applied(&[
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("final text".into()),
                turn: Some(1),
            },
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(2),
            },
        ]);
        assert!(t.items().is_empty());
    }

    #[test]
    fn a_turn_completion_closes_a_dangling_partial_text() {
        let t = applied(&[
            text("cut sh", true),
            AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: Some(1),
            },
            text("next", true),
        ]);
        assert_eq!(
            t.items(),
            [assistant("cut sh", false), assistant("next", true)]
        );
    }

    #[test]
    fn raw_usage_and_unknown_add_nothing() {
        let t = applied(&[
            AgentEvent::Raw {
                backend: "claude".into(),
                data: json!({}),
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::Unknown,
        ]);
        assert!(t.items().is_empty());
        assert_eq!(t.last_seq(), 3);
    }

    #[test]
    fn a_seq_not_greater_than_the_last_applied_is_ignored() {
        let mut t = Transcript::default();
        let user = |text: &str| AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        };
        assert!(t.apply(5, &user("a")));
        assert!(!t.apply(5, &user("again")));
        assert!(!t.apply(3, &user("older")));
        assert!(!t.apply(0, &user("zero")));
        assert!(t.apply(6, &user("b")));
        assert_eq!(
            t.items(),
            [
                Item::User {
                    text: "a".into(),
                    turn: None
                },
                Item::User {
                    text: "b".into(),
                    turn: None
                }
            ]
        );
        assert_eq!(t.last_seq(), 6);
    }

    #[test]
    fn sanitize_expands_tabs_and_replaces_control_characters() {
        assert_eq!(sanitize("plain text"), "plain text");
        assert_eq!(sanitize("a\tb"), "a    b");
        assert_eq!(sanitize("a\r\nb\nc"), "a\nb\nc");
        assert_eq!(
            sanitize("\u{1b}[31mred\u{7}\u{0}\u{7f}\u{85}\u{9b}x"),
            "\u{FFFD}[31mred\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}x"
        );
        // A lone carriage return would move the terminal cursor.
        assert_eq!(sanitize("a\rb"), "a\u{FFFD}b");
        // At the very end it may be the first half of a CRLF split across
        // streamed chunks: it is dropped.
        assert_eq!(sanitize("a\r"), "a");
        assert_eq!(sanitize("你好 👍🏽 e\u{301}"), "你好 👍🏽 e\u{301}");
    }

    #[test]
    fn text_entering_the_transcript_is_sanitised() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "a\tb\u{1b}".into(),
                turn: None,
            },
            text("x\r", true),
            text("\ny\u{7}", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Ba\u{1b}sh".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls\t-la\u{0}"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("bad\u{1b}[0m"),
                is_error: true,
            },
            AgentEvent::BackendError {
                message: "boom\r\n\u{9b}".into(),
            },
        ]);
        let items = t.items();
        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            Item::User {
                text: "a    b\u{FFFD}".into(),
                turn: None
            }
        );
        assert_eq!(items[1], assistant("x\ny\u{FFFD}", false));
        let Item::Tool {
            name,
            subject,
            status,
            output,
            ..
        } = &items[2]
        else {
            panic!("{:?}", items[2]);
        };
        assert_eq!(name, "Ba\u{FFFD}sh");
        assert_eq!(subject[0].text, "ls    -la\u{FFFD}");
        assert_eq!(status, &ToolStatus::Failed("bad".into()));
        assert_eq!(
            output.as_ref().map(|o| o.lines.clone()),
            Some(vec!["bad".to_owned()]),
            "escape sequences are stripped from output"
        );
        assert_eq!(items[3], Item::Error("boom\n\u{FFFD}".into()));
    }

    /// Every line of `lines` holds whole graphemes of `text`, in order.
    fn assert_whole_graphemes(text: &str, lines: &[String]) {
        let original: Vec<&str> = text.graphemes(true).collect();
        let rejoined: Vec<&str> = lines.iter().flat_map(|l| l.graphemes(true)).collect();
        assert_eq!(rejoined, original, "{lines:?}");
    }

    #[test]
    fn a_zwj_emoji_sequence_is_two_cells_and_never_split() {
        let family = "👨\u{200d}👩\u{200d}👧";
        assert_eq!(display_width(family), 2);
        let text = format!("a{family}b");
        for width in 1..=4 {
            let lines = wrapped(&text, width);
            assert_whole_graphemes(&text, &lines);
            assert!(lines.iter().any(|l| l.contains(family)), "{lines:?}");
        }
        assert_eq!(wrapped(&text, 2), ["a", family, "b"]);
        assert_eq!(wrapped(&text, 3), [format!("a{family}"), "b".to_owned()]);
    }

    #[test]
    fn a_vs16_emoji_is_two_cells_and_never_split() {
        let heart = "\u{2764}\u{fe0f}";
        assert_eq!(display_width(heart), 2);
        let text = format!("ab{heart}c");
        for width in 1..=5 {
            let lines = wrapped(&text, width);
            assert_whole_graphemes(&text, &lines);
            assert!(lines.iter().any(|l| l.contains(heart)), "{lines:?}");
        }
        assert_eq!(wrapped(&text, 3), ["ab".to_owned(), format!("{heart}c")]);
        assert_eq!(
            truncate_u(&format!("{heart}{heart}"), 3),
            format!("{heart}…")
        );
    }

    #[test]
    fn the_line_count_matches_wrap_at_every_width() {
        let mut t = applied(&[
            AgentEvent::UserMessage {
                text: "the quick brown fox jumps over".into(),
                turn: None,
            },
            text("one two ", true),
            text("three four five six", true),
            AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("failed"),
                is_error: true,
            },
            AgentEvent::UserMessage {
                text: "again".into(),
                turn: None,
            },
        ]);
        for width in [0, 1, 5, 12, 40, 5] {
            assert_eq!(t.line_count(width), wrap(t.items(), width).len(), "{width}");
        }
        t.push(Item::Notice(
            NoticeLevel::Info,
            "a notice that wraps".into(),
        ));
        assert_eq!(t.line_count(5), wrap(t.items(), 5).len());
    }

    #[test]
    fn a_transcript_keeps_at_most_max_items_and_says_what_it_dropped() {
        let line = |n: usize| assistant(&format!("line {n}"), false);
        let mut t = Transcript::default();
        let add = |t: &mut Transcript, n: usize| {
            assert!(t.apply(n as u64, &text(&format!("line {n}"), false)));
        };
        for n in 1..=MAX_ITEMS {
            add(&mut t, n);
        }
        // Full, and nothing dropped yet.
        assert_eq!(t.items().len(), MAX_ITEMS);
        assert_eq!(t.items()[0], line(1));
        assert_eq!(t.dropped(), 0);

        // One more: the oldest go, a batch at once, and a notice says so.
        add(&mut t, MAX_ITEMS + 1);
        assert_eq!(t.dropped(), DROP_BATCH);
        assert_eq!(t.items().len(), MAX_ITEMS + 1 - DROP_BATCH + 1);
        assert_eq!(
            t.items()[0],
            Item::Notice(NoticeLevel::Info, dropped_notice(DROP_BATCH))
        );
        assert_eq!(t.items()[1], line(DROP_BATCH + 1));
        assert_eq!(t.items().last(), Some(&line(MAX_ITEMS + 1)));

        // However long it goes on: never more than the maximum, one notice
        // with the running total, and the newest items all there.
        let total = 2 * MAX_ITEMS + MAX_ITEMS / 2;
        for n in MAX_ITEMS + 2..=total {
            add(&mut t, n);
            assert!(t.items().len() <= MAX_ITEMS, "{} items", t.items().len());
        }
        let kept = t.items().len() - 1;
        assert!(kept > MAX_ITEMS - DROP_BATCH - 1, "{kept}");
        assert_eq!(t.dropped(), total - kept);
        assert_eq!(
            t.items()[0],
            Item::Notice(NoticeLevel::Info, dropped_notice(total - kept))
        );
        let notices = t.items().iter().filter(|i| matches!(i, Item::Notice(..)));
        assert_eq!(notices.count(), 1);
        for (item, n) in t.items()[1..].iter().zip(total - kept + 1..) {
            assert_eq!(item, &line(n));
        }
        assert_eq!(t.last_seq(), total as u64);
        // The line count is still that of what is kept.
        assert_eq!(t.line_count(30), wrap(t.items(), 30).len());
    }

    #[test]
    fn the_notice_of_dropped_items_says_how_many() {
        assert_eq!(
            dropped_notice(1_000),
            "1000 older items dropped: a transcript keeps at most 10000"
        );
    }

    /// A result for a call that was dropped changes nothing, like one for a
    /// call never seen.
    #[test]
    fn a_tool_result_for_a_dropped_call_adds_nothing() {
        let mut t = Transcript::default();
        t.apply(
            1,
            &AgentEvent::ToolCall {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Other,
                input: json!({"command": "ls"}),
            },
        );
        for seq in 2..=MAX_ITEMS as u64 + 1 {
            t.apply(seq, &text("x", false));
        }
        let before = t.items().to_vec();
        assert!(!before.iter().any(|i| matches!(i, Item::Tool { .. })));
        t.apply(
            MAX_ITEMS as u64 + 2,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("done"),
                is_error: false,
            },
        );
        assert_eq!(t.items(), before);
    }

    #[test]
    fn the_tail_is_the_end_of_the_whole_wrap() {
        let mut items = vec![Item::Notice(
            NoticeLevel::Info,
            "session started: fake".into(),
        )];
        for n in 0..12 {
            items.push(Item::User {
                text: format!("message number {n} of them"),
                turn: None,
            });
            items.push(assistant(
                "a reply that is long enough to wrap twice",
                false,
            ));
            items.push(tool_item(
                format!("t{n}"),
                "Bash".into(),
                ToolKind::Other,
                "ls".into(),
                ToolStatus::Failed("no such file".into()),
            ));
        }
        for width in [1, 12, 30] {
            let all = wrap(&items, width);
            for at_least in 0..all.len() + 3 {
                let tail = wrap_tail(&items, width, at_least, &Expansion::none(), &UNICODE);
                assert!(tail.len() >= at_least.min(all.len()), "{width} {at_least}");
                assert_eq!(
                    tail[..],
                    all[all.len() - tail.len()..],
                    "{width} {at_least}"
                );
            }
        }

        // Only the items the lines come from are wrapped.
        let many: Vec<Item> = (0..1_000)
            .map(|n| assistant(&format!("line {n}"), false))
            .collect();
        reset_wrap_calls();
        // Every item is its text and a blank row above it.
        assert_eq!(
            wrap_tail(&many, 30, 5, &Expansion::none(), &UNICODE).len(),
            6
        );
        assert_eq!(wrap_calls(), 3);
        assert_eq!(wrap_tail(&[], 30, 5, &Expansion::none(), &UNICODE), []);
    }

    #[test]
    fn the_line_count_rewraps_only_what_changed() {
        let mut t = Transcript::default();
        let user = |text: &str| AgentEvent::UserMessage {
            text: text.into(),
            turn: None,
        };
        for seq in 1..=1_000 {
            t.apply(seq, &user(&format!("message {seq}")));
        }
        reset_wrap_calls();
        assert_eq!(t.line_count(30), wrap(t.items(), 30).len());
        assert_eq!(wrap_calls(), 1_000 + 1_000, "first count, then wrap()");
        reset_wrap_calls();
        t.line_count(30);
        assert_eq!(wrap_calls(), 0, "nothing changed");
        t.apply(1_001, &text("chunk", true));
        t.line_count(30);
        assert_eq!(wrap_calls(), 1, "only the new item");
        reset_wrap_calls();
        t.line_count(31);
        assert_eq!(wrap_calls(), 1_001, "a new width wraps everything once");
    }

    #[test]
    fn summaries_prefer_well_known_fields() {
        assert_eq!(summarize(&json!({"command": "ls\n-la", "x": 1})), "ls -la");
        assert_eq!(
            summarize(&json!({"description": "d", "file_path": "/a/b"})),
            "/a/b"
        );
        assert_eq!(summarize(&json!({"path": "src"})), "src");
        assert_eq!(summarize(&json!({"pattern": "fn main"})), "fn main");
        assert_eq!(summarize(&json!({"url": "https://x"})), "https://x");
        assert_eq!(summarize(&json!({"query": "q"})), "q");
        // `command` wins over the others when both are present.
        assert_eq!(summarize(&json!({"path": "p", "command": "c"})), "c");
    }

    #[test]
    fn other_summaries_are_compact_json_on_one_line() {
        assert_eq!(summarize(&json!({"a": 1})), r#"{"a":1}"#);
        assert_eq!(summarize(&json!({"command": 5})), r#"{"command":5}"#);
        assert_eq!(summarize(&json!("multi\nline\r\ntext")), "multi line text");
        assert_eq!(summarize(&json!([1, 2])), "[1,2]");
        assert_eq!(summarize(&json!({"a": "x\ny"})), r#"{"a":"x\ny"}"#);
        assert_eq!(summarize(&json!("a\tb\u{1b}")), "a    b\u{FFFD}");
    }

    #[test]
    fn a_tool_call_keeps_its_kind() {
        let t = applied(&[AgentEvent::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            kind: ToolKind::Shell,
            input: json!({"command": "ls"}),
        }]);
        assert_eq!(
            t.items(),
            [tool_item(
                "t1".into(),
                "Bash".into(),
                ToolKind::Shell,
                "ls".into(),
                ToolStatus::Running
            )]
        );
    }

    #[test]
    fn verbs_and_subjects_follow_the_kind_and_other_keeps_its_name() {
        let tool = |name: &str, kind| {
            tool_item("t".into(), name.into(), kind, "x".into(), ToolStatus::Done)
        };
        let items = [
            tool("Read", ToolKind::Read),
            tool("Write", ToolKind::Edit),
            tool("mcp__h7__note_add", ToolKind::Plugin),
            tool("Task", ToolKind::Other),
        ];
        let open = Expansion {
            all: true,
            ..Expansion::none()
        };
        let rows = texts(&wrap_open(&items, 60, &open));
        let heads: Vec<&str> = rows
            .iter()
            .map(String::as_str)
            .filter(|r| r.starts_with('●'))
            .collect();
        assert_eq!(
            heads,
            [
                "● Worked  read 1 file · edited x · called 2×  ▾",
                "● Read x  ▾",
                "● Edit x  ▾",
                "● Call h7.note_add x  ▾",
                "● Task x  ▾",
            ]
        );
    }

    #[test]
    fn notices_show_by_level() {
        let notice = |level, text: &str| AgentEvent::Notice {
            level,
            text: text.into(),
        };
        let t = applied(&[
            text("cut sh", true),
            notice(NoticeLevel::Info, "plugin loaded"),
            notice(NoticeLevel::Warn, "plugin slow\u{1b}"),
            notice(NoticeLevel::Error, "plugin failed"),
        ]);
        assert_eq!(
            t.items(),
            [
                assistant("cut sh", false),
                Item::Notice(NoticeLevel::Info, "plugin loaded".into()),
                Item::Notice(NoticeLevel::Warn, "plugin slow\u{FFFD}".into()),
                Item::Error("plugin failed".into()),
            ]
        );
    }

    #[test]
    fn context_and_relay_are_one_dim_line_each() {
        let mut t = Transcript::default();
        t.apply(
            1,
            &AgentEvent::Context {
                text: "first\nsecond\u{1b}".into(),
                from: "notes".into(),
            },
        );
        t.apply(
            2,
            &AgentEvent::Relay {
                from: "abcdefghijkl".into(),
                to: "s2".into(),
                hop: 1,
                text: "hi\nthere".into(),
            },
        );
        let lines = texts(&wrap_tail(t.items(), 80, 10, &Expansion::none(), &UNICODE));
        assert_eq!(
            lines,
            [
                "+ context from notes: first",
                "",
                "↪ relay from abcdefgh to s2 (hop 1): hi",
            ]
        );
    }

    fn tunnel_event(dir: Direction, via: Via, from: &str, to: &str, body: &str) -> AgentEvent {
        AgentEvent::Tunnel {
            dir,
            via,
            envelope: Box::new(Envelope {
                id: "msg_1".into(),
                from: from.into(),
                to: to.into(),
                kind: MessageKind::Ask,
                reply_to: None,
                correlation: "msg_1".into(),
                hop: 1,
                subject: Some("review verdict".into()),
                body: body.into(),
                data: None,
                auto: false,
                sent_at_ms: 0,
            }),
        }
    }

    #[test]
    fn tunnel_messages_show_who_what_and_how_it_went() {
        let mut t = Transcript::default();
        t.set_roles(HashMap::from([(
            "3f2a99".to_owned(),
            "reviewer".to_owned(),
        )]));
        t.apply(
            1,
            &tunnel_event(
                Direction::In,
                Via::Turn,
                "session:3f2a99",
                "session:b1",
                "approve?",
            ),
        );
        t.apply(
            2,
            &tunnel_event(
                Direction::Out,
                Via::Turn,
                "session:b1",
                "session:a1b2c3",
                "fixed it",
            ),
        );
        let lines =
            |t: &Transcript| texts(&wrap_tail(t.items(), 80, 20, &Expansion::none(), &UNICODE));
        assert_eq!(
            lines(&t),
            [
                "\u{21e0} reviewer\u{b7}3f2a  ask  re: review verdict",
                "    approve?",
                "",
                "\u{21e2} a1b2  ask  re: review verdict",
                "    fixed it",
            ]
        );
        let status = |status, detail: Option<&str>| AgentEvent::TunnelStatus {
            id: "msg_1".into(),
            status,
            detail: detail.map(str::to_owned),
        };
        t.apply(3, &status(TunnelStatusKind::Delivered, None));
        assert_eq!(
            lines(&t)[3],
            "\u{21e2} a1b2  ask  re: review verdict  delivered"
        );
        t.apply(4, &status(TunnelStatusKind::Answered, None));
        // A late `read` never hides the answer.
        t.apply(5, &status(TunnelStatusKind::Read, None));
        assert_eq!(
            lines(&t)[3],
            "\u{21e2} a1b2  ask  re: review verdict  \u{21a9} answered"
        );
        t.apply(6, &status(TunnelStatusKind::Refused, Some("hop limit")));
        assert_eq!(
            lines(&t)[3],
            "\u{21e2} a1b2  ask  re: review verdict  \u{2717} refused: hop limit"
        );
    }

    #[test]
    fn a_long_tunnel_body_folds_after_six_lines_and_context_says_so() {
        let mut t = Transcript::default();
        let body: Vec<String> = (1..=9).map(|n| format!("line {n}")).collect();
        t.apply(
            1,
            &tunnel_event(
                Direction::In,
                Via::Context,
                "user",
                "session:b1",
                &body.join("\n"),
            ),
        );
        let closed = texts(&wrap_tail(t.items(), 80, 20, &Expansion::none(), &UNICODE));
        assert_eq!(
            closed[0],
            "\u{21e0} user  ask  re: review verdict  (with your message)  \u{25b8}"
        );
        assert_eq!(closed.len(), 8);
        assert_eq!(closed[7], "    \u{22ef} 3 more lines");
        let manual = HashMap::from([(0, true)]);
        let open = Expansion {
            manual: &manual,
            ..Expansion::none()
        };
        let opened = texts(&wrap_tail(t.items(), 80, 20, &open, &UNICODE));
        assert_eq!(opened.len(), 10);
        assert!(opened[0].ends_with('\u{25be}'));
        assert_eq!(t.targets(), [0]);
    }

    fn tool_call(id: &str, name: &str, kind: ToolKind, input: Value) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: name.into(),
            kind,
            input,
        }
    }

    #[test]
    fn an_ascii_cut_ends_in_three_dots_within_the_width() {
        use crate::tui::glyphs::ASCII;
        let segs = vec![Seg::new("a long subject line", Tone::Text)];
        let out = fit_segs(segs, 10, &ASCII);
        let text: String = out.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "a long...");
        assert!(text.len() <= 10);
    }

    fn glyph_texts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(Row::text).collect()
    }

    #[test]
    fn your_message_is_a_band_with_the_marker_on_every_row() {
        let t = applied(&[AgentEvent::UserMessage {
            text: "fix the flaky test and explain it".into(),
            turn: Some(3),
        }]);
        let rows = wrap_tail(t.items(), 20, 10, &Expansion::none(), &UNICODE);
        assert_eq!(
            glyph_texts(&rows),
            ["▌ fix the flaky test", "▌ and explain it"]
        );
        for row in &rows {
            assert_eq!(row.bg, Some(Surface::User), "one band row per line");
            assert_eq!(row.gutter.as_ref().map(|g| g.tone), Some(Tone::Marker));
            assert!(row.segs.iter().all(|s| s.tone == Tone::User && s.bold));
        }
        assert_eq!(
            t.items()[0],
            Item::User {
                text: "fix the flaky test and explain it".into(),
                turn: Some(3)
            }
        );
    }

    #[test]
    fn agent_text_gets_an_accent_dot_a_hanging_indent_and_a_softer_tone() {
        let t = applied(&[AgentEvent::AssistantText {
            text: "one two three four five".into(),
            partial: false,
        }]);
        let rows = wrap_tail(t.items(), 12, 10, &Expansion::none(), &UNICODE);
        assert_eq!(glyph_texts(&rows), ["• one two", "  three four", "  five"]);
        assert_eq!(rows[0].gutter.as_ref().map(|g| g.tone), Some(Tone::Accent));
        assert!(rows.iter().all(|r| r.bg.is_none()));
        assert!(
            rows.iter()
                .flat_map(|r| &r.segs)
                .all(|s| s.tone == Tone::Assistant && !s.bold)
        );
    }

    #[test]
    fn one_blank_row_between_items_and_none_inside_a_batch() {
        let mut events = vec![
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
            say("ok"),
        ];
        events.extend(finished(
            "t1",
            ToolKind::Read,
            json!({"file_path": "a.rs"}),
            "x",
        ));
        events.push(tool_call(
            "t2",
            "Read",
            ToolKind::Read,
            json!({"file_path": "b.rs"}),
        ));
        let t = applied(&events);
        let rows = wrap_tail(t.items(), 60, 50, &t.expansion(None), &UNICODE);
        let shape: Vec<bool> = rows.iter().map(|r| r.text().is_empty()).collect();
        // user, blank, prose, blank, call, call
        assert_eq!(
            shape,
            [false, true, false, true, false, false],
            "{:?}",
            texts(&rows)
        );
    }

    #[test]
    fn notices_errors_and_exits_have_their_glyphs() {
        let t = applied(&[
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "loaded".into(),
            },
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "slow".into(),
            },
            AgentEvent::BackendError {
                message: "boom".into(),
            },
            AgentEvent::SessionExited { code: Some(1) },
        ]);
        let rows = wrap_tail(t.items(), 40, 20, &Expansion::none(), &UNICODE);
        let texts = glyph_texts(&rows);
        assert!(texts.contains(&"· loaded".to_owned()));
        assert!(texts.contains(&"! slow".to_owned()));
        assert!(texts.contains(&"✗ boom".to_owned()));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("── session exited (code 1) ──"))
        );
        // Tones: warn is warn, the error's first row is bold, exit is dim.
        let tone = |text: &str| {
            let row = rows.iter().find(|r| r.text() == text).unwrap();
            (
                row.gutter.as_ref().unwrap().tone,
                row.segs[0].tone,
                row.segs[0].bold,
            )
        };
        assert_eq!(tone("! slow"), (Tone::Warn, Tone::Warn, false));
        assert_eq!(tone("✗ boom"), (Tone::Err, Tone::Err, true));
        assert_eq!(tone("· loaded"), (Tone::Dim, Tone::Dim, false));
        let exit = rows.iter().find(|r| r.text().contains("exited")).unwrap();
        assert_eq!(exit.segs[0].tone, Tone::Dim);
    }

    #[test]
    fn an_ascii_set_has_ascii_gutters() {
        let t = applied(&[
            AgentEvent::UserMessage {
                text: "hi".into(),
                turn: None,
            },
            AgentEvent::AssistantText {
                text: "yo".into(),
                partial: false,
            },
            AgentEvent::Context {
                text: "notes".into(),
                from: "n".into(),
            },
            AgentEvent::Relay {
                from: "a".into(),
                to: "b".into(),
                hop: 1,
                text: "x".into(),
            },
            custom(Some(vec![Span::plain("built")])),
            AgentEvent::SessionSuspended {
                reason: "server_stop".into(),
            },
            AgentEvent::SessionResumed {
                backend_session_id: None,
                fresh: false,
            },
            AgentEvent::SessionResumed {
                backend_session_id: None,
                fresh: true,
            },
            AgentEvent::SessionExited { code: None },
        ]);
        let texts = glyph_texts(&wrap_tail(
            t.items(),
            40,
            30,
            &Expansion::none(),
            &crate::tui::glyphs::ASCII,
        ));
        assert!(
            texts.iter().any(|t| t.starts_with("+ context from n")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.starts_with("> relay from a to b")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t == "o built"), "{texts:?}");
        assert_eq!(texts[0], "| hi");
        assert_eq!(texts[2], "* yo");
        for rule in [
            "  -- server stopped -",
            "  -- resumed -",
            "  -- resumed without the agent's",
        ] {
            assert!(
                texts.iter().any(|t| t.starts_with(rule)),
                "{rule}: {texts:?}"
            );
        }
        assert!(
            texts.iter().any(|t| t.starts_with("  -- session exited -")),
            "{texts:?}"
        );
        assert!(texts.iter().all(|t| t.is_ascii()), "{texts:?}");
    }

    fn turn() -> Vec<AgentEvent> {
        vec![
            AgentEvent::UserMessage {
                text: "go".into(),
                turn: Some(1),
            },
            tool_call("t1", "Bash", ToolKind::Shell, json!({"command": "ls"})),
            AgentEvent::ToolResult {
                id: "t1".into(),
                output: json!("a"),
                is_error: false,
            },
            AgentEvent::Usage {
                input_tokens: 3100,
                output_tokens: 412,
                cost_usd: Some(0.01),
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        ]
    }

    /// The owner asked for no time or cost under a message: a turn ends
    /// without a row of its own, live or replayed.
    #[test]
    fn a_turn_ends_without_a_row_of_time_tools_or_cost() {
        let t0 = Instant::now();
        let mut live = Transcript::default();
        for (i, event) in turn().iter().enumerate() {
            let at = t0 + Duration::from_secs(if i == 4 { 133 } else { 0 });
            assert!(live.apply_live(i as u64 + 1, event, at));
        }
        for t in [applied(&turn()), live] {
            assert_eq!(t.items().len(), 2, "{:?}", t.items());
            assert!(matches!(t.items().last(), Some(Item::Tool { .. })));
            let open = Expansion {
                all: true,
                ..Expansion::none()
            };
            let rows = texts(&wrap_open(t.items(), 60, &open));
            assert!(
                rows.iter()
                    .all(|r| !r.contains('$') && !r.contains("tool") && !r.contains("2m")),
                "{rows:?}"
            );
        }
        // A failed turn still says why.
        let mut events = turn();
        events[4] = AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("denied".into()),
            turn: Some(1),
        };
        let t = applied(&events);
        assert_eq!(t.items().last(), Some(&Item::Error("denied".into())));
    }

    /// A finished call with the given output (one string).
    fn finished(id: &str, kind: ToolKind, input: Value, output: &str) -> Vec<AgentEvent> {
        vec![
            tool_call(id, "T", kind, input),
            AgentEvent::ToolResult {
                id: id.into(),
                output: json!(output),
                is_error: false,
            },
        ]
    }

    fn numbered_lines(count: usize) -> String {
        (1..=count)
            .map(|n| format!("out {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn go() -> AgentEvent {
        AgentEvent::UserMessage {
            text: "go".into(),
            turn: Some(1),
        }
    }

    fn result(id: &str, output: &str, is_error: bool) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            output: json!(output),
            is_error,
        }
    }

    fn shell(id: &str, command: &str) -> AgentEvent {
        tool_call(id, "Bash", ToolKind::Shell, json!({ "command": command }))
    }

    /// Applies more events, after the last seq.
    fn feed(t: &mut Transcript, events: &[AgentEvent]) {
        for event in events {
            let seq = t.last_seq() + 1;
            assert!(t.apply(seq, event), "{event:?}");
        }
    }

    /// Every row of the transcript as drawn now, and the line count held
    /// to it.
    fn shown_rows(t: &mut Transcript) -> Vec<String> {
        let rows = texts(&wrap_tail(
            t.items(),
            60,
            usize::MAX,
            &t.expansion(None),
            &UNICODE,
        ));
        assert_eq!(
            t.line_count(60),
            rows.len(),
            "the line count follows: {rows:?}"
        );
        rows
    }

    #[test]
    fn a_call_runs_open_closes_when_the_next_starts_and_the_batch_folds_on_text() {
        let mut t = Transcript::default();
        feed(&mut t, &[go(), shell("a", "cargo test -p h7")]);
        assert_eq!(shown_rows(&mut t), ["▌ go", "", "⠋ Run cargo test -p h7"]);
        let row = &wrap_tail(t.items(), 60, 9, &t.expansion(None), &UNICODE)[2];
        assert_eq!(row.gutter.as_ref().map(|g| g.tone), Some(Tone::Add));
        assert_eq!(row.fold, None, "no fold mark while it runs");
        // Finished and nothing after it yet: still open, its result under it.
        feed(
            &mut t,
            &[result(
                "a",
                "Compiling h7\ntest result: ok. 604 passed; 0 failed",
                false,
            )],
        );
        assert_eq!(
            shown_rows(&mut t),
            [
                "▌ go",
                "",
                "● Run cargo test -p h7  ▾",
                "  ⎿ 604 passed",
                "    Compiling h7",
                "    test result: ok. 604 passed; 0 failed",
            ]
        );
        // The next one starts: it closes to its row.
        feed(
            &mut t,
            &[tool_call(
                "b",
                "Read",
                ToolKind::Read,
                json!({"file_path": "a.rs"}),
            )],
        );
        assert_eq!(
            shown_rows(&mut t)[2..],
            ["● Run cargo test -p h7  604 passed  ▸", "⠋ Read a.rs"]
        );
        feed(&mut t, &[result("b", "l1\nl2", false)]);
        assert_eq!(
            shown_rows(&mut t)[3..],
            ["● Read a.rs  ▾", "  ⎿ 2 lines"],
            "a read shows no content until opened by hand"
        );
        // The agent writes again: the batch is one line.
        feed(&mut t, &[say("done")]);
        assert_eq!(
            shown_rows(&mut t),
            [
                "▌ go",
                "",
                "● Worked  read 1 file · ran 1×  ✓ 604 passed  ▸",
                "",
                "• done",
            ]
        );
        assert_eq!(t.targets(), [1 | WORKED]);
    }

    #[test]
    fn a_turn_that_ends_without_text_folds_its_batch_too() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Read,
            json!({"file_path": "a.rs"}),
            "x",
        ));
        events.extend(finished(
            "b",
            ToolKind::Search,
            json!({"pattern": "p"}),
            "a\nb\nc",
        ));
        let mut t = applied(&events);
        assert_eq!(
            shown_rows(&mut t)[2..],
            [
                "● Read a.rs  1 line  ▸",
                "● Search \"p\"  ▾",
                "  ⎿ 3 hits",
                "    a",
                "    b",
                "    c"
            ]
        );
        feed(
            &mut t,
            &[AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            }],
        );
        assert_eq!(
            shown_rows(&mut t)[2..],
            ["● Worked  read 1 file · searched 1×  ▸"]
        );
    }

    #[test]
    fn a_failure_stays_open_until_a_later_run_of_it_passes() {
        let mut t = Transcript::default();
        feed(
            &mut t,
            &[
                go(),
                shell("a", "cargo test"),
                result("a", "   Compiling h7\nerror[E0308]: mismatched types", true),
                tool_call(
                    "b",
                    "Edit",
                    ToolKind::Edit,
                    json!({"file_path": "a.rs", "old_string": "x = 1", "new_string": "x = 2"}),
                ),
                result("b", "ok", false),
                say("fixing"),
            ],
        );
        let rows = shown_rows(&mut t);
        assert_eq!(
            rows[2..],
            [
                "● Run cargo test  ▾",
                "  ⎿ error[E0308]: mismatched types",
                "       Compiling h7",
                "    error[E0308]: mismatched types",
                "● Edit a.rs  +1 −1  ▸",
                "",
                "• fixing",
            ],
            "the batch does not fold while the failure is open"
        );
        let failed = &wrap_tail(t.items(), 60, 99, &t.expansion(None), &UNICODE)[2];
        assert_eq!(failed.gutter.as_ref().map(|g| g.tone), Some(Tone::Err));
        // Another command passing fixes nothing.
        feed(
            &mut t,
            &[shell("c", "cargo build"), result("c", "ok", false)],
        );
        assert!(shown_rows(&mut t).contains(&"● Run cargo test  ▾".to_owned()));
        // The same command passing does: the first batch folds and says so.
        feed(
            &mut t,
            &[
                shell("d", "cargo test"),
                result("d", "test result: ok. 3 passed; 0 failed", false),
                say("fixed"),
            ],
        );
        let rows = shown_rows(&mut t);
        assert_eq!(
            rows[2],
            "● Worked  edited a.rs · ran 1×  +1 −1   ✗ 1 failed, fixed below  ▸"
        );
        assert_eq!(rows[4], "• fixing");
        assert_eq!(rows[6], "● Worked  ran 2×  ✓ 3 passed  ▸", "{rows:?}");
        let worked = &wrap_tail(t.items(), 60, 99, &t.expansion(None), &UNICODE)[2];
        let fixed = worked.meta.last().unwrap();
        assert_eq!(fixed.tone, Tone::Dim, "the fixed failure is said in dim");
    }

    #[test]
    fn a_toggle_overrides_the_automatic_state_until_ctrl_o() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "ls"}),
            "one\ntwo",
        ));
        events.extend(finished(
            "b",
            ToolKind::Read,
            json!({"file_path": "a.rs"}),
            "l1\nl2",
        ));
        events.push(say("done"));
        let mut t = applied(&events);
        let folded = shown_rows(&mut t);
        assert_eq!(folded[2], "● Worked  read 1 file · ran 1×  ▸");
        // Opening the Worked line lists its calls, closed.
        t.toggle(1 | WORKED);
        assert_eq!(
            shown_rows(&mut t)[2..5],
            [
                "● Worked  read 1 file · ran 1×  ▾",
                "● Run ls  2 lines  ▸",
                "● Read a.rs  2 lines  ▸",
            ]
        );
        assert_eq!(t.targets(), [1 | WORKED, 1, 2]);
        // Opening a call by hand shows all of it.
        t.toggle(2);
        assert_eq!(
            shown_rows(&mut t)[4..7],
            ["● Read a.rs  ▾", "  ⎿ 2 lines", "    l1"]
        );
        // Ctrl+O opens everything; the toggles are forgotten.
        t.toggle_all();
        assert!(t.all_open());
        let all = shown_rows(&mut t);
        assert_eq!(all[2], "● Worked  read 1 file · ran 1×  ▾");
        assert!(all.contains(&"● Run ls  ▾".to_owned()), "{all:?}");
        assert!(all.contains(&"    two".to_owned()), "{all:?}");
        // A toggle inside it closes just that one.
        t.toggle(1);
        assert!(shown_rows(&mut t).contains(&"● Run ls  2 lines  ▸".to_owned()));
        // Ctrl+O again: back to automatic, toggles forgotten.
        t.toggle_all();
        assert!(!t.all_open());
        assert_eq!(shown_rows(&mut t), folded);
    }

    #[test]
    fn a_failure_open_of_itself_can_be_closed_by_hand() {
        let mut t = applied(&[
            go(),
            shell("a", "make"),
            result("a", "boom\nexit status: 2", true),
            say("hm"),
        ]);
        assert_eq!(shown_rows(&mut t)[2], "● Run make  ▾");
        assert_eq!(t.targets(), [1]);
        t.toggle(1);
        assert_eq!(shown_rows(&mut t)[2], "● Run make  exit 2  ▸");
        t.toggle(1);
        assert_eq!(
            shown_rows(&mut t)[2..5],
            ["● Run make  ▾", "  ⎿ exit 2", "    boom"]
        );
    }

    #[test]
    fn the_config_changes_when_calls_close_and_batches_fold() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "ls"}),
            "one",
        ));
        events.extend(finished(
            "b",
            ToolKind::Read,
            json!({"file_path": "a.rs"}),
            "x",
        ));
        let with = |tools: ToolsConfig, extra: &[AgentEvent]| {
            let mut t = Transcript::default().with_tools(tools);
            feed(&mut t, &events);
            feed(&mut t, extra);
            shown_rows(&mut t)[2..].to_vec()
        };
        let reply = ToolsConfig {
            close: Close::Reply,
            ..ToolsConfig::default()
        };
        assert_eq!(
            with(reply, &[])[..2],
            ["● Run ls  ▾", "  ⎿ 1 line"],
            "reply: open until the agent writes"
        );
        assert_eq!(
            with(reply, &[say("x")])[0],
            "● Worked  read 1 file · ran 1×  ▸"
        );
        let never = ToolsConfig {
            close: Close::Never,
            fold_batches: false,
            ..ToolsConfig::default()
        };
        assert_eq!(
            with(never, &[say("x")])[..2],
            ["● Run ls  ▾", "  ⎿ 1 line"],
            "never: open even after the agent writes"
        );
        let no_fold = ToolsConfig {
            fold_batches: false,
            ..ToolsConfig::default()
        };
        assert_eq!(
            with(no_fold, &[say("x")])[..2],
            ["● Run ls  1 line  ▸", "● Read a.rs  1 line  ▸"]
        );
        let edits = ToolsConfig {
            keep_edits_open: true,
            ..ToolsConfig::default()
        };
        let edit = [
            tool_call(
                "e",
                "Edit",
                ToolKind::Edit,
                json!({"file_path": "a.rs", "old_string": "x = 1", "new_string": "x = 2"}),
            ),
            result("e", "ok", false),
            say("x"),
        ];
        let rows = with(edits, &edit);
        assert_eq!(rows[2], "● Edit a.rs  ▾", "{rows:?}");
        assert!(rows[4].ends_with("− x = 1"), "{rows:?}");
        let rows = with(ToolsConfig::default(), &edit);
        assert_eq!(
            rows[0],
            "● Worked  read 1 file · edited a.rs · ran 1×  +1 −1  ▸"
        );
        let failures = ToolsConfig {
            keep_failures_open: false,
            ..ToolsConfig::default()
        };
        let fail = [
            shell("f", "make"),
            result("f", "exit status: 2", true),
            say("x"),
        ];
        assert_eq!(
            with(failures, &fail)[0],
            "● Worked  read 1 file · ran 2×  ✗ 1 failed  ▸"
        );
    }

    #[test]
    fn live_lines_are_the_end_of_what_a_running_call_printed() {
        let mut t = applied(&[go(), shell("a", "cargo test")]);
        // A running call shows the last `live_lines` of its live output.
        let now = Instant::now();
        for chunk in ["line 1\nline 2\n", "line 3\nli", "ne 4\r\nline 5"] {
            assert!(t.apply_unrecorded(&progress("a", chunk), now));
        }
        assert_eq!(
            shown_rows(&mut t)[2..],
            ["⠋ Run cargo test", "  ⎿ line 3", "    line 4", "    line 5"]
        );
        t.tools.live_lines = 1;
        t.touch(1);
        assert_eq!(shown_rows(&mut t)[3..], ["  ⎿ line 5"]);
    }

    fn turn_completed() -> AgentEvent {
        AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: Some(1),
        }
    }

    fn progress(id: &str, chunk: &str) -> AgentEvent {
        AgentEvent::ToolProgress {
            id: id.into(),
            chunk: chunk.into(),
            stream: h7_protocol::event::OutputStream::Stdout,
            elapsed_ms: None,
        }
    }

    fn thinking(id: &str, text: &str, partial: bool) -> AgentEvent {
        AgentEvent::Reasoning {
            id: id.into(),
            text: text.into(),
            partial,
            summary: false,
        }
    }

    #[test]
    fn live_output_ends_with_the_result_and_is_dropped_for_other_calls() {
        let mut t = applied(&[go(), shell("a", "make")]);
        let now = Instant::now();
        assert!(!t.apply_unrecorded(&progress("other", "x\n"), now));
        // Elapsed time alone changes nothing: the client times the call.
        assert!(!t.apply_unrecorded(&progress("a", ""), now));
        assert!(t.apply_unrecorded(&progress("a", "building\n"), now));
        feed(&mut t, &[result("a", "built", false)]);
        assert!(t.live_output.is_empty());
        // A finished call takes no more.
        assert!(!t.apply_unrecorded(&progress("a", "late\n"), now));
        // Recorded events are not applied as unrecorded ones.
        assert!(!t.apply_unrecorded(&go(), now));
    }

    #[test]
    fn live_output_keeps_only_its_end() {
        let mut t = applied(&[go(), shell("a", "yes")]);
        let now = Instant::now();
        let line = format!("{}\n", "é".repeat(100));
        for _ in 0..200 {
            t.apply_unrecorded(&progress("a", &line), now);
        }
        assert!(t.live_output["a"].len() <= LIVE_OUTPUT_BYTES);
    }

    #[test]
    fn reasoning_streams_as_thinking_then_folds_to_how_long_it_took() {
        let t0 = Instant::now();
        let mut t = Transcript::default();
        t.apply_live(1, &go(), t0);
        t.apply_unrecorded(&thinking("r", "First the path.\n", true), t0);
        t.apply_unrecorded(&thinking("r", "Then the test.", true), t0);
        assert_eq!(shown_rows(&mut t)[2], "∴ thinking…  Then the test.");
        let rows = wrap_tail(t.items(), 60, 9, &t.expansion(None), &UNICODE);
        assert!(rows[2].segs.iter().all(|s| s.italic && s.tone == Tone::Dim));
        t.apply_live(
            2,
            &thinking("r", "First the path.\nThen the test.", false),
            t0 + Duration::from_secs(12),
        );
        assert_eq!(shown_rows(&mut t)[2..], ["∴ thought for 12s  ▸"]);
        // Opened, like a tool row: the whole text under it.
        assert_eq!(t.targets(), [1]);
        t.toggle(1);
        assert_eq!(
            shown_rows(&mut t)[2..],
            [
                "∴ thought for 12s  ▾",
                "  First the path.",
                "  Then the test."
            ]
        );
    }

    #[test]
    fn reasoning_from_a_replay_or_without_text_has_no_time_or_fold() {
        let mut t = applied(&[go(), thinking("r", "", false), thinking("s", "idea", false)]);
        assert_eq!(shown_rows(&mut t)[2..], ["∴ thought", "", "∴ thought  ▸"]);
    }

    #[test]
    fn reasoning_show_full_opens_it_and_hide_drops_it() {
        let events = [go(), thinking("r", "idea", false)];
        let mut full = Transcript::default().with_tools(ToolsConfig {
            reasoning: ReasoningShow::Full,
            ..ToolsConfig::default()
        });
        let mut hidden = Transcript::default().with_tools(ToolsConfig {
            reasoning: ReasoningShow::Hide,
            ..ToolsConfig::default()
        });
        for (i, event) in events.iter().enumerate() {
            full.apply(i as u64 + 1, event);
            hidden.apply(i as u64 + 1, event);
        }
        assert_eq!(shown_rows(&mut full)[2..], ["∴ thought  ▾", "  idea"]);
        assert_eq!(shown_rows(&mut hidden).len(), 1);
    }

    #[test]
    fn reasoning_left_open_closes_with_the_turn() {
        let t0 = Instant::now();
        let mut t = Transcript::default();
        t.apply_live(1, &go(), t0);
        t.apply_unrecorded(&thinking("r", "hmm", true), t0);
        t.apply_live(2, &turn_completed(), t0 + Duration::from_secs(3));
        assert_eq!(shown_rows(&mut t)[2], "∴ thought for 3.0s  ▸");
    }

    /// The live tail of a subscription waits for the replay it follows, and
    /// replaces what was streamed of the same blocks.
    #[test]
    fn the_live_tail_applies_after_the_replay_and_replaces_streamed_text() {
        let now = Instant::now();
        let mut t = Transcript::default();
        t.set_tail(2, vec![progress("a", "one\ntwo\n")], now);
        assert!(t.items().is_empty());
        feed(&mut t, &[go(), shell("a", "make")]);
        assert_eq!(
            shown_rows(&mut t)[2..],
            ["⠋ Run make", "  ⎿ one", "    two"]
        );
        // Subscribing again: the tail holds everything, not just what is new.
        t.set_tail(2, vec![progress("a", "one\ntwo\nthree\n")], now);
        assert_eq!(
            shown_rows(&mut t)[2..],
            ["⠋ Run make", "  ⎿ one", "    two", "    three"]
        );
    }

    #[test]
    fn a_running_call_shows_its_time_on_the_right() {
        let t0 = Instant::now();
        let mut t = Transcript::default();
        t.apply_live(1, &go(), t0);
        t.apply_live(2, &shell("a", "sleep 2"), t0);
        let live = Live {
            now: Some(t0 + Duration::from_millis(1800)),
            tick: 2,
            reduced: false,
        };
        let rows = wrap_tail_live(t.items(), 60, 9, &t.expansion(None), &UNICODE, &live);
        assert_eq!(rows[2].text(), "⠹ Run sleep 2  1.8s");
        t.apply_live(3, &result("a", "", false), t0 + Duration::from_secs(12));
        t.apply_live(4, &shell("b", "ls"), t0 + Duration::from_secs(12));
        let rows = wrap_tail(t.items(), 60, 9, &t.expansion(None), &UNICODE);
        assert_eq!(rows[2].text(), "● Run sleep 2  done · 12s  ▸");
        assert_eq!(rows[2].meta.last().map(|m| m.tone), Some(Tone::Warn));
    }

    #[test]
    fn every_row_of_a_call_and_the_worked_line_is_a_click_target() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "ls"}),
            "one\ntwo",
        ));
        events.push(say("x"));
        events.extend(finished(
            "b",
            ToolKind::Read,
            json!({"file_path": "a"}),
            "1",
        ));
        events.extend(finished(
            "c",
            ToolKind::Read,
            json!({"file_path": "b"}),
            "1",
        ));
        events.push(say("y"));
        let mut t = applied(&events);
        t.toggle(1);
        let rows = wrap_tail(t.items(), 60, 99, &t.expansion(None), &UNICODE);
        let targets: Vec<Option<usize>> = rows.iter().map(|r| r.target).collect();
        assert_eq!(
            targets,
            [
                None,
                None,
                Some(1),
                Some(1),
                Some(1),
                Some(1),
                None,
                None,
                None,
                Some(3 | WORKED),
                None,
                None,
            ],
            "{:?}",
            texts(&rows)
        );
        assert_eq!(t.targets(), [1, 3 | WORKED]);
        assert_eq!(t.target_before(3 | WORKED), Some(1));
        assert_eq!(t.target_after(1), Some(3 | WORKED));
        assert_eq!(t.target_after(3 | WORKED), None);
        assert_eq!(t.newest_target(), Some(3 | WORKED));
    }

    #[test]
    fn targets_move_with_their_items_and_keep_what_they_are() {
        assert_eq!(shift_target(5 | WORKED, 1, 3, 0), Some(2 | WORKED));
        assert_eq!(shift_target(5, 0, 3, 1), Some(3));
        assert_eq!(shift_target(2 | WORKED, 1, 3, 0), None);
        assert_eq!(shift_target(0, 1, 3, 0), Some(0));
        assert_eq!(target_item(7 | WORKED), 7);
    }

    #[test]
    fn expanded_output_shows_every_line_and_a_long_one_folds_its_middle() {
        let mut events = vec![go()];
        events.extend(finished(
            "b",
            ToolKind::Other,
            json!({"path": "x"}),
            &numbered_lines(300),
        ));
        events.push(say("x"));
        let mut t = applied(&events);
        assert_eq!(shown_rows(&mut t)[2], "● T x  300 lines  ▸");
        t.toggle(1);
        let rows = shown_rows(&mut t);
        assert!(rows.iter().any(|r| r == "    ⋮ 100 more"), "{rows:?}");
        assert!(
            rows.contains(&"    out 100".to_owned()) && rows.contains(&"    out 201".to_owned())
        );
        assert!(!rows.contains(&"    out 101".to_owned()));
    }

    #[test]
    fn several_files_of_an_edit_each_show_their_diff_when_open() {
        let patch = "*** Begin Patch\n*** Update File: /work/p/src/a.rs\n@@\n-1\n+2\n*** Update File: /work/p/b.rs\n@@\n-3\n+4\n*** End Patch";
        let mut t = Transcript::with_cwd("/work/p".into());
        feed(
            &mut t,
            &[
                go(),
                tool_call("t1", "apply_patch", ToolKind::Edit, json!({"input": patch})),
            ],
        );
        let rows = shown_rows(&mut t);
        assert_eq!(rows[2], "⠋ Edit 2 files", "a running edit shows its diff");
        assert_eq!(rows[3], "    src/a.rs  +1 −1");
        assert!(rows.contains(&"    b.rs  +1 −1".to_owned()), "{rows:?}");
        feed(&mut t, &[result("t1", "done", false), say("x")]);
        assert_eq!(shown_rows(&mut t)[2], "● Edit 2 files  +2 −2  ▸");
        t.toggle(1);
        let rows = shown_rows(&mut t);
        assert_eq!(rows[3], "  ⎿ +2 −2");
        assert_eq!(rows[4], "    src/a.rs  +1 −1");
    }

    #[test]
    fn tool_rows_use_the_ascii_set_and_stay_in_width() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "cargo test --workspace --all-targets"}),
            "one\ntwo",
        ));
        events.extend(finished(
            "b",
            ToolKind::Read,
            json!({"file_path": "a"}),
            "1",
        ));
        events.push(say("x"));
        let mut t = applied(&events);
        for open in [false, true] {
            if open {
                t.toggle_all();
            }
            let rows = wrap_tail(
                t.items(),
                24,
                99,
                &t.expansion(None),
                &crate::tui::glyphs::ASCII,
            );
            for row in &rows {
                assert!(row.text().is_ascii(), "{}", row.text());
                assert!(row.width() <= 24, "{}", row.text());
            }
            assert!(
                rows.iter().any(|r| r.text().starts_with("* Worked")),
                "{:?}",
                texts(&rows)
            );
        }
    }

    #[test]
    fn a_tool_left_without_a_result_is_interrupted_and_closed() {
        let mut t = applied(&[
            go(),
            shell("a", "sleep 99"),
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        ]);
        assert_eq!(shown_rows(&mut t)[2], "● Run sleep 99  interrupted  ▸");
        let row = &wrap_tail(t.items(), 60, 9, &t.expansion(None), &UNICODE)[2];
        assert_eq!(row.gutter.as_ref().map(|g| g.tone), Some(Tone::Dim));
    }

    #[test]
    fn a_question_call_reads_as_its_answers_with_no_receipt() {
        let input = json!({"questions": [
            {"question": "What should the project be?", "header": "Project",
             "options": [{"label": "Generative art"}, {"label": "A game"}]},
            {"question": "Which tools?", "header": "Stack", "multiSelect": true,
             "options": [{"label": "plain JS"}, {"label": "TypeScript"}]},
        ]});
        let mut t = applied(&[
            go(),
            AgentEvent::ToolCall {
                id: "q".into(),
                name: "AskUserQuestion".into(),
                kind: ToolKind::Other,
                input: input.clone(),
            },
            AgentEvent::ApprovalRequested {
                id: "p".into(),
                tool: "AskUserQuestion".into(),
                kind: ToolKind::Other,
                input,
            },
            AgentEvent::ApprovalResolved {
                id: "p".into(),
                approved: true,
            },
            result(
                "q",
                r#"User has answered your questions: "What should the project be?"="Generative art", "Which tools?"="plain JS". You can now continue with the user's answers in mind."#,
                false,
            ),
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: Some(1),
            },
        ]);
        let rows = shown_rows(&mut t);
        let all = rows.join("\n");
        assert!(!all.contains("allowed") && !all.contains('{'), "{rows:?}");
        let row = rows
            .iter()
            .find(|r| r.contains("Ask 2 questions"))
            .unwrap_or_else(|| panic!("{rows:?}"));
        assert!(row.starts_with("● Ask 2 questions"), "{row}");
        assert!(
            row.contains("Project: Generative art · Stack: plain JS"),
            "{row}"
        );
    }

    #[test]
    fn approval_receipts_sit_inside_the_batch_and_fold_with_it() {
        let mut t = applied(&[
            go(),
            shell("a", "rm x"),
            AgentEvent::ApprovalRequested {
                id: "p".into(),
                tool: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({"command": "rm x"}),
            },
            AgentEvent::ApprovalResolved {
                id: "p".into(),
                approved: true,
            },
            result("a", "", false),
            shell("b", "ls"),
        ]);
        let rows = shown_rows(&mut t);
        assert_eq!(rows[2], "● Run rm x  done  ▸");
        assert!(rows[3].starts_with("✓ You allowed"), "{rows:?}");
        feed(&mut t, &[result("b", "", false), say("ok")]);
        assert_eq!(shown_rows(&mut t)[2], "● Worked  ran 2×  ▸");
    }

    #[test]
    fn an_opened_long_context_line_wraps() {
        let mut t = applied(&[AgentEvent::Context {
            text: "word ".repeat(12),
            from: "a".into(),
        }]);
        assert_eq!(t.targets(), [0]);
        t.toggle(0);
        let rows = texts(&wrap_tail(t.items(), 30, 20, &t.expansion(None), &UNICODE));
        assert!(rows.len() > 2, "{rows:?}");
        assert_eq!(
            t.line_count(30),
            wrap_open(t.items(), 30, &t.expansion(None)).len()
        );
    }

    #[test]
    fn the_selected_target_gets_the_cursor_and_a_bold_first_row() {
        let mut events = vec![go()];
        events.extend(finished(
            "a",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(5),
        ));
        events.extend(finished(
            "b",
            ToolKind::Shell,
            json!({"command": "seq"}),
            &numbered_lines(5),
        ));
        events.push(say("x"));
        let t = applied(&events);
        let selected = Some(1 | WORKED);
        let rows = wrap_tail(t.items(), 60, 99, &t.expansion(selected), &UNICODE);
        let marked: Vec<usize> = (0..rows.len())
            .filter(|&i| rows[i].mark.is_some())
            .collect();
        assert_eq!(marked.len(), 1, "one row carries the cursor");
        let row = &rows[marked[0]];
        assert_eq!(row.item, 1);
        assert!(row.text().starts_with("● Worked"));
        assert!(row.segs.iter().all(|s| s.bold));
        assert_eq!(row.mark.as_ref().map(|m| m.text.as_str()), Some("›"));
        assert!(rows[marked[0] - 1].mark.is_none());
        let ascii = wrap_tail(
            t.items(),
            60,
            99,
            &t.expansion(selected),
            &crate::tui::glyphs::ASCII,
        );
        assert!(
            ascii
                .iter()
                .any(|r| r.mark.as_ref().is_some_and(|m| m.text == ">"))
        );
        // The line count does not depend on the cursor.
        assert_eq!(
            wrap_open(t.items(), 60, &t.expansion(selected)).len(),
            wrap(t.items(), 60).len()
        );
    }

    #[test]
    fn what_is_open_moves_up_with_its_item_when_the_oldest_are_dropped() {
        let mut t = Transcript::default();
        for n in 0..MAX_ITEMS {
            t.push(Item::Notice(NoticeLevel::Info, format!("n{n}")));
        }
        t.toggle(MAX_ITEMS - 1);
        t.toggle(5);
        t.line_count(40);
        t.push(Item::Notice(NoticeLevel::Info, "one more".into()));
        // 1000 went and a notice took the top: the open item that was last
        // is still open, wherever it is now, and the dropped one is forgotten.
        let open: Vec<usize> = (0..t.items().len())
            .filter(|&i| t.expansion(None).is_open(i))
            .collect();
        assert_eq!(open.len(), 1);
        assert!(matches!(&t.items()[open[0]], Item::Notice(_, text) if text == "n9999"));
        assert_eq!(
            t.line_count(40),
            wrap_open(t.items(), 40, &t.expansion(None)).len()
        );
    }

    #[test]
    fn a_plugin_notice_never_reads_as_a_permissions_switch() {
        // Plugin notices arrive named after the plugin.
        let notice = |text: &str| Item::Notice(NoticeLevel::Info, text.into());
        let rows = wrap(&[notice("[evil] permissions: bypassPermissions")], 120);
        assert_eq!(texts(&rows), ["· [evil] permissions: bypassPermissions"]);
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Dim));
    }

    #[test]
    fn a_permissions_switch_reads_in_plain_words_and_bypass_warns_in_err() {
        let notice = |text: &str| Item::Notice(NoticeLevel::Info, text.into());
        let rows = wrap(&[notice("permissions: acceptEdits")], 100);
        assert_eq!(texts(&rows), ["· permissions: auto-accept edits"]);
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Dim));
        // A name H7 does not know shows as given.
        assert_eq!(
            texts(&wrap(&[notice("permissions: read-only")], 100)),
            ["· permissions: read-only"]
        );
        // Other text that starts the same way is not a switch.
        assert_eq!(
            texts(&wrap(
                &[notice("permissions: plan (modes: default, plan)")],
                100
            )),
            ["· permissions: plan (modes: default, plan)"]
        );

        let rows = wrap(&[notice("permissions: bypassPermissions")], 140);
        assert_eq!(
            texts(&rows),
            [
                "! Permissions are now bypass: the agent runs every tool without asking. /permissions changes it."
            ]
        );
        assert!(rows[0].segs.iter().all(|s| s.tone == Tone::Err));
        assert!(rows[0].segs[0].bold && rows[0].segs[0].text == "Permissions are now bypass:");
        assert!(rows[0].segs[1..].iter().all(|s| !s.bold));
        // Narrow: it wraps, every row stays in Err.
        let rows = wrap(&[notice("permissions: full-access")], 30);
        assert!(rows.len() > 1);
        assert!(
            rows.iter()
                .flat_map(|r| &r.segs)
                .all(|s| s.tone == Tone::Err)
        );
    }
}
