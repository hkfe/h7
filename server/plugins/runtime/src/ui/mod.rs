//! Plugin UI (spec 9.3): surfaces whose trees every client draws, and
//! `Input` (commands and keys). Both are local services: the bridge's
//! `h7:GetService("UI")` and `("Input")` call [`ui_table`] and
//! [`input_table`] once per VM.
//!
//! A surface's `Render` runs in a fresh inner scope of `h7.Root`; what it
//! returns is resolved by the helpers chunk (`helpers.luau`, 0.5's
//! `HELPERS`) and turned into a [`Node`]. [`flush`] draws a surface again
//! when it is new, when the plugin asked (`Refresh`, an event it handled),
//! or when any reactive value of the VM changed since the last flush (the
//! graph's epoch moved). The differ ([`Views`]) then sends only the
//! surfaces whose tree really changed, as [`Outgoing::View`].
//!
//! Panels (spec 9.6, [`panel`]) are the other way a plugin shows data: a
//! title and elements of fixed kinds, set whole with `UI:SetPanel` and
//! sent as [`Outgoing::Panel`] only when they changed.
//!
//! The state lives in the VM's app data. No app data reference and no
//! `RefCell` borrow is held while Lua runs: a Render or a handler may call
//! `h7:GetService` (which sets app data) or `UI:Surface` (which changes
//! the surfaces), and a borrow held across it would panic and kill the VM.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Instant;

use mlua::{AnyUserData, Function, Lua, LuaSerdeExt, ObjectLike, RegistryKey, Table, Value};

use crate::error::{INTERNAL, bad_argument, thrown};
use crate::glue::{JSON_ENTRIES, field, receiver};
use crate::outbox::{Outbox, Outgoing, ViewUpdate};
use crate::rt::Vm;
use crate::rt::reactive::{self, ReadValue};
use crate::view::{Node, Recompute, RecomputeLimit, Views};

mod panel;

pub use panel::{
    KINDS as PANEL_KINDS, MAX_COLUMNS, MAX_ELEMENTS, MAX_OPTIONS, MAX_PANEL_BYTES, MAX_PANELS,
    MAX_ROWS, MAX_TEXT, TONES,
};

/// How deep a plugin's view may nest. Below the wire's own limit
/// ([`crate::view::MAX_DEPTH`]), as in 0.5.
pub const MAX_DEPTH: usize = 64;

/// How many entries one draw of a surface may hold: its nodes and every
/// table entry of their props, counted together (a table used as a prop
/// of many nodes counts once per node, as each node is converted).
pub const VIEW_ENTRIES: usize = JSON_ENTRIES;

/// The longest surface Title, in bytes.
pub const MAX_TITLE: usize = 256;

/// How many surfaces one VM may hold at once (a replaced id counts once).
pub const MAX_SURFACES: usize = 64;

/// The longest command or key name, in bytes.
pub const MAX_NAME: usize = 64;

/// How many commands, and how many keys, one VM may register.
pub const MAX_HANDLERS: usize = 256;

/// Where a surface shows.
pub const PLACES: [&str; 7] = [
    "status", "top", "split", "float", "screen", "panel", "toast",
];

/// The components `UI` offers: 0.5's 23 and `Button`. On the wire a
/// component is named in snake_case (`text`, `key_hint`), like its props.
pub const COMPONENTS: [&str; 24] = [
    "Text",
    "Row",
    "Column",
    "Stack",
    "Box",
    "Spacer",
    "Badge",
    "KeyHint",
    "Time",
    "Spinner",
    "Progress",
    "Markdown",
    "Code",
    "Diff",
    "List",
    "Table",
    "Tree",
    "Tabs",
    "Form",
    "TextField",
    "NumberField",
    "Toggle",
    "Select",
    "Button",
];

/// The types of `UI` and `Input` a plugin writes against.
pub const UI_D_LUAU: &str = include_str!("../../types/UI.d.luau");

