//! The Lua side: the `h7` table and the `ctx` passed to callbacks.

use std::cell::RefCell;
use std::rc::Rc;

use h7_core::Session;
use mlua::{Function, Lua, LuaSerdeExt, Result, Table, UserData, UserDataMethods};

use crate::{Output, Registry, ScriptCommand};

/// Sets the global `h7` table: `h7.command(name, description, fn)` and
/// `h7.on(event_type, fn)`.
pub fn install(lua: &Lua, registry: &Rc<RefCell<Registry>>) -> Result<()> {
    let h7 = lua.create_table()?;
    let r = Rc::clone(registry);
    h7.set(
        "command",
        lua.create_function(
            move |_, (name, description, f): (String, String, Function)| {
                let mut registry = r.borrow_mut();
                let script = registry.loading.clone();
                registry.commands.retain(|(c, ..)| c.name != name);
                registry.commands.push((
                    ScriptCommand {
                        name,
                        description,
                        script: script.clone(),
                    },
                    script,
                    f,
                ));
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
    lua.globals().set("h7", h7)
}

/// The `ctx` a callback gets: `ctx.session`, `ctx.notify(text)`,
/// `ctx.status(text)` (this script's status-line segment).
pub fn context(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    script: &str,
    session: &Session,
) -> Result<Table> {
    let ctx = lua.create_table()?;
    ctx.set("session", LuaSession(session.clone()))?;
    let r = Rc::clone(registry);
    ctx.set(
        "notify",
        lua.create_function(move |_, text: String| {
            r.borrow_mut().output.push(Output::Notify(text));
            Ok(())
        })?,
    )?;
    let r = Rc::clone(registry);
    let script = script.to_string();
    ctx.set(
        "status",
        lua.create_function(move |_, text: Option<String>| {
            r.borrow_mut()
                .segments
                .insert(script.clone(), text.unwrap_or_default());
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
    }
}
