//! `UI:Decorate`, `UI:InsertRow` and `UI:Notice` for v2 plugins: what
//! plugins draw in a thread's transcript, drawn by the surface manager
//! ([`crate::surfaces`]).
//!
//! The manager asks for a row's decoration (or a custom row) under its
//! lock, so it gets what the plugin drew last. The first time a window
//! shows a row, the ask is queued; the runtime's pump runs the plugin's
//! Render for it in the plugin's VM (one scope per window and row), and
//! each draw is kept and the row drawn again. Enter on a decorated row
//! (or a click) runs `OnActivate` the same way. Once the window shows
//! another thread, or closes, those scopes and draws go: kept, they would
//! fill the VM's heap with every row ever shown.
//!
//! A row's `Live` and `Result` follow the row: each time the manager
//! shows a row it is kept as the newest of that row, and the runtime is
//! told something changed, so the plugin's VM reads them again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use h7_api::Grant;
use h7_api::error::{UNAVAILABLE, bad_argument, thrown};
use h7_api::glue::colon;
use h7_api::rt::Entry;
use h7_protocol::Event;
use h7_protocol::view::Node;
use mlua::{Function, Lua, Table, Value};

use super::views::{HELPERS_KEY, field, handle, spec_table, to_node, upgrade};
use super::wired::{session_handle, window_handle};
use super::{Inner, Waited, wait};
use crate::services::value;
use crate::surfaces::{ChatRow, CustomRow, Decoration, check_decoration};

/// What one decoration drew in each window.
type Drawn = Mutex<BTreeMap<u64, OnThread>>;

/// What one decoration drew in a window, on the thread it shows.
#[derive(Default)]
struct OnThread {
    session: String,
    /// By row id.
    trees: BTreeMap<String, Option<Node>>,
    /// The rows asked for.
    asked: BTreeSet<String>,
}

/// What the manager asked of a decoration: for the pump.
pub(super) struct Ask {
    plugin: String,
    id: String,
    window: u64,
    what: What,
}

enum What {
    /// The window shows this row for the first time.
    Render(ChatRow),
    Activate(ChatRow),
    /// The window left the thread its rows are of, or closed.
    Forget,
}

/// The newest of a row the manager showed, and when it was first seen.
struct Seen {
    row: ChatRow,
    since_ms: u64,
}

/// The newest of each row shown with a decoration, by (thread, row id):
/// what its `Live` and `Result` read.
type Rows = Arc<Mutex<BTreeMap<(String, String), Seen>>>;

/// What one custom row drew, by window, and the windows asked for.
#[derive(Default)]
struct RowDrawn {
    trees: Mutex<BTreeMap<u64, Option<Node>>>,
    asked: Mutex<BTreeSet<u64>>,
}

/// A custom row a window shows for the first time: for the pump.
struct RowAsk {
    plugin: String,
    /// The row in the VM's helpers (its id and thread).
    key: String,
    window: u64,
}

/// The decorations and custom rows of every plugin, and the asks waiting
/// for the pump.
#[derive(Default)]
pub(super) struct Decorations {
    drawn: Mutex<BTreeMap<(String, String), Arc<Drawn>>>,
    asks: Arc<Mutex<Vec<Ask>>>,
    now: Rows,
    /// By (plugin, id, thread).
    rows: Mutex<BTreeMap<(String, String, String), Arc<RowDrawn>>>,
    row_asks: Arc<Mutex<Vec<RowAsk>>>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The key of a window's row in the VM's helpers. Row ids repeat across
/// threads (`user:1`).
fn key(window: u64, session: &str, row: &str) -> String {
    format!("{window}|{session}|{row}")
}

/// The key of custom row `id` of thread `session` in the VM's helpers.
fn row_key(id: &str, session: &str) -> String {
    format!("{id}|{session}")
}

fn now_ms() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as u64)
}