const HELPERS: &str = include_str!("helpers.luau");

const SURFACE_USAGE: &str =
    "UI:Surface takes a table: UI:Surface({ Id = ..., Title = ..., Place = ..., Render = ... })";

/// What a client shows a surface with, besides its tree.
#[derive(Clone, PartialEq)]
struct Header {
    title: String,
    place: String,
    order: f64,
}

struct Surface {
    /// Tells this surface from a later one with the same id, for handles.
    serial: u64,
    header: Header,
    render: RegistryKey,
    /// The last draw: `{ scope = <its scope>, map = <nodes by path> }`.
    /// Destroying the scope ends what the render made.
    live: Option<RegistryKey>,
    /// Draw again at the next flush.
    dirty: bool,
    /// `Remove` was called: take it down at the next flush.
    removed: bool,
    limit: RecomputeLimit,
}

/// A command or key handler, with the serial its handle knows it by.
struct Handler {
    serial: u64,
    run: RegistryKey,
}

struct Ui {
    /// The table `helpers.luau` returns.
    helpers: RegistryKey,
    surfaces: RefCell<BTreeMap<String, Surface>>,
    views: RefCell<Views>,
    /// The header each surface clients show was last sent with. A
    /// surface with no entry is not shown. A replacement with a new
    /// header but the same tree is sent again because of it.
    shown: RefCell<BTreeMap<String, Header>>,
    /// The reactive epoch as the last flush left it.
    seen: Cell<u64>,
    serial: Cell<u64>,
    commands: RefCell<BTreeMap<String, Handler>>,
    keys: RefCell<BTreeMap<String, Handler>>,
    /// The last panel sent for each id (the panel differ). An id with no
    /// entry has no panel.
    panels: RefCell<BTreeMap<String, crate::outbox::PanelOut>>,
}

impl Ui {
    fn next_serial(&self) -> u64 {
        let n = self.serial.get() + 1;
        self.serial.set(n);
        n
    }

    fn helper(&self, lua: &Lua, name: &str) -> mlua::Result<Function> {
        let helpers: Table = lua.registry_value(&self.helpers)?;
        helpers.raw_get(name)
    }
}

/// The VM's UI state, if `UI` or `Input` was asked for. The app data
/// reference is dropped before this returns.
fn state(lua: &Lua) -> Option<Rc<Ui>> {
    lua.app_data_ref::<Rc<Ui>>().map(|ui| Rc::clone(&ui))
}

/// The VM's UI state, made on first use: loads the helpers chunk.
fn ensure(lua: &Lua) -> mlua::Result<Rc<Ui>> {
    if let Some(ui) = state(lua) {
        return Ok(ui);
    }
    let peek = lua.create_function(|_, value: Value| {
        if let Value::UserData(ud) = &value
            && ud.is::<ReadValue>()
        {
            return ud.call_method::<Value>("Get", ());
        }
        Ok(value)
    })?;
    let helpers: Table = lua
        .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
        .set_name("=h7/ui")
        .call(peek)?;
    let ui = Rc::new(Ui {
        helpers: lua.create_registry_value(helpers)?,
        surfaces: RefCell::default(),
        views: RefCell::default(),
        shown: RefCell::default(),
        seen: Cell::new(0),
        serial: Cell::new(0),
        commands: RefCell::default(),
        keys: RefCell::default(),
        panels: RefCell::default(),
    });
    lua.try_set_app_data(Rc::clone(&ui))
        .map_err(|_| thrown(INTERNAL, "the UI state cannot be set up while H7 reads it"))?;
    Ok(ui)
}

/// An address segment (Plan 1A): the surface becomes `view/<id>`.
fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
}

