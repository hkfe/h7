//! Row decorations and custom rows: the plugin views in a thread's
//! transcript (design §6.1).
//!
//! A window on a thread has that thread's rows ([`ChatRow`], read from its
//! log by [`chat_rows`]); the hub sends them when the window goes on a
//! thread and when the log changes ([`Surfaces::thread`]). Each decoration
//! is rendered on each row it matches, per window, as the view
//! `<plugin>/<id>#w<window>#d:<row>`. Each custom row of the thread is
//! mounted in the windows on it, as `<plugin>/<id>#w<window>#r`.
//!
//! The rules:
//! - One `replace` per row. The winner is ranked by tier, then by the
//!   user's order (`config.toml [ui] decorations`, plugin names or
//!   `<plugin>/<id>`), then by name. The others draw `below` the row, and
//!   the conflict is kept for `/plugins` ([`Surfaces::conflicts`]).
//! - A row with a pending approval takes no `replace`: the base row shows
//!   (§9.5). It may still take `below`, `label` and `gutter`.
//! - Only going on a thread or off it ([`Surfaces::thread`]) changes the
//!   thread a window shows. Rows heard as the log changes
//!   ([`Surfaces::rows`]) are shown only in a window still on their
//!   thread: they may come after the window moved.
//! - Decorations on custom rows are refused until the TUI draws them:
//!   Enter on a custom row calls its own `OnActivate`. Folded batches
//!   are the TUI's alone, so there are no batch rows to decorate either.
//!
//! Row ids: a tool row is its call id and a thinking row its id. User,
//! assistant and notice rows have no id on the wire, so they are
//! `user:<n>`, `assistant:<n>` and `notice:<n>`, counted from 1 in the log
//! (an `ended` is a notice, as the TUI shows it). An answer still
//! streaming has no row yet.
//!
//! Stand-ins: the tool kind comes from the tool name until the canonical
//! ToolView (M0.6); nothing in a release registers a decoration until the
//! v2 runtime (M3.1), so a test build reads test decorations from the file
//! `H7_TEST_DECORATIONS` names ([`test_decorations`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use h7_protocol::Event;
use h7_protocol::view::{Node, Surface};
use serde::Deserialize;

use super::{Inner, Render, Surfaces, What, Window, draws, name_ok, put, unmount};
use crate::log;

/// The kinds of rows a decoration can be on.
pub const ROW_KINDS: [&str; 6] = ["user", "assistant", "thinking", "tool", "notice", "custom"];

/// Where a decoration draws on its row.
pub const PLACES: [&str; 4] = ["replace", "below", "label", "gutter"];

/// The kinds of tools (`ToolKind`).
pub const TOOL_KINDS: [&str; 9] = [
    "run", "look", "edit", "create", "web", "agent", "plan", "mcp", "other",
];

/// A log entry a row reads its content from (the call, its result, the
/// thinking). Equal only to itself, so a row whose entry is new is a
/// changed row.
#[derive(Debug, Clone)]
pub struct LogEntry(pub Arc<Event>);

impl PartialEq for LogEntry {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LogEntry {}

/// A transcript row as a decoration sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRow {
    /// Its entry id (see the module's docs). Only unique in its thread.
    pub id: String,
    /// The thread it is in (the API's `Session`).
    pub session_id: String,
    /// One of [`ROW_KINDS`].
    pub kind: &'static str,
    /// For a tool row: the backend's tool name.
    pub tool: Option<String>,
    /// For a tool row: one of [`TOOL_KINDS`].
    pub tool_kind: Option<&'static str>,
    /// For a tool row: an approval or question about it is open.
    pub pending: bool,
    /// False while a tool row's call runs (the API's `Live`; `Result`
    /// came once it is true). Other rows are done once they are rows.
    pub done: bool,
    /// A tool row's call, or a thinking row's block: for the `Tool` and
    /// `Thinking` a plugin with `sessions.read` sees.
    pub entry: Option<LogEntry>,
    /// A tool row's result, once it came (the API's `Result`).
    pub result: Option<LogEntry>,
}

