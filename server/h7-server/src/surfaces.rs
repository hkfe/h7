//! The surface manager: plugin views in each window (design §6.1). This
//! part holds segments, the views drawn in a bar: `top`, `status`,
//! `composer.left`, `composer.right` and `winbar`. Row decorations and
//! custom rows, the views in a thread's transcript, are in [`rows`].
//!
//! A segment is registered once (`UI:Segment{Bar, Id, Order, Render}`)
//! and rendered for each window that draws views: its view id is
//! `<plugin>/<id>#w<window>`. A window that says hello with `view` gets a
//! `view.mount` of every segment; one that goes takes its views with it.
//! An older window (protocol 6 or 7, such as a 0.4.x TUI) draws no view:
//! it is kept aside and told once, as plugin UI would first be shown on
//! it, that plugin UI needs an update ([`Conn::tell_update`]).
//! A new render patches the views it changed, and a segment removed (or
//! its plugin unloaded) is unmounted everywhere.
//!
//! Until the server-side differ (M5.2), a changed tree is patched with one
//! `replace` of the root. v2 plugins register segments through the UI
//! service ([`crate::plugins_v2`]); a test build also reads test segments
//! from the file `H7_TEST_SEGMENTS` names ([`test_segments`]).

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use h7_protocol::caps;
use h7_protocol::view::{self, EventKind, EventResult, EventTarget, Mounted, Node, Op, Surface};
use serde::Deserialize;

use crate::conn::{Conn, ViewRefused};
use crate::log;

mod rows;

pub use rows::{ChatRow, CustomRow, Decoration, check_decoration};
pub use rows::{Thread, changes_rows, chat_rows, test_decorations};

/// The bars a segment can be in.
pub const BARS: [&str; 5] = ["top", "status", "composer.left", "composer.right", "winbar"];

/// How many patches of a view are kept to tell a stale event
/// ([`view::event_target`]): an event older than these is stale.
const KEPT_PATCHES: usize = 16;

/// What a segment draws in a window: `None` draws nothing there (git
/// outside a repository). It runs under the manager's lock: it must not
/// call the manager.
pub type Render = Arc<dyn Fn(u64) -> Option<Node> + Send + Sync>;

/// A segment as a plugin registers it.
#[derive(Clone)]
pub struct Segment {
    /// The plugin's name: the view id's first part.
    pub plugin: String,
    /// Its id among the plugin's segments.
    pub id: String,
    /// One of [`BARS`].
    pub bar: String,
    /// Low first; a narrow bar drops the highest first.
    pub order: i32,
    pub render: Render,
}

impl std::fmt::Debug for Segment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Segment")
            .field("plugin", &self.plugin)
            .field("id", &self.id)
            .field("bar", &self.bar)
            .field("order", &self.order)
            .finish_non_exhaustive()
    }
}

impl Segment {
    /// Why it cannot be registered: a bar not in [`BARS`], or a name that
    /// would make its view id ambiguous.
    pub fn check(&self) -> Result<(), String> {
        if !BARS.contains(&self.bar.as_str()) {
            return Err(format!(
                "bar {:?} is not one of {}",
                self.bar,
                BARS.join(", ")
            ));
        }
        if !name_ok(&self.plugin) {
            return Err(format!("plugin name {:?} cannot name a view", self.plugin));
        }
        if !name_ok(&self.id) {
            return Err(format!("segment id {:?} cannot name a view", self.id));
        }
        Ok(())
    }

    fn surface(&self) -> Surface {
        Surface::Segment {
            bar: self.bar.clone(),
            order: self.order,
        }
    }

    fn view_id(&self, window: u64) -> String {
        format!("{}/{}#w{window}", self.plugin, self.id)
    }
}

/// Whether `name` can be part of a view id: 1 to 64 bytes, no `/`, `#`
/// or control character.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains(['/', '#'])
        && !name.chars().any(char::is_control)
}

/// A plugin's `Order`, a number, as a segment's order: rounded to the
/// nearest whole number (a half away from zero) and clamped to `i32`;
/// NaN is 0.
pub fn order(number: f64) -> i32 {
    if number.is_nan() {
        return 0;
    }
    number
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Why a `view.resync` or `view.event` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewError {
    /// No such view in this window.
    NoView,
    /// No node at the event's path.
    NoNode,
}

/// What drew a view.
#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    Segment,
    /// A decoration, on this row of the window's thread.
    Decoration(String),
    /// A custom row.
    Row,
    /// A float a plugin opened in this window.
    Float,
}

/// What a float's events go to: the node's path, the event and its
/// value. It runs outside the manager's lock.
pub type FloatEvents = Arc<dyn Fn(&[u32], EventKind, Option<serde_json::Value>) + Send + Sync>;

/// A view as one window has it, and its latest patches.
struct Shown {
    /// The plugin and id of what drew it.
    of: (String, String),
    what: What,
    mounted: Mounted,
    patches: VecDeque<(u64, Vec<Op>)>,
}

struct Window {
    conn: Conn,
    views: BTreeMap<String, Shown>,
    /// The thread it shows and its rows, for decorations and custom rows.
    thread: Option<Thread>,
}