/// `h7:GetService("UI")`: the component constructors, `Surface`,
/// `SetPanel` and `RemovePanel`. A `bridge::LocalFn`; there is no
/// generated `UI` table to extend.
pub fn ui_table(lua: &Lua, _generated: Option<Table>) -> mlua::Result<Table> {
    let ui = ensure(lua)?;
    let table = lua.create_table()?;
    let node: Function = ui.helper(lua, "node")?;
    for kind in COMPONENTS {
        let node = node.clone();
        table.raw_set(
            kind,
            lua.create_function(move |_, props: Value| node.call::<Value>((kind, props)))?,
        )?;
    }
    let handle = table.to_pointer() as usize;
    table.raw_set(
        "Surface",
        lua.create_function(move |lua, (this, spec): (Value, Value)| {
            receiver(&this, handle, "UI", "Surface")?;
            surface(lua, spec)
        })?,
    )?;
    table.raw_set(
        "SetPanel",
        lua.create_function(move |lua, (this, id, spec): (Value, Value, Value)| {
            receiver(&this, handle, "UI", "SetPanel")?;
            panel::set(lua, id, spec)
        })?,
    )?;
    table.raw_set(
        "RemovePanel",
        lua.create_function(move |lua, (this, id): (Value, Value)| {
            receiver(&this, handle, "UI", "RemovePanel")?;
            panel::remove(lua, id)
        })?,
    )?;
    table.set_readonly(true);
    Ok(table)
}

/// `UI:Surface(spec)`.
fn surface(lua: &Lua, spec: Value) -> mlua::Result<Table> {
    let Value::Table(spec) = spec else {
        return Err(bad_argument(SURFACE_USAGE));
    };
    let id: String = field(&spec, "SurfaceSpec", "Id")?;
    if !valid_id(&id) {
        return Err(bad_argument(format!(
            "UI:Surface: Id is one address segment (A-Z a-z 0-9 - _ . ~), got {id:?}"
        )));
    }
    let place: String = field(&spec, "SurfaceSpec", "Place")?;
    if !PLACES.contains(&place.as_str()) {
        return Err(bad_argument(format!(
            "UI:Surface: Place is one of {}, got {place:?}",
            PLACES.join(", ")
        )));
    }
    let render: Function = field(&spec, "SurfaceSpec", "Render")?;
    let title: String = field(&spec, "SurfaceSpec", "Title")?;
    if title.len() > MAX_TITLE {
        return Err(bad_argument(format!(
            "UI:Surface: Title is at most {MAX_TITLE} bytes, got {}",
            title.len()
        )));
    }
    let order: Option<f64> = field(&spec, "SurfaceSpec", "Order")?;
    let order = order.unwrap_or(0.0);
    if !order.is_finite() {
        return Err(bad_argument(format!(
            "UI:Surface: Order is a finite number, got {order}"
        )));
    }
    let ui = ensure(lua)?;
    {
        let surfaces = ui.surfaces.borrow();
        if !surfaces.contains_key(&id) && surfaces.len() >= MAX_SURFACES {
            return Err(bad_argument(format!(
                "UI:Surface: a plugin has at most {MAX_SURFACES} surfaces; Remove one first"
            )));
        }
    }
    let render = lua.create_registry_value(render)?;
    let serial = ui.next_serial();
    {
        let mut surfaces = ui.surfaces.borrow_mut();
        // A replaced surface keeps its last draw until the new one draws
        // (clients still show it), and its recompute limit.
        let (live, limit) = match surfaces.remove(&id) {
            Some(old) => (old.live, old.limit),
            None => (None, RecomputeLimit::default()),
        };
        surfaces.insert(
            id.clone(),
            Surface {
                serial,
                header: Header {
                    title,
                    place,
                    order,
                },
                render,
                live,
                dirty: true,
                removed: false,
                limit,
            },
        );
    }
    surface_handle(lua, id, serial)
}

