//! Plugin panels (spec 9.6): `UI:SetPanel(id, panel)` and
//! `UI:RemovePanel(id)`.
//!
//! A panel is a title and a list of elements of six fixed kinds. The
//! plugin sets the whole panel again on every change; the differ here
//! keeps the last panel sent for each id and posts it only when the new
//! one differs. Every check runs in Rust, before anything is posted, and
//! a refused panel is an `h7/bad_argument` that names the element and
//! field at fault.
//!
//! A panel goes out as a listed screen mount ([`Outgoing::Mount`]) with
//! the id [`PANEL_PREFIX`]`<id>`, so clients draw it as they draw any
//! mount: a Stack whose children are the elements, in order, each keyed
//! by its element Id. A button answers `press` by running its command
//! with its Args ([`press`]); a form opens the settings it names.
//!
//! The spec's `To`, `OnClose` and `Show` work as on `UI:Mount`: `To`
//! picks the window that draws it (by default the caller of the handler
//! that sets it), `OnClose` runs when the person closes it or that
//! window's session ends, and `Show` overrides `listed`. So every intent
//! that works on a mount works on a panel. A set with no `To` keeps the
//! window the panel has; the default is for a panel that has none.
//!
//! A panel that went with its window's session is new when set again.
//! So a task of that window's handler that sets it afterwards sends it
//! for the gone window, as `UI:Mount` from such a task would. The host
//! has no such window to draw it, and `UI:RemovePanel` takes it down.
//!
//! Fields are read raw (no metamethods): no Lua runs while a panel is
//! checked, so no borrow of the UI state can be held across Lua.

use std::collections::{BTreeMap, BTreeSet};

use h7_services_api::pb::plugins::{
    PanelElement, PanelElementKind, PanelItem, PanelRow, UiComponent, UiItem, UiNode, UiRow,
    UiShow, UiSlot,
};
use mlua::{Function, Lua, RegistryKey, Table, Value};

use super::{
    Acted, MAX_NAME, MAX_TITLE, SHOWS, Ui, Which, ensure, intent, invoke, state, valid_id,
};
use crate::error::bad_argument;
use crate::outbox::{MountOut, Outbox, Outgoing};

/// What a panel's mount id starts with: panel `x` is the mount
/// `panel.x`. `UI:Mount` refuses ids that start with it.
pub const PANEL_PREFIX: &str = "panel.";

/// The longest panel id, in bytes: its mount id is one address segment
/// of at most 128 bytes.
pub const MAX_PANEL_ID: usize = 128 - PANEL_PREFIX.len();

/// A panel as `UI:SetPanel` set it: its title and its elements, checked
/// and built into the schema's `PanelElement`s, when it shows and the
/// window that draws it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PanelOut {
    pub title: String,
    pub elements: Vec<PanelElement>,
    pub show: UiShow,
    /// The one window that draws it; empty for every window.
    pub client: String,
}

/// A panel that was sent, and what runs when it is closed.
pub(super) struct Panel {
    pub out: PanelOut,
    pub on_close: Option<RegistryKey>,
}

/// The mount id of panel `id`.
fn mount_id(id: &str) -> String {
    format!("{PANEL_PREFIX}{id}")
}

