//! Plugin UI (spec 9.6): mounts whose trees every client draws natively,
//! accents, panels, and `Input` (commands and keys). All are local
//! services: the bridge's `h7:GetService("UI")` and `("Input")` call
//! [`ui_table`] and [`input_table`] once per VM.
//!
//! A mount's `Render` runs in a fresh inner scope of `h7.Root`; what it
//! returns is resolved by the helpers chunk (`helpers.luau`) and checked
//! and turned into the `UiNode`s of the mount's `Mount` node by [`tree`].
//! [`flush`] draws a mount again when it is new, when the plugin asked
//! (`Refresh`, an event it handled), or when any reactive value of the VM
//! changed since the last flush (the graph's epoch moved), within the
//! VM's [`RecomputeLimit`]. A mount goes out as [`Outgoing::Mount`] only
//! when it differs from the last one sent: an unchanged tree is never
//! sent.
//!
//! Accents ([`accent`]) and panels ([`panel`]) are set whole and sent
//! only when they changed. A panel goes out as a listed screen mount
//! whose id starts with [`PANEL_PREFIX`].
//!
//! Intents ([`intent`], contract spec 5.4) ask one window to open, focus
//! or close a view, to ask the person, or to show a reply or a note.
//! Handlers run as tasks that carry their caller, so what they send and
//! the mounts they make go to the window that ran them.
//!
//! The state lives in the VM's app data. No app data reference and no
//! `RefCell` borrow is held while Lua runs: a Render or a handler may call
//! `h7:GetService` (which sets app data) or `UI:Mount` (which changes
//! the mounts), and a borrow held across it would panic and kill the VM.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Instant;

use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugins::{UiShow, UiSlot};
use mlua::{AnyUserData, Function, Lua, LuaSerdeExt, ObjectLike, RegistryKey, Table, Value};

use crate::error::{INTERNAL, bad_argument, thrown};
use crate::glue::{field, receiver};
use crate::outbox::{AccentOut, MountOut, Outbox, Outgoing};
use crate::rt::Vm;
use crate::rt::reactive::{self, ReadValue};
use crate::view::{Recompute, RecomputeLimit};

mod accent;
pub mod intent;
mod panel;
mod tree;

pub use accent::{COLOR_TONES, MAX_ACCENTS, MAX_WORDS};
pub use panel::{
    KINDS as PANEL_KINDS, MAX_COLUMNS, MAX_ELEMENTS, MAX_OPTIONS, MAX_PANEL_BYTES, MAX_PANEL_ID,
    MAX_PANELS, MAX_ROWS, MAX_TEXT, PANEL_PREFIX, TONES as PANEL_TONES,
};
pub use tree::{
    CHARTS, COMPONENTS, MAX_ENTRIES, MAX_GRID, MAX_KEY, MAX_MOUNT_TEXT, MAX_NODES, MOTIONS, TONES,
};

/// How many levels a mount's tree has at most, the root counting as one
/// (spec 9.6).
pub const MAX_DEPTH: usize = 64;

/// The longest mount Title, in bytes.
pub const MAX_TITLE: usize = 256;

/// The longest `problem` a mount carries, in bytes: the start of the
/// error's first line.
pub const MAX_PROBLEM: usize = 512;

/// The longest mount Target, in bytes.
pub const MAX_TARGET: usize = 1024;

/// How many mounts one VM may hold at once (a replaced id counts once).
pub const MAX_MOUNTS: usize = 64;

/// The longest command or key name, in bytes.
pub const MAX_NAME: usize = 64;

/// How many commands, and how many keys, one VM may register.
pub const MAX_HANDLERS: usize = 256;

/// Where a mount shows (spec 9.6), in `UiSlot` order.
pub const SLOTS: [&str; 6] = ["screen", "sidebar", "status", "toast", "decoration", "card"];

/// When a screen mount shows, in `UiShow` order.
pub const SHOWS: [&str; 3] = ["listed", "now", "idle"];

/// The event kinds a client sends (`plugin.ui_event`).
pub const EVENTS: [&str; 5] = ["press", "toggle", "select", "change", "submit"];

/// The events a window feeds a picker provider's mount with (plugin API
/// v3 9.3). Its `OnAsk` hears them; nothing it does answers the ask.
pub const ASK_EVENTS: [&str; 3] = ["ask_shown", "ask_query", "ask_highlight"];

/// The types of `UI` and `Input` a plugin writes against.
pub const UI_D_LUAU: &str = include_str!("../../types/UI.d.luau");

const HELPERS: &str = include_str!("helpers.luau");

const MOUNT_USAGE: &str =
    "UI:Mount takes a table: UI:Mount({ Id = ..., Slot = ..., Render = function(scope) ... end })";

/// The fields `UI:Mount` takes.
const MOUNT_FIELDS: [&str; 11] = [
    "Id", "Slot", "Title", "Order", "Show", "Target", "At", "Render", "To", "OnClose", "OnAsk",
];