/// Keeps `row` as the newest of its row; a row that changed tells the
/// runtime (`news`), so each VM reads its host values again.
fn seen(now: &Rows, news: &AtomicU64, row: &ChatRow) {
    let key = (row.session_id.clone(), row.id.clone());
    let mut rows = locked(now);
    match rows.get_mut(&key) {
        Some(s) if s.row == *row => {}
        Some(s) => {
            s.row = row.clone();
            news.fetch_add(1, Ordering::Relaxed);
        }
        None => {
            let since_ms = now_ms();
            rows.insert(
                key,
                Seen {
                    row: row.clone(),
                    since_ms,
                },
            );
        }
    }
}

impl Inner {
    /// Registers decoration `id` of `plugin` with the surface manager.
    fn decorate(
        &self,
        plugin: &str,
        id: &str,
        rows: Vec<String>,
        tool_kinds: Option<Vec<String>>,
        place: String,
    ) -> Result<(), String> {
        let hub = self.hub.upgrade().ok_or("the server is stopping")?;
        let drawn = Arc::new(Drawn::default());
        let official = self.state().official.get(plugin) == Some(&true);
        let (d, asks) = (Arc::clone(&drawn), Arc::clone(&self.decorations.asks));
        let (now, news) = (
            Arc::clone(&self.decorations.now),
            Arc::clone(&self.core.news),
        );
        let (owner, name) = (plugin.to_string(), id.to_string());
        let render = Arc::new(move |window: u64, row: &ChatRow| {
            seen(&now, &news, row);
            let ask = |what| {
                locked(&asks).push(Ask {
                    plugin: owner.clone(),
                    id: name.clone(),
                    window,
                    what,
                });
            };
            let mut drawn = locked(&d);
            let on = drawn.entry(window).or_default();
            if on.session != row.session_id {
                let left = std::mem::take(on);
                on.session = row.session_id.clone();
                if !left.asked.is_empty() {
                    ask(What::Forget);
                }
            }
            if let Some(tree) = on.trees.get(&row.id) {
                return tree.clone();
            }
            if on.asked.insert(row.id.clone()) {
                ask(What::Render(row.clone()));
            }
            None
        });
        let asks = Arc::clone(&self.decorations.asks);
        let (owner, name) = (plugin.to_string(), id.to_string());
        let activate = Arc::new(move |window: u64, row: &ChatRow| {
            locked(&asks).push(Ask {
                plugin: owner.clone(),
                id: name.clone(),
                window,
                what: What::Activate(row.clone()),
            });
        });
        let decoration = Decoration {
            plugin: plugin.to_string(),
            id: id.to_string(),
            rows,
            tool_kinds,
            place,
            tier: if official { 0 } else { 3 },
            render,
            activate: Some(activate),
        };
        locked(&self.decorations.drawn).insert((plugin.to_string(), id.to_string()), drawn);
        hub.surfaces.decorate(decoration)
    }

    /// The plugin drew decoration `id` on a row in a window, `at` its
    /// [`key`]. Dropped when the window left the row's thread meanwhile.
    fn decoration_drawn(&self, plugin: &str, id: &str, at: &str, node: Option<Node>) {
        let mut parts = at.splitn(3, '|');
        let (Some(window), Some(session), Some(row)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let drawn = locked(&self.decorations.drawn)
            .get(&(plugin.to_string(), id.to_string()))
            .cloned();
        let Some(drawn) = drawn else { return };
        {
            let mut drawn = locked(&drawn);
            let on = (window.parse::<u64>().ok()).and_then(|w| drawn.get_mut(&w));
            let Some(on) = on.filter(|on| on.session == session) else {
                return;
            };
            let blank = node.is_none();
            let before = on.trees.insert(row.to_string(), node);
            if blank && before.flatten().is_none() {
                // Nothing there before, nothing now.
                return;
            }
        }
        // This row only: a long chat has thousands, and the plugin's entry
        // that drew it waits for this.
        if let Some(hub) = self.hub.upgrade() {
            let of = (plugin.to_string(), id.to_string());
            hub.surfaces.refresh_row_decorations(&of, session, row);
        }
    }

    /// Drops what the decorations drew in windows that closed.
    pub(super) fn forget_closed_windows(&self) {
        let all: Vec<_> = (locked(&self.decorations.drawn).iter())
            .map(|(of, drawn)| (of.clone(), Arc::clone(drawn)))
            .collect();
        for ((plugin, id), drawn) in all {
            // Read before the windows open now: one that is not among them
            // closed, and did not just come.
            let had: Vec<u64> = locked(&drawn).keys().copied().collect();
            let open = self.window_ids();
            for window in had.into_iter().filter(|w| !open.contains(w)) {
                locked(&drawn).remove(&window);
                locked(&self.decorations.asks).push(Ask {
                    plugin: plugin.clone(),
                    id: id.clone(),
                    window,
                    what: What::Forget,
                });
            }
        }
    }

    /// Takes decoration `id` of `plugin` away.
    fn undecorate(&self, plugin: &str, id: &str) {
        locked(&self.decorations.drawn).remove(&(plugin.to_string(), id.to_string()));
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.remove_decoration(plugin, id);
        }
    }