/// The thread a window shows: its id, the log's seq the rows were read
/// at, and the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub session_id: String,
    pub seq: u64,
    pub rows: Vec<ChatRow>,
}

/// What a decoration draws on a row in a window: `None` leaves the row
/// undecorated. It runs under the manager's lock: it must not call the
/// manager.
pub type RowRender = Arc<dyn Fn(u64, &ChatRow) -> Option<Node> + Send + Sync>;

/// `OnActivate`: Enter in transcript mode on the row, or a click on it,
/// in a window. It runs outside the manager's lock.
pub type Activate = Arc<dyn Fn(u64, &ChatRow) + Send + Sync>;

/// A custom row's `OnActivate`, in a window. It runs outside the
/// manager's lock.
pub type RowActivate = Arc<dyn Fn(u64) + Send + Sync>;

/// An `OnActivate` to call outside the manager's lock, in a window: the
/// views it changes are rendered again after it.
pub(super) type Call = Box<dyn FnOnce(&Surfaces, u64)>;

/// A decoration as a plugin registers it (`UI:Decorate`).
#[derive(Clone)]
pub struct Decoration {
    pub plugin: String,
    pub id: String,
    /// The kinds of rows it is on: some of [`ROW_KINDS`].
    pub rows: Vec<String>,
    /// For tool rows: only these kinds ([`TOOL_KINDS`]); `None`: all.
    pub tool_kinds: Option<Vec<String>>,
    /// One of [`PLACES`].
    pub place: String,
    /// The plugin's tier: 0 Official, 1 Verified, 2 Community, 3
    /// Unverified. A lower tier wins a `replace`.
    pub tier: u8,
    pub render: RowRender,
    pub activate: Option<Activate>,
}

impl std::fmt::Debug for Decoration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoration")
            .field("plugin", &self.plugin)
            .field("id", &self.id)
            .field("rows", &self.rows)
            .field("tool_kinds", &self.tool_kinds)
            .field("place", &self.place)
            .field("tier", &self.tier)
            .finish_non_exhaustive()
    }
}

/// Why a decoration of `plugin` with these fields cannot be registered: a
/// name that cannot name a view, a place, row kind or tool kind not
/// known, or no row kind. `UI:Decorate` asks before it keeps anything.
pub fn check_decoration(
    plugin: &str,
    id: &str,
    rows: &[String],
    tool_kinds: Option<&[String]>,
    place: &str,
) -> Result<(), String> {
    if !name_ok(plugin) {
        return Err(format!("plugin name {plugin:?} cannot name a view"));
    }
    if !name_ok(id) {
        return Err(format!("decoration id {id:?} cannot name a view"));
    }
    if !PLACES.contains(&place) {
        return Err(format!(
            "place {place:?} is not one of {}",
            PLACES.join(", ")
        ));
    }
    if rows.is_empty() {
        return Err("it is on no kind of row".into());
    }
    if rows.iter().any(|k| k == "custom") {
        return Err("decorations on custom rows are not drawn yet".into());
    }
    if rows.iter().any(|k| k == "batch") {
        return Err("folded batches are the client's: decorate their tool rows".into());
    }
    if let Some(kind) = rows.iter().find(|k| !ROW_KINDS.contains(&k.as_str())) {
        return Err(format!(
            "row kind {kind:?} is not one of {}",
            ROW_KINDS.join(", ")
        ));
    }
    if let Some(kind) =
        (tool_kinds.into_iter().flatten()).find(|k| !TOOL_KINDS.contains(&k.as_str()))
    {
        return Err(format!(
            "tool kind {kind:?} is not one of {}",
            TOOL_KINDS.join(", ")
        ));
    }
    Ok(())
}

impl Decoration {
    /// Why it cannot be registered: see [`check_decoration`].
    pub fn check(&self) -> Result<(), String> {
        check_decoration(
            &self.plugin,
            &self.id,
            &self.rows,
            self.tool_kinds.as_deref(),
            &self.place,
        )
    }