/// Where and how a mount shows, besides its tree.
#[derive(Clone, PartialEq)]
struct Header {
    slot: UiSlot,
    show: UiShow,
    title: String,
    order: f64,
    target: String,
    at: u64,
    /// The one window that draws it; empty for every window.
    client: String,
}

struct Mount {
    /// Tells this mount from a later one with the same id, for handles.
    serial: u64,
    header: Header,
    render: RegistryKey,
    /// The last draw: `{ scope = <its scope>, map = <nodes by path> }`.
    /// Destroying the scope ends what the render made.
    live: Option<RegistryKey>,
    /// Draw again at the next flush.
    dirty: bool,
    /// `Remove` or `UI:Unmount` was called: take it down at the next flush.
    removed: bool,
    limit: RecomputeLimit,
    /// Runs when the person closes it, or when its window's session ends.
    on_close: Option<RegistryKey>,
    /// Hears the ask a window shows in it ([`ASK_EVENTS`]).
    on_ask: Option<RegistryKey>,
}

/// A command or key handler, with the serial its handle knows it by.
struct Handler {
    serial: u64,
    run: RegistryKey,
}

struct Ui {
    /// The table `helpers.luau` returns.
    helpers: RegistryKey,
    mounts: RefCell<BTreeMap<String, Mount>>,
    /// The mount clients were last sent for each id. A mount with no
    /// entry is not shown.
    shown: RefCell<BTreeMap<String, MountOut>>,
    /// The reactive epoch as the last flush left it.
    seen: Cell<u64>,
    serial: Cell<u64>,
    commands: RefCell<BTreeMap<String, Handler>>,
    keys: RefCell<BTreeMap<String, Handler>>,
    /// Command argument completers, by command (`Input:Complete`).
    completers: RefCell<BTreeMap<String, Handler>>,
    /// The last panel sent for each id (the panel differ). An id with no
    /// entry has no panel.
    panels: RefCell<BTreeMap<String, panel::Panel>>,
    /// The last accent sent for each id.
    accents: RefCell<BTreeMap<String, AccentOut>>,
    /// Callers, pending replies and asks.
    intents: intent::State,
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
    let writable = lua.create_function(|_, value: Value| {
        Ok(match &value {
            Value::UserData(ud) => ud.borrow::<ReadValue>().is_ok_and(|v| v.writable()),
            _ => false,
        })
    })?;
    let helpers: Table = lua
        .load(HELPERS.replace("MAX_DEPTH", &MAX_DEPTH.to_string()))
        .set_name("=h7/ui")
        .call((peek, writable))?;
    let ui = Rc::new(Ui {
        helpers: lua.create_registry_value(helpers)?,
        mounts: RefCell::default(),
        shown: RefCell::default(),
        seen: Cell::new(0),
        serial: Cell::new(0),
        commands: RefCell::default(),
        keys: RefCell::default(),
        completers: RefCell::default(),
        panels: RefCell::default(),
        accents: RefCell::default(),
        intents: intent::State::new(lua)?,
    });
    lua.try_set_app_data(Rc::clone(&ui))
        .map_err(|_| thrown(INTERNAL, "the UI state cannot be set up while H7 reads it"))?;
    Ok(ui)
}

/// An address segment (Plan 1A): a mount becomes `plugin/<name>/ui/<id>`.
fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
}

/// `h7:GetService("UI")`: the component constructors, `Mount`,
/// `Unmount`, the accents and the panels. A `bridge::LocalFn`; there is
/// no generated `UI` table to extend.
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
        "Mount",
        lua.create_function(move |lua, (this, spec): (Value, Value)| {
            receiver(&this, handle, "UI", "Mount")?;
            mount(lua, spec)
        })?,
    )?;
    table.raw_set(
        "Unmount",
        lua.create_function(move |lua, (this, id): (Value, Value)| {
            receiver(&this, handle, "UI", "Unmount")?;
            unmount(lua, id)
        })?,
    )?;
    type Set = fn(&Lua, Value, Value) -> mlua::Result<()>;
    for (method, run) in [
        ("Palette", accent::palette as Set),
        ("Words", accent::words as Set),
        ("SetPanel", panel::set as Set),
    ] {
        table.raw_set(
            method,
            lua.create_function(move |lua, (this, id, spec): (Value, Value, Value)| {
                receiver(&this, handle, "UI", method)?;
                run(lua, id, spec)
            })?,
        )?;
    }
    for (method, kind) in [
        ("Open", i::IntentKind::Open),
        ("Focus", i::IntentKind::Focus),
        ("Close", i::IntentKind::Close),
    ] {
        table.raw_set(
            method,
            lua.create_function(move |lua, (this, view, to): (Value, Value, Value)| {
                receiver(&this, handle, "UI", method)?;
                intent::ui_view(lua, kind, method, view, to)
            })?,
        )?;
    }
    table.raw_set(
        "Notify",
        lua.create_function(move |lua, (this, text, opts): (Value, Value, Value)| {
            receiver(&this, handle, "UI", "Notify")?;
            intent::ui_notify(lua, text, opts)
        })?,
    )?;
    let begin = lua.create_function(move |lua, (this, spec, to): (Value, Value, Value)| {
        receiver(&this, handle, "UI", "Ask")?;
        intent::ui_ask(lua, spec, to)
    })?;
    table.raw_set("Ask", ui.intents.waiting(begin)?)?;
    type Remove = fn(&Lua, Value) -> mlua::Result<()>;
    for (method, run) in [
        ("RemoveAccent", accent::remove as Remove),
        ("RemovePanel", panel::remove as Remove),
    ] {
        table.raw_set(
            method,
            lua.create_function(move |lua, (this, id): (Value, Value)| {
                receiver(&this, handle, "UI", method)?;
                run(lua, id)
            })?,
        )?;
    }
    table.set_readonly(true);
    Ok(table)
}