/// Panel `p` as a listed screen mount: a Stack whose children are its
/// elements, in order.
fn mount_of(p: &PanelOut) -> MountOut {
    let mut nodes = Vec::with_capacity(p.elements.len() + 1);
    nodes.push(UiNode {
        component: UiComponent::Stack as i32,
        ..UiNode::default()
    });
    for (i, e) in p.elements.iter().enumerate() {
        let mut n = UiNode {
            path: i.to_string(),
            depth: 1,
            key: e.id.clone(),
            ..UiNode::default()
        };
        let component = match PanelElementKind::try_from(e.kind) {
            Ok(PanelElementKind::Text) => {
                n.text = e.text.clone();
                n.tone = e.tone.clone();
                UiComponent::Text
            }
            Ok(PanelElementKind::List) => {
                n.items = e
                    .items
                    .iter()
                    .enumerate()
                    .map(|(j, item)| UiItem {
                        id: (j + 1).to_string(),
                        label: item.label.clone(),
                        detail: item.detail.clone(),
                        ..UiItem::default()
                    })
                    .collect();
                UiComponent::List
            }
            Ok(PanelElementKind::Table) => {
                n.columns = e.columns.clone();
                n.rows = e
                    .rows
                    .iter()
                    .map(|r| UiRow {
                        cells: r.cells.clone(),
                    })
                    .collect();
                UiComponent::Table
            }
            Ok(PanelElementKind::Progress) => {
                n.value = e.value;
                n.label = e.label.clone();
                n.detail = e.detail.clone();
                UiComponent::Progress
            }
            Ok(PanelElementKind::Form) => {
                n.options = e.options.clone();
                UiComponent::Form
            }
            Ok(PanelElementKind::Button) => {
                n.text = e.label.clone();
                n.events = vec!["press".into()];
                UiComponent::Button
            }
            // Never built: `Build::element` makes only the kinds above.
            Ok(PanelElementKind::Unspecified) | Err(_) => UiComponent::Text,
        };
        n.component = component as i32;
        nodes.push(n);
    }
    MountOut {
        slot: UiSlot::Screen,
        show: p.show,
        title: p.title.clone(),
        order: 0.0,
        target: String::new(),
        at: 0,
        client: p.client.clone(),
        nodes,
        problem: String::new(),
    }
}

/// A client's event on panel `id`'s mount (`plugin.ui_event`): a press
/// on a button (its path is its element's index) runs the button's
/// command with its Args and `thread`. Anything else is unknown.
pub(super) fn press(
    lua: &Lua,
    id: &str,
    path: &str,
    kind: &str,
    call: super::intent::Call<'_>,
) -> mlua::Result<Acted> {
    let Some(ui) = state(lua) else {
        return Ok(Acted::Unknown);
    };
    let button = {
        let panels = ui.panels.borrow();
        let element = path
            .parse::<usize>()
            .ok()
            .filter(|i| i.to_string() == path)
            .and_then(|i| panels.get(id)?.out.elements.get(i));
        match element {
            Some(e) if kind == "press" && e.kind == PanelElementKind::Button as i32 => {
                Some((e.command.clone(), e.args.clone()))
            }
            _ => None,
        }
    };
    let Some((command, args)) = button else {
        return Ok(Acted::Unknown);
    };
    // No borrow is held while the handler runs. Nothing reads a reply
    // to a press: what the command sends goes to the pressing window.
    Ok(
        if invoke(lua, Which::Commands, &command, Some(&args), call, false)?.is_some() {
            Acted::Ran
        } else {
            Acted::Unknown
        },
    )
}

/// How many panels one VM may show at once (a replaced id counts once).
pub const MAX_PANELS: usize = 32;

/// How many elements one panel holds.
pub const MAX_ELEMENTS: usize = 64;

/// How many entries a list element, and how many rows a table element,
/// holds.
pub const MAX_ROWS: usize = 256;

/// How many columns a table element has.
pub const MAX_COLUMNS: usize = 16;

/// How many Option ids a form element names.
pub const MAX_OPTIONS: usize = 64;

/// The longest string an element holds (text, label, detail, cell,
/// args), in bytes.
pub const MAX_TEXT: usize = 4096;

/// How many bytes of strings one panel holds in all, its title and ids
/// included: a panel goes to the plugin's log whole on every change.
pub const MAX_PANEL_BYTES: usize = 128 * 1024;

/// The element kinds, in `PanelElementKind` order.
pub const KINDS: [&str; 6] = ["text", "list", "table", "progress", "form", "button"];

/// What a text element's `Tone` may be: a meaning, not a colour.
pub const TONES: [&str; 5] = ["normal", "dim", "ok", "warn", "error"];

const SET_USAGE: &str =
    "UI:SetPanel takes an id and a table: UI:SetPanel(\"id\", { Title = ..., Elements = { ... } })";

/// The fields a panel takes.
const PANEL_FIELDS: [&str; 5] = ["Title", "Elements", "To", "OnClose", "Show"];