    fn key(&self) -> (String, String) {
        (self.plugin.clone(), self.id.clone())
    }

    fn name(&self) -> String {
        format!("{}/{}", self.plugin, self.id)
    }

    fn matches(&self, row: &ChatRow) -> bool {
        self.rows.iter().any(|k| k == row.kind)
            && match (&self.tool_kinds, row.tool_kind) {
                (Some(kinds), Some(kind)) => kinds.iter().any(|k| k == kind),
                _ => true,
            }
    }

    /// Lowest wins a `replace`: the tier, then the place in the user's
    /// `order` (its name, then its plugin), then the name.
    fn rank(&self, order: &[String]) -> (u8, usize, String) {
        let name = self.name();
        let at = (order.iter().position(|o| *o == name))
            .or_else(|| order.iter().position(|o| *o == self.plugin))
            .unwrap_or(usize::MAX);
        (self.tier, at, name)
    }
}

/// A plugin's own row in a thread's transcript (`UI:InsertRow`), after
/// entry `after` (at the end without one). Not saved with the chat.
#[derive(Clone)]
pub struct CustomRow {
    pub plugin: String,
    pub id: String,
    pub session_id: String,
    pub after: Option<String>,
    pub render: Render,
    pub activate: Option<RowActivate>,
}

impl std::fmt::Debug for CustomRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomRow")
            .field("plugin", &self.plugin)
            .field("id", &self.id)
            .field("session_id", &self.session_id)
            .field("after", &self.after)
            .finish_non_exhaustive()
    }
}

impl CustomRow {
    fn key(&self) -> (String, String) {
        (self.plugin.clone(), self.id.clone())
    }
}

/// A tool's kind, from its name: a stand-in for the canonical ToolView
/// (M0.6).
pub fn tool_kind(name: &str) -> &'static str {
    match name {
        "Bash" | "PowerShell" | "BashOutput" | "KillShell" => "run",
        "Read" | "Grep" | "Glob" | "LS" => "look",
        "Edit" | "MultiEdit" | "NotebookEdit" => "edit",
        "Write" => "create",
        "WebFetch" | "WebSearch" => "web",
        "Task" | "Agent" => "agent",
        "TodoWrite" | "ExitPlanMode" => "plan",
        _ if name.starts_with("mcp__") => "mcp",
        _ => "other",
    }
}

/// Whether `event` can change a thread's rows: what streams (deltas,
/// output, usage, statuses) cannot. A turn's end settles an answer cut
/// short into a row; a tool's result, or the end of its turn or thread,
/// makes its row done.
pub fn changes_rows(event: &Event) -> bool {
    matches!(
        event,
        Event::User { .. }
            | Event::Text { .. }
            | Event::Thinking { .. }
            | Event::ToolCall { .. }
            | Event::ToolResult { .. }
            | Event::Notice { .. }
            | Event::Ended { .. }
            | Event::ApprovalNeeded { .. }
            | Event::Question { .. }
            | Event::ApprovalCancelled { .. }
            | Event::ApprovalResolved { .. }
            | Event::TurnEnded { .. }
    )
}