fn refused(message: impl std::fmt::Display) -> mlua::Error {
    bad_argument(format!("UI:Mount: {message}"))
}

/// A mount's `At`: a whole number from 0.
fn entry_seq(value: Value) -> mlua::Result<u64> {
    match value {
        Value::Integer(n) if n >= 0 => Ok(n.unsigned_abs()),
        Value::Number(x) if x >= 0.0 && x.fract() == 0.0 && x < 9.0e15 => Ok(x as u64),
        other => Err(refused(format!(
            "At is an entry seq, a whole number from 0, got {}",
            match other {
                Value::Integer(n) => n.to_string(),
                Value::Number(x) => x.to_string(),
                v => v.type_name().to_string(),
            }
        ))),
    }
}

/// Reads and checks a mount's header (everything but Id and Render).
fn header(spec: &Table) -> mlua::Result<Header> {
    let slot_name: String = field(spec, "MountSpec", "Slot")?;
    let slot = match SLOTS.iter().position(|s| *s == slot_name) {
        Some(0) => UiSlot::Screen,
        Some(1) => UiSlot::Sidebar,
        Some(2) => UiSlot::Status,
        Some(3) => UiSlot::Toast,
        Some(4) => UiSlot::Decoration,
        Some(5) => UiSlot::Card,
        _ => {
            return Err(refused(format!(
                "Slot is one of {}, got {slot_name:?}",
                SLOTS.join(", ")
            )));
        }
    };
    let show_name: Option<String> = field(spec, "MountSpec", "Show")?;
    let show = match (slot, show_name.as_deref()) {
        (UiSlot::Screen, None | Some("listed")) => UiShow::Listed,
        (UiSlot::Screen, Some("now")) => UiShow::Now,
        (UiSlot::Screen, Some("idle")) => UiShow::Idle,
        (UiSlot::Screen, Some(other)) => {
            return Err(refused(format!(
                "Show is one of {}, got {other:?}",
                SHOWS.join(", ")
            )));
        }
        (_, None) => UiShow::Unspecified,
        (_, Some(_)) => return Err(refused("Show is for the screen slot only")),
    };
    let title: Option<String> = field(spec, "MountSpec", "Title")?;
    let title = title.unwrap_or_default();
    if title.len() > MAX_TITLE {
        return Err(refused(format!(
            "Title is at most {MAX_TITLE} bytes, got {}",
            title.len()
        )));
    }
    let order: Option<f64> = field(spec, "MountSpec", "Order")?;
    let order = order.unwrap_or(0.0);
    if !order.is_finite() {
        return Err(refused(format!("Order is a finite number, got {order}")));
    }
    let threaded = matches!(slot, UiSlot::Decoration | UiSlot::Card);
    let target: Option<String> = field(spec, "MountSpec", "Target")?;
    let target = match (threaded, target) {
        (true, Some(t)) if t.starts_with("h7://") && t.len() <= MAX_TARGET => t,
        (true, Some(t)) => {
            return Err(refused(format!(
                "Target is a thread address (h7://..., at most {MAX_TARGET} bytes), got {t:?}"
            )));
        }
        (true, None) => {
            return Err(refused(format!(
                "a {slot_name} mount needs Target, the thread it shows in"
            )));
        }
        (false, None) => String::new(),
        // A status segment may name the thread it is about: it shows only
        // while that thread is on screen.
        (false, Some(t)) if slot == UiSlot::Status => {
            if !t.starts_with("h7://") || t.len() > MAX_TARGET {
                return Err(refused(format!(
                    "Target is a thread address (h7://..., at most {MAX_TARGET} bytes), got {t:?}"
                )));
            }
            t
        }
        (false, Some(_)) => {
            return Err(refused(
                "Target is for the decoration, card and status slots only",
            ));
        }
    };
    let at = match (slot, spec.raw_get::<Value>("At")?) {
        (UiSlot::Decoration, Value::Nil) => {
            return Err(refused(
                "a decoration mount needs At, the entry seq it goes under",
            ));
        }
        (_, Value::Nil) => 0,
        (UiSlot::Decoration | UiSlot::Card, v) => entry_seq(v)?,
        (_, _) => return Err(refused("At is for the decoration and card slots only")),
    };
    Ok(Header {
        slot,
        show,
        title,
        order,
        target,
        at,
        client: String::new(),
    })
}