#[derive(Default)]
struct Inner {
    segments: BTreeMap<(String, String), Segment>,
    decorations: BTreeMap<(String, String), Decoration>,
    /// By plugin, id and thread.
    custom_rows: BTreeMap<(String, String, String), CustomRow>,
    windows: BTreeMap<u64, Window>,
    /// The thread of a window not attached yet (its greeting runs late).
    early: BTreeMap<u64, Thread>,
    /// Rows of a thread a window was not on when they came: the newest
    /// ([`Surfaces::rows`]).
    heard: BTreeMap<u64, Thread>,
    /// The user's order of decorations (`[ui] decorations`).
    order: Vec<String>,
    /// `replace` decorations that lost a row to another: (winner, loser),
    /// each `<plugin>/<id>`.
    conflicts: std::collections::BTreeSet<(String, String)>,
    /// What each open float's events go to, by view id.
    floats: BTreeMap<String, FloatEvents>,
    /// Older windows ([`Conn::older_window`]) not told yet that plugin UI
    /// needs an update: each is told, and dropped from here, as the first
    /// plugin UI it would show comes.
    older: BTreeMap<u64, Conn>,
}

impl Inner {
    /// Tells the older windows not told yet that plugin UI needs an
    /// update, those `shows` picks (by window id): each is told once.
    fn tell_older(&mut self, shows: impl Fn(u64) -> bool) {
        self.older.retain(|&id, conn| {
            if !shows(id) {
                return true;
            }
            conn.tell_update();
            false
        });
    }

    /// Whether window `id` would show any plugin UI now: a segment that
    /// renders in it, a decoration or a custom row.
    fn any_ui(&self, id: u64) -> bool {
        !self.decorations.is_empty()
            || !self.custom_rows.is_empty()
            || self.segments.values().any(|s| (s.render)(id).is_some())
    }
}

/// The view id of float `id` of `plugin` in window `window`.
pub fn float_view(plugin: &str, id: &str, window: u64) -> String {
    format!("{plugin}/{id}#w{window}#float")
}

/// The surface manager: one per server.
#[derive(Default)]
pub struct Surfaces {
    inner: Mutex<Inner>,
}

/// Whether `conn` draws `surface` (`segment`, `decoration`, `row`): it
/// was granted `view` and its declaration lists the surface.
pub fn draws(conn: &Conn, surface: &str) -> bool {
    conn.has(caps::VIEW)
        && conn.info().is_some_and(|info| {
            (info.declaration.view.as_ref())
                .is_some_and(|view| view.surfaces.iter().any(|s| s == surface))
        })
}

/// Whether `conn` draws views in a transcript: decorations or custom rows.
pub fn draws_rows(conn: &Conn) -> bool {
    draws(conn, "decoration") || draws(conn, "row")
}

impl Surfaces {
    pub fn new() -> Surfaces {
        Surfaces::default()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers `segment`, or replaces the one of the same plugin and id,
    /// and shows it in every window. Refused when [`Segment::check`] fails.
    pub fn set(&self, segment: Segment) -> Result<(), String> {
        segment.check()?;
        let mut inner = self.inner();
        let key = (segment.plugin.clone(), segment.id.clone());
        for window in inner.windows.values_mut() {
            show(window, &segment);
        }
        inner.tell_older(|id| (segment.render)(id).is_some());
        inner.segments.insert(key, segment);
        Ok(())
    }

    /// Renders segment `id` of `plugin` again in every window: what
    /// changed is patched.
    pub fn refresh(&self, plugin: &str, id: &str) {
        let mut inner = self.inner();
        let Some(segment) = inner
            .segments
            .get(&(plugin.to_string(), id.to_string()))
            .cloned()
        else {
            return;
        };
        for window in inner.windows.values_mut() {
            show(window, &segment);
        }
        inner.tell_older(|id| (segment.render)(id).is_some());
    }

    /// Removes segment `id` of `plugin`: unmounted in every window.
    pub fn remove(&self, plugin: &str, id: &str) {
        let mut inner = self.inner();
        let key = (plugin.to_string(), id.to_string());
        if inner.segments.remove(&key).is_some() {
            for window in inner.windows.values_mut() {
                unmount(window, &key, |what| *what == What::Segment);
            }
        }
    }

    /// Removes every segment of `plugin` (it was unloaded).
    pub fn remove_plugin(&self, plugin: &str) {
        let mut inner = self.inner();
        inner.segments.retain(|(p, _), _| p != plugin);
        inner.custom_rows.retain(|(p, _, _), _| p != plugin);
        let prefix = format!("{plugin}/");
        inner.floats.retain(|view, _| !view.starts_with(&prefix));
        let decorated = inner.decorations.keys().any(|(p, _)| p == plugin);
        inner.decorations.retain(|(p, _), _| p != plugin);
        for window in inner.windows.values_mut() {
            let gone: Vec<String> = (window.views.iter())
                .filter(|(_, shown)| shown.of.0 == plugin)
                .map(|(view, _)| view.clone())
                .collect();
            for view in gone {
                drop_view(window, view);
            }
        }
        // A `replace` it won goes to the next in line.
        if decorated {
            rows::show_all_rows(&mut inner);
        }
    }

    /// A client said hello: if it draws segments, it is a window, and
    /// every segment is mounted on it. An older window draws none: it is
    /// told now if it would show plugin UI, or else kept to be told when
    /// some comes.
    pub fn attach(&self, conn: &Conn) {
        if conn.older_window() {
            let mut inner = self.inner();
            if inner.any_ui(conn.id) {
                conn.tell_update();
            } else {
                inner.older.insert(conn.id, conn.clone());
            }
            return;
        }
        let segments = draws(conn, "segment");
        if !segments && !draws_rows(conn) && !draws(conn, "float") {
            return;
        }
        let mut inner = self.inner();
        let mut window = Window {
            conn: conn.clone(),
            views: BTreeMap::new(),
            thread: None,
        };
        if segments {
            for segment in inner.segments.values() {
                show(&mut window, segment);
            }
        }
        inner.windows.insert(conn.id, window);
        // It went on a thread before this: its rows are shown now.
        if let Some(thread) = inner.early.remove(&conn.id) {
            rows::set_thread(&mut inner, conn.id, Some(thread));
        }
    }

    /// Client `conn_id` went away, and its views with it. Each float it
    /// had is told it closed, as an `esc` from the window tells it
    /// (outside the lock): its plugin shuts it and fires `Closed`.
    pub fn detach(&self, conn_id: u64) {
        let mut inner = self.inner();
        let suffix = format!("#w{conn_id}#float");
        let (gone, kept): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut inner.floats)
            .into_iter()
            .partition(|(view, _)| view.ends_with(&suffix));
        inner.floats = kept;
        inner.windows.remove(&conn_id);
        inner.older.remove(&conn_id);
        inner.early.remove(&conn_id);
        inner.heard.remove(&conn_id);
        drop(inner);
        for call in gone.into_values() {
            call(&[], EventKind::Key, Some(serde_json::Value::from("esc")));
        }
    }