/// The rows of a thread's log, in order. The log keeps only the asks
/// still open, so a tool row an ask in it names is pending. An ask the
/// CLI did not tie to a call makes the newest running call of its tool
/// pending, as the TUI's approval card does. The end of the thread drops
/// every ask before it, as core does: no cancel is logged for them. The
/// end of a turn or the thread ends the calls it cut off, as the TUI does.
pub fn chat_rows(session_id: &str, log: &[Arc<Event>]) -> Vec<ChatRow> {
    let mut pending: BTreeSet<&str> = BTreeSet::new();
    let mut by_name: Vec<&str> = Vec::new();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut results: BTreeMap<&str, &Arc<Event>> = BTreeMap::new();
    // Calls with no result yet: a stop or an exit ends them too.
    let mut open: Vec<&str> = Vec::new();
    for event in log {
        match &**event {
            Event::ToolCall { id, .. } => open.push(id),
            Event::ApprovalNeeded {
                tool_use_id: Some(id),
                ..
            }
            | Event::Question {
                tool_use_id: Some(id),
                ..
            } => {
                pending.insert(id);
            }
            Event::ApprovalNeeded { tool, .. } => by_name.push(tool),
            Event::Question { .. } => by_name.push(h7_backend::QUESTION_TOOL),
            Event::ToolResult { id, .. } => {
                done.insert(id);
                results.insert(id, event);
            }
            Event::TurnEnded { .. } => done.extend(open.drain(..)),
            Event::Ended { .. } => {
                done.extend(open.drain(..));
                pending.clear();
                by_name.clear();
            }
            _ => {}
        }
    }
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let (mut users, mut answers, mut notices) = (0u64, 0u64, 0u64);
    let plain = |kind: &'static str, n: u64| ChatRow {
        id: format!("{kind}:{n}"),
        session_id: session_id.to_string(),
        kind,
        tool: None,
        tool_kind: None,
        pending: false,
        done: true,
        entry: None,
        result: None,
    };
    for event in log {
        let row = match &**event {
            Event::User { .. } => {
                users += 1;
                plain("user", users)
            }
            Event::Text { .. } => {
                answers += 1;
                plain("assistant", answers)
            }
            Event::Notice { .. } | Event::Ended { .. } => {
                notices += 1;
                plain("notice", notices)
            }
            Event::Thinking { id, .. } => ChatRow {
                id: id.clone(),
                session_id: session_id.to_string(),
                kind: "thinking",
                tool: None,
                tool_kind: None,
                pending: false,
                done: true,
                entry: Some(LogEntry(Arc::clone(event))),
                result: None,
            },
            Event::ToolCall { id, name, .. } => ChatRow {
                id: id.clone(),
                session_id: session_id.to_string(),
                kind: "tool",
                tool: Some(name.clone()),
                tool_kind: Some(tool_kind(name)),
                pending: pending.contains(id.as_str()),
                done: done.contains(id.as_str()),
                entry: Some(LogEntry(Arc::clone(event))),
                result: (results.get(id.as_str())).map(|e| LogEntry(Arc::clone(e))),
            },
            _ => continue,
        };
        // A call revised in place is one row.
        if seen.insert(row.id.clone()) {
            rows.push(row);
        }
    }
    for name in by_name {
        let newest = (rows.iter_mut().rev())
            .find(|r| r.tool.as_deref() == Some(name) && !r.done && !r.pending);
        if let Some(row) = newest {
            row.pending = true;
        }
    }
    rows
}

impl Surfaces {
    /// Registers `decoration`, or replaces the one of the same plugin and
    /// id, and shows it on the rows of every window. Refused when
    /// [`Decoration::check`] fails.
    pub fn decorate(&self, decoration: Decoration) -> Result<(), String> {
        decoration.check()?;
        let mut inner = self.inner();
        let key = decoration.key();
        if inner.decorations.insert(key.clone(), decoration).is_some() {
            for window in inner.windows.values_mut() {
                unmount(window, &key, |what| matches!(what, What::Decoration(_)));
            }
        }
        show_all_rows(&mut inner);
        // An older window draws no transcript view: plugin UI is there now.
        inner.tell_older(|_| true);
        Ok(())
    }

    /// Renders decoration `id` of `plugin` again on every row it matches,
    /// in every window, after its state changed: a patch, no unmount.
    pub fn refresh_decoration(&self, plugin: &str, id: &str) {
        let mut inner = self.inner();
        if inner
            .decorations
            .contains_key(&(plugin.to_string(), id.to_string()))
        {
            show_all_rows(&mut inner);
        }
    }