/// The handle `UI:Surface` returns. Once a newer surface took the id, it
/// does nothing.
fn surface_handle(lua: &Lua, id: String, serial: u64) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    let at = handle.to_pointer() as usize;
    let mark = |set: fn(&mut Surface), method: &'static str| {
        let id = id.clone();
        lua.create_function(move |lua, this: Value| {
            receiver(&this, at, "Surface", method)?;
            if let Some(ui) = state(lua) {
                let mut surfaces = ui.surfaces.borrow_mut();
                if let Some(s) = surfaces.get_mut(&id).filter(|s| s.serial == serial) {
                    set(s);
                }
            }
            Ok(())
        })
    };
    handle.raw_set("Remove", mark(|s| s.removed = true, "Remove")?)?;
    handle.raw_set("Refresh", mark(|s| s.dirty = true, "Refresh")?)?;
    handle.set_readonly(true);
    Ok(handle)
}

/// What [`flush`] does with one surface.
enum Step {
    Skip,
    Remove { header: Header },
    Draw { serial: u64, render: Function },
}

/// Draws the surfaces that need it, in id order, and posts the trees
/// that changed. Returns how many it posted. A surface over its
/// recompute limit stays dirty for the next frame ([`pending`]). A
/// Render that fails keeps the surface's last tree and is not retried
/// until something changes again; the other surfaces still draw, and the
/// first error is returned once they did.
pub fn flush(lua: &Lua) -> mlua::Result<usize> {
    let Some(ui) = state(lua) else {
        return Ok(0);
    };
    let now = Instant::now();
    let moved = reactive::epoch(lua) != ui.seen.get();
    let ids: Vec<String> = ui.surfaces.borrow().keys().cloned().collect();
    let mut posted = 0;
    let mut failed = None;
    for id in ids {
        match step(lua, &ui, &id, now, moved) {
            Ok(true) => posted += 1,
            Ok(false) => {}
            Err(err) => {
                Vm::note(lua, &err);
                if failed.is_none() {
                    failed = Some(err);
                }
            }
        }
    }
    // Read after the renders: what they made moved the epoch too.
    ui.seen.set(reactive::epoch(lua));
    match failed {
        Some(err) => Err(err),
        None => Ok(posted),
    }
}

/// One surface's part of [`flush`]: whether it posted.
fn step(lua: &Lua, ui: &Ui, id: &str, now: Instant, moved: bool) -> mlua::Result<bool> {
    let plan = {
        let mut surfaces = ui.surfaces.borrow_mut();
        let removed = surfaces.get(id).map(|s| s.removed);
        match removed {
            None => Step::Skip,
            // Taken out of `surfaces` only once its removal went out.
            Some(true) => match surfaces.get(id) {
                Some(s) => Step::Remove {
                    header: s.header.clone(),
                },
                None => Step::Skip,
            },
            Some(false) => match surfaces.get_mut(id) {
                None => Step::Skip,
                Some(s) => {
                    let draw = if s.limit.due(now) {
                        true
                    } else if s.dirty || moved {
                        matches!(s.limit.request(now), Recompute::Now)
                    } else {
                        false
                    };
                    if draw {
                        s.dirty = false;
                        Step::Draw {
                            serial: s.serial,
                            render: lua.registry_value(&s.render)?,
                        }
                    } else {
                        if moved {
                            // Over its limit: draw at the next frame.
                            s.dirty = true;
                        }
                        Step::Skip
                    }
                }
            },
        }
    };
    match plan {
        Step::Skip => Ok(false),
        Step::Remove { header } => {
            let shown = ui.views.borrow().tree(id).is_some() || ui.shown.borrow().contains_key(id);
            if shown {
                // Not sent (a full backlog): it stays removed, and pending,
                // so the next flush tries again.
                Outbox::post(
                    lua,
                    Outgoing::View(Box::new(ViewUpdate {
                        surface: id.to_string(),
                        title: header.title,
                        place: header.place,
                        order: header.order,
                        tree: None,
                    })),
                )?;
            }
            ui.views.borrow_mut().render(id, None);
            ui.shown.borrow_mut().remove(id);
            let gone = ui.surfaces.borrow_mut().remove(id);
            if let Some(live) = gone.and_then(|s| s.live) {
                destroy(lua, &live)?;
            }
            Ok(shown)
        }
        Step::Draw { serial, render } => draw(lua, ui, id, serial, render),
    }
}