/// `UI:Mount(spec)`.
fn mount(lua: &Lua, spec: Value) -> mlua::Result<Table> {
    let Value::Table(spec) = spec else {
        return Err(bad_argument(MOUNT_USAGE));
    };
    for pair in spec.pairs::<Value, Value>() {
        let (key, _) = pair?;
        let known = match &key {
            Value::String(s) => s
                .to_str()
                .is_ok_and(|s| MOUNT_FIELDS.iter().any(|f| *f == &*s)),
            _ => false,
        };
        if !known {
            return Err(refused(format!(
                "it takes only {}",
                MOUNT_FIELDS.join(", ")
            )));
        }
    }
    let id: String = field(&spec, "MountSpec", "Id")?;
    if !valid_id(&id) || id == "." || id == ".." {
        return Err(refused(format!(
            "Id is one address segment (A-Z a-z 0-9 - _ . ~), got {id:?}"
        )));
    }
    if id.starts_with(PANEL_PREFIX) {
        return Err(refused(format!(
            "Id {id:?} starts with {PANEL_PREFIX:?}, which is kept for UI:SetPanel's panels"
        )));
    }
    let mut header = header(&spec)?;
    header.client = intent::client_of(lua, spec.raw_get("To")?, "UI:Mount")?;
    let render: Function = field(&spec, "MountSpec", "Render")?;
    let on_close: Option<Function> = field(&spec, "MountSpec", "OnClose")?;
    let on_ask: Option<Function> = field(&spec, "MountSpec", "OnAsk")?;
    let ui = ensure(lua)?;
    {
        let mounts = ui.mounts.borrow();
        if !mounts.contains_key(&id) && mounts.len() >= MAX_MOUNTS {
            return Err(refused(format!(
                "a plugin has at most {MAX_MOUNTS} mounts; unmount one first"
            )));
        }
    }
    let render = lua.create_registry_value(render)?;
    let on_close = on_close.map(|f| lua.create_registry_value(f)).transpose()?;
    let on_ask = on_ask.map(|f| lua.create_registry_value(f)).transpose()?;
    let serial = ui.next_serial();
    {
        let mut mounts = ui.mounts.borrow_mut();
        // A replaced mount keeps its last draw until the new one draws
        // (clients still show it), and its recompute limit.
        let (live, limit) = match mounts.remove(&id) {
            Some(old) => (old.live, old.limit),
            None => (None, RecomputeLimit::default()),
        };
        mounts.insert(
            id.clone(),
            Mount {
                serial,
                header,
                render,
                live,
                dirty: true,
                removed: false,
                limit,
                on_close,
                on_ask,
            },
        );
    }
    mount_handle(lua, id, serial)
}

/// `UI:Unmount(id)`: takes the mount down at the next flush. An id with
/// no mount does nothing.
fn unmount(lua: &Lua, id: Value) -> mlua::Result<()> {
    let id = match id {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "UI:Unmount: the id is a string, got {}",
                other.type_name()
            )));
        }
    };
    if let Some(ui) = state(lua)
        && let Some(m) = ui.mounts.borrow_mut().get_mut(&id)
    {
        m.removed = true;
    }
    Ok(())
}

/// The handle `UI:Mount` returns. Once a newer mount took the id, it does
/// nothing.
fn mount_handle(lua: &Lua, id: String, serial: u64) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    let at = handle.to_pointer() as usize;
    let mark = |set: fn(&mut Mount), method: &'static str| {
        let id = id.clone();
        lua.create_function(move |lua, this: Value| {
            receiver(&this, at, "Mount", method)?;
            if let Some(ui) = state(lua) {
                let mut mounts = ui.mounts.borrow_mut();
                if let Some(m) = mounts.get_mut(&id).filter(|m| m.serial == serial) {
                    set(m);
                }
            }
            Ok(())
        })
    };
    handle.raw_set("Remove", mark(|m| m.removed = true, "Remove")?)?;
    handle.raw_set("Refresh", mark(|m| m.dirty = true, "Refresh")?)?;
    handle.set_readonly(true);
    Ok(handle)
}

/// What [`flush`] does with one mount.
enum Step {
    Skip,
    Remove,
    Draw { serial: u64, render: Function },
}