    /// Removes decoration `id` of `plugin`: unmounted everywhere, and a
    /// `replace` it won goes to the next in line.
    pub fn remove_decoration(&self, plugin: &str, id: &str) {
        let mut inner = self.inner();
        let key = (plugin.to_string(), id.to_string());
        if inner.decorations.remove(&key).is_none() {
            return;
        }
        for window in inner.windows.values_mut() {
            unmount(window, &key, |what| matches!(what, What::Decoration(_)));
        }
        show_all_rows(&mut inner);
    }

    /// Adds custom row `row` to its thread, or replaces the one of the
    /// same plugin, id and thread: mounted in every window on the thread
    /// (`UI:InsertRow`).
    pub fn insert_row(&self, row: CustomRow) -> Result<(), String> {
        if !name_ok(&row.plugin) {
            return Err(format!("plugin name {:?} cannot name a view", row.plugin));
        }
        if !name_ok(&row.id) {
            return Err(format!("row id {:?} cannot name a view", row.id));
        }
        let mut inner = self.inner();
        for window in inner.windows.values_mut() {
            show_custom(window, &row);
        }
        let key = (row.plugin.clone(), row.id.clone(), row.session_id.clone());
        inner.custom_rows.insert(key, row);
        inner.tell_older(|_| true);
        Ok(())
    }

    /// Removes custom row `id` of `plugin` from thread `session_id` (its
    /// handle's `Remove`).
    pub fn remove_row(&self, plugin: &str, id: &str, session_id: &str) {
        let mut inner = self.inner();
        let key = (plugin.to_string(), id.to_string(), session_id.to_string());
        if inner.custom_rows.remove(&key).is_none() {
            return;
        }
        let of = (key.0, key.1);
        for window in inner.windows.values_mut() {
            if window
                .thread
                .as_ref()
                .is_some_and(|t| t.session_id == session_id)
            {
                unmount(window, &of, |what| *what == What::Row);
            }
        }
    }

    /// Window `conn_id` went on `thread` (`None`: off any). Its rows'
    /// decorations and the thread's custom rows are mounted, patched or
    /// unmounted to match. Rows read at an older seq of the same thread
    /// than the window has are dropped: they came late.
    pub fn thread(&self, conn_id: u64, thread: Option<Thread>) {
        let mut inner = self.inner();
        // Newer rows of the thread heard before this call.
        let heard = inner.heard.remove(&conn_id);
        let thread = thread.map(|t| match heard {
            Some(h) if h.session_id == t.session_id && h.seq > t.seq => h,
            _ => t,
        });
        if inner.windows.contains_key(&conn_id) {
            set_thread(&mut inner, conn_id, thread);
        } else if let Some(thread) = thread {
            // Its greeting has not attached it yet: shown then.
            inner.early.insert(conn_id, thread);
        } else {
            inner.early.remove(&conn_id);
        }
    }

    /// Window `conn_id` left thread `session_id`: it goes off any thread,
    /// unless it is on another one by now. An attach that came first is
    /// kept: a late leave never takes the new thread's views away.
    pub fn leave(&self, conn_id: u64, session_id: &str) {
        let inner = self.inner();
        let on = match inner.windows.get(&conn_id) {
            Some(window) => window.thread.as_ref(),
            None => inner.early.get(&conn_id),
        };
        if on.is_some_and(|t| t.session_id != session_id) {
            return;
        }
        drop(inner);
        self.thread(conn_id, None);
    }

    /// The log of `thread` changed: window `conn_id` gets its rows if it
    /// is still on it. Rows of a thread it left, or is not on yet, never
    /// change what it shows: they are kept for a [`Surfaces::thread`] of
    /// that thread that comes after them.
    pub fn rows(&self, conn_id: u64, thread: Thread) {
        let mut inner = self.inner();
        let session = thread.session_id.as_str();
        let on = match inner.windows.get(&conn_id) {
            Some(window) => window.thread.as_ref(),
            None => inner.early.get(&conn_id),
        }
        .is_some_and(|t| t.session_id == session);
        if !on {
            let newer = (inner.heard.get(&conn_id))
                .is_none_or(|h| h.session_id != session || h.seq < thread.seq);
            if newer {
                inner.heard.insert(conn_id, thread);
            }
        } else if inner.windows.contains_key(&conn_id) {
            set_thread(&mut inner, conn_id, Some(thread));
        } else if inner
            .early
            .get(&conn_id)
            .is_some_and(|t| t.seq < thread.seq)
        {
            inner.early.insert(conn_id, thread);
        }
    }