    /// `view.resync`: `answer` is called (the `ok`), then view `view` of
    /// window `conn_id` is mounted on it again, at its rev. A mount
    /// refused now is logged: the client keeps what it has.
    pub fn resync(&self, conn_id: u64, view: &str, answer: impl FnOnce()) -> Result<(), ViewError> {
        let inner = self.inner();
        let window = inner.windows.get(&conn_id).ok_or(ViewError::NoView)?;
        let shown = window.views.get(view).ok_or(ViewError::NoView)?;
        answer();
        if let Err(why) = window.conn.mount_view(&shown.mounted) {
            refused(view, &why);
        }
        Ok(())
    }

    /// `view.event` `kind` on node `node` of view `view`, sent at `rev`.
    /// A fresh `activate` on a decoration calls its `OnActivate` with
    /// the row (outside the lock), then renders it again; on a custom row,
    /// the row's own `OnActivate`. Anything else
    /// fresh is taken and does nothing (a segment never takes the focus);
    /// a stale event says so.
    #[cfg(test)]
    pub fn event(
        &self,
        conn_id: u64,
        view: &str,
        node: &[u32],
        kind: EventKind,
        rev: u64,
    ) -> Result<EventResult, ViewError> {
        self.event_with(conn_id, view, node, kind, None, rev)
    }

    /// [`Surfaces::event`] with the event's `value`. A float's fresh
    /// event goes to its plugin; an `esc` key on it means the window
    /// closed it already, so the manager forgets it.
    pub fn event_with(
        &self,
        conn_id: u64,
        view: &str,
        node: &[u32],
        kind: EventKind,
        value: Option<serde_json::Value>,
        rev: u64,
    ) -> Result<EventResult, ViewError> {
        let mut inner = self.inner();
        if inner.floats.contains_key(view) {
            let window = inner.windows.get_mut(&conn_id).ok_or(ViewError::NoView)?;
            let shown = window.views.get(view).ok_or(ViewError::NoView)?;
            let patches: Vec<(u64, Vec<Op>)> = shown.patches.iter().cloned().collect();
            let mounted = &shown.mounted;
            let closing = kind == EventKind::Key && node.is_empty();
            if !closing {
                match view::event_target(&mounted.tree, mounted.rev, &patches, node, rev) {
                    EventTarget::Node(_) => {}
                    EventTarget::Stale => return Ok(EventResult { stale: true }),
                    EventTarget::Missing => return Err(ViewError::NoNode),
                }
            }
            let closed = closing && value.as_ref().and_then(|v| v.as_str()) == Some("esc");
            if closed {
                window.views.remove(view);
            }
            let call = if closed {
                inner.floats.remove(view)
            } else {
                inner.floats.get(view).cloned()
            };
            drop(inner);
            if let Some(call) = call {
                call(node, kind, value);
            }
            return Ok(EventResult::default());
        }
        let inner = inner;
        let window = inner.windows.get(&conn_id).ok_or(ViewError::NoView)?;
        let shown = window.views.get(view).ok_or(ViewError::NoView)?;
        let patches: Vec<(u64, Vec<Op>)> = shown.patches.iter().cloned().collect();
        let mounted = &shown.mounted;
        match view::event_target(&mounted.tree, mounted.rev, &patches, node, rev) {
            EventTarget::Node(_) => {}
            EventTarget::Stale => return Ok(EventResult { stale: true }),
            EventTarget::Missing => return Err(ViewError::NoNode),
        }
        let call = match (&shown.what, kind) {
            (What::Decoration(row), EventKind::Activate) => {
                rows::activation(&inner, window, &shown.of, row)
            }
            (What::Row, EventKind::Activate) => rows::row_activation(&inner, window, &shown.of),
            _ => None,
        };
        drop(inner);
        if let Some(call) = call {
            call(self, conn_id);
        }
        Ok(EventResult::default())
    }