/// A kind, the fields it takes besides `Id` and `Kind`, and which of them
/// it needs.
type Shape = (
    PanelElementKind,
    &'static [&'static str],
    &'static [&'static str],
);

fn kind_of(kind: &str) -> Option<Shape> {
    Some(match kind {
        "text" => (PanelElementKind::Text, &["Text", "Tone"], &["Text"]),
        "list" => (PanelElementKind::List, &["Items"], &["Items"]),
        "table" => (
            PanelElementKind::Table,
            &["Columns", "Rows"],
            &["Columns", "Rows"],
        ),
        "progress" => (
            PanelElementKind::Progress,
            &["Label", "Value", "Detail"],
            &["Value"],
        ),
        "form" => (PanelElementKind::Form, &["Options"], &["Options"]),
        "button" => (
            PanelElementKind::Button,
            &["Label", "Command", "Args"],
            &["Label", "Command"],
        ),
        _ => return None,
    })
}

fn refused(message: impl std::fmt::Display) -> mlua::Error {
    bad_argument(format!("UI:SetPanel: {message}"))
}

/// A panel id: one address segment of at most [`MAX_PANEL_ID`] bytes,
/// as the panel becomes the mount `plugin/<name>/ui/panel.<id>`.
fn panel_id(id: Value, method: &str) -> mlua::Result<String> {
    let id = match id {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(bad_argument(format!(
                "UI:{method}: the id is a string, got {}",
                other.type_name()
            )));
        }
    };
    if !valid_id(&id) || id == "." || id == ".." || id.len() > MAX_PANEL_ID {
        return Err(bad_argument(format!(
            "UI:{method}: the id is one address segment (A-Z a-z 0-9 - _ . ~) of at most {MAX_PANEL_ID} bytes, got {id:?}"
        )));
    }
    Ok(id)
}

/// `UI:SetPanel(id, panel)`: checks and builds the panel, and posts it
/// when it differs from the last one sent for `id`.
pub(super) fn set(lua: &Lua, id: Value, panel: Value) -> mlua::Result<()> {
    let id = panel_id(id, "SetPanel")?;
    let Value::Table(spec) = panel else {
        return Err(bad_argument(SET_USAGE));
    };
    let ui = ensure(lua)?;
    let mut panel = Build::new(&ui).panel(&spec)?;
    // A panel is set again on every change, from whatever code runs. With
    // no To it keeps its window; the caller default is for a new panel.
    let to: Value = spec.raw_get("To")?;
    let kept = match &to {
        Value::Nil => ui.panels.borrow().get(&id).map(|p| p.out.client.clone()),
        _ => None,
    };
    panel.client = match kept {
        Some(client) => client,
        None => intent::client_of(lua, to, "UI:SetPanel")?,
    };
    let on_close = match spec.raw_get::<Value>("OnClose")? {
        Value::Nil => None,
        Value::Function(f) => Some(lua.create_registry_value(f)?),
        other => {
            return Err(refused(format!(
                "OnClose is a function, got {}",
                other.type_name()
            )));
        }
    };
    {
        let mut panels = ui.panels.borrow_mut();
        let full = panels.len() >= MAX_PANELS;
        match panels.get_mut(&id) {
            // Nothing to send, but the latest OnClose is the one to run.
            Some(last) if last.out == panel => {
                last.on_close = on_close;
                return Ok(());
            }
            None if full => {
                return Err(refused(format!(
                    "a plugin has at most {MAX_PANELS} panels; remove one first"
                )));
            }
            _ => {}
        }
    }
    Outbox::post(
        lua,
        Outgoing::Mount {
            id: mount_id(&id),
            mount: Some(Box::new(mount_of(&panel))),
        },
    )?;
    ui.panels.borrow_mut().insert(
        id,
        Panel {
            out: panel,
            on_close,
        },
    );
    Ok(())
}

/// `UI:RemovePanel(id)`: posts the removal of a panel that was sent. An
/// id with no panel does nothing.
pub(super) fn remove(lua: &Lua, id: Value) -> mlua::Result<()> {
    let id = panel_id(id, "RemovePanel")?;
    let ui = ensure(lua)?;
    if !ui.panels.borrow().contains_key(&id) {
        return Ok(());
    }
    Outbox::post(
        lua,
        Outgoing::Mount {
            id: mount_id(&id),
            mount: None,
        },
    )?;
    ui.panels.borrow_mut().remove(&id);
    Ok(())
}