    /// `plugin`'s VM went: what its decorations and custom rows drew goes
    /// too.
    pub(super) fn forget_decorations(&self, plugin: &str) {
        locked(&self.decorations.drawn).retain(|(p, _), _| p != plugin);
        locked(&self.decorations.asks).retain(|a| a.plugin != plugin);
        locked(&self.decorations.rows).retain(|(p, _, _), _| p != plugin);
        locked(&self.decorations.row_asks).retain(|a| a.plugin != plugin);
    }

    /// Adds custom row `id` of `plugin` to thread `session`, after entry
    /// `after`: each window on the thread asks the plugin to draw it once.
    fn insert_row(
        &self,
        plugin: &str,
        id: &str,
        session: &str,
        after: Option<String>,
    ) -> Result<(), String> {
        let hub = self.hub.upgrade().ok_or("the server is stopping")?;
        let drawn = Arc::new(RowDrawn::default());
        let (d, asks) = (Arc::clone(&drawn), Arc::clone(&self.decorations.row_asks));
        let (owner, vm_key) = (plugin.to_string(), row_key(id, session));
        let render = Arc::new(move |window: u64| {
            if let Some(tree) = locked(&d.trees).get(&window) {
                return tree.clone();
            }
            if locked(&d.asked).insert(window) {
                locked(&asks).push(RowAsk {
                    plugin: owner.clone(),
                    key: vm_key.clone(),
                    window,
                });
            }
            None
        });
        let key = (plugin.to_string(), id.to_string(), session.to_string());
        locked(&self.decorations.rows).insert(key.clone(), drawn);
        let row = CustomRow {
            plugin: plugin.to_string(),
            id: id.to_string(),
            session_id: session.to_string(),
            after,
            render,
            activate: None,
        };
        hub.surfaces.insert_row(row).inspect_err(|_| {
            locked(&self.decorations.rows).remove(&key);
        })
    }