/// Runs a surface's Render in a new inner scope of `h7.Root`, keeps the
/// draw, ends the last one, and posts the tree if it changed.
fn draw(lua: &Lua, ui: &Ui, id: &str, serial: u64, render: Function) -> mlua::Result<bool> {
    let root = lua.create_userdata(reactive::root(lua)?)?;
    let scope: AnyUserData = root.call_method("Inner", ())?;
    let map = lua.create_table()?;
    let drawn = render.call::<Value>(scope.clone()).and_then(|out| {
        let tree: Value = ui.helper(lua, "tree")?.call((out, map.clone()))?;
        let mut left = VIEW_ENTRIES;
        to_node(lua, &tree, 0, &mut left)
    });
    let node = match drawn {
        Ok(node) => node,
        Err(err) => {
            end_scope(lua, &scope);
            return Err(err);
        }
    };
    let st = lua.create_table()?;
    st.raw_set("scope", scope.clone())?;
    st.raw_set("map", map)?;
    let key = lua.create_registry_value(st)?;
    let kept = {
        let mut surfaces = ui.surfaces.borrow_mut();
        match surfaces.get_mut(id) {
            // The Render replaced its own surface: the new one draws next.
            Some(s) if s.serial == serial => Some((s.live.replace(key), s.header.clone())),
            _ => None,
        }
    };
    let Some((old, header)) = kept else {
        end_scope(lua, &scope);
        return Ok(false);
    };
    let tree = node.as_ref().map(Node::to_json);
    let change = ui.views.borrow_mut().render(id, node);
    // What clients should show next to what they were last sent: a new
    // Title, Place or Order goes out even when the tree is the same.
    let want = tree.is_some().then(|| header.clone());
    let stale = ui.shown.borrow().get(id) != want.as_ref();
    let posted = if change.is_some() || stale {
        let sent = Outbox::post(
            lua,
            Outgoing::View(Box::new(ViewUpdate {
                surface: id.to_string(),
                title: header.title,
                place: header.place,
                order: header.order,
                tree,
            })),
        );
        match sent {
            Ok(()) => {
                let mut shown = ui.shown.borrow_mut();
                if let Some(header) = want {
                    shown.insert(id.to_string(), header);
                } else {
                    shown.remove(id);
                }
                Ok(true)
            }
            Err(err) => {
                // Not sent: forget the tree, so that the next draw (at the
                // next frame) sends it whole.
                ui.views.borrow_mut().render(id, None);
                if let Some(s) = ui.surfaces.borrow_mut().get_mut(id) {
                    s.dirty = true;
                }
                Err(err)
            }
        }
    } else {
        Ok(false)
    };
    // The last draw ends whether or not this one went out.
    if let Some(old) = old {
        match (&posted, destroy(lua, &old)) {
            (Ok(_), Err(err)) => return Err(err),
            (Err(_), Err(err)) => Vm::note(lua, &err),
            (_, Ok(())) => {}
        }
    }
    posted
}

/// Ends a draw: destroys the scope its Render ran in.
fn destroy(lua: &Lua, live: &RegistryKey) -> mlua::Result<()> {
    let st: Table = lua.registry_value(live)?;
    let scope: AnyUserData = st.raw_get("scope")?;
    scope.call_method::<()>("Destroy", ())
}

/// Destroys `scope` after a failed draw, whose own error is the one kept.
fn end_scope(lua: &Lua, scope: &AnyUserData) {
    if let Err(err) = scope.call_method::<()>("Destroy", ()) {
        Vm::note(lua, &err);
    }
}

