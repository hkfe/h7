//! `UI:Decorate` for v2 plugins: decorations on a thread's transcript
//! rows, drawn by the surface manager ([`crate::surfaces`]).
//!
//! The manager asks for a row's decoration under its lock, so it gets
//! what the plugin drew last. The first time a window shows a row, the
//! ask is queued; the runtime's pump runs the plugin's Render for it in
//! the plugin's VM (one scope per window and row), and each draw is kept
//! and the decoration drawn again. Enter on a decorated row (or a click)
//! runs `OnActivate` the same way.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use h7_api::Grant;
use h7_api::error::bad_argument;
use h7_api::glue::colon;
use h7_api::rt::Entry;
use h7_protocol::view::Node;
use mlua::{Function, Lua, Table, Value};

use super::views::{HELPERS_KEY, field, handle, spec_table, to_node, upgrade};
use super::wired::{session_handle, window_handle};
use super::{Inner, Waited, wait};
use crate::services::value;
use crate::surfaces::{ChatRow, Decoration};

/// What one decoration drew, by (window, row id), and the rows asked for.
#[derive(Default)]
pub(super) struct Drawn {
    trees: Mutex<BTreeMap<(u64, String), Option<Node>>>,
    asked: Mutex<BTreeSet<(u64, String)>>,
}

/// A row the manager asked about, or one activated: for the pump.
pub(super) struct Ask {
    plugin: String,
    id: String,
    window: u64,
    row: ChatRow,
    activate: bool,
}

/// The decorations of every plugin, and the asks waiting for the pump.
#[derive(Default)]
pub(super) struct Decorations {
    drawn: Mutex<BTreeMap<(String, String), Arc<Drawn>>>,
    asks: Arc<Mutex<Vec<Ask>>>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The key of a window's row in the VM's helpers.
fn key(window: u64, row: &str) -> String {
    format!("{window}|{row}")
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
        let (owner, name) = (plugin.to_string(), id.to_string());
        let render = Arc::new(move |window: u64, row: &ChatRow| {
            let at = (window, row.id.clone());
            if let Some(tree) = locked(&d.trees).get(&at) {
                return tree.clone();
            }
            if locked(&d.asked).insert(at) {
                locked(&asks).push(Ask {
                    plugin: owner.clone(),
                    id: name.clone(),
                    window,
                    row: row.clone(),
                    activate: false,
                });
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
                row: row.clone(),
                activate: true,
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

    /// The plugin drew decoration `id` on `row` in `window`.
    fn decoration_drawn(&self, plugin: &str, id: &str, window: u64, row: &str, node: Option<Node>) {
        let drawn = locked(&self.decorations.drawn)
            .get(&(plugin.to_string(), id.to_string()))
            .cloned();
        let Some(drawn) = drawn else { return };
        locked(&drawn.trees).insert((window, row.to_string()), node);
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.refresh_decoration(plugin, id);
        }
    }

    /// Takes decoration `id` of `plugin` away.
    fn undecorate(&self, plugin: &str, id: &str) {
        locked(&self.decorations.drawn).remove(&(plugin.to_string(), id.to_string()));
        if let Some(hub) = self.hub.upgrade() {
            hub.surfaces.remove_decoration(plugin, id);
        }
    }

    /// `plugin`'s VM went: what its decorations drew goes too.
    pub(super) fn forget_decorations(&self, plugin: &str) {
        locked(&self.decorations.drawn).retain(|(p, _), _| p != plugin);
        locked(&self.decorations.asks).retain(|a| a.plugin != plugin);
    }

    /// Runs the queued asks, each in its plugin's VM, without waiting.
    pub(super) fn pump_decorations(&self) {
        let asks = std::mem::take(&mut *locked(&self.decorations.asks));
        for ask in asks {
            let found = {
                let state = self.state();
                (state.plugins.get(&ask.plugin))
                    .and_then(|p| Some((p.vm.clone()?, p.grant.clone())))
            };
            let Some((vm, grant)) = found else { continue };
            let core = self.core.clone();
            let Ask {
                plugin,
                id,
                window,
                row,
                activate,
            } = ask;
            let name = if activate {
                "decoration:activate"
            } else {
                "decoration"
            };
            let ran = vm.run_as(Entry::Event, name, move |lua| {
                let helpers: Table = lua.named_registry_value(HELPERS_KEY)?;
                let win = window_handle(&core, lua, &grant, window)?;
                let value = row_value(&core, lua, &grant, &row)?;
                if activate {
                    let f: Function = helpers.get("decoActivate")?;
                    f.call::<()>((id, value, win))
                } else {
                    let f: Function = helpers.get("decoRender")?;
                    f.call::<()>((id, key(window, &row.id), value, win))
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

/// A `ChatRow` as the plugin sees it.
fn row_value(
    core: &super::wired::Core,
    lua: &Lua,
    grant: &Grant,
    row: &ChatRow,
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
    let live = !row.done;
    t.raw_set(
        "Live",
        value::read_value(lua, lua.create_function(move |_, ()| Ok(live))?)?,
    )?;
    Ok(Value::Table(t))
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
        let runtime = upgrade(&me)?;
        runtime.lasting(&plugin, "UI:Decorate", None)?;
        let (weak, p, i) = (me.clone(), plugin.clone(), id.clone());
        let publish = lua.create_function(move |lua, (at, tree): (String, Value)| {
            let node = to_node(lua, &tree, 0)?;
            let Some((window, row)) = at.split_once('|') else {
                return Ok(());
            };
            let window = window.parse::<u64>().unwrap_or_default();
            if let Some(runtime) = weak.upgrade() {
                runtime.decoration_drawn(&p, &i, window, row, node);
            }
            Ok(())
        })?;
        let destroy: Function = decorate.call((spec, publish))?;
        runtime
            .decorate(&plugin, &id, rows, tool_kinds, place)
            .map_err(bad_argument)?;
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