    /// The plugin drew custom row `id` of thread `session` in `window`.
    fn row_drawn(&self, plugin: &str, id: &str, session: &str, window: u64, node: Option<Node>) {
        let key = (plugin.to_string(), id.to_string(), session.to_string());
        let Some(drawn) = locked(&self.decorations.rows).get(&key).cloned() else {
            return;
        };
        locked(&drawn.trees).insert(window, node);
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces
                .refresh_row(&(plugin.to_string(), id.to_string()), session);
        }
    }

    /// Takes custom row `id` of `plugin` away from thread `session`.
    fn remove_row(&self, plugin: &str, id: &str, session: &str) {
        let key = (plugin.to_string(), id.to_string(), session.to_string());
        locked(&self.decorations.rows).remove(&key);
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.remove_row(plugin, id, session);
        }
    }

    /// Runs the queued asks, each in its plugin's VM, without waiting.
    pub(super) fn pump_decorations(&self) {
        self.pump_rows();
        let asks = std::mem::take(&mut *locked(&self.decorations.asks));
        for ask in asks {
            let found = {
                let state = self.state();
                (state.plugins.get(&ask.plugin))
                    .and_then(|p| Some((p.vm.clone()?, p.grant.clone())))
            };
            let Some((vm, grant)) = found else { continue };
            let (core, now) = (self.core.clone(), Arc::clone(&self.decorations.now));
            let Ask {
                plugin,
                id,
                window,
                what,
            } = ask;
            let name = match what {
                What::Activate(_) => "decoration:activate",
                _ => "decoration",
            };
            let ran = vm.run_as(Entry::Event, name, move |lua| {
                let helpers: Table = lua.named_registry_value(HELPERS_KEY)?;
                let (row, activate) = match what {
                    What::Forget => {
                        let f: Function = helpers.get("decoForget")?;
                        return f.call::<()>((id, window.to_string()));
                    }
                    What::Render(row) => (row, false),
                    What::Activate(row) => (row, true),
                };
                let win = window_handle(&core, lua, &grant, window)?;
                let value = row_value(&core, lua, &grant, &row, &now)?;
                if activate {
                    let f: Function = helpers.get("decoActivate")?;
                    f.call::<()>((id, value, win))
                } else {
                    let f: Function = helpers.get("decoRender")?;
                    let at = key(window, &row.session_id, &row.id);
                    f.call::<()>((id, at, value, win))
                }
            });
            let (weak, vm) = (self.me.clone(), vm.clone());
            let _ = std::thread::Builder::new()
                .name("plugins-v2-decoration".into())
                .spawn(move || {
                    if let Err(Waited::Fault(fault)) = wait(ran)
                        && let Some(me) = weak.upgrade()
                    {
                        me.fault(&plugin, &vm, &fault);
                    }
                });
        }
    }
}

impl Inner {
    /// Runs the queued custom-row asks, each in its plugin's VM, without
    /// waiting.
    fn pump_rows(&self) {
        let asks = std::mem::take(&mut *locked(&self.decorations.row_asks));
        for RowAsk {
            plugin,
            key,
            window,
        } in asks
        {
            let found = {
                let state = self.state();
                (state.plugins.get(&plugin)).and_then(|p| Some((p.vm.clone()?, p.grant.clone())))
            };
            let Some((vm, grant)) = found else { continue };
            let core = self.core.clone();
            let ran = vm.run_as(Entry::Event, "row", move |lua| {
                let helpers: Table = lua.named_registry_value(HELPERS_KEY)?;
                let win = window_handle(&core, lua, &grant, window)?;
                let f: Function = helpers.get("rowRender")?;
                f.call::<()>((key, window, win))
            });
            let (weak, vm) = (self.me.clone(), vm.clone());
            let _ = std::thread::Builder::new()
                .name("plugins-v2-row".into())
                .spawn(move || {
                    if let Err(Waited::Fault(fault)) = wait(ran)
                        && let Some(me) = weak.upgrade()
                    {
                        me.fault(&plugin, &vm, &fault);
                    }
                });
        }
    }
}

/// The newest of row `row` (of its thread), as the manager last showed it.
fn newest(now: &Rows, row: &ChatRow) -> Option<(ChatRow, u64)> {
    let key = (row.session_id.clone(), row.id.clone());
    locked(now).get(&key).map(|s| (s.row.clone(), s.since_ms))
}

/// A `ToolCall` from a tool row's call (`Sessions`' shape).
fn tool_value(lua: &Lua, entry: &Event, at_ms: u64) -> mlua::Result<Value> {
    use mlua::LuaSerdeExt;
    let Event::ToolCall {
        id, name, input, ..
    } = entry
    else {
        return Ok(Value::Nil);
    };
    let (kind, verb, target) = crate::services::sessions::tool_view(name, input);
    let t = lua.create_table()?;
    t.raw_set("Id", id.as_str())?;
    t.raw_set("Name", name.as_str())?;
    t.raw_set("Kind", kind)?;
    t.raw_set("Verb", verb)?;
    t.raw_set("Target", target)?;
    let subjects = lua.create_table()?;
    for s in crate::services::approvals::subjects(name, input) {
        subjects.raw_push(s)?;
    }
    t.raw_set("Subjects", subjects)?;
    t.raw_set("Input", lua.to_value(input)?)?;
    t.raw_set("AtMs", at_ms as f64)?;
    t.set_readonly(true);
    Ok(Value::Table(t))
}