    /// Shows float `id` of `plugin` in window `conn_id` as `tree` draws
    /// it on `surface` (mounted or patched), its events going to
    /// `events`. False when the window draws no floats, is gone, or
    /// refuses the mount: the caller falls back (design §6.6). Refused when the ids cannot name
    /// a view.
    pub fn float(
        &self,
        conn_id: u64,
        (plugin, id): (&str, &str),
        surface: Surface,
        tree: Node,
        events: FloatEvents,
    ) -> Result<bool, String> {
        if !name_ok(plugin) || !name_ok(id) {
            return Err(format!("float id {id:?} cannot name a view"));
        }
        let mut inner = self.inner();
        // A screen (UI:Screen) goes the way a float does, to a window that
        // draws screens.
        let kind = match surface {
            Surface::Screen { .. } => "screen",
            _ => "float",
        };
        let Some(window) = (inner.windows.get_mut(&conn_id)).filter(|w| draws(&w.conn, kind))
        else {
            return Ok(false);
        };
        let view = float_view(plugin, id, conn_id);
        let of = (plugin.to_string(), id.to_string());
        put(window, view.clone(), of, What::Float, surface, Some(tree));
        let shown = window.views.contains_key(&view);
        if shown {
            inner.floats.insert(view, events);
        }
        Ok(shown)
    }

    /// Closes float `id` of `plugin` in window `conn_id`, if it is open.
    pub fn close_float(&self, conn_id: u64, plugin: &str, id: &str) {
        let mut inner = self.inner();
        let view = float_view(plugin, id, conn_id);
        inner.floats.remove(&view);
        if let Some(window) = inner.windows.get_mut(&conn_id)
            && window.views.contains_key(&view)
        {
            drop_view(window, view);
        }
    }

    /// The user's order of decorations now: for tests.
    #[cfg(test)]
    pub(crate) fn order(&self) -> Vec<String> {
        self.inner().order.clone()
    }