/// A resolved tree (`{ t, k, p, c }`, from `helpers.tree`) as a [`Node`]:
/// the component and prop names in snake_case, functions and other
/// values JSON has no form for left out. Not a table: no node. `left` is
/// what is left of the draw's [`VIEW_ENTRIES`]; the root is at depth 0,
/// as in `helpers.luau`.
fn to_node(lua: &Lua, value: &Value, depth: usize, left: &mut usize) -> mlua::Result<Option<Node>> {
    let Value::Table(table) = value else {
        return Ok(None);
    };
    if depth > MAX_DEPTH {
        return Err(bad_argument(format!(
            "a view nests more than {MAX_DEPTH} deep"
        )));
    }
    take(left)?;
    let kind = match table.raw_get::<Value>("t")? {
        Value::String(s) => Some(s.to_str()?.to_string()),
        _ => None,
    };
    let Some(kind) = kind.filter(|k| COMPONENTS.contains(&k.as_str())) else {
        return Err(bad_argument(format!(
            "a view node is one of the UI components ({})",
            COMPONENTS.join(", ")
        )));
    };
    let mut node = Node::new(snake_case(&kind));
    node.k = table.raw_get("k")?;
    if let Some(props) = table.raw_get::<Option<Table>>("p")? {
        for pair in props.pairs::<String, Value>() {
            let (key, value) = pair?;
            if matches!(
                value,
                Value::Function(_)
                    | Value::UserData(_)
                    | Value::Thread(_)
                    | Value::LightUserData(_)
            ) {
                continue;
            }
            take(left)?;
            charge(&value, left)?;
            let json: serde_json::Value = lua
                .from_value(value)
                .map_err(|err| bad_argument(format!("UI.{kind} prop {key}: {err}")))?;
            node.p.insert(snake_case(&key), json);
        }
    }
    if let Some(children) = table.raw_get::<Option<Table>>("c")? {
        for child in children.sequence_values::<Value>() {
            if let Some(child) = to_node(lua, &child?, depth + 1, left)? {
                node.c.push(child);
            }
        }
    }
    Ok(Some(node))
}

/// Takes one entry from what is left of a draw's [`VIEW_ENTRIES`].
fn take(left: &mut usize) -> mlua::Result<()> {
    if *left == 0 {
        return Err(bad_argument(format!(
            "a view has more than {VIEW_ENTRIES} entries"
        )));
    }
    *left -= 1;
    Ok(())
}

/// Takes the table entries in `value` from `left`, before `from_value`
/// converts it, as `glue::check_json_size` does for one value. A table
/// reached twice counts twice. A table that holds itself, or one nested
/// deeper than the conversion's own limit, is not walked further: the
/// conversion refuses it.
fn charge(value: &Value, left: &mut usize) -> mlua::Result<()> {
    fn walk(
        value: &Value,
        left: &mut usize,
        path: &mut Vec<*const std::ffi::c_void>,
    ) -> mlua::Result<()> {
        let Value::Table(table) = value else {
            return Ok(());
        };
        let at = table.to_pointer();
        if path.len() >= DEPTH || path.contains(&at) {
            return Ok(());
        }
        path.push(at);
        table.for_each(|_: Value, value: Value| {
            take(left)?;
            walk(&value, left, path)
        })?;
        path.pop();
        Ok(())
    }
    /// mlua's `recursion_limit`.
    const DEPTH: usize = 128;
    walk(value, left, &mut Vec::new())
}