/// The most of a result's output a `ToolResult` carries, as `Sessions`'.
const OUTPUT_CAP: usize = 4096;

/// A `ToolResult` from a tool row's result (`Sessions`' shape).
fn result_value(lua: &Lua, entry: &Event, duration_ms: Option<u64>) -> mlua::Result<Value> {
    let Event::ToolResult {
        output, is_error, ..
    } = entry
    else {
        return Ok(Value::Nil);
    };
    let summary = match (output.lines().count(), *is_error) {
        (_, true) => "error".to_string(),
        (0, _) => "no output".to_string(),
        (1, _) => "1 line".to_string(),
        (n, _) => format!("{n} lines"),
    };
    let mut end = output.len().min(OUTPUT_CAP);
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    let t = lua.create_table()?;
    t.raw_set("Summary", summary)?;
    t.raw_set("Output", &output[..end])?;
    t.raw_set("IsError", *is_error)?;
    t.raw_set("DurationMs", duration_ms.map(|ms| ms as f64))?;
    t.set_readonly(true);
    Ok(Value::Table(t))
}

/// A `ThinkingBlock` from a thinking row's block.
fn thinking_value(lua: &Lua, entry: &Event) -> mlua::Result<Value> {
    let Event::Thinking {
        id,
        text,
        duration_ms,
    } = entry
    else {
        return Ok(Value::Nil);
    };
    let t = lua.create_table()?;
    t.raw_set("Id", id.as_str())?;
    t.raw_set("Text", text.as_str())?;
    t.raw_set("DurationMs", duration_ms.map(|ms| ms as f64))?;
    t.set_readonly(true);
    Ok(Value::Table(t))
}

/// A `ChatRow` as the plugin sees it. `Live` and `Result` read the
/// newest of the row each time they are read; its content (`Tool`,
/// `Result`, `Thinking`) needs `sessions.read`. These are made when the
/// plugin first reads them: a long chat has thousands of rows, a call's
/// input can be a whole file, and each live value is asked again at
/// every change, so one nobody reads must cost nothing.
fn row_value(
    core: &super::wired::Core,
    lua: &Lua,
    grant: &Grant,
    row: &ChatRow,
    now: &Rows,
) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Id", row.id.as_str())?;
    t.raw_set("Kind", row.kind)?;
    let session = match session_handle(core, lua, grant, &row.session_id)? {
        Value::Nil => {
            let s = lua.create_table()?;
            s.raw_set("Id", row.session_id.as_str())?;
            Value::Table(s)
        }
        handle => handle,
    };
    t.raw_set("Session", session)?;
    if row.tool_kind == Some("agent") {
        t.raw_set("AgentId", row.id.as_str())?;
    }
    let reads = grant.has("Sessions", "read");
    let since_ms = newest(now, row).map_or_else(now_ms, |(_, ms)| ms);
    let (rows, first) = (Arc::clone(now), row.clone());
    let meta = lua.create_table()?;
    meta.raw_set(
        "__index",
        lua.create_function(move |lua, (t, field): (Table, Value)| {
            let Value::String(field) = field else {
                return Ok(Value::Nil);
            };
            let field = field.to_string_lossy();
            let made = lazy_field(lua, &field, &first, &rows, since_ms, reads)?;
            if !made.is_nil() {
                t.raw_set(field, &made)?;
            }
            Ok(made)
        })?,
    )?;
    t.set_metatable(Some(meta))?;
    Ok(Value::Table(t))
}