    /// The user's order of decorations (`[ui] decorations`): a `replace`
    /// conflict is decided again with it.
    pub fn set_order(&self, order: Vec<String>) {
        let mut inner = self.inner();
        if inner.order != order {
            inner.order = order;
            show_all_rows(&mut inner);
        }
    }

    /// Renders the decorations of `row` again in every window on its
    /// thread that has it, after decoration `of` was activated there. Row
    /// ids repeat across threads (`user:1`), so the thread must match too.
    pub(super) fn refresh_row_decorations(&self, of: &(String, String), row: &ChatRow) {
        let mut inner = self.inner();
        if !inner.decorations.contains_key(of) {
            return;
        }
        let Inner {
            windows,
            decorations,
            order,
            conflicts,
            ..
        } = &mut *inner;
        for window in windows.values_mut() {
            let found = (window.thread.as_ref())
                .filter(|t| t.session_id == row.session_id)
                .and_then(|t| t.rows.iter().find(|r| r.id == row.id))
                .cloned();
            if let Some(found) = found {
                show_row(window, &found, decorations, order, conflicts);
            }
        }
    }

    /// Renders custom row `of` of thread `session_id` again in every
    /// window on the thread: after it was activated, or its plugin drew it
    /// anew.
    pub fn refresh_row(&self, of: &(String, String), session_id: &str) {
        let mut inner = self.inner();
        let key = (of.0.clone(), of.1.clone(), session_id.to_string());
        let Some(row) = inner.custom_rows.get(&key).cloned() else {
            return;
        };
        for window in inner.windows.values_mut() {
            show_custom(window, &row);
        }
    }

    /// The `replace` conflicts in the windows now, as (winner, loser), each
    /// `<plugin>/<id>`: for `/plugins` (M6).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn conflicts(&self) -> Vec<(String, String)> {
        self.inner().conflicts.iter().cloned().collect()
    }
}

/// The `OnActivate` of decoration `of` and row `row` of `window`, if it
/// has one and the window still shows the row.
pub(super) fn activation(
    inner: &Inner,
    window: &Window,
    of: &(String, String),
    row: &str,
) -> Option<Call> {
    let activate = inner.decorations.get(of)?.activate.clone()?;
    let thread = window.thread.as_ref()?;
    let row = thread.rows.iter().find(|r| r.id == row)?.clone();
    let of = of.clone();
    Some(Box::new(move |surfaces, conn_id| {
        activate(conn_id, &row);
        surfaces.refresh_row_decorations(&of, &row);
    }))
}

/// The `OnActivate` of custom row `of` on `window`'s thread, if it has
/// one.
pub(super) fn row_activation(
    inner: &Inner,
    window: &Window,
    of: &(String, String),
) -> Option<Call> {
    let session_id = window.thread.as_ref()?.session_id.clone();
    let key = (of.0.clone(), of.1.clone(), session_id.clone());
    let activate = inner.custom_rows.get(&key)?.activate.clone()?;
    let of = of.clone();
    Some(Box::new(move |surfaces, conn_id| {
        activate(conn_id);
        surfaces.refresh_row(&of, &session_id);
    }))
}