/// The person closed panel `id` (`intents.closed` on its mount): its
/// `OnClose`, if it has one. None when there is no such panel.
pub(super) fn closed(lua: &Lua, ui: &Ui, id: &str) -> mlua::Result<Option<Option<Function>>> {
    let panels = ui.panels.borrow();
    let Some(p) = panels.get(id) else {
        return Ok(None);
    };
    Ok(Some(match &p.on_close {
        Some(key) => Some(lua.registry_value::<Function>(key)?),
        None => None,
    }))
}

/// The session of window `client` ended: every panel only it draws goes
/// now. Returns the `OnClose` of each, and how many went.
pub(super) fn window_gone(
    lua: &Lua,
    ui: &Ui,
    client: &str,
) -> mlua::Result<(Vec<Function>, usize)> {
    let ids: Vec<String> = ui
        .panels
        .borrow()
        .iter()
        .filter(|(_, p)| p.out.client == client)
        .map(|(id, _)| id.clone())
        .collect();
    let mut closers = Vec::new();
    for id in &ids {
        Outbox::post(
            lua,
            Outgoing::Mount {
                id: mount_id(id),
                mount: None,
            },
        )?;
        if let Some(p) = ui.panels.borrow_mut().remove(id)
            && let Some(key) = p.on_close
        {
            closers.push(lua.registry_value::<Function>(&key)?);
        }
    }
    Ok((closers, ids.len()))
}

/// Checks a panel table and builds it, counting its bytes.
struct Build<'a> {
    ui: &'a Ui,
    bytes: usize,
}

impl<'a> Build<'a> {
    fn new(ui: &'a Ui) -> Self {
        Build { ui, bytes: 0 }
    }

    fn panel(&mut self, spec: &Table) -> mlua::Result<PanelOut> {
        let mut f = fields(spec, "the panel", &PANEL_FIELDS)?;
        let title = self.string(need(&mut f, "the panel", "Title")?, "Title", MAX_TITLE)?;
        let show = match f.remove("Show") {
            None => UiShow::Listed,
            Some(v) => match self.string(v, "Show", MAX_NAME)?.as_str() {
                "listed" => UiShow::Listed,
                "now" => UiShow::Now,
                "idle" => UiShow::Idle,
                other => {
                    return Err(refused(format!(
                        "Show is one of {}, got {other:?}",
                        SHOWS.join(", ")
                    )));
                }
            },
        };
        let list = seq(
            need(&mut f, "the panel", "Elements")?,
            "Elements",
            MAX_ELEMENTS,
        )?;
        let mut ids = BTreeSet::new();
        let mut elements = Vec::with_capacity(list.len());
        for (i, e) in list.into_iter().enumerate() {
            let at = format!("Elements[{}]", i + 1);
            let e = self.element(e, &at)?;
            if !ids.insert(e.id.clone()) {
                return Err(refused(format!(
                    "{at}: the Id {:?} is used twice; each element's Id is unique in its panel",
                    e.id
                )));
            }
            elements.push(e);
        }
        Ok(PanelOut {
            title,
            elements,
            show,
            client: String::new(),
        })
    }