/// Draws the mounts that need it, in id order, and posts the ones that
/// changed. Returns how many it posted. A mount over its recompute limit
/// stays dirty for the next frame ([`pending`]). A Render that fails, or
/// a tree that is refused, keeps the mount's last tree and is not retried
/// until something changes again; the other mounts still draw, and the
/// first error is returned once they did.
pub fn flush(lua: &Lua) -> mlua::Result<usize> {
    let Some(ui) = state(lua) else {
        return Ok(0);
    };
    let now = Instant::now();
    let moved = reactive::epoch(lua) != ui.seen.get();
    let ids: Vec<String> = ui.mounts.borrow().keys().cloned().collect();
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

/// One mount's part of [`flush`]: whether it posted.
fn step(lua: &Lua, ui: &Ui, id: &str, now: Instant, moved: bool) -> mlua::Result<bool> {
    let plan = {
        let mut mounts = ui.mounts.borrow_mut();
        match mounts.get_mut(id) {
            None => Step::Skip,
            // Taken out of `mounts` only once its removal went out.
            Some(m) if m.removed => Step::Remove,
            Some(m) => {
                let draw = if m.limit.due(now) {
                    true
                } else if m.dirty || moved {
                    matches!(m.limit.request(now), Recompute::Now)
                } else {
                    false
                };
                if draw {
                    m.dirty = false;
                    Step::Draw {
                        serial: m.serial,
                        render: lua.registry_value(&m.render)?,
                    }
                } else {
                    if moved {
                        // Over its limit: draw at the next frame.
                        m.dirty = true;
                    }
                    Step::Skip
                }
            }
        }
    };
    match plan {
        Step::Skip => Ok(false),
        Step::Remove => {
            let shown = ui.shown.borrow().contains_key(id);
            if shown {
                // Not sent (a full backlog): it stays removed, and pending,
                // so the next flush tries again.
                Outbox::post(
                    lua,
                    Outgoing::Mount {
                        id: id.to_string(),
                        mount: None,
                    },
                )?;
            }
            ui.shown.borrow_mut().remove(id);
            let gone = ui.mounts.borrow_mut().remove(id);
            if let Some(live) = gone.and_then(|m| m.live) {
                destroy(lua, &live)?;
            }
            Ok(shown)
        }
        Step::Draw { serial, render } => draw(lua, ui, id, serial, render),
    }
}

/// Runs a mount's Render in a new inner scope of `h7.Root`, keeps the
/// draw, ends the last one, and posts the mount if it changed.
fn draw(lua: &Lua, ui: &Ui, id: &str, serial: u64, render: Function) -> mlua::Result<bool> {
    let root = lua.create_userdata(reactive::root(lua)?)?;
    let scope: AnyUserData = root.call_method("Inner", ())?;
    let map = lua.create_table()?;
    let drawn = render.call::<Value>(scope.clone()).and_then(|out| {
        let resolved: Value =
            ui.helper(lua, "tree")?
                .call((format!("{id:?}"), out, map.clone()))?;
        tree::nodes(id, &resolved)
    });
    let nodes = match drawn {
        Ok(nodes) => nodes,
        Err(err) => {
            end_scope(lua, &scope);
            show_problem(lua, ui, id, serial, &err);
            return Err(err);
        }
    };
    let st = lua.create_table()?;
    st.raw_set("scope", scope.clone())?;
    st.raw_set("map", map)?;
    let key = lua.create_registry_value(st)?;
    let kept = {
        let mut mounts = ui.mounts.borrow_mut();
        match mounts.get_mut(id) {
            // The Render replaced its own mount: the new one draws next.
            Some(m) if m.serial == serial => Some((m.live.replace(key), m.header.clone())),
            _ => None,
        }
    };
    let Some((old, header)) = kept else {
        end_scope(lua, &scope);
        return Ok(false);
    };
    // A Render that returns no node takes the mount down until it draws
    // one again.
    let want = (!nodes.is_empty()).then_some(MountOut {
        slot: header.slot,
        show: header.show,
        title: header.title,
        order: header.order,
        target: header.target,
        at: header.at,
        client: header.client,
        nodes,
        problem: String::new(),
    });
    let posted = if ui.shown.borrow().get(id) != want.as_ref() {
        let sent = Outbox::post(
            lua,
            Outgoing::Mount {
                id: id.to_string(),
                mount: want.clone().map(Box::new),
            },
        );
        match sent {
            Ok(()) => {
                let mut shown = ui.shown.borrow_mut();
                match want {
                    Some(m) => shown.insert(id.to_string(), m),
                    None => shown.remove(id),
                };
                Ok(true)
            }
            Err(err) => {
                // Not sent: draw again at the next frame.
                if let Some(m) = ui.mounts.borrow_mut().get_mut(id) {
                    m.dirty = true;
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

/// What a failed draw says to clients: the error's first line, without
/// mlua's prefix, at most [`MAX_PROBLEM`] bytes.
fn problem_of(err: &mlua::Error) -> String {
    let text = err.to_string();
    let line = text.lines().next().unwrap_or_default();
    let line = line.strip_prefix("runtime error: ").unwrap_or(line);
    let mut end = line.len().min(MAX_PROBLEM);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

/// A draw of mount `id` failed: clients get the mount with its last
/// good tree (none if it never drew one) and the problem. Not sent when
/// they already have it; a full outbox drops it (the plugin's log has the
/// error either way).
fn show_problem(lua: &Lua, ui: &Ui, id: &str, serial: u64, err: &mlua::Error) {
    let header = match ui.mounts.borrow().get(id) {
        Some(m) if m.serial == serial && !m.removed => m.header.clone(),
        _ => return,
    };
    let problem = problem_of(err);
    let want = match ui.shown.borrow().get(id) {
        Some(m) if m.problem == problem => return,
        Some(m) => MountOut {
            problem,
            ..m.clone()
        },
        None => MountOut {
            slot: header.slot,
            show: header.show,
            title: header.title,
            order: header.order,
            target: header.target,
            at: header.at,
            client: header.client,
            nodes: Vec::new(),
            problem,
        },
    };
    let sent = Outbox::post(
        lua,
        Outgoing::Mount {
            id: id.to_string(),
            mount: Some(Box::new(want.clone())),
        },
    );
    match sent {
        Ok(()) => {
            ui.shown.borrow_mut().insert(id.to_string(), want);
        }
        Err(e) => Vm::note(lua, &e),
    }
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

/// Mounts that still need a flush: new or dirty ones (also those over
/// their recompute limit), removed ones not yet taken down, and every
/// live one once a reactive value changed. 0 when the UI was never used.
/// The plugin actor flushes again at the next frame while it is not 0.
pub fn pending(lua: &Lua) -> usize {
    let Some(ui) = state(lua) else {
        return 0;
    };
    let moved = reactive::epoch(lua) != ui.seen.get();
    ui.mounts
        .borrow()
        .values()
        .filter(|m| m.removed || m.dirty || moved)
        .count()
}

/// What [`act`] did with a client's event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acted {
    /// A handler ran, or a two-way Value was set: the mount draws again.
    Ran,
    /// No such mount, no node at that path, or the node answers no such
    /// event (`h7/plugin_ui_unknown`).
    Unknown,
    /// The value does not fit the node: the client's mistake, never the
    /// plugin's.
    Bad(String),
}

/// A client's event on a mount's node (`plugin.ui_event`): `kind` (one of
/// [`EVENTS`]) with `value`, at `path` (child indices joined by dots, `""`
/// for the root) of the tree last drawn. Runs the node's handler (or sets
/// its two-way Value) and draws the mount again at the next flush. An
/// error is the handler's own: the plugin's fault.
///
/// A panel's mount ([`PANEL_PREFIX`]) answers only a press on a button:
/// it runs the button's command with its Args, and with `thread`, the
/// thread the client showed.
pub fn act(
    lua: &Lua,
    mount: &str,
    path: &str,
    kind: &str,
    value: &str,
    thread: Option<&str>,
) -> mlua::Result<Acted> {
    let call = intent::Call {
        thread,
        ..intent::Call::default()
    };
    act_as(lua, mount, path, kind, value, call)
}

/// [`act`] for the window in `call`: the handler's intents and the
/// mounts it makes go to that window (contract spec 5.3).
pub fn act_as(
    lua: &Lua,
    mount: &str,
    path: &str,
    kind: &str,
    value: &str,
    call: intent::Call<'_>,
) -> mlua::Result<Acted> {
    if ASK_EVENTS.contains(&kind) {
        return ask_event(lua, mount, kind, value, call);
    }
    if !EVENTS.contains(&kind) {
        return Ok(Acted::Bad(format!(
            "the event kind is one of {}, {}, got {kind:?}",
            EVENTS.join(", "),
            ASK_EVENTS.join(", ")
        )));
    }
    if let Some(id) = mount.strip_prefix(PANEL_PREFIX) {
        return panel::press(lua, id, path, kind, call);
    }
    let Some(ui) = state(lua) else {
        return Ok(Acted::Unknown);
    };
    let map: Table = {
        let mounts = ui.mounts.borrow();
        let Some(live) = mounts
            .get(mount)
            .filter(|m| !m.removed)
            .and_then(|m| m.live.as_ref())
        else {
            return Ok(Acted::Unknown);
        };
        let st: Table = lua.registry_value(live)?;
        st.raw_get("map")?
    };
    let event = ui.helper(lua, "event")?;
    let got: String = intent::with_caller(lua, call, || event.call((map, path, kind, value)))?;
    let acted = match got.as_str() {
        "ran" => Acted::Ran,
        "bad" => Acted::Bad(format!("{value:?} does not fit the {kind} at {path:?}")),
        _ => Acted::Unknown,
    };
    if acted == Acted::Ran
        && let Some(m) = ui.mounts.borrow_mut().get_mut(mount)
    {
        m.dirty = true;
    }
    Ok(acted)
}

/// A window feeds a picker provider's mount (plugin API v3 9.3): `kind`
/// is one of [`ASK_EVENTS`] and `value` the event as a JSON object. The
/// mount's `OnAsk` runs with the kind and the event as a table, then the
/// mount draws again. A mount with no `OnAsk` does not hear it. An error
/// in `OnAsk` is the plugin's fault, and the window draws its own picker.
fn ask_event(
    lua: &Lua,
    mount: &str,
    kind: &str,
    value: &str,
    call: intent::Call<'_>,
) -> mlua::Result<Acted> {
    let Some(ui) = state(lua) else {
        return Ok(Acted::Unknown);
    };
    let on_ask: Function = {
        let mounts = ui.mounts.borrow();
        let Some(key) = mounts
            .get(mount)
            .filter(|m| !m.removed)
            .and_then(|m| m.on_ask.as_ref())
        else {
            return Ok(Acted::Unknown);
        };
        lua.registry_value(key)?
    };
    let event = match serde_json::from_str::<serde_json::Value>(value) {
        Ok(v @ serde_json::Value::Object(_)) => lua.to_value(&v)?,
        _ => {
            return Ok(Acted::Bad(format!(
                "a {kind} event is a JSON object, got {value:?}"
            )));
        }
    };
    intent::with_caller(lua, call, || on_ask.call::<()>((kind, event)))?;
    if let Some(m) = ui.mounts.borrow_mut().get_mut(mount) {
        m.dirty = true;
    }
    Ok(Acted::Ran)
}

/// Forgets every mount, accent, panel, command and key (the plugin
/// stopped) and ends their scopes. Returns the mounts it had, drawn or
/// not, in id order. Nothing is posted: the host removes the plugin's
/// mounts (its panels' among them) and accents itself when it stops.
pub fn clear(lua: &Lua) -> Vec<String> {
    let Some(ui) = state(lua) else {
        return Vec::new();
    };
    let mounts = std::mem::take(&mut *ui.mounts.borrow_mut());
    ui.shown.borrow_mut().clear();
    ui.commands.borrow_mut().clear();
    ui.keys.borrow_mut().clear();
    ui.completers.borrow_mut().clear();
    ui.panels.borrow_mut().clear();
    ui.accents.borrow_mut().clear();
    ui.seen.set(0);
    let mut ids = Vec::with_capacity(mounts.len());
    for (id, m) in mounts {
        if let Some(live) = m.live
            && let Err(err) = destroy(lua, &live)
        {
            Vm::note(lua, &err);
        }
        ids.push(id);
    }
    ids
}

#[derive(Clone, Copy)]
enum Which {
    Commands,
    Keys,
    Completers,
}

impl Which {
    fn of(self, ui: &Ui) -> &RefCell<BTreeMap<String, Handler>> {
        match self {
            Which::Commands => &ui.commands,
            Which::Keys => &ui.keys,
            Which::Completers => &ui.completers,
        }
    }
}

/// `h7:GetService("Input")`: `Command`, `Key` and `Complete`. A
/// `bridge::LocalFn`.
/// Whether the manifest declares a command or key is the host's check.
pub fn input_table(lua: &Lua, _generated: Option<Table>) -> mlua::Result<Table> {
    ensure(lua)?;
    let table = lua.create_table()?;
    let handle = table.to_pointer() as usize;
    for (method, which) in [
        ("Command", Which::Commands),
        ("Key", Which::Keys),
        ("Complete", Which::Completers),
    ] {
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

/// `Input:Command(name, run)`, `Input:Key(name, run)` and
/// `Input:Complete(command, complete)`: a second handler for a name
/// replaces the first.
fn register(lua: &Lua, method: &str, which: Which, name: Value, run: Value) -> mlua::Result<Table> {
    let usage = || {
        bad_argument(if method == "Complete" {
            "Input:Complete takes a command's name and a function: Input:Complete(\"name\", function(arg, partial, thread) ... end)".to_owned()
        } else {
            format!(
                "Input:{method} takes a name and a function: Input:{method}(\"name\", function(inv) ... end)"
            )
        })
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

/// The names the plugin registered handlers for: (commands, keys). The
/// host compares them with what the manifest declares (contract spec 8.6).
pub fn handlers(lua: &Lua) -> (BTreeSet<String>, BTreeSet<String>) {
    let Some(ui) = state(lua) else {
        return (BTreeSet::new(), BTreeSet::new());
    };
    let names =
        |which: Which| -> BTreeSet<String> { which.of(&ui).borrow().keys().cloned().collect() };
    (names(Which::Commands), names(Which::Keys))
}

/// Serves the incoming `plugin.complete` the host numbered `id` (plugin
/// API v3 10.1): runs the completer `Input:Complete` registered for
/// command `name` and answers with
/// [`Outgoing::Completed`](crate::outbox::Outgoing::Completed). A
/// command with no completer answers no choices.
pub fn complete(
    lua: &Lua,
    id: crate::outbox::CallId,
    name: &str,
    call: intent::Completing<'_>,
) -> mlua::Result<()> {
    let found = ensure(lua).and_then(|ui| {
        let handlers = ui.completers.borrow();
        let completer = match handlers.get(name) {
            Some(handler) => Some(lua.registry_value::<Function>(&handler.run)?),
            None => None,
        };
        drop(handlers);
        Ok((ui, completer))
    });
    match found {
        Ok((ui, Some(f))) => intent::complete(lua, &ui, id, f, call),
        Ok((_, None)) => intent::complete_none(lua, id),
        Err(err) => {
            intent::complete_failed(lua, id, &err);
            Err(err)
        }
    }
}

/// Runs command `name`'s handler with `{ Args = args, Thread = thread }`
/// and no caller. False when the plugin registered none.
pub fn command(lua: &Lua, name: &str, args: &str, thread: Option<&str>) -> mlua::Result<bool> {
    let call = intent::Call {
        thread,
        ..intent::Call::default()
    };
    Ok(run_command(lua, name, args, call)?.is_some())
}

/// Runs key action `action`'s handler with `{ Thread = thread }` and no
/// caller. False when the plugin registered none.
pub fn key(lua: &Lua, action: &str, thread: Option<&str>) -> mlua::Result<bool> {
    let call = intent::Call {
        thread,
        ..intent::Call::default()
    };
    Ok(run_key(lua, action, call)?.is_some())
}

/// Runs command `name`'s handler for `call` and returns its reply
/// (contract spec 5.4); None when the plugin registered none. The
/// handler runs as a task: what it sends its caller before it first
/// waits rides the reply, and a reply it gives later makes the outcome
/// `pending`.
pub fn run_command(
    lua: &Lua,
    name: &str,
    args: &str,
    call: intent::Call<'_>,
) -> mlua::Result<Option<i::CommandReply>> {
    invoke(lua, Which::Commands, name, Some(args), call, true)
}

/// Runs key action `action`'s handler for `call`, as [`run_command`].
/// Its invocation's Args is "".
pub fn run_key(
    lua: &Lua,
    action: &str,
    call: intent::Call<'_>,
) -> mlua::Result<Option<i::CommandReply>> {
    invoke(lua, Which::Keys, action, None, call, true)
}

/// Runs a handler; `collect` says whether a reply carries what it sends
/// its caller (a command or key), or nothing reads one (a button's
/// command), so all of it goes out as intents.
fn invoke(
    lua: &Lua,
    which: Which,
    name: &str,
    args: Option<&str>,
    call: intent::Call<'_>,
    collect: bool,
) -> mlua::Result<Option<i::CommandReply>> {
    let Some(ui) = state(lua) else {
        return Ok(None);
    };
    let run: Function = {
        let handlers = which.of(&ui).borrow();
        match handlers.get(name) {
            Some(handler) => lua.registry_value(&handler.run)?,
            None => return Ok(None),
        }
    };
    intent::run(lua, &ui, run, args, call, collect).map(Some)
}

/// The person closed mount `id` in a window (`intents.closed`): its
/// `OnClose` runs at the next delivery. The mount stays. False when the
/// plugin has no such mount. A panel's mount `panel.<id>` runs the
/// panel's `OnClose`.
pub fn closed(lua: &Lua, id: &str) -> mlua::Result<bool> {
    let Some(ui) = state(lua) else {
        return Ok(false);
    };
    if let Some(panel_id) = id.strip_prefix(PANEL_PREFIX) {
        let Some(on_close) = panel::closed(lua, &ui, panel_id)? else {
            return Ok(false);
        };
        if let Some(f) = on_close {
            intent::queue_close(lua, f)?;
        }
        return Ok(true);
    }
    let on_close = {
        let mounts = ui.mounts.borrow();
        let Some(m) = mounts.get(id).filter(|m| !m.removed) else {
            return Ok(false);
        };
        match &m.on_close {
            Some(key) => Some(lua.registry_value::<Function>(key)?),
            None => None,
        }
    };
    if let Some(f) = on_close {
        intent::queue_close(lua, f)?;
    }
    Ok(true)
}

/// The session of window `client` ended: every mount only it draws goes
/// at the next flush, and its `OnClose` runs. Mounts of other windows
/// and of every window stay. Its panels go now. Returns how many went,
/// panels included.
pub fn window_gone(lua: &Lua, client: &str) -> mlua::Result<usize> {
    let Some(ui) = state(lua) else {
        return Ok(0);
    };
    if client.is_empty() {
        return Ok(0);
    }
    let mut closers = Vec::new();
    let mut gone = 0;
    {
        let mut mounts = ui.mounts.borrow_mut();
        for m in mounts.values_mut() {
            if m.removed || m.header.client != client {
                continue;
            }
            m.removed = true;
            gone += 1;
            if let Some(key) = m.on_close.take() {
                closers.push(lua.registry_value::<Function>(&key)?);
            }
        }
    }
    let (panel_closers, panels_gone) = panel::window_gone(lua, &ui, client)?;
    for f in closers.into_iter().chain(panel_closers) {
        intent::queue_close(lua, f)?;
    }
    Ok(gone + panels_gone)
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
    fn the_helpers_take_the_depth_limit() {
        assert!(HELPERS.contains("MAX_DEPTH"));
    }
}