/// Shows window `conn_id` on `thread` (see [`Surfaces::thread`]).
pub(super) fn set_thread(inner: &mut Inner, conn_id: u64, thread: Option<Thread>) {
    let Inner {
        windows,
        decorations,
        custom_rows,
        order,
        conflicts,
        ..
    } = inner;
    let Some(window) = windows.get_mut(&conn_id) else {
        return;
    };
    let Some(thread) = thread else {
        clear_rows(window);
        window.thread = None;
        return;
    };
    let same = window
        .thread
        .as_ref()
        .filter(|t| t.session_id == thread.session_id);
    let Some(before) = same.cloned() else {
        // Another thread: all its rows anew.
        clear_rows(window);
        for row in &thread.rows {
            show_row_on(
                window,
                &thread.session_id,
                row,
                decorations,
                order,
                conflicts,
            );
        }
        window.thread = Some(thread);
        for row in custom_rows.values() {
            show_custom(window, row);
        }
        return;
    };
    if thread.seq < before.seq {
        return;
    }
    let was: BTreeMap<&str, &ChatRow> = before.rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let now: BTreeSet<&str> = thread.rows.iter().map(|r| r.id.as_str()).collect();
    let gone: Vec<String> = (window.views.iter())
        .filter(|(_, shown)| matches!(&shown.what, What::Decoration(row) if !now.contains(row.as_str())))
        .map(|(view, _)| view.clone())
        .collect();
    for view in gone {
        super::drop_view(window, view);
    }
    for row in &thread.rows {
        if was.get(row.id.as_str()) != Some(&row) {
            show_row_on(
                window,
                &thread.session_id,
                row,
                decorations,
                order,
                conflicts,
            );
        }
    }
    window.thread = Some(thread);
}

/// Every row of every window's thread shown again: after a decoration
/// came or went, or the order changed. The conflicts are found anew.
pub(super) fn show_all_rows(inner: &mut Inner) {
    let Inner {
        windows,
        decorations,
        order,
        conflicts,
        ..
    } = inner;
    conflicts.clear();
    for window in windows.values_mut() {
        let Some(thread) = window.thread.clone() else {
            continue;
        };
        for row in &thread.rows {
            show_row_on(
                window,
                &thread.session_id,
                row,
                decorations,
                order,
                conflicts,
            );
        }
    }
}

fn show_row(
    window: &mut Window,
    row: &ChatRow,
    decorations: &BTreeMap<(String, String), Decoration>,
    order: &[String],
    conflicts: &mut BTreeSet<(String, String)>,
) {
    let Some(session_id) = window.thread.as_ref().map(|t| t.session_id.clone()) else {
        return;
    };
    show_row_on(window, &session_id, row, decorations, order, conflicts);
}

/// Shows every decoration on `row` of thread `session_id` in `window` as
/// it renders now, one `replace` at most.
fn show_row_on(
    window: &mut Window,
    session_id: &str,
    row: &ChatRow,
    decorations: &BTreeMap<(String, String), Decoration>,
    order: &[String],
    conflicts: &mut BTreeSet<(String, String)>,
) {
    if !draws(&window.conn, "decoration") {
        return;
    }
    let id = window.conn.id;
    let drawn: Vec<(&Decoration, Option<Node>)> = (decorations.values())
        .filter(|d| d.matches(row))
        .map(|d| (d, (d.render)(id, row)))
        .collect();
    // The approval card is core's: a pending row is never replaced.
    let winner = (!row.pending)
        .then(|| {
            (drawn.iter())
                .filter(|(d, tree)| d.place == "replace" && tree.is_some())
                .min_by_key(|(d, _)| d.rank(order))
                .map(|(d, _)| d.name())
        })
        .flatten();
    for (d, tree) in drawn {
        let (place, tree) = match d.place.as_str() {
            "replace" if row.pending => ("replace", None),
            "replace" if winner.as_deref() == Some(d.name().as_str()) => ("replace", tree),
            "replace" => {
                if let (Some(winner), Some(_)) = (&winner, &tree) {
                    conflicts.insert((winner.clone(), d.name()));
                }
                ("below", tree)
            }
            place => (place, tree),
        };
        let view = format!("{}/{}#w{id}#d:{}", d.plugin, d.id, row.id);
        let surface = Surface::Decoration {
            session_id: session_id.to_string(),
            row: row.id.clone(),
            place: place.to_string(),
        };
        put(
            window,
            view,
            d.key(),
            What::Decoration(row.id.clone()),
            surface,
            tree,
        );
    }
}