    fn element(&mut self, value: Value, at: &str) -> mlua::Result<PanelElement> {
        let ty = value.type_name();
        let Value::Table(t) = value else {
            return Err(refused(format!("{at} is a table, got {}", ty)));
        };
        let kind = match t.raw_get::<Value>("Kind")? {
            Value::Nil => return Err(refused(format!("{at} needs Kind"))),
            v => self.string(v, &format!("{at}.Kind"), MAX_NAME)?,
        };
        let Some((which, takes, needs)) = kind_of(&kind) else {
            return Err(refused(format!(
                "{at}.Kind is one of {}, got {kind:?}",
                KINDS.join(", ")
            )));
        };
        let mut allowed = vec!["Id", "Kind"];
        allowed.extend_from_slice(takes);
        let what = format!("{at} (a {kind} element)");
        let mut f = fields(&t, &what, &allowed)?;
        f.remove("Kind");
        for n in needs {
            if !f.contains_key(*n) {
                return Err(refused(format!("{what} needs {n}")));
            }
        }
        let id = self.string(need(&mut f, &what, "Id")?, &format!("{at}.Id"), MAX_NAME)?;
        if !valid_id(&id) {
            return Err(refused(format!(
                "{at}.Id is A-Z a-z 0-9 - _ . ~ only, got {id:?}"
            )));
        }
        let mut e = PanelElement {
            id,
            kind: which as i32,
            ..PanelElement::default()
        };
        let field = |name: &str| format!("{at}.{name}");
        match which {
            PanelElementKind::Text => {
                e.text = self.string(need(&mut f, &what, "Text")?, &field("Text"), MAX_TEXT)?;
                e.tone = match f.remove("Tone") {
                    None => "normal".into(),
                    Some(v) => {
                        let tone = self.string(v, &field("Tone"), MAX_NAME)?;
                        if !TONES.contains(&tone.as_str()) {
                            return Err(refused(format!(
                                "{} is one of {}, got {tone:?}",
                                field("Tone"),
                                TONES.join(", ")
                            )));
                        }
                        tone
                    }
                };
            }
            PanelElementKind::List => {
                let items = seq(need(&mut f, &what, "Items")?, &field("Items"), MAX_ROWS)?;
                for (i, item) in items.into_iter().enumerate() {
                    let at = format!("{}[{}]", field("Items"), i + 1);
                    let ty = item.type_name();
                    let Value::Table(item) = item else {
                        return Err(refused(format!(
                            "{at} is a table {{ Label, Detail }}, got {}",
                            ty
                        )));
                    };
                    let mut g = fields(&item, &at, &["Label", "Detail"])?;
                    let label = self.string(
                        need(&mut g, &at, "Label")?,
                        &format!("{at}.Label"),
                        MAX_TEXT,
                    )?;
                    let detail = self.optional(g.remove("Detail"), &format!("{at}.Detail"))?;
                    e.items.push(PanelItem { label, detail });
                }
            }
            PanelElementKind::Table => {
                let columns = seq(
                    need(&mut f, &what, "Columns")?,
                    &field("Columns"),
                    MAX_COLUMNS,
                )?;
                for (i, c) in columns.into_iter().enumerate() {
                    let c =
                        self.string(c, &format!("{}[{}]", field("Columns"), i + 1), MAX_TEXT)?;
                    e.columns.push(c);
                }
                let rows = seq(need(&mut f, &what, "Rows")?, &field("Rows"), MAX_ROWS)?;
                for (i, row) in rows.into_iter().enumerate() {
                    let at = format!("{}[{}]", field("Rows"), i + 1);
                    let row = seq(row, &at, MAX_COLUMNS)?;
                    if row.len() != e.columns.len() {
                        return Err(refused(format!(
                            "{at} has {} cells; each row has one cell per column ({})",
                            row.len(),
                            e.columns.len()
                        )));
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for (j, cell) in row.into_iter().enumerate() {
                        cells.push(self.string(cell, &format!("{at}[{}]", j + 1), MAX_TEXT)?);
                    }
                    e.rows.push(PanelRow { cells });
                }
            }
            PanelElementKind::Progress => {
                let value = match need(&mut f, &what, "Value")? {
                    Value::Integer(n) => n as f64,
                    Value::Number(n) => n,
                    other => {
                        return Err(refused(format!(
                            "{} is a number from 0 to 1, got {}",
                            field("Value"),
                            other.type_name()
                        )));
                    }
                };
                if !(0.0..=1.0).contains(&value) {
                    return Err(refused(format!(
                        "{} is a number from 0 to 1, got {value}",
                        field("Value")
                    )));
                }
                e.value = value;
                e.label = self.optional(f.remove("Label"), &field("Label"))?;
                e.detail = self.optional(f.remove("Detail"), &field("Detail"))?;
            }
            PanelElementKind::Form => {
                let options = seq(
                    need(&mut f, &what, "Options")?,
                    &field("Options"),
                    MAX_OPTIONS,
                )?;
                for (i, o) in options.into_iter().enumerate() {
                    let at = format!("{}[{}]", field("Options"), i + 1);
                    let o = self.string(o, &at, MAX_TITLE)?;
                    if o.is_empty() {
                        return Err(refused(format!("{at} is an Option id, got \"\"")));
                    }
                    e.options.push(o);
                }
            }
            PanelElementKind::Button => {
                e.label = self.string(need(&mut f, &what, "Label")?, &field("Label"), MAX_TEXT)?;
                let command =
                    self.string(need(&mut f, &what, "Command")?, &field("Command"), MAX_NAME)?;
                // Own commands only (spec 9.6): the plugin must have
                // registered the handler before it sets the panel.
                if !self.ui.commands.borrow().contains_key(&command) {
                    return Err(refused(format!(
                        "{} {command:?} is not one of this plugin's commands; register it with Input:Command first",
                        field("Command")
                    )));
                }
                e.command = command;
                e.args = self.optional(f.remove("Args"), &field("Args"))?;
            }
            PanelElementKind::Unspecified => {}
        }
        Ok(e)
    }

    /// A string field, at most `max` bytes, counted against the panel's
    /// [`MAX_PANEL_BYTES`].
    fn string(&mut self, value: Value, at: &str, max: usize) -> mlua::Result<String> {
        let ty = value.type_name();
        let Value::String(s) = value else {
            return Err(refused(format!("{at} is a string, got {}", ty)));
        };
        let s = s
            .to_str()
            .map_err(|_| refused(format!("{at} is not UTF-8")))?
            .to_string();
        if s.len() > max {
            return Err(refused(format!(
                "{at} is at most {max} bytes, got {}",
                s.len()
            )));
        }
        self.bytes += s.len();
        if self.bytes > MAX_PANEL_BYTES {
            return Err(refused(format!(
                "a panel holds at most {MAX_PANEL_BYTES} bytes of text"
            )));
        }
        Ok(s)
    }

    /// An optional string field: "" when it is not set.
    fn optional(&mut self, value: Option<Value>, at: &str) -> mlua::Result<String> {
        match value {
            None => Ok(String::new()),
            Some(v) => self.string(v, at, MAX_TEXT),
        }
    }
}

/// A record's fields, by name. A key that is not a string in `allowed`
/// is refused; nil fields do not appear.
fn fields(t: &Table, what: &str, allowed: &[&str]) -> mlua::Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let name = match &key {
            Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
            _ => None,
        };
        match name {
            Some(name) if allowed.contains(&name.as_str()) => {
                out.insert(name, value);
            }
            Some(name) => {
                return Err(refused(format!(
                    "{what} has no field {name}; it takes {}",
                    allowed.join(", ")
                )));
            }
            None => {
                return Err(refused(format!(
                    "{what} has only named fields ({}), got a {} key",
                    allowed.join(", "),
                    key.type_name()
                )));
            }
        }
    }
    Ok(out)
}

/// Takes a field the record needs.
fn need(f: &mut BTreeMap<String, Value>, what: &str, name: &str) -> mlua::Result<Value> {
    f.remove(name)
        .ok_or_else(|| refused(format!("{what} needs {name}")))
}

/// A list: a table with keys 1 to n only, n at most `max`.
fn seq(value: Value, at: &str, max: usize) -> mlua::Result<Vec<Value>> {
    let ty = value.type_name();
    let Value::Table(t) = value else {
        return Err(refused(format!("{at} is a list, got {}", ty)));
    };
    let n = t.raw_len();
    if n > max {
        return Err(refused(format!(
            "{at} holds at most {max} entries, got {n}"
        )));
    }
    let mut seen = 0;
    for pair in t.pairs::<Value, Value>() {
        pair?;
        seen += 1;
        if seen > n {
            return Err(refused(format!("{at} is a list: keys 1 to {n} only")));
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 1..=n {
        out.push(t.raw_get::<Value>(i)?);
    }
    Ok(out)
}