/// Field `field` of row `first`, for [`row_value`]: nil when the row has
/// none, or when it is content and the plugin may not read any (`reads`).
fn lazy_field(
    lua: &Lua,
    field: &str,
    first: &ChatRow,
    rows: &Rows,
    since_ms: u64,
    reads: bool,
) -> mlua::Result<Value> {
    let (now, row) = (Arc::clone(rows), first.clone());
    match (field, first.kind, &first.entry) {
        ("Live", ..) => {
            let live = lua.create_function(move |_, ()| {
                Ok(!newest(&now, &row).map_or(row.done, |(r, _)| r.done))
            })?;
            value::read_value(lua, live)
        }
        ("Tool", "tool", Some(entry)) if reads => tool_value(lua, &entry.0, since_ms),
        ("Result", "tool", _) if reads => {
            let result = lua.create_function(move |lua, ()| {
                let (row, since) = newest(&now, &row).unwrap_or((row.clone(), since_ms));
                match &row.result {
                    Some(entry) => {
                        let took = now_ms().saturating_sub(since);
                        result_value(lua, &entry.0, Some(took))
                    }
                    None => Ok(Value::Nil),
                }
            })?;
            value::read_value(lua, result)
        }
        ("Thinking", "thinking", Some(entry)) if reads => thinking_value(lua, &entry.0),
        _ => Ok(Value::Nil),
    }
}

/// `UI:Decorate(spec)`.
pub(super) fn decorate_fn(
    lua: &Lua,
    grant: &Arc<Grant>,
    me: &Weak<Inner>,
    decorate: Function,
) -> mlua::Result<Function> {
    let plugin = grant.plugin().to_string();
    let me = me.clone();
    lua.create_function(move |lua, (this, spec): (Value, Value)| {
        if !this.is_table() {
            return Err(colon("UI", "Decorate"));
        }
        let spec = spec_table(
            spec,
            "UI:Decorate",
            "{ Id = \"x\", Rows = \"tool\", Place = \"below\", Render = ... }",
        )?;
        let id: String = field(&spec, "DecorationSpec", "Id")?;
        if id.is_empty() || id.len() > 64 || id.contains(['/', '#', '|']) {
            return Err(bad_argument(format!(
                "DecorationSpec.Id {id:?} cannot name a view"
            )));
        }
        let rows = match spec.raw_get::<Value>("Rows")? {
            Value::String(s) => vec![s.to_str()?.to_string()],
            Value::Table(t) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
            _ => {
                return Err(bad_argument(
                    "DecorationSpec.Rows is a row kind or a list of them",
                ));
            }
        };
        let tool_kinds: Option<Vec<String>> = field(&spec, "DecorationSpec", "ToolKinds")?;
        let place: String = field(&spec, "DecorationSpec", "Place")?;
        // Checked before the helper keeps the spec: a refused one leaves
        // nothing behind.
        check_decoration(&plugin, &id, &rows, tool_kinds.as_deref(), &place)
            .map_err(bad_argument)?;
        let runtime = upgrade(&me)?;
        runtime.lasting(&plugin, "UI:Decorate", None)?;
        let (weak, p, i) = (me.clone(), plugin.clone(), id.clone());
        let publish = lua.create_function(move |lua, (at, tree): (String, Value)| {
            let node = to_node(lua, &tree, 0)?;
            if let Some(runtime) = weak.upgrade() {
                runtime.decoration_drawn(&p, &i, &at, node);
            }
            Ok(())
        })?;
        let destroy: Function = decorate.call((spec, publish))?;
        if let Err(why) = runtime.decorate(&plugin, &id, rows, tool_kinds, place) {
            destroy.call::<()>(())?;
            return Err(bad_argument(why));
        }
        let (weak, plugin) = (me.clone(), plugin.clone());
        handle(lua, move |_| {
            destroy.call::<()>(())?;
            if let Some(runtime) = weak.upgrade() {
                runtime.undecorate(&plugin, &id);
            }
            Ok(())
        })
    })
}