/// Mounts (or patches, or unmounts) custom row `row` in `window`, if the
/// window shows its thread and draws rows.
fn show_custom(window: &mut Window, row: &CustomRow) {
    let on = window
        .thread
        .as_ref()
        .is_some_and(|t| t.session_id == row.session_id);
    if !on || !draws(&window.conn, "row") {
        return;
    }
    let id = window.conn.id;
    let view = format!("{}/{}#w{id}#r", row.plugin, row.id);
    let surface = Surface::Row {
        session_id: row.session_id.clone(),
        after: row.after.clone(),
    };
    let tree = (row.render)(id);
    put(window, view, row.key(), What::Row, surface, tree);
}

/// Unmounts every decoration and custom row of `window`.
fn clear_rows(window: &mut Window) {
    let gone: Vec<String> = (window.views.iter())
        .filter(|(_, shown)| shown.what != What::Segment)
        .map(|(view, _)| view.clone())
        .collect();
    for view in gone {
        super::drop_view(window, view);
    }
}

/// A decoration in the test file ([`test_decorations`]).
#[derive(Deserialize)]
struct TestDecoration {
    plugin: String,
    id: String,
    rows: Vec<String>,
    #[serde(default)]
    tool_kinds: Option<Vec<String>>,
    place: String,
    #[serde(default)]
    tier: u8,
    tree: Node,
    /// What it draws on a row once activated there; without it, it takes
    /// no activation.
    #[serde(default)]
    activated: Option<Node>,
}

/// The test plugin's decorations: a test build (testkit, or any debug
/// build, as the tests run) reads them from the JSON file
/// `H7_TEST_DECORATIONS` names, a list of `{plugin, id, rows, tool_kinds?,
/// place, tier?, tree, activated?}`. Each draws `tree` on every row it
/// matches, and `activated` on a row once activated there. A stand-in for
/// `UI:Decorate` until the v2 runtime registers decorations.
pub fn test_decorations() -> Vec<Decoration> {
    if !(h7_core::testkit::ON || cfg!(debug_assertions)) {
        return Vec::new();
    }
    match std::env::var_os("H7_TEST_DECORATIONS") {
        Some(path) => read_test_decorations(Path::new(&path)),
        None => Vec::new(),
    }
}

fn read_test_decorations(path: &Path) -> Vec<Decoration> {
    let read = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            serde_json::from_str::<Vec<TestDecoration>>(&text).map_err(|e| e.to_string())
        });
    match read {
        Ok(list) => list.into_iter().map(test_decoration).collect(),
        Err(why) => {
            log::write(format!("H7_TEST_DECORATIONS {}: {why}", path.display()));
            Vec::new()
        }
    }
}

fn test_decoration(t: TestDecoration) -> Decoration {
    let on: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let activate: Option<Activate> = t.activated.is_some().then(|| {
        let on = Arc::clone(&on);
        Arc::new(move |_: u64, row: &ChatRow| {
            (on.lock().unwrap_or_else(PoisonError::into_inner)).insert(row.id.clone());
        }) as Activate
    });
    let (tree, activated) = (t.tree, t.activated);
    let render: RowRender = Arc::new(move |_, row| {
        let done = (on.lock().unwrap_or_else(PoisonError::into_inner)).contains(&row.id);
        match (&activated, done) {
            (Some(activated), true) => Some(activated.clone()),
            _ => Some(tree.clone()),
        }
    });
    Decoration {
        plugin: t.plugin,
        id: t.id,
        rows: t.rows,
        tool_kinds: t.tool_kinds,
        place: t.place,
        tier: t.tier,
        render,
        activate,
    }
}

#[cfg(test)]
mod tests;