/// `BorderColor` as the wire names it: `border_color`.
fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Surfaces that still need a flush: new or dirty ones (also those over
/// their recompute limit), removed ones not yet taken down, and every
/// live one once a reactive value changed. 0 when the UI was never used.
/// The plugin actor flushes again at the next frame while it is not 0.
pub fn pending(lua: &Lua) -> usize {
    let Some(ui) = state(lua) else {
        return 0;
    };
    let moved = reactive::epoch(lua) != ui.seen.get();
    ui.surfaces
        .borrow()
        .values()
        .filter(|s| s.removed || s.dirty || moved)
        .count()
}

/// A client's event on a surface's node: `kind` (`activate`, `select`,
/// `toggle`, `submit`, `change`, `key`) with `value`, at `path` (child
/// indices joined by dots, `""` for the root) of the tree last drawn. Runs
/// the node's handler (or sets its two-way Value) and draws the surface
/// again at the next flush. An unknown surface, or a node with nothing
/// for `kind`, is an `h7/bad_argument`: the client's mistake, not the
/// plugin's.
pub fn act(
    lua: &Lua,
    surface: &str,
    path: &str,
    kind: &str,
    value: serde_json::Value,
) -> mlua::Result<()> {
    let no_surface = || bad_argument(format!("no surface {surface:?}"));
    let no_handler = || {
        bad_argument(format!(
            "the surface {surface:?} has no {kind} handler at {path:?}"
        ))
    };
    let ui = state(lua).ok_or_else(no_surface)?;
    let map: Table = {
        let surfaces = ui.surfaces.borrow();
        let s = surfaces
            .get(surface)
            .filter(|s| !s.removed)
            .ok_or_else(no_surface)?;
        let live = s.live.as_ref().ok_or_else(no_handler)?;
        let st: Table = lua.registry_value(live)?;
        st.raw_get("map")?
    };
    let value = reactive::from_json(lua, &value)?;
    let event = ui.helper(lua, "event")?;
    if !event.call::<bool>((map, path, kind, value))? {
        return Err(no_handler());
    }
    if let Some(s) = ui.surfaces.borrow_mut().get_mut(surface) {
        s.dirty = true;
    }
    Ok(())
}

/// Forgets every surface, panel, command and key (the plugin stopped) and
/// ends their scopes. Returns the surfaces it had, drawn or not, in id
/// order. Panels need no removal: the plugin's start and stop entries
/// remove its whole subtree.
pub fn clear(lua: &Lua) -> Vec<String> {
    let Some(ui) = state(lua) else {
        return Vec::new();
    };
    let surfaces = std::mem::take(&mut *ui.surfaces.borrow_mut());
    let drawn = ui.views.borrow_mut().clear();
    ui.shown.borrow_mut().clear();
    ui.commands.borrow_mut().clear();
    ui.keys.borrow_mut().clear();
    ui.panels.borrow_mut().clear();
    ui.seen.set(0);
    let mut ids: BTreeSet<String> = drawn.into_iter().collect();
    for (id, s) in surfaces {
        if let Some(live) = s.live
            && let Err(err) = destroy(lua, &live)
        {
            Vm::note(lua, &err);
        }
        ids.insert(id);
    }
    ids.into_iter().collect()
}

#[derive(Clone, Copy)]
enum Which {
    Commands,
    Keys,
}

impl Which {
    fn of(self, ui: &Ui) -> &RefCell<BTreeMap<String, Handler>> {
        match self {
            Which::Commands => &ui.commands,
            Which::Keys => &ui.keys,
        }
    }
}

/// `h7:GetService("Input")`: `Command` and `Key`. A `bridge::LocalFn`.
/// Whether the manifest declares a command or key is the host's check.
pub fn input_table(lua: &Lua, _generated: Option<Table>) -> mlua::Result<Table> {
    ensure(lua)?;
    let table = lua.create_table()?;
    let handle = table.to_pointer() as usize;
    for (method, which) in [("Command", Which::Commands), ("Key", Which::Keys)] {
        table.raw_set(
            method,
            lua.create_function(move |lua, (this, name, run): (Value, Value, Value)| {
                receiver(&this, handle, "Input", method)?;
                register(lua, method, which, name, run)
            })?,
        )?;
    }
    table.set_readonly(true);
    Ok(table)
}

/// `Input:Command(name, run)` and `Input:Key(name, run)`: a second
/// handler for a name replaces the first.
fn register(lua: &Lua, method: &str, which: Which, name: Value, run: Value) -> mlua::Result<Table> {
    let usage = || {
        bad_argument(format!(
            "Input:{method} takes a name and a function: Input:{method}(\"name\", function(inv) ... end)"
        ))
    };
    let name = match name {
        Value::String(s) => s.to_str()?.to_string(),
        _ => return Err(usage()),
    };
    let Value::Function(run) = run else {
        return Err(usage());
    };
    if name.is_empty() {
        return Err(usage());
    }
    if name.len() > MAX_NAME {
        return Err(bad_argument(format!(
            "Input:{method}: a name is at most {MAX_NAME} bytes, got {}",
            name.len()
        )));
    }
    let ui = ensure(lua)?;
    {
        let handlers = which.of(&ui).borrow();
        if !handlers.contains_key(&name) && handlers.len() >= MAX_HANDLERS {
            return Err(bad_argument(format!(
                "Input:{method}: a plugin registers at most {MAX_HANDLERS}; Remove one first"
            )));
        }
    }
    let serial = ui.next_serial();
    let run = lua.create_registry_value(run)?;
    which
        .of(&ui)
        .borrow_mut()
        .insert(name.clone(), Handler { serial, run });
    let handle = lua.create_table()?;
    let at = handle.to_pointer() as usize;
    handle.raw_set(
        "Remove",
        lua.create_function(move |lua, this: Value| {
            receiver(&this, at, "Handle", "Remove")?;
            if let Some(ui) = state(lua) {
                let mut handlers = which.of(&ui).borrow_mut();
                if handlers.get(&name).is_some_and(|h| h.serial == serial) {
                    handlers.remove(&name);
                }
            }
            Ok(())
        })?,
    )?;
    handle.set_readonly(true);
    Ok(handle)
}

/// Runs command `name`'s handler with `{ Args = args, Thread = thread }`.
/// False when the plugin registered none.
pub fn command(lua: &Lua, name: &str, args: &str, thread: Option<&str>) -> mlua::Result<bool> {
    invoke(lua, Which::Commands, name, Some(args), thread)
}

/// Runs key action `action`'s handler with `{ Thread = thread }`. False
/// when the plugin registered none.
pub fn key(lua: &Lua, action: &str, thread: Option<&str>) -> mlua::Result<bool> {
    invoke(lua, Which::Keys, action, None, thread)
}

fn invoke(
    lua: &Lua,
    which: Which,
    name: &str,
    args: Option<&str>,
    thread: Option<&str>,
) -> mlua::Result<bool> {
    let Some(ui) = state(lua) else {
        return Ok(false);
    };
    let run: Function = {
        let handlers = which.of(&ui).borrow();
        match handlers.get(name) {
            Some(handler) => lua.registry_value(&handler.run)?,
            None => return Ok(false),
        }
    };
    let inv = lua.create_table()?;
    if let Some(args) = args {
        inv.raw_set("Args", args)?;
    }
    if let Some(thread) = thread {
        inv.raw_set("Thread", thread)?;
    }
    run.call::<()>(inv)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_one_address_segment() {
        assert!(valid_id("branch"));
        assert!(valid_id("a-b_c.d~e9"));
        assert!(!valid_id(""));
        assert!(!valid_id("git/branch"));
        assert!(!valid_id("a b"));
        assert!(!valid_id(&"x".repeat(129)));
    }

    #[test]
    fn names_go_on_the_wire_in_snake_case() {
        assert_eq!(snake_case("Text"), "text");
        assert_eq!(snake_case("KeyHint"), "key_hint");
        assert_eq!(snake_case("BorderColor"), "border_color");
        assert_eq!(snake_case("id"), "id");
    }

    #[test]
    fn the_helpers_hold_no_window_code() {
        for gone in ["helpers.float", "helpers.segment", "helpers.decorate"] {
            assert!(!HELPERS.contains(gone), "{gone}");
        }
        assert!(HELPERS.contains("MAX_DEPTH"));
    }
}
