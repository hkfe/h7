//! The Lua side: the `h7` table and the `ctx` passed to callbacks.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use h7_core::{Core, Session};
use h7_protocol::{Level, UiPiece};
use mlua::{Function, Lua, LuaSerdeExt, Result, Table, UserData, UserDataMethods, Value};

use crate::{BUILTIN, Pick, Registry, ScriptCommand, ui};

/// Sets the global `h7` table: `h7.command(name, description, fn)`,
/// `h7.on(event_kind, fn)`, and with a core `h7.rename_chat(id, name)` and
/// `h7.pin_chat(id, pinned)`.
pub fn install(lua: &Lua, registry: &Rc<RefCell<Registry>>, core: Option<Arc<Core>>) -> Result<()> {
    let h7 = lua.create_table()?;
    let r = Rc::clone(registry);
    h7.set(
        "command",
        lua.create_function(
            move |_, (name, description, f): (String, String, Function)| {
                let mut registry = r.borrow_mut();
                let script = registry.loading.clone();
                let builtin = script == BUILTIN;
                registry
                    .commands
                    .retain(|(c, _)| c.name != name || c.builtin != builtin);
                let command = ScriptCommand {
                    name,
                    description,
                    script,
                    builtin,
                };
                registry.commands.push((command, f));
                Ok(())
            },
        )?,
    )?;
    let r = Rc::clone(registry);
    h7.set(
        "on",
        lua.create_function(move |_, (event, f): (String, Function)| {
            let mut registry = r.borrow_mut();
            let script = registry.loading.clone();
            registry.handlers.push((event, script, f));
            Ok(())
        })?,
    )?;
    if let Some(core) = core {
        let c = Arc::clone(&core);
        h7.set(
            "rename_chat",
            lua.create_function(move |_, (id, name): (String, String)| {
                c.rename_chat(&id, &name).map_err(mlua::Error::external)
            })?,
        )?;
        h7.set(
            "pin_chat",
            lua.create_function(move |_, (id, pinned): (String, bool)| {
                core.pin_chat(&id, pinned).map_err(mlua::Error::external)
            })?,
        )?;
    }
    lua.globals().set("h7", h7)
}

/// The `ctx` a callback gets: `ctx.session` (nil without one) and the UI
/// pieces: `notify(text, level?)`, `status(text, style?)` (this script's
/// footer segment), `pick(title, options, fn(index))`,
/// `panel(key, title, lines)` and `action(name)`.
pub fn context(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    script: &str,
    session: Option<&Session>,
) -> Result<Table> {
    let ctx = lua.create_table()?;
    if let Some(session) = session {
        ctx.set("session", LuaSession(session.clone()))?;
    }
    let r = Rc::clone(registry);
    ctx.set(
        "notify",
        lua.create_function(move |lua, (text, level): (String, Option<String>)| {
            let level: Level = match level {
                Some(level) => lua.from_value(Value::String(lua.create_string(&level)?))?,
                None => Level::Info,
            };
            r.borrow_mut().show(UiPiece::Notice { text, level });
            Ok(())
        })?,
    )?;
    let r = Rc::clone(registry);
    let key = script.to_string();
    ctx.set(
        "status",
        lua.create_function(move |lua, (text, style): (Option<String>, Value)| {
            let text = text.unwrap_or_default();
            let style = ui::style(lua, style)?;
            let mut registry = r.borrow_mut();
            registry.show(UiPiece::Status {
                key: key.clone(),
                text,
                style,
            });
            Ok(())
        })?,
    )?;
    let r = Rc::clone(registry);
    let (owner, owner_session) = (script.to_string(), session.cloned());
    ctx.set(
        "pick",
        lua.create_function(
            move |lua, (title, options, function): (String, Table, Function)| {
                let options = ui::pick_options(lua, options)?;
                let mut registry = r.borrow_mut();
                let ui_id = registry.show(UiPiece::Pick { title, options });
                let pick = Pick {
                    script: owner.clone(),
                    function,
                    session: owner_session.clone(),
                };
                registry.picks.insert(ui_id, pick);
                Ok(())
            },
        )?,
    )?;
    let r = Rc::clone(registry);
    ctx.set(
        "panel",
        lua.create_function(
            move |lua, (key, title, lines): (String, String, Option<Table>)| {
                let lines = match lines {
                    Some(lines) => ui::lines(lua, lines)?,
                    None => Vec::new(),
                };
                r.borrow_mut().show(UiPiece::Panel { key, title, lines });
                Ok(())
            },
        )?,
    )?;
    let r = Rc::clone(registry);
    ctx.set(
        "action",
        lua.create_function(move |lua, name: String| {
            let name = lua.from_value(Value::String(lua.create_string(&name)?))?;
            r.borrow_mut().show(UiPiece::Action { name });
            Ok(())
        })?,
    )?;
    Ok(ctx)
}

/// The core session as Lua sees it.
struct LuaSession(Session);

impl UserData for LuaSession {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("send", |_, this, text: String| {
            this.0.send(&text).map_err(mlua::Error::external)
        });
        methods.add_method("interrupt", |_, this, ()| {
            this.0.interrupt().map_err(mlua::Error::external)
        });
        methods.add_method("set_model", |_, this, model: String| {
            this.0.set_model(&model).map_err(mlua::Error::external)
        });
        methods.add_method("set_mode", |_, this, mode: String| {
            this.0.set_mode(&mode).map_err(mlua::Error::external)
        });
        methods.add_method("status", |lua, this, ()| {
            let status = this.0.status();
            let table = lua.create_table()?;
            table.set("cwd", status.cwd.display().to_string())?;
            table.set("session_id", status.session_id)?;
            table.set("model", status.model)?;
            table.set("mode", status.mode)?;
            table.set("context_tokens", status.context_tokens)?;
            table.set("context_window", status.context_window)?;
            table.set("cost_usd", status.cost_usd)?;
            table.set("busy", status.busy)?;
            Ok(table)
        });
        methods.add_method("history", |lua, this, ()| lua.to_value(&this.0.history()));
        methods.add_method("agents", |lua, this, ()| lua.to_value(&this.0.agents()));
        methods.add_method("todos", |lua, this, ()| lua.to_value(&this.0.todos()));
    }
}