/// The thread a `Session` argument names: a Session handle, or a table
/// with its `Id` (a row's `Session` without `sessions.read`).
fn session_id(lua: &Lua, value: &Value, call: &str) -> mlua::Result<String> {
    if let Some(id) = crate::services::sessions::SessionsService::id_of(lua, value) {
        return Ok(id);
    }
    match value {
        Value::Table(t) => match t.raw_get::<Value>("Id")? {
            Value::String(id) => Ok(id.to_str()?.to_string()),
            _ => Err(bad_argument(format!("{call} takes a Session"))),
        },
        _ => Err(bad_argument(format!("{call} takes a Session"))),
    }
}

/// `UI:InsertRow(session, spec)`.
pub(super) fn insert_row_fn(
    lua: &Lua,
    grant: &Arc<Grant>,
    me: &Weak<Inner>,
    insert: Function,
) -> mlua::Result<Function> {
    let plugin = grant.plugin().to_string();
    let me = me.clone();
    lua.create_function(move |lua, (this, session, spec): (Value, Value, Value)| {
        if !this.is_table() {
            return Err(colon("UI", "InsertRow"));
        }
        let session = session_id(lua, &session, "UI:InsertRow")?;
        let spec = spec_table(
            spec,
            "UI:InsertRow",
            "session, { Id = \"x\", Render = ... }",
        )?;
        let id: String = field(&spec, "CustomRowSpec", "Id")?;
        if id.is_empty() || id.len() > 64 || id.contains(['/', '#', '|']) {
            return Err(bad_argument(format!(
                "CustomRowSpec.Id {id:?} cannot name a view"
            )));
        }
        let after: Option<String> = field(&spec, "CustomRowSpec", "After")?;
        let _: Function = field(&spec, "CustomRowSpec", "Render")?;
        let runtime = upgrade(&me)?;
        let (weak, p, i, s) = (me.clone(), plugin.clone(), id.clone(), session.clone());
        let publish = lua.create_function(move |lua, (window, tree): (u64, Value)| {
            let node = to_node(lua, &tree, 0)?;
            if let Some(runtime) = weak.upgrade() {
                runtime.row_drawn(&p, &i, &s, window, node);
            }
            Ok(())
        })?;
        let destroy: Function = insert.call((row_key(&id, &session), spec, publish))?;
        if let Err(why) = runtime.insert_row(&plugin, &id, &session, after) {
            destroy.call::<()>(())?;
            return Err(bad_argument(why));
        }
        let (weak, plugin) = (me.clone(), plugin.clone());
        handle(lua, move |_| {
            destroy.call::<()>(())?;
            if let Some(runtime) = weak.upgrade() {
                runtime.remove_row(&plugin, &id, &session);
            }
            Ok(())
        })
    })
}

/// `UI:Notice(session, text, level)`: a notice line in the thread's
/// transcript, as H7's own notices are.
pub(super) fn notice_fn(lua: &Lua, me: &Weak<Inner>) -> mlua::Result<Function> {
    let me = me.clone();
    lua.create_function(
        move |lua, (this, session, text, level): (Value, Value, String, Option<String>)| {
            if !this.is_table() {
                return Err(colon("UI", "Notice"));
            }
            let session = session_id(lua, &session, "UI:Notice")?;
            let level = match level.as_deref() {
                None | Some("info") => h7_protocol::Level::Info,
                Some("warn") => h7_protocol::Level::Warn,
                Some("error") => h7_protocol::Level::Error,
                Some(other) => {
                    return Err(bad_argument(format!(
                        "UI:Notice's level is \"info\", \"warn\" or \"error\", not {other:?}"
                    )));
                }
            };
            let hub = (upgrade(&me)?.hub.upgrade())
                .ok_or_else(|| thrown(UNAVAILABLE, "the server is stopping"))?;
            hub.publish(&session, vec![Event::Notice { text, level }]);
            Ok(())
        },
    )
}