    /// The views window `conn_id` has, by id: for tests and `h7 debug`.
    #[cfg(test)]
    pub(crate) fn views(&self, conn_id: u64) -> Vec<String> {
        (self.inner().windows.get(&conn_id))
            .map(|w| w.views.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// Shows `segment` in `window` as it renders now: mounted, patched or
/// unmounted.
fn show(window: &mut Window, segment: &Segment) {
    let id = window.conn.id;
    let view = segment.view_id(id);
    let tree = (segment.render)(id);
    let of = (segment.plugin.clone(), segment.id.clone());
    put(window, view, of, What::Segment, segment.surface(), tree);
}

/// Puts view `view` in `window` as `tree` draws it on `surface`:
/// mounted, patched (the tree, the surface or both) or unmounted.
fn put(
    window: &mut Window,
    view: String,
    of: (String, String),
    what: What,
    surface: Surface,
    tree: Option<Node>,
) {
    let id = window.conn.id;
    match (window.views.get_mut(&view), tree) {
        (None, None) => {}
        (Some(_), None) => drop_view(window, view),
        (None, Some(tree)) => {
            let mounted = Mounted {
                view: view.clone(),
                window: id,
                surface,
                rev: 1,
                tree,
            };
            match window.conn.mount_view(&mounted) {
                Ok(()) => {
                    let shown = Shown {
                        of,
                        what,
                        mounted,
                        patches: VecDeque::new(),
                    };
                    window.views.insert(view, shown);
                }
                Err(why) => refused(&view, &why),
            }
        }
        (Some(shown), Some(tree)) => {
            let ops = if tree == shown.mounted.tree {
                Vec::new()
            } else {
                vec![Op::Replace {
                    path: Vec::new(),
                    node: tree,
                }]
            };
            let moved = (surface != shown.mounted.surface).then_some(surface);
            if ops.is_empty() && moved.is_none() {
                return;
            }
            match window.conn.patch_view(&shown.mounted, ops.clone(), moved) {
                Ok(next) => {
                    shown.patches.push_back((next.rev, ops));
                    while shown.patches.len() > KEPT_PATCHES {
                        shown.patches.pop_front();
                    }
                    shown.mounted = next;
                }
                Err(why) => refused(&view, &why),
            }
        }
    }
}

/// Unmounts the views `key` drew in `window` that `what` picks.
fn unmount(window: &mut Window, key: &(String, String), what: impl Fn(&What) -> bool) {
    let gone: Vec<String> = (window.views.iter())
        .filter(|(_, shown)| &shown.of == key && what(&shown.what))
        .map(|(view, _)| view.clone())
        .collect();
    for view in gone {
        drop_view(window, view);
    }
}

/// Unmounts `view` from `window`.
fn drop_view(window: &mut Window, view: String) {
    window.views.remove(&view);
    window
        .conn
        .send(h7_protocol::ServerMessage::ViewUnmount { view });
}

/// A view not sent: logged. The plugin's problem (`h7/view_too_large`)
/// is raised once plugins run in the v2 runtime.
fn refused(view: &str, why: &ViewRefused) {
    log::write(format!("view {view}: {why}: not sent"));
}

/// A segment in the test file ([`test_segments`]).
#[derive(Deserialize)]
struct TestSegment {
    plugin: String,
    id: String,
    bar: String,
    order: f64,
    tree: Node,
}

/// The test plugin's segments: a test build (testkit, or any debug
/// build, as the tests run) reads them from the JSON file
/// `H7_TEST_SEGMENTS` names, a list of `{plugin, id, bar, order, tree}`.
/// Each draws its `tree` in every window. A stand-in for `UI:Segment`
/// until the v2 runtime registers segments.
pub fn test_segments() -> Vec<Segment> {
    if !(h7_core::testkit::ON || cfg!(debug_assertions)) {
        return Vec::new();
    }
    match std::env::var_os("H7_TEST_SEGMENTS") {
        Some(path) => read_test_segments(Path::new(&path)),
        None => Vec::new(),
    }
}

fn read_test_segments(path: &Path) -> Vec<Segment> {
    let read = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| {
            serde_json::from_str::<Vec<TestSegment>>(&text).map_err(|e| e.to_string())
        });
    match read {
        Ok(list) => list
            .into_iter()
            .map(|t| {
                let tree = t.tree;
                Segment {
                    plugin: t.plugin,
                    id: t.id,
                    bar: t.bar,
                    order: order(t.order),
                    render: Arc::new(move |_| Some(tree.clone())),
                }
            })
            .collect(),
        Err(why) => {
            log::write(format!("H7_TEST_SEGMENTS {}: {why}", path.display()));
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::{Value, json};

    use super::*;
    use crate::conn::testing::{Lines, viewer};

    fn text(s: &str) -> Node {
        Node::new("Text").prop("text", json!(s))
    }

    fn segment(plugin: &str, id: &str, bar: &str, order: i32, tree: Option<Node>) -> Segment {
        Segment {
            plugin: plugin.into(),
            id: id.into(),
            bar: bar.into(),
            order,
            render: Arc::new(move |_| tree.clone()),
        }
    }

    /// A window that draws segments: `view`, with the `segment` surface.
    fn window(id: u64) -> (Conn, Lines) {
        viewer(
            id,
            &["view"],
            json!({"components":["Text"],"surfaces":["segment"]}),
        )
    }

    fn types(lines: &[Value]) -> Vec<&str> {
        lines.iter().map(|l| l["type"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_window_gets_every_segment_mounted_with_its_bar_and_order() {
        let surfaces = Surfaces::new();
        let top = segment("git", "branch", "top", 100, Some(text("main")));
        surfaces.set(top).unwrap();
        let status = segment("status", "model", "status", -2, Some(text("opus")));
        surfaces.set(status).unwrap();
        let (conn, mut lines) = window(3);
        surfaces.attach(&conn);
        let sent = lines.take();
        assert_eq!(types(&sent), ["view.mount", "view.mount"]);
        assert_eq!(sent[0]["view"], "git/branch#w3");
        assert_eq!(sent[0]["window"], 3);
        assert_eq!(sent[0]["rev"], 1);
        assert_eq!(
            sent[0]["surface"],
            json!({"kind":"segment","bar":"top","order":100})
        );
        assert_eq!(sent[0]["tree"]["p"]["text"], "main");
        assert_eq!(sent[1]["view"], "status/model#w3");
        assert_eq!(sent[1]["surface"]["order"], -2);
        // A segment set later reaches the windows there are.
        surfaces
            .set(segment("x", "y", "winbar", 0, Some(text("w"))))
            .unwrap();
        assert_eq!(types(&lines.take()), ["view.mount"]);
    }

    #[test]
    fn a_window_without_view_or_the_segment_surface_gets_none() {
        let surfaces = Surfaces::new();
        surfaces
            .set(segment("git", "branch", "top", 1, Some(text("main"))))
            .unwrap();
        let (plain, mut plain_lines) = viewer(
            1,
            &["lanes"],
            json!({"components":["Text"],"surfaces":["segment"]}),
        );
        surfaces.attach(&plain);
        let (floats, mut float_lines) = viewer(
            2,
            &["view"],
            json!({"components":["Text"],"surfaces":["float"]}),
        );
        surfaces.attach(&floats);
        assert!(plain_lines.take().is_empty());
        assert!(float_lines.take().is_empty());
        assert!(surfaces.views(1).is_empty() && surfaces.views(2).is_empty());
    }

    #[test]
    fn each_window_renders_its_own_tree() {
        let surfaces = Surfaces::new();
        let render: Render = Arc::new(|window| (window != 2).then(|| text(&format!("w{window}"))));
        let seg = Segment {
            plugin: "git".into(),
            id: "branch".into(),
            bar: "top".into(),
            order: 0,
            render,
        };
        surfaces.set(seg).unwrap();
        let (one, mut one_lines) = window(1);
        let (two, mut two_lines) = window(2);
        surfaces.attach(&one);
        surfaces.attach(&two);
        assert_eq!(one_lines.take()[0]["tree"]["p"]["text"], "w1");
        // `None`: no segment in that window (git outside a repository).
        assert!(two_lines.take().is_empty());
    }

    #[test]
    fn a_new_render_patches_only_what_changed() {
        let surfaces = Surfaces::new();
        let label = Arc::new(Mutex::new(Some(text("main"))));
        let read = Arc::clone(&label);
        let seg = Segment {
            plugin: "git".into(),
            id: "branch".into(),
            bar: "top".into(),
            order: 0,
            render: Arc::new(move |_| read.lock().unwrap().clone()),
        };
        surfaces.set(seg.clone()).unwrap();
        let (conn, mut lines) = window(1);
        surfaces.attach(&conn);
        lines.take();
        // The same tree: nothing sent.
        surfaces.refresh("git", "branch");
        assert!(lines.take().is_empty());
        // Another tree: one patch, the root replaced, at rev 2.
        *label.lock().unwrap() = Some(text("feature"));
        surfaces.refresh("git", "branch");
        let sent = lines.take();
        assert_eq!(types(&sent), ["view.patch"]);
        assert_eq!(sent[0]["rev"], 2);
        assert_eq!(
            sent[0]["ops"],
            json!([{"op":"replace","path":[],"node":{"t":"Text","p":{"text":"feature"}}}])
        );
        // A new order alone: a patch of the surface, no ops.
        surfaces
            .set(Segment {
                order: 7,
                ..seg.clone()
            })
            .unwrap();
        let sent = lines.take();
        assert_eq!(sent[0]["ops"], json!([]));
        assert_eq!(
            sent[0]["surface"],
            json!({"kind":"segment","bar":"top","order":7})
        );
        assert_eq!(sent[0]["rev"], 3);
        // Nothing to draw any more: unmounted; something again: mounted at rev 1.
        *label.lock().unwrap() = None;
        surfaces.refresh("git", "branch");
        assert_eq!(
            lines.take(),
            [json!({"type":"view.unmount","view":"git/branch#w1"})]
        );
        *label.lock().unwrap() = Some(text("back"));
        surfaces.refresh("git", "branch");
        let sent = lines.take();
        assert_eq!(types(&sent), ["view.mount"]);
        assert_eq!(sent[0]["rev"], 1);
    }

    #[test]
    fn removing_a_segment_or_its_plugin_unmounts_it_everywhere() {
        let surfaces = Surfaces::new();
        surfaces
            .set(segment("git", "branch", "top", 0, Some(text("main"))))
            .unwrap();
        surfaces
            .set(segment("git", "dirty", "status", 0, Some(text("3"))))
            .unwrap();
        surfaces
            .set(segment("other", "x", "status", 0, Some(text("x"))))
            .unwrap();
        let (a, mut a_lines) = window(1);
        let (b, mut b_lines) = window(2);
        surfaces.attach(&a);
        surfaces.attach(&b);
        a_lines.take();
        b_lines.take();
        surfaces.remove("git", "branch");
        assert_eq!(
            a_lines.take(),
            [json!({"type":"view.unmount","view":"git/branch#w1"})]
        );
        assert_eq!(
            b_lines.take(),
            [json!({"type":"view.unmount","view":"git/branch#w2"})]
        );
        surfaces.remove_plugin("git");
        assert_eq!(
            a_lines.take(),
            [json!({"type":"view.unmount","view":"git/dirty#w1"})]
        );
        assert_eq!(surfaces.views(1), ["other/x#w1"]);
        // A window gone takes its views; the others keep theirs.
        surfaces.detach(1);
        assert!(surfaces.views(1).is_empty());
        assert_eq!(surfaces.views(2), ["other/x#w2"]);
    }

    fn float_surface() -> Surface {
        Surface::Float {
            anchor: None,
            width: None,
            height: None,
            title: None,
            right: None,
            footer: None,
            focus: true,
            keys: Vec::new(),
        }
    }

    type Heard = Arc<Mutex<Vec<(Vec<u32>, EventKind, Option<Value>)>>>;

    fn recorder() -> (FloatEvents, Heard) {
        let heard: Heard = Arc::default();
        let into = Arc::clone(&heard);
        let events: FloatEvents = Arc::new(move |path, kind, value| {
            into.lock().unwrap().push((path.to_vec(), kind, value));
        });
        (events, heard)
    }

    #[test]
    fn a_float_is_told_esc_when_its_window_goes() {
        let surfaces = Surfaces::new();
        let (a, mut a_lines) = viewer(
            1,
            &["view"],
            json!({"components":["Text"],"surfaces":["float"]}),
        );
        let (b, _b_lines) = viewer(
            2,
            &["view"],
            json!({"components":["Text"],"surfaces":["float"]}),
        );
        surfaces.attach(&a);
        surfaces.attach(&b);
        let (in_a, heard_a) = recorder();
        let (in_b, heard_b) = recorder();
        let shown = surfaces.float(1, ("p", "f"), float_surface(), text("a"), in_a);
        assert_eq!(shown, Ok(true));
        let shown = surfaces.float(2, ("p", "f"), float_surface(), text("b"), in_b);
        assert_eq!(shown, Ok(true));
        assert_eq!(types(&a_lines.take()), ["view.mount"]);
        surfaces.detach(1);
        assert_eq!(
            *heard_a.lock().unwrap(),
            [(Vec::new(), EventKind::Key, Some(json!("esc")))]
        );
        assert!(
            heard_b.lock().unwrap().is_empty(),
            "the other window keeps it"
        );
        // A draw after the window went is not shown, and not an error.
        let (late, heard) = recorder();
        let shown = surfaces.float(1, ("p", "f"), float_surface(), text("c"), late);
        assert_eq!(shown, Ok(false));
        assert!(heard.lock().unwrap().is_empty());
    }

    #[test]
    fn a_window_without_the_float_surface_does_not_show_a_float() {
        let surfaces = Surfaces::new();
        let (conn, mut lines) = window(3);
        surfaces.attach(&conn);
        let (events, _) = recorder();
        let shown = surfaces.float(3, ("p", "f"), float_surface(), text("a"), events);
        assert_eq!(shown, Ok(false));
        assert!(lines.take().is_empty());
        assert!(surfaces.views(3).is_empty());
        let (events, _) = recorder();
        let bad = surfaces.float(3, ("p", "a/b"), float_surface(), text("a"), events);
        assert!(bad.is_err());
    }

    #[test]
    fn a_float_whose_mount_is_refused_is_not_shown() {
        let surfaces = Surfaces::new();
        let (conn, mut lines) = viewer(
            4,
            &["view"],
            json!({"components":["Text"],"surfaces":["float"]}),
        );
        surfaces.attach(&conn);
        let (events, heard) = recorder();
        let huge = text(&"x".repeat(view::MAX_MOUNT_BYTES + 1));
        let shown = surfaces.float(4, ("p", "f"), float_surface(), huge, events);
        assert_eq!(shown, Ok(false));
        assert!(lines.take().is_empty());
        assert!(surfaces.views(4).is_empty());
        surfaces.detach(4);
        assert!(heard.lock().unwrap().is_empty(), "no events for it");
    }

    #[test]
    fn resync_mounts_the_view_again_at_its_rev() {
        let surfaces = Surfaces::new();
        let n = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&n);
        let seg = Segment {
            plugin: "p".into(),
            id: "s".into(),
            bar: "status".into(),
            order: 0,
            render: Arc::new(move |_| Some(text(&count.load(Ordering::SeqCst).to_string()))),
        };
        surfaces.set(seg).unwrap();
        let (conn, mut lines) = window(1);
        surfaces.attach(&conn);
        n.store(1, Ordering::SeqCst);
        surfaces.refresh("p", "s");
        lines.take();
        // The answer goes first, then the mount.
        surfaces
            .resync(1, "p/s#w1", || conn.ok(7, json!({})))
            .unwrap();
        let sent = lines.take();
        assert_eq!(types(&sent), ["ok", "view.mount"]);
        assert_eq!(sent[1]["rev"], 2);
        assert_eq!(sent[1]["tree"]["p"]["text"], "1");
        let unanswered = || panic!("no answer for a view not there");
        assert_eq!(
            surfaces.resync(1, "p/other#w1", unanswered),
            Err(ViewError::NoView)
        );
        // Another window's view is not this one's.
        assert_eq!(
            surfaces.resync(2, "p/s#w1", unanswered),
            Err(ViewError::NoView)
        );
    }

    #[test]
    fn an_event_is_taken_fresh_stale_or_on_no_node() {
        let surfaces = Surfaces::new();
        let label = Arc::new(Mutex::new(Node::new("Row").child(text("a"))));
        let read = Arc::clone(&label);
        let seg = Segment {
            plugin: "p".into(),
            id: "s".into(),
            bar: "status".into(),
            order: 0,
            render: Arc::new(move |_| Some(read.lock().unwrap().clone())),
        };
        surfaces.set(seg).unwrap();
        let (conn, _lines) = window(1);
        surfaces.attach(&conn);
        assert_eq!(
            surfaces.event(1, "p/s#w1", &[0], EventKind::Activate, 1),
            Ok(EventResult::default())
        );
        assert_eq!(
            surfaces.event(1, "p/s#w1", &[4], EventKind::Activate, 1),
            Err(ViewError::NoNode)
        );
        // The root replaced since rev 1: an event sent at rev 1 is stale.
        *label.lock().unwrap() = Node::new("Row").child(text("b"));
        surfaces.refresh("p", "s");
        assert_eq!(
            surfaces.event(1, "p/s#w1", &[0], EventKind::Activate, 1),
            Ok(EventResult { stale: true })
        );
        assert_eq!(
            surfaces.event(1, "p/s#w1", &[0], EventKind::Activate, 2),
            Ok(EventResult::default())
        );
        assert_eq!(
            surfaces.event(1, "nope", &[0], EventKind::Activate, 1),
            Err(ViewError::NoView)
        );
    }

    #[test]
    fn a_segment_out_of_the_rules_is_refused() {
        let surfaces = Surfaces::new();
        let bad = [
            segment("git", "branch", "side", 0, None),
            segment("", "branch", "top", 0, None),
            segment("g/it", "branch", "top", 0, None),
            segment("git", "bra#nch", "top", 0, None),
        ];
        for seg in bad {
            let what = format!("{seg:?}");
            assert!(surfaces.set(seg).is_err(), "{what}");
        }
        for bar in BARS {
            surfaces.set(segment("git", bar, bar, 0, None)).unwrap();
        }
    }

    #[test]
    fn a_tree_too_large_is_not_mounted() {
        let surfaces = Surfaces::new();
        let huge = text(&"x".repeat(view::MAX_MOUNT_BYTES + 1));
        surfaces
            .set(segment("p", "big", "status", 0, Some(huge)))
            .unwrap();
        let (conn, mut lines) = window(1);
        surfaces.attach(&conn);
        assert!(lines.take().is_empty());
        assert!(surfaces.views(1).is_empty());
    }

    #[test]
    fn order_rounds_half_away_from_zero_and_clamps() {
        assert_eq!(order(1.5), 2);
        assert_eq!(order(-1.5), -2);
        assert_eq!(order(2.4), 2);
        assert_eq!(order(1e12), i32::MAX);
        assert_eq!(order(-1e12), i32::MIN);
        assert_eq!(order(f64::NAN), 0);
    }

    #[test]
    fn the_test_file_lists_segments() {
        let dir = std::env::temp_dir().join(format!("h7-surfaces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("segments.json");
        let file = json!([{"plugin":"test","id":"a","bar":"top","order":1.5,"tree":{"t":"Text","p":{"text":"hi"}}}]);
        std::fs::write(&path, file.to_string()).unwrap();
        let segments = read_test_segments(&path);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].order, 2);
        assert_eq!((segments[0].render)(9), Some(text("hi")));
        std::fs::write(&path, "not json").unwrap();
        assert!(read_test_segments(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The notices that plugin UI needs an update in `lines`.
    fn notices(lines: &[Value]) -> usize {
        (lines.iter())
            .filter(|l| l["type"] == "ui" && l["ui_id"] == "h7/plugin-ui-update")
            .count()
    }

    /// A `kind` client on protocol `protocol` that says it draws segments
    /// (it is not granted `view`: an older one never is).
    fn older(id: u64, kind: &str, protocol: u32) -> (Conn, Lines) {
        let view = json!({"components":["Text"],"surfaces":["segment"]});
        crate::conn::testing::client(id, kind, protocol, &["lanes"], view)
    }

    #[test]
    fn an_older_window_is_told_once_as_the_first_plugin_ui_comes() {
        let surfaces = Surfaces::new();
        let (conn, mut lines) = older(1, "tui", 7);
        surfaces.attach(&conn);
        // No plugin UI yet, nor a segment that draws nothing here.
        surfaces
            .set(segment("git", "branch", "top", 1, None))
            .unwrap();
        assert!(lines.take().is_empty());
        // The first that draws tells it, once, and no view goes.
        surfaces
            .set(segment("x", "y", "status", 0, Some(text("w"))))
            .unwrap();
        surfaces.refresh("x", "y");
        surfaces
            .set(segment("x", "z", "top", 0, Some(text("v"))))
            .unwrap();
        let sent = lines.take();
        assert_eq!(notices(&sent), 1, "{sent:?}");
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["piece"]["level"], "warn");
        // One that comes after the plugin UI is told as it attaches.
        let (late, mut late_lines) = older(2, "tui", 6);
        surfaces.attach(&late);
        assert_eq!(notices(&late_lines.take()), 1);
        assert!(surfaces.views(2).is_empty());
    }

    #[test]
    fn an_older_window_is_told_of_a_decoration_and_only_windows_are_told() {
        let surfaces = Surfaces::new();
        let (tui, mut tui_lines) = older(1, "tui", 7);
        let (qa, mut qa_lines) = older(2, "qa", 7);
        let (newer, mut newer_lines) = older(3, "tui", 8);
        let (gone, mut gone_lines) = older(4, "tui", 7);
        for conn in [&tui, &qa, &newer, &gone] {
            surfaces.attach(conn);
        }
        surfaces.detach(4);
        let decoration = Decoration {
            plugin: "lint".into(),
            id: "mark".into(),
            rows: vec!["tool".into()],
            tool_kinds: None,
            place: "label".into(),
            tier: 2,
            render: Arc::new(|_: u64, _: &ChatRow| Some(text("!"))),
            activate: None,
        };
        surfaces.decorate(decoration).unwrap();
        assert_eq!(notices(&tui_lines.take()), 1);
        assert!(qa_lines.take().is_empty());
        assert!(newer_lines.take().is_empty());
        assert!(gone_lines.take().is_empty());
        drop(gone);
    }
}
