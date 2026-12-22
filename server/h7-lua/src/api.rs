//! The Lua side: the `h7` table and the `ctx` passed to callbacks.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use std::collections::BTreeMap;

use h7_core::Session;
use h7_protocol::{Anim, KeyBinding, Level, ScreenView, Slot, Transition, UiPiece};
use mlua::{Function, Lua, LuaSerdeExt, Result, Table, UserData, UserDataMethods, Value};

use crate::error::{Code, H7Error};
use crate::task::{DoneCall, FutureState, LuaFuture, Ready};
use crate::{
    AGENT_MODES, Activity, AgentStart, AgentsAccess, BUILTIN, BYPASS_MODE, Button, HistoryAccess,
    HistoryJob, IndexProgress, ModelAccess, NotifyAccess, Origin, OsNote, Pick, PluginId,
    PresenceAccess, Registry, Run, RunAccess, SESSION_MODES, ScanBatch, ScriptCommand, SearchHit,
    Setup, Size, Source, SwapAccess, UsageRow, View, plugin_of, require, to_lua, ui,
};
use h7_core::Completion;
use h7_protocol::PickOption;

/// Plugin `id`'s own `h7` table: `h7.command(name, description, fn)`,
/// `h7.on(event_kind, fn, opts?)`, `h7.theme(name, colors)`, `h7.motion(spec)`,
/// `h7.key(key, description, fn(ctx), opts?)`, `h7.config(key)`,
/// `h7.sessions()`, `h7.clients()`, `h7.require(name)` (another script's
/// module), and with a core `h7.rename_chat(id, name)` and
/// `h7.pin_chat(id, pinned)`. The store, timers and spawned tasks use the
/// plugin acting at the time of each call, even inside a library.
pub fn plugin_h7(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    setup: &Rc<Setup>,
    id: Rc<PluginId>,
) -> Result<Table> {
    let core = setup.core.clone();
    let h7 = lua.create_table()?;
    h7.set("plugins", crate::manage::table(lua, registry, setup, &id)?)?;
    for (name, repeat) in [("after", false), ("every", true)] {
        let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
        h7.set(
            name,
            lua.create_function(move |_, (ms, f): (f64, Function)| {
                timer(&r, &owner, name, repeat, ms, f)
            })?,
        )?;
    }
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "command",
        lua.create_function(
            move |_, (name, description, f): (String, String, Function)| {
                let mut registry = r.borrow_mut();
                if registry.library(&owner) {
                    return Ok(());
                }
                let script = script_of(&registry, &owner);
                // Only H7's embedded script is built in, whatever a file is called.
                let builtin = script == BUILTIN && owner.origin == Origin::Builtin;
                registry
                    .commands
                    .retain(|(c, ..)| c.name != name || c.builtin != builtin);
                let command = ScriptCommand {
                    name,
                    description,
                    script,
                    builtin,
                };
                registry.commands.push((command, Rc::clone(&owner), f));
                Ok(())
            },
        )?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "on",
        lua.create_function(
            move |_, (event, f, opts): (String, Function, Option<Table>)| {
                let from_folders = match opts.map(|t| t.raw_get("from_folders")).transpose()? {
                    None | Some(Value::Nil) => false,
                    Some(Value::Boolean(flag)) => flag,
                    _ => {
                        return Err(crate::error::bad_argument(
                            "h7.on from_folders must be a boolean",
                        ));
                    }
                };
                let mut registry = r.borrow_mut();
                let subscription = Subscription {
                    registry: Rc::clone(&r),
                    event: event.clone(),
                    owner: Rc::clone(&owner),
                    function: f.clone(),
                    from_folders,
                    off: std::cell::Cell::new(true),
                };
                if registry.library(&owner) {
                    return Ok(subscription);
                }
                let script = script_of(&registry, &owner);
                registry
                    .handlers
                    .push((event, script, Rc::clone(&owner), f, from_folders));
                subscription.off.set(false);
                Ok(subscription)
            },
        )?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "theme",
        lua.create_function(
            move |_, (name, colors): (String, BTreeMap<String, String>)| {
                let mut registry = r.borrow_mut();
                if registry.library(&owner) || registry.lazy_lasting(&owner, "h7.theme") {
                    return Ok(());
                }
                registry.theme = Some(UiPiece::Theme { name, colors });
                Ok(())
            },
        )?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "motion",
        lua.create_function(move |lua, spec: Table| {
            let library = r.borrow().library(&owner);
            if library || r.borrow_mut().lazy_lasting(&owner, "h7.motion") {
                return Ok(());
            }
            let tokens: BTreeMap<String, u64> = lua.from_value(spec.get("tokens")?)?;
            let easings: BTreeMap<String, [f64; 4]> = lua.from_value(spec.get("easings")?)?;
            let presets: BTreeMap<String, Anim> = lua.from_value(spec.get("presets")?)?;
            r.borrow_mut().motion = Some(UiPiece::Motion {
                tokens,
                easings,
                presets,
                reduced: spec.get::<Option<bool>>("reduced")?.unwrap_or(false),
                fps: spec.get("fps")?,
            });
            Ok(())
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "working_words",
        lua.create_function(move |lua, (words, opts): (Vec<String>, Option<Table>)| {
            let library = r.borrow().library(&owner);
            if library || r.borrow_mut().lazy_lasting(&owner, "h7.working_words") {
                return Ok(());
            }
            let (every_ms, style) = match opts {
                Some(opts) => (opts.get("every_ms")?, lua.from_value(opts.get("style")?)?),
                None => (None, None),
            };
            let words = (words.into_iter())
                .map(|w| w.trim().to_string())
                .filter(|w| !w.is_empty())
                .collect();
            r.borrow_mut().words = Some(UiPiece::Words {
                words,
                every_ms,
                style,
            });
            Ok(())
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "key",
        lua.create_function(
            move |_, (key, description, f, opts): (String, String, Function, Option<Table>)| {
                let after_ms = match opts {
                    Some(opts) => opts.get("after_ms")?,
                    None => None,
                };
                let mut registry = r.borrow_mut();
                if registry.library(&owner)
                    || (key == "idle" && registry.lazy_lasting(&owner, "h7.key(\"idle\")"))
                {
                    return Ok(());
                }
                let script = script_of(&registry, &owner);
                registry.keys.retain(|(b, ..)| b.key != key);
                let binding = KeyBinding {
                    key,
                    description,
                    after_ms,
                };
                registry.keys.push((binding, script, Rc::clone(&owner), f));
                Ok(())
            },
        )?,
    )?;
    let c = core.clone();
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "config",
        lua.create_function(move |lua, key: String| {
            // A schema-2 plugin reads its settings with h7.settings, and
            // here only its own table and model, effort and theme.
            let private = {
                let r = r.borrow();
                (r.settings.plugins.get(&owner.name)).is_some_and(|(m, _)| m.schema >= 2)
                    && !crate::settings::config_key_allowed(&owner.name, &key)
            };
            if private {
                let mut r = r.borrow_mut();
                if r.config_private.insert(owner.name.clone()) {
                    let script = script_of(&r, &owner);
                    r.show(UiPiece::Notice {
                        text: format!(
                            "script {script}: h7/config_private: h7.config(\"{key}\") is not this \
                             plugin's; it reads its own settings with h7.settings"
                        ),
                        level: Level::Warn,
                    });
                }
                return Ok(Value::Nil);
            }
            let value = c.as_ref().and_then(|core| core.setting(&key));
            let value = value.and_then(|v| r.borrow().settings.scrub(&owner.name, &key, v));
            match value {
                Some(value) => to_lua(lua, &value),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    // h7.settings: this plugin's settings, read-only.
    let settings = lua.create_table()?;
    let meta = lua.create_table()?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    meta.set(
        "__index",
        lua.create_function(move |lua, (_, key): (Value, String)| {
            let secret = secret_setting(&r.borrow(), &owner, &key);
            match secret {
                Some(Some(secret)) => return Ok(Value::UserData(lua.create_userdata(secret)?)),
                Some(None) => return Ok(Value::Nil),
                None => {}
            }
            match r.borrow().settings.get(&owner.name, &key) {
                Some(value) => {
                    // A list it holds is read-only too.
                    let value = to_lua(lua, &value)?;
                    crate::env::freeze_deep(&value);
                    Ok(value)
                }
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(|_, _: mlua::MultiValue| -> Result<()> {
            Err(mlua::Error::runtime(
                "h7.settings is read-only: the user sets them in config.toml ([plugins.<name>])",
            ))
        })?,
    )?;
    meta.set("__metatable", false)?;
    meta.set_readonly(true);
    settings.set_metatable(Some(meta))?;
    settings.set_readonly(true);
    h7.set("settings", settings)?;
    let home = (setup.core.as_ref()).map(|core| core.h7_home().to_path_buf());
    h7.set("fs", fs_table(lua, home)?)?;
    h7.set("store", crate::store::table(lua, registry)?)?;
    h7.set(
        "now_ms",
        lua.create_function(|_, ()| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            Ok(now.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)))
        })?,
    )?;
    // The scrubber (lua/scrub.luau): pure, so no permission.
    let scrub = crate::scrub::load(lua)?;
    h7.set("scrub", scrub.get::<Function>("scrub")?)?;
    h7.set("scrub_names", scrub.get::<Function>("names")?)?;
    h7.set("null", crate::json::null(lua))?;
    h7.set(
        "array",
        lua.create_function(|lua, t: Value| {
            let t = match t {
                Value::Nil => lua.create_table()?,
                Value::Table(t) if t.is_readonly() => {
                    return Err(crate::error::bad_argument(
                        "h7.array cannot mark a read-only table; copy it first",
                    ));
                }
                Value::Table(t) => t,
                other => {
                    return Err(crate::error::bad_argument(format!(
                        "h7.array takes a table, not a {}",
                        other.type_name()
                    )));
                }
            };
            crate::json::mark_array(lua, &t)?;
            Ok(t)
        })?,
    )?;
    // h7.fail(code, vars?): ctx.problem, then raised.
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    let problem = lua.create_function(move |lua, (code, vars): (Value, Option<Table>)| {
        let Value::String(code) = code else {
            return Err(crate::error::bad_argument(
                "h7.fail takes a code such as \"not_found\"",
            ));
        };
        crate::problems::raise(lua, &r, &owner, &code.to_str()?, vars, true)
    })?;
    let fail: Function = lua
        .load("local problem = ...\nreturn function(code, vars) error(problem(code, vars), 2) end")
        .set_name("=h7.fail")
        .call(problem)?;
    h7.set("fail", fail)?;
    let name = id.name.clone();
    h7.set(
        "error",
        lua.create_function(move |lua, (code, vars): (Value, Option<Table>)| {
            let Value::String(code) = code else {
                return Err(crate::error::bad_argument(
                    "h7.error takes a code such as \"not_found\"",
                ));
            };
            crate::error::plugin_error(lua, &name, &code.to_str()?, vars)
        })?,
    )?;
    let api = lua.create_table()?;
    api.set("version", crate::api_version::API_VERSION)?;
    api.set(
        "has",
        lua.create_function(|_, name: String| Ok(crate::api_version::has(&name)))?,
    )?;
    api.set_readonly(true);
    h7.set("api", api)?;
    let about = setup.about.clone().unwrap_or_else(|| crate::About {
        version: env!("CARGO_PKG_VERSION").into(),
        ..crate::About::default()
    });
    h7.set(
        "about",
        lua.create_function(move |lua, ()| {
            let table = lua.create_table()?;
            table.set("version", about.version.clone())?;
            table.set("api", crate::api_version::API_VERSION)?;
            table.set("ref", about.git_ref.clone())?;
            table.set("os", std::env::consts::OS)?;
            table.set("arch", std::env::consts::ARCH)?;
            table.set("home", about.home.display().to_string())?;
            Ok(table)
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    let model = setup.model.clone();
    h7.set(
        "complete",
        lua.create_function(move |lua, (spec, function): (Table, Option<Function>)| {
            let (function, future) = callback_or_future(lua, &r, function)?;
            complete(lua, &r, &owner, model.as_ref(), spec, function)?;
            Ok(future)
        })?,
    )?;
    h7.set(
        "presence",
        presence_table(lua, registry, &id, setup.presence.clone())?,
    )?;
    h7.set("os", os_table(lua, registry, &id, setup.notify.clone())?)?;
    h7.set("approvals", approvals_table(lua, registry, &id)?)?;
    h7.set(
        "http",
        crate::http::table(lua, registry, &id, setup.net.clone())?,
    )?;
    h7.set(
        "agents",
        agents_table(lua, registry, &id, setup.agents.clone())?,
    )?;
    h7.set(
        "history",
        history_table(lua, registry, &id, setup.history.clone())?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    let runner = setup.run.clone();
    h7.set(
        "run",
        lua.create_function(move |lua, (spec, function): (Table, Option<Function>)| {
            let (function, future) = callback_or_future(lua, &r, function)?;
            run(lua, &r, &owner, runner.as_ref(), spec, function)?;
            Ok(future)
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "emit",
        lua.create_function(move |lua, (name, payload): (String, Value)| {
            if let Err(e) = crate::bus::check(&mut r.borrow_mut(), &owner, &name)? {
                return Ok((false, Value::Table(e.to_lua(lua)?)));
            }
            let payload = crate::json::encode(lua, &payload)
                .map_err(|e| crate::error::bad_argument(format!("h7.emit payload: {e}")))?;
            let sent = crate::bus::emit(&mut r.borrow_mut(), &owner, &name, payload)?;
            match sent {
                Ok(()) => Ok((true, Value::Nil)),
                Err(e) => Ok((false, Value::Table(e.to_lua(lua)?))),
            }
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "spawn",
        lua.create_function(move |lua, function: Function| spawn(lua, &r, &owner, function))?,
    )?;
    let r = Rc::clone(registry);
    h7.set(
        "require",
        lua.create_function(move |lua, name: String| require(lua, &r, &name))?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(&id));
    h7.set(
        "provide",
        lua.create_function(move |lua, args| crate::exports::provide(lua, &r, &owner, args))?,
    )?;
    let r = Rc::clone(registry);
    h7.set(
        "use",
        lua.create_function(move |lua, args| crate::exports::lookup(lua, &r.borrow(), args))?,
    )?;
    let clients = setup.clients.clone();
    h7.set(
        "clients",
        lua.create_function(move |lua, ()| {
            let list = clients.as_ref().map(|f| f()).unwrap_or_default();
            to_lua(lua, &list)
        })?,
    )?;
    let backends = setup.backends.clone();
    h7.set(
        "backends",
        lua.create_function(move |lua, ()| {
            let list = backends.as_ref().map(|f| f()).unwrap_or_default();
            to_lua(lua, &list)
        })?,
    )?;
    let (r, owner, usage) = (Rc::clone(registry), Rc::clone(&id), setup.usage.clone());
    h7.set(
        "backend_usage",
        lua.create_function(move |lua, backend: String| {
            crate::usage::ask(lua, &r, &owner, usage.as_ref(), backend)
        })?,
    )?;
    let (sessions, by_id) = (setup.sessions.clone(), setup.session_by_id.clone());
    h7.set(
        "sessions",
        lua.create_function(move |lua, ()| {
            let list = sessions.as_ref().map(|f| f()).unwrap_or_default();
            let items = lua.create_table()?;
            for info in list {
                let key = (by_id.as_ref())
                    .and_then(|f| f(&info.session_id))
                    .map(|s| s.key());
                let item = to_lua(lua, &info)?;
                if let (Value::Table(t), Some(key)) = (&item, key) {
                    t.set("key", key)?;
                }
                items.push(item)?;
            }
            Ok(items)
        })?,
    )?;
    let (r, owner, by_id) = (
        Rc::clone(registry),
        Rc::clone(&id),
        setup.session_by_id.clone(),
    );
    h7.set(
        "session",
        lua.create_function(move |_, id: String| {
            let found = by_id.as_ref().and_then(|f| f(&id));
            Ok(found.map(|session| LuaSession {
                session,
                owner: Rc::clone(&owner),
                registry: Rc::clone(&r),
            }))
        })?,
    )?;
    let (r, owner, id_of) = (Rc::clone(registry), Rc::clone(&id), setup.id_of.clone());
    h7.set(
        "with",
        lua.create_function(move |lua, (session, f): (mlua::AnyUserData, Function)| {
            let session = session.borrow::<LuaSession>()?.session.clone();
            with(lua, &r, &owner, id_of.as_ref(), session, f)
        })?,
    )?;
    let (r, owner, window_of) = (Rc::clone(registry), Rc::clone(&id), setup.window.clone());
    h7.set(
        "window",
        lua.create_function(move |lua, (window, f): (u64, Function)| {
            in_window(lua, &r, &owner, window_of.as_ref(), window, f)
        })?,
    )?;
    if let Some(core) = core {
        let tell = setup.chat_changed.clone();
        let changed = move |id: &str| {
            if let Some(tell) = &tell {
                tell(id)
            }
        };
        let (c, told, by) = (Arc::clone(&core), changed.clone(), id.name.clone());
        h7.set(
            "rename_chat",
            lua.create_function(move |_, (id, name): (String, String)| {
                let kept =
                    (c.rename_chat_by(&id, &name, Some(&by))).map_err(mlua::Error::external)?;
                told(&id);
                Ok(kept)
            })?,
        )?;
        let (c, r, owner) = (Arc::clone(&core), Rc::clone(registry), Rc::clone(&id));
        h7.set(
            "chat",
            lua.create_function(move |lua, id: String| {
                let extras = c.chat_extras().remove(&id);
                if extras.is_none() && c.chat(&id).is_none() {
                    return Ok(Value::Nil);
                }
                let extras = extras.unwrap_or_default();
                let table = lua.create_table()?;
                table.set("name", extras.name)?;
                table.set("pinned", extras.pinned)?;
                table.set("named_by", extras.named_by)?;
                meta_methods(lua, &table, &c, &r, &owner, Some(id))?;
                Ok(Value::Table(table))
            })?,
        )?;
        h7.set(
            "pin_chat",
            lua.create_function(move |_, (id, pinned): (String, bool)| {
                core.pin_chat(&id, pinned).map_err(mlua::Error::external)?;
                changed(&id);
                Ok(())
            })?,
        )?;
        // The same, grouped: `h7.chats.rename`, `.pin` and `.get`.
        let chats = lua.create_table()?;
        for (new, old) in [
            ("rename", "rename_chat"),
            ("pin", "pin_chat"),
            ("get", "chat"),
        ] {
            chats.set(new, h7.get::<Function>(old)?)?;
        }
        h7.set("chats", chats)?;
    }
    Ok(h7)
}

/// For a `secret = true` setting `key` of plugin `owner`: `Some` of its
/// handle when `secrets.toml` sets it (never for a project folder's
/// plugin), `Some(None)` when it does not. `None` for any other key.
fn secret_setting(
    r: &Registry,
    owner: &PluginId,
    key: &str,
) -> Option<Option<crate::secret::Secret>> {
    let (m, _) = r.settings.plugins.get(&owner.name)?;
    let setting = (m.settings.iter()).find(|s| s.key == key && s.secret)?;
    if matches!(owner.origin, Origin::Folder(_)) {
        return Some(None);
    }
    let Some(core) = r.setup.core.as_ref() else {
        return Some(None);
    };
    let secret = crate::secret::Secret {
        owner: owner.clone(),
        key: key.to_string(),
        renamed_from: setting.renamed_from.clone(),
        hosts: setting.hosts.clone(),
        wrap: Default::default(),
    };
    Some(secret.value(core.h7_home()).is_some().then_some(secret))
}

/// `h7.spawn(fn)`: runs `fn` as a task of its own, once the entry point
/// under way returns. Its future gets what `fn` returns, or its error.
fn spawn(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    function: Function,
) -> Result<LuaFuture> {
    let state = FutureState::new();
    let future = LuaFuture {
        state: Rc::clone(&state),
        registry: Rc::clone(registry),
    };
    let mut r = registry.borrow_mut();
    let script = script_of(&r, owner);
    let (owner, script) = registrant(&r, owner, &script);
    // The task that runs now (out of `tasks` meanwhile) counts too.
    let running = r
        .current_task
        .as_ref()
        .is_some_and(|(id, _, by)| Some(*id) != r.test_driver() && **by == *owner);
    if r.tasks_of(&owner) + usize::from(running) >= crate::task::MAX_TASKS {
        drop(r);
        let error = H7Error::new(
            Code::TooMany,
            format!(
                "the {} plugin already has {} tasks",
                owner.label(),
                crate::task::MAX_TASKS
            ),
        );
        crate::task::cancel_with(lua, registry, &state, &error)?;
        return Ok(future);
    }
    r.start_task(lua, owner, script, function, state)?;
    Ok(future)
}

/// The callback a plugin gave, or, without one, a callback that resolves
/// a fresh future with the answer: `(answer, nil)`, or `(nil, error)` for
/// an answer `{error = why}`.
fn callback_or_future(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    function: Option<Function>,
) -> Result<(Function, Option<LuaFuture>)> {
    if let Some(function) = function {
        return Ok((function, None));
    }
    let state = FutureState::new();
    let future = LuaFuture {
        state: Rc::clone(&state),
        registry: Rc::clone(registry),
    };
    {
        let mut r = registry.borrow_mut();
        if let Some(acting) = r.acting.clone() {
            r.track(&acting, &state);
        }
    }
    let r = Rc::clone(registry);
    let resolver = lua.create_function(move |lua, (answer, _ctx): (Value, Value)| {
        let why = match &answer {
            Value::Table(t) => t.raw_get::<Option<String>>("error")?,
            _ => None,
        };
        let (value, error) = match why {
            Some(why) => {
                let code = if why.starts_with("not allowed") {
                    Code::PermDenied
                } else {
                    Code::Unavailable
                };
                crate::task::failure(lua, &H7Error::new(code, why))?
            }
            None => (answer, Value::Nil),
        };
        crate::task::resolve(&mut r.borrow_mut(), &state, value, error);
        Ok(())
    })?;
    Ok((resolver, Some(future)))
}

/// `:meta()` and `:set_meta(key, value, {inherit = true}?)` on `table`,
/// for chat `chat` (none: a thread with no chat yet): what the acting
/// plugin keeps about the chat, its own only (see
/// [`h7_core::Core::set_plugin_meta`]). Folder plugins keep none.
fn meta_methods(
    lua: &Lua,
    table: &Table,
    core: &Arc<h7_core::Core>,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    chat: Option<String>,
) -> Result<()> {
    let (c, r, o, id) = (
        Arc::clone(core),
        Rc::clone(registry),
        Rc::clone(owner),
        chat.clone(),
    );
    table.set(
        "meta",
        lua.create_function(move |lua, _this: Value| {
            let plugin = meta_plugin(&r, &o, "meta")?;
            match &id {
                Some(id) => to_lua(lua, &c.plugin_meta(id, &plugin)),
                None => Ok(Value::Table(lua.create_table()?)),
            }
        })?,
    )?;
    let (c, r, o) = (Arc::clone(core), Rc::clone(registry), Rc::clone(owner));
    table.set(
        "set_meta",
        lua.create_function(
            move |lua, (_this, key, value, options): (Value, String, Value, Option<Table>)| {
                let plugin = meta_plugin(&r, &o, "set_meta")?;
                let Some(id) = &chat else {
                    return Err(mlua::Error::runtime(
                        "set_meta: the thread has no chat yet (it gets one with its first message)",
                    ));
                };
                let inherit = match &options {
                    Some(options) => options.get::<Option<bool>>("inherit")?.unwrap_or(false),
                    None => false,
                };
                let value: Option<serde_json::Value> = match value {
                    Value::Nil => None,
                    value => Some(lua.from_value(value)?),
                };
                (c.set_plugin_meta(id, &plugin, &key, value, inherit))
                    .map_err(|e| mlua::Error::runtime(format!("set_meta: {e}")))
            },
        )?,
    )?;
    Ok(())
}

/// The plugin whose meta a `:meta` call reads: the one acting, which must
/// be the handle's own, and never a folder's (`E_META_FOLDER`).
fn meta_plugin(registry: &Rc<RefCell<Registry>>, owner: &PluginId, call: &str) -> Result<String> {
    acting_owner(&registry.borrow(), owner, call)?;
    if matches!(owner.origin, Origin::Folder(_)) {
        return Err(mlua::Error::runtime(format!(
            "{call}: folder plugins keep no chat meta (E_META_FOLDER)"
        )));
    }
    Ok(owner.name.clone())
}

/// What `h7.on` returns: `:off()` stops that handler. Calling it again
/// does nothing.
struct Subscription {
    registry: Rc<RefCell<Registry>>,
    event: String,
    owner: Rc<PluginId>,
    function: Function,
    from_folders: bool,
    off: std::cell::Cell<bool>,
}

impl UserData for Subscription {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("off", |_, this, ()| {
            if this.off.replace(true) {
                return Ok(());
            }
            let mut r = this.registry.borrow_mut();
            let found = r
                .handlers
                .iter()
                .position(|(event, _, owner, f, from_folders)| {
                    *event == this.event
                        && *from_folders == this.from_folders
                        && Rc::ptr_eq(owner, &this.owner)
                        && f.to_pointer() == this.function.to_pointer()
                });
            if let Some(at) = found {
                r.handlers.remove(at);
            }
            Ok(())
        });
    }
}

/// The file of plugin `id` that runs or loads now (`dispatch/sanitize.luau`
/// while that module loads), else its entry file: what errors and status
/// segments name.
pub(crate) fn script_of(registry: &Registry, id: &PluginId) -> String {
    for script in [&registry.running, &registry.loading] {
        if !script.is_empty() && plugin_of(script) == id.name {
            return script.clone();
        }
    }
    match registry.sources.get(&id.name) {
        Some(Source::Code(file, ..)) => file.clone(),
        _ => format!("{}.luau", id.name),
    }
}

/// The plugin whose entry point runs now must be `owner`: a plugin's
/// permissions work only from its own code, never from a function another
/// plugin calls or a handle another plugin holds.
pub(crate) fn acting_owner(registry: &Registry, owner: &PluginId, api: &str) -> Result<()> {
    match &registry.acting {
        Some(acting) if **acting == *owner => Ok(()),
        Some(acting) => Err(mlua::Error::runtime(format!(
            "{api}: {} called the {} plugin's {api}; a plugin's permissions work only from its own handlers, commands, keys, timers and callbacks",
            acting.label(),
            owner.label()
        ))),
        None => Err(mlua::Error::runtime(format!(
            "{api}: no plugin is running; a plugin's permissions work only from its own handlers, commands, keys, timers and callbacks"
        ))),
    }
}

/// A callback belongs to the plugin acting now, even through a borrowed
/// `ctx` or a library. Keep its file for errors.
fn registrant(registry: &Registry, owner: &Rc<PluginId>, script: &str) -> (Rc<PluginId>, String) {
    match &registry.acting {
        Some(acting) if acting != owner => (Rc::clone(acting), script_of(registry, acting)),
        _ => (Rc::clone(owner), script.to_string()),
    }
}

/// Calls `waiting` back with `(arg, ctx)` as its plugin: as a task of its
/// own, once the entry point under way returns, so it may wait too.
fn call_back(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    waiting: Pick,
    arg: impl mlua::IntoLua,
) -> Result<()> {
    let arg = mlua::IntoLua::into_lua(arg, lua)?;
    let mut r = registry.borrow_mut();
    // Its `ctx` is about the session it was asked in, as before.
    let mut ctx = r.entry_ctx();
    ctx.session = waiting.session.clone();
    ctx.own = waiting.session.clone();
    let call = DoneCall {
        function: waiting.function,
        owner: waiting.owner,
        script: waiting.script,
        ctx,
    };
    r.ready.push_back(Ready::Call(call, vec![arg], true));
    Ok(())
}

/// The `ctx` a callback gets: `ctx.session` (nil without one), `ctx.size`
/// (with a key) and the UI pieces: `notify(text, level?)`,
/// `status(text_or_spans, style?, {slot?}?)` (this script's segment of the status line, or with `slot = "top"` of the top line),
/// `pick(title, options, fn(index))`, `panel(key, title, lines)`,
/// `screen(key, lines, {view, hint, tick_ms, transition, on_key})`,
/// `popup(key, {title, right, footer, lines, width, transition}, on_key?)`,
/// `close(key)`, `label(target, text, style?)` and `action(name, arg?)`;
/// `ctx.window` is the window a key or command came from (nil for an
/// event or a timer): what is shown then goes to it alone. `ctx.client`
/// is that connection's record, if known.
pub fn context(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    plugin: &Rc<PluginId>,
    script: &str,
    session: Option<&Session>,
    size: Option<Size>,
) -> Result<Table> {
    let ctx = lua.create_table()?;
    let window = registry.borrow().window;
    ctx.set("window", window)?;
    if let Some(window) = window
        && let Some(client_of) = &registry.borrow().setup.client
        && let Some(client) = client_of(window)
    {
        ctx.set("client", to_lua(lua, &client)?)?;
    }
    ctx.set("row", registry.borrow().row.clone())?;
    if let Some(session) = session {
        ctx.set(
            "session",
            LuaSession {
                session: session.clone(),
                owner: Rc::clone(plugin),
                registry: Rc::clone(registry),
            },
        )?;
    }
    if let Some(size) = size {
        let table = lua.create_table()?;
        table.set("columns", size.columns)?;
        table.set("rows", size.rows)?;
        ctx.set("size", table)?;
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
    // ctx.problem(code, vars?): shows problem <plugin>/<code> and records
    // it; returns it as an error value.
    let (r, owner) = (Rc::clone(registry), Rc::clone(plugin));
    ctx.set(
        "problem",
        lua.create_function(move |lua, (code, vars): (Value, Option<Table>)| {
            let Value::String(code) = code else {
                return Err(crate::error::bad_argument(
                    "ctx.problem takes a code such as \"not_found\"",
                ));
            };
            crate::problems::raise(lua, &r, &owner, &code.to_str()?, vars, false)
        })?,
    )?;
    let r = Rc::clone(registry);
    let key = script.to_string();
    ctx.set(
        "status",
        lua.create_function(
            move |lua, (text, style, opts): (Value, Value, Option<Table>)| {
                let style = ui::style(lua, style)?;
                let slot: Option<Slot> = match opts {
                    Some(opts) => lua.from_value(opts.get("slot")?)?,
                    None => None,
                };
                let (text, spans) = match text {
                    Value::Table(_) => {
                        let spans = ui::spans(lua, text)?;
                        let plain = spans.iter().map(|s| s.text.as_str()).collect();
                        (plain, (!spans.is_empty()).then_some(spans))
                    }
                    Value::Nil => (String::new(), None),
                    value => (value.to_string()?, None),
                };
                r.borrow_mut().show(UiPiece::Status {
                    key: key.clone(),
                    text,
                    style,
                    spans,
                    slot,
                });
                Ok(())
            },
        )?,
    )?;
    let (r, plugin_id) = (Rc::clone(registry), Rc::clone(plugin));
    let (owner, owner_session) = (script.to_string(), session.cloned());
    ctx.set(
        "pick",
        lua.create_function(
            move |lua, (title, options, function): (String, Table, Function)| {
                let options = ui::pick_options(lua, options)?;
                let mut registry = r.borrow_mut();
                let (by, script) = registrant(&registry, &plugin_id, &owner);
                let ui_id = registry.show(UiPiece::Pick { title, options });
                let pick = Pick {
                    script,
                    owner: by,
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
        lua.create_function(
            move |lua, (name, arg, opts): (String, Option<String>, Option<Table>)| {
                let name = lua.from_value(Value::String(lua.create_string(&name)?))?;
                let (session_id, back) = match opts {
                    Some(opts) => (opts.get("session_id")?, opts.get("back")?),
                    None => (None, None),
                };
                r.borrow_mut().show(UiPiece::Action {
                    name,
                    arg,
                    session_id,
                    back,
                });
                Ok(())
            },
        )?,
    )?;
    let (r, plugin_id) = (Rc::clone(registry), Rc::clone(plugin));
    let (owner, owner_session) = (script.to_string(), session.cloned());
    ctx.set(
        "list",
        lua.create_function(
            move |lua, (key, spec, on_key): (String, Table, Option<Function>)| {
                let piece = ui::list(lua, key.clone(), spec)?;
                let mut registry = r.borrow_mut();
                let (by, script) = registrant(&registry, &plugin_id, &owner);
                let view = View {
                    script,
                    owner: by,
                    on_key,
                    session: owner_session.clone(),
                };
                let window = registry.window;
                registry.views.insert((window, key), view);
                registry.show(piece);
                Ok(())
            },
        )?,
    )?;
    let (r, plugin_id) = (Rc::clone(registry), Rc::clone(plugin));
    let (owner, owner_session) = (script.to_string(), session.cloned());
    ctx.set(
        "screen",
        lua.create_function(
            move |lua, (key, lines, opts): (String, Table, Option<Table>)| {
                let lines = ui::lines(lua, lines)?;
                let opts = match opts {
                    Some(opts) => opts,
                    None => lua.create_table()?,
                };
                let view = match opts.get::<Option<Table>>("view")? {
                    Some(view) => Some(ScreenView {
                        agent_id: view.get("agent_id")?,
                    }),
                    None => None,
                };
                let hint = match opts.get::<Value>("hint")? {
                    Value::Nil => None,
                    hint => Some(ui::spans(lua, hint)?),
                };
                let piece = UiPiece::Screen {
                    key: key.clone(),
                    lines,
                    view,
                    hint,
                    // A tick runs the plugin: not more than ten a second.
                    tick_ms: opts
                        .get::<Option<u64>>("tick_ms")?
                        .map(|t| if t == 0 { 0 } else { t.max(MIN_TICK_MS) }),
                    transition: transition(lua, opts.get("transition")?)?,
                };
                let on_key = opts.get("on_key")?;
                let mut registry = r.borrow_mut();
                let (by, script) = registrant(&registry, &plugin_id, &owner);
                let view = View {
                    script,
                    owner: by,
                    on_key,
                    session: owner_session.clone(),
                };
                let window = registry.window;
                registry.views.insert((window, key), view);
                registry.show(piece);
                Ok(())
            },
        )?,
    )?;
    let (r, plugin_id) = (Rc::clone(registry), Rc::clone(plugin));
    let (owner, owner_session) = (script.to_string(), session.cloned());
    ctx.set(
        "popup",
        lua.create_function(
            move |lua, (key, popup, on_key): (String, Table, Option<Function>)| {
                let lines = match popup.get::<Option<Table>>("lines")? {
                    Some(lines) => ui::lines(lua, lines)?,
                    None => Vec::new(),
                };
                let piece = UiPiece::Popup {
                    key: key.clone(),
                    title: popup.get::<Option<String>>("title")?.unwrap_or_default(),
                    right: popup.get("right")?,
                    footer: popup.get("footer")?,
                    lines,
                    width: popup.get("width")?,
                    transition: transition(lua, popup.get("transition")?)?,
                };
                let mut registry = r.borrow_mut();
                let (by, script) = registrant(&registry, &plugin_id, &owner);
                let view = View {
                    script,
                    owner: by,
                    on_key,
                    session: owner_session.clone(),
                };
                let window = registry.window;
                registry.views.insert((window, key), view);
                registry.show(piece);
                Ok(())
            },
        )?,
    )?;
    let r = Rc::clone(registry);
    ctx.set(
        "close",
        lua.create_function(move |_, key: String| {
            let mut registry = r.borrow_mut();
            let window = registry.window;
            registry.views.remove(&(window, key.clone()));
            // One every window shares closes in every window.
            let shared = window.is_some() && registry.views.remove(&(None, key.clone())).is_some();
            let ui_id = registry.show(UiPiece::Close { key });
            if shared {
                registry.windows.remove(&ui_id);
            }
            Ok(())
        })?,
    )?;
    let r = Rc::clone(registry);
    ctx.set(
        "label",
        lua.create_function(
            move |lua, (target, text, style): (String, Option<String>, Value)| {
                let text = text.unwrap_or_default();
                let style = ui::style(lua, style)?;
                r.borrow_mut().show(UiPiece::Label {
                    target,
                    text,
                    style,
                });
                Ok(())
            },
        )?,
    )?;
    Ok(ctx)
}

/// A screen's or popup's `transition`: `{kind = "dissolve", ms = 330}`,
/// or nil.
fn transition(lua: &Lua, value: Value) -> Result<Option<Transition>> {
    match value {
        Value::Nil => Ok(None),
        value => lua.from_value(value).map(Some),
    }
}

/// `h7.after(ms, fn(ctx))` and `h7.every(ms, fn(ctx))`: a timer of the
/// plugin that runs (a library's belongs to the plugin that called it),
/// with a `ctx` about no session. It goes when the plugin reloads or is
/// turned off.
fn timer(
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    name: &str,
    repeat: bool,
    ms: f64,
    function: Function,
) -> Result<LuaTimer> {
    let mut r = registry.borrow_mut();
    if !ms.is_finite() {
        return Err(mlua::Error::runtime(format!("h7.{name}: ms is a number")));
    }
    let ms = ms.clamp(0.0, crate::MAX_DELAY_MS as f64) as u64;
    let mut wait = Duration::from_millis(ms);
    if repeat {
        wait = wait.max(crate::MIN_EVERY);
    }
    let script = script_of(&r, owner);
    let (owner, script) = registrant(&r, owner, &script);
    let held = (r.timers.values()).filter(|t| t.owner == owner).count();
    if held >= crate::MAX_TIMERS {
        return Err(mlua::Error::runtime(format!(
            "h7.{name}: the {} plugin has {} timers already; cancel one first",
            owner.label(),
            crate::MAX_TIMERS
        )));
    }
    r.next_timer += 1;
    let id = r.next_timer;
    let due = r.now() + wait;
    let depth = if repeat { 0 } else { r.bus_depth };
    let load_number = r.load_number;
    r.timers.insert(
        id,
        crate::Timer {
            due,
            every: repeat.then_some(wait),
            depth,
            script,
            load_number,
            owner,
            function,
            task: None,
        },
    );
    Ok(LuaTimer {
        id,
        registry: Rc::downgrade(registry),
    })
}

/// A timer as Lua sees it: `timer:cancel()`.
struct LuaTimer {
    id: u64,
    registry: std::rc::Weak<RefCell<Registry>>,
}

impl UserData for LuaTimer {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("cancel", |_, this, ()| {
            if let Some(r) = this.registry.upgrade() {
                r.borrow_mut().timers.remove(&this.id);
            }
            Ok(())
        });
    }
}

/// The core session as Lua sees it, the plugin whose `ctx` gave it, and
/// the scripts (who asks matters for [`BYPASS_MODE`]).
struct LuaSession {
    session: Session,
    owner: Rc<PluginId>,
    registry: Rc<RefCell<Registry>>,
}

impl UserData for LuaSession {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("send", |lua, this, text: String| {
            drive(lua, this, Drive::Send(text))
        });
        methods.add_method("interrupt", |lua, this, ()| {
            drive(lua, this, Drive::Interrupt)
        });
        methods.add_method("set_model", |lua, this, model: String| {
            drive(lua, this, Drive::Model(model))
        });
        methods.add_method("set_mode", |lua, this, mode: String| {
            if mode == BYPASS_MODE {
                if !this.own() && !sessions_allowed(&this.registry.borrow(), &this.owner) {
                    return Err(mlua::Error::runtime(format!(
                        "session:set_mode: the {} plugin may turn approvals off only in the thread its event or command is about, until you let it drive other threads",
                        this.owner.label()
                    )));
                }
                return set_bypass(lua, &this.registry, &this.owner, &this.session);
            }
            if !SESSION_MODES.contains(&mode.as_str()) {
                return Err(mlua::Error::runtime(format!(
                    "session:set_mode: mode is one of {}",
                    SESSION_MODES.join(", ")
                )));
            }
            drive(lua, this, Drive::Mode(mode))
        });
        methods.add_method("fork", fork_thread);
        methods.add_method("new_thread", new_thread);
        methods.add_method("swap", swap);
        // What `swap` would refuse whatever the thread is doing: a dry run
        // that starts no program.
        methods.add_method("swap_refusal", |_, this, backend: String| {
            let core = this.registry.borrow().setup.core.clone();
            let cwd = this.session.status().cwd;
            Ok(core
                .and_then(|core| core.swap_target(&backend, &cwd).err())
                .map(|e| e.to_string()))
        });
        methods.add_method("set_effort", |lua, this, effort: String| {
            drive(lua, this, Drive::Effort(effort))
        });
        methods.add_method("id", |_, this, ()| {
            let id_of = this.registry.borrow().setup.id_of.clone();
            Ok(id_of.and_then(|f| f(&this.session)))
        });
        methods.add_method("info", |lua, this, ()| {
            let (id_of, list) = {
                let r = this.registry.borrow();
                (r.setup.id_of.clone(), r.setup.sessions.clone())
            };
            let Some(id) = id_of.and_then(|f| f(&this.session)) else {
                return Ok(Value::Nil);
            };
            let infos = list.map(|f| f()).unwrap_or_default();
            match infos.into_iter().find(|info| info.session_id == id) {
                Some(info) => {
                    let item = to_lua(lua, &info)?;
                    if let Value::Table(t) = &item {
                        t.set("key", this.session.key())?;
                    }
                    Ok(item)
                }
                None => Ok(Value::Nil),
            }
        });
        // What the thread's agent offers, for a picker: its models (with
        // the efforts each takes) and modes, and which agent it is.
        methods.add_method("catalog", |lua, this, ()| {
            let catalog = (this.session.catalog())
                .map_err(|e| mlua::Error::runtime(format!("session:catalog: {e}")))?;
            let table = to_lua(lua, &catalog)?;
            if let Value::Table(t) = &table {
                t.set("backend", this.session.backend_id())?;
            }
            Ok(table)
        });
        methods.add_method("status", |lua, this, ()| {
            let status = this.session.status();
            let table = lua.create_table()?;
            table.set("cwd", status.cwd.display().to_string())?;
            table.set("session_id", status.session_id)?;
            table.set("model", status.model)?;
            table.set("mode", status.mode)?;
            table.set("effort", status.effort)?;
            table.set("context_tokens", status.context_tokens)?;
            table.set("context_window", status.context_window)?;
            table.set("cost_usd", status.cost_usd)?;
            table.set("busy", status.busy)?;
            table.set("backend", this.session.backend_id())?;
            Ok(table)
        });
        // Each row also has `at_ms`, when its line was written (nil for
        // a line that said no time).
        methods.add_method("history", |lua, this, ()| {
            let rows = lua.create_table()?;
            for (at, event) in this.session.history_timed() {
                let row = to_lua(lua, &event)?;
                if let (Value::Table(t), Some(at)) = (&row, at) {
                    t.set("at_ms", at)?;
                }
                rows.push(row)?;
            }
            Ok(rows)
        });
        methods.add_method("meta", |lua, this, ()| {
            this.meta_table(lua)?
                .get::<Function>("meta")?
                .call::<Value>(Value::Nil)
        });
        methods.add_method(
            "set_meta",
            |lua, this, (key, value, options): (String, Value, Option<Table>)| {
                let set = this.meta_table(lua)?.get::<Function>("set_meta")?;
                set.call::<()>((Value::Nil, key, value, options))
            },
        );
        methods.add_method("key", |_, this, ()| Ok(this.session.key()));
        methods.add_method("agents", |lua, this, ()| {
            to_lua(lua, &this.session.agents())
        });
        methods.add_method("todos", |lua, this, ()| to_lua(lua, &this.session.todos()));
    }
}

impl LuaSession {
    /// `meta` and `set_meta` for the thread's chat, as `h7.chat` has them.
    fn meta_table(&self, lua: &Lua) -> Result<Table> {
        let core = self.registry.borrow().setup.core.clone();
        let Some(core) = core else {
            return Err(mlua::Error::runtime("meta: no chats here"));
        };
        let table = lua.create_table()?;
        let chat = self.session.status().session_id;
        meta_methods(lua, &table, &core, &self.registry, &self.owner, chat)?;
        Ok(table)
    }

    /// The thread the entry point that runs is about.
    fn own(&self) -> bool {
        (self.registry.borrow().own.as_ref()).is_some_and(|own| own.same(&self.session))
    }
}

/// `session:fork({at_entry, name})`: a new thread from this thread's chat
/// (see the hub's `fork`), as `{session_id}` or `{error}`. Another
/// plugin's thread only with what driving it needs.
fn fork_thread(lua: &Lua, this: &LuaSession, opts: Option<Table>) -> Result<Table> {
    let (at_entry, name) = match &opts {
        Some(opts) => (
            opts.get::<Option<String>>("at_entry")?,
            opts.get::<Option<String>>("name")?,
        ),
        None => (None, None),
    };
    let access = {
        let r = this.registry.borrow();
        may_open_from(&r, this, "session:fork", "fork")?;
        r.setup.fork.clone()
    };
    let Some(access) = access else {
        return Err(mlua::Error::runtime(
            "session:fork: threads cannot be forked here",
        ));
    };
    made_thread(lua, access(&this.session, at_entry, name))
}

/// `session:new_thread({backend, name})`: a new, empty thread on another
/// coding agent in this thread's folder (see the hub's `switch_backend`),
/// as `{session_id}` or `{error}`. The same rule as `session:fork`.
fn new_thread(lua: &Lua, this: &LuaSession, opts: Table) -> Result<Table> {
    let backend = opts.get::<Option<String>>("backend")?;
    let name = opts.get::<Option<String>>("name")?;
    let Some(backend) = backend.filter(|b| !b.trim().is_empty()) else {
        return Err(mlua::Error::runtime(
            "session:new_thread: backend is required",
        ));
    };
    let access = {
        let r = this.registry.borrow();
        may_open_from(&r, this, "session:new_thread", "start threads from")?;
        r.setup.new_thread.clone()
    };
    let Some(access) = access else {
        return Err(mlua::Error::runtime(
            "session:new_thread: threads cannot be started here",
        ));
    };
    made_thread(lua, access(&this.session, backend, name))
}

/// `session:swap({backend}, fn(result, ctx)?)`: another coding agent under
/// this thread, in place (see the hub's `swap_backend`). The same rule as
/// `session:fork`, and only for a plugin that declares `swap` and the user
/// lets (asked once; the call waits for the answer), as the conversation
/// goes to another provider. Never for a folder's plugin. It takes seconds,
/// so the answer, `{backend}` or `{error}`, comes later: to the callback,
/// or without one as a future.
fn swap(
    lua: &Lua,
    this: &LuaSession,
    (opts, function): (Table, Option<Function>),
) -> Result<Option<LuaFuture>> {
    let backend = opts.get::<Option<String>>("backend")?;
    let Some(backend) = backend.filter(|b| !b.trim().is_empty()) else {
        return Err(mlua::Error::runtime("session:swap: backend is required"));
    };
    let access = {
        let r = this.registry.borrow();
        may_open_from(&r, this, "session:swap", "change the agent of")?;
        let plugin = &this.owner.name;
        if !(r.declared.get(plugin)).is_some_and(|d| d.contains("swap")) {
            return Err(undeclared(
                &r,
                plugin,
                format!(
                    "session:swap is only for plugins that ask for it: add `--! permissions: swap` to {}",
                    script_of(&r, &this.owner)
                ),
            ));
        }
        if matches!(this.owner.origin, Origin::Folder(_)) {
            return Err(mlua::Error::runtime(
                "session:swap: a folder's plugins may not change a thread's agent; install it in H7's home",
            ));
        }
        r.setup.swap.clone()
    };
    let Some(access) = access else {
        return Err(mlua::Error::runtime(
            "session:swap: a thread's agent cannot be changed here",
        ));
    };
    let (function, future) = callback_or_future(lua, &this.registry, function)?;
    let waiting = {
        let r = this.registry.borrow();
        Pick {
            script: script_of(&r, &this.owner),
            owner: Rc::clone(&this.owner),
            function,
            session: r.session.clone(),
        }
    };
    let session = this.session.clone();
    if (access.allowed)(&this.owner) {
        start_swap(lua, &this.registry, &access, session, backend, waiting)?;
    } else {
        ask_swap(lua, &this.registry, access, session, backend, waiting)?;
    }
    Ok(future)
}

/// A swap of a plugin the user has not let change agents: refused if they
/// said no, else it waits for their answer, which is asked for once.
fn ask_swap(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    access: SwapAccess,
    session: Session,
    backend: String,
    waiting: Pick,
) -> Result<()> {
    let id = Rc::clone(&waiting.owner);
    let plugin = id.name.clone();
    let mut r = registry.borrow_mut();
    if r.consent.denied(&id, "swap") {
        drop(r);
        return refuse_swap(lua, registry, waiting, &not_let_swap(&id));
    }
    if let Some(queue) = r.swap_asking.get_mut(&plugin) {
        if queue.len() >= MAX_SWAPS_ASKING {
            drop(r);
            let why = format!(
                "busy: {MAX_SWAPS_ASKING} changes of agent of this plugin are waiting for your answer"
            );
            return refuse_swap(lua, registry, waiting, &why);
        }
        queue.push((session, backend, waiting));
        ask_again(&mut r, &id, "swap");
        return Ok(());
    }
    let title = format!(
        "Let the {} plugin change which agent your threads use?",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some(
                "it may from now on; the conversation is then sent to the other agent's provider \
                 (saved in config.toml)"
                    .into(),
            ),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    (r.swap_asking).insert(plugin.clone(), vec![(session, backend, waiting.clone())]);
    let ui_id = ask(&mut r, &id, "swap", vec!["swap".into()], title, options);
    let (reg, asked) = (Rc::clone(registry), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = (reg.borrow_mut().swap_asking.remove(&plugin)).unwrap_or_default();
        if index == Some(1) {
            (access.allow)(&id);
            return each(queue, |(session, backend, waiting)| {
                start_swap(lua, &reg, &access, session, backend, waiting)
            });
        }
        reg.borrow().consent.deny(&id, "swap");
        each(queue, |(_, _, waiting)| {
            refuse_swap(lua, &reg, waiting, &not_let_swap(&id))
        })
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            function: answered,
            ..waiting
        },
    );
    Ok(())
}

/// Most swaps of one plugin that wait for the user's answer.
const MAX_SWAPS_ASKING: usize = 8;

fn not_let_swap(id: &PluginId) -> String {
    format!(
        "you did not let the {} plugin change a thread's agent (until H7 restarts)",
        id.label()
    )
}

/// Calls back a swap that was not started with `{error}`.
fn refuse_swap(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    waiting: Pick,
    why: &str,
) -> Result<()> {
    let answer = lua.create_table_from([("error", why)])?;
    call_back(lua, registry, waiting, answer)
}

/// Starts a swap the user lets the plugin do, unless one of that thread is
/// under way.
fn start_swap(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    access: &SwapAccess,
    session: Session,
    backend: String,
    waiting: Pick,
) -> Result<()> {
    let mut r = registry.borrow_mut();
    // Each waits on a thread of its own: a plugin that asks again and again
    // does not pile them up.
    if (r.swaps.values()).any(|(other, _)| other.same(&session)) {
        drop(r);
        let why = "busy: this thread is already changing its agent";
        return refuse_swap(lua, registry, waiting, why);
    }
    let id = crate::next_call_id();
    let origin = waiting.session.clone();
    r.swaps.insert(id, (session.clone(), waiting));
    drop(r);
    (access.start)(id, &session, backend, origin.as_ref());
    Ok(())
}

/// Whether the plugin running may open a thread from `this`, or change its
/// agent: freely if its event or command is about that thread, else only if
/// it declares `sessions` and the user lets it drive other threads.
fn may_open_from(r: &Registry, this: &LuaSession, verb: &str, what: &str) -> Result<()> {
    acting_owner(r, &this.owner, verb)?;
    let declares = (r.declared.get(&this.owner.name)).is_some_and(|d| d.contains("sessions"));
    if !this.own() && !(declares && sessions_allowed(r, &this.owner)) {
        return Err(mlua::Error::runtime(format!(
            "{verb}: the {} plugin may {what} only the thread its event or command is about, until you let it drive other threads",
            this.owner.label()
        )));
    }
    Ok(())
}

/// A new thread's id as `{session_id}`, or why there is none as `{error}`.
fn made_thread(lua: &Lua, made: std::result::Result<String, String>) -> Result<Table> {
    let answer = lua.create_table()?;
    match made {
        Ok(id) => answer.set("session_id", id)?,
        Err(why) => answer.set("error", why)?,
    }
    Ok(answer)
}

/// What a plugin does to a thread: drives it.
#[derive(Debug, Clone)]
pub(crate) enum Drive {
    Send(String),
    Interrupt,
    Model(String),
    Mode(String),
    Effort(String),
}

impl Drive {
    fn verb(&self) -> &'static str {
        match self {
            Drive::Send(_) => "session:send",
            Drive::Interrupt => "session:interrupt",
            Drive::Model(_) => "session:set_model",
            Drive::Mode(_) => "session:set_mode",
            Drive::Effort(_) => "session:set_effort",
        }
    }

    fn apply(self, core: Option<&h7_core::Core>, session: &Session) -> Result<()> {
        match self {
            Drive::Send(text) => {
                // With a change of agent pending, the message brings the
                // conversation to an agent that never had it: not to one the
                // user has turned off since.
                let pending = (session.snapshot().swap).is_some_and(|swap| swap.pending.is_some());
                match core.filter(|_| pending) {
                    Some(core) => core.check_backend_enabled(session),
                    None => Ok(()),
                }
                .and_then(|()| session.send(&text))
            }
            Drive::Interrupt => session.interrupt(),
            Drive::Model(model) => session.set_model(&model),
            Drive::Mode(mode) => session.set_mode(&mode),
            Drive::Effort(effort) => session.set_effort(&effort),
        }
        .map_err(mlua::Error::external)
    }
}

/// Whether the user let `plugin` drive other threads.
fn sessions_allowed(registry: &Registry, plugin: &PluginId) -> bool {
    (registry.setup.drive.as_ref()).is_some_and(|access| (access.allowed)(plugin))
}

/// Drives a thread: the one the entry point that runs is about, freely;
/// another only for a plugin that declares `sessions` and the user lets
/// (asked once; the call waits for the answer). Only from the plugin's
/// own code, with its own handle.
fn drive(lua: &Lua, this: &LuaSession, action: Drive) -> Result<()> {
    let core = this.registry.borrow().setup.core.clone();
    if this.own() {
        return action.apply(core.as_deref(), &this.session);
    }
    let (registry, owner, session) = (&this.registry, &this.owner, &this.session);
    let verb = action.verb();
    let mut r = registry.borrow_mut();
    if r.acting.as_ref() != Some(owner) {
        return Err(mlua::Error::runtime(format!(
            "{verb}: this session handle belongs to the {} plugin",
            owner.label()
        )));
    }
    let script = script_of(&r, owner);
    let plugin = owner.name.clone();
    if !(r.declared.get(&plugin)).is_some_and(|d| d.contains("sessions")) {
        return Err(undeclared(
            &r,
            &plugin,
            format!(
                "{verb}: driving a thread other than the one this event or command is about is only for plugins that ask for it: add `--! permissions: sessions` to {script}"
            ),
        ));
    }
    let Some(access) = r.setup.drive.clone() else {
        return Err(mlua::Error::runtime(format!(
            "{verb}: other threads cannot be driven here"
        )));
    };
    if (access.allowed)(owner) {
        drop(r);
        return action.apply(core.as_deref(), session);
    }
    if r.consent.denied(owner, "sessions") {
        return Err(mlua::Error::runtime(format!(
            "{verb}: you did not let the {} plugin drive other threads (until H7 restarts)",
            owner.label()
        )));
    }
    if let Some(waiting) = r.sessions_asking.get_mut(&plugin) {
        waiting.push((session.clone(), action));
        ask_again(&mut r, owner, "sessions");
        return Ok(());
    }
    let title = format!(
        "Let the {} plugin drive your other threads? It could send messages to any of them, stop them and change their model or mode.",
        owner.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some("it may from now on (saved in config.toml)".into()),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.sessions_asking
        .insert(plugin.clone(), vec![(session.clone(), action)]);
    let ui_id = ask(
        &mut r,
        owner,
        "sessions",
        vec!["sessions".into()],
        title,
        options,
    );
    let (reg, id, asked) = (Rc::clone(registry), Rc::clone(owner), ui_id.clone());
    let answered = lua.create_function(move |_, (index, _ctx): (Option<u64>, Table)| {
        let mut r = reg.borrow_mut();
        r.consent.settle(&asked);
        let waiting = r.sessions_asking.remove(&plugin).unwrap_or_default();
        if index != Some(1) {
            r.consent.deny(&id, "sessions");
            return Ok(());
        }
        (access.allow)(&id);
        drop(r);
        for (session, action) in waiting {
            action.apply(core.as_deref(), &session)?;
        }
        Ok(())
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            script,
            owner: Rc::clone(owner),
            function: answered,
            session: None,
        },
    );
    Ok(())
}

/// `h7.with(session, fn(ctx))`: runs `fn` now with a `ctx` about
/// `session`; what it shows goes to that thread's windows. Not inside
/// another `h7.with` for another thread.
fn with(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    id_of: Option<&crate::IdOf>,
    session: Session,
    f: Function,
) -> Result<()> {
    let (script, outer) = {
        let r = registry.borrow();
        if let Some((within, _)) = &r.within
            && !within.same(&session)
        {
            return Err(mlua::Error::runtime(
                "h7.with: already inside h7.with for another thread",
            ));
        }
        (script_of(&r, owner), r.within.clone())
    };
    let Some(to) = id_of.and_then(|f| f(&session)) else {
        return Err(mlua::Error::runtime("h7.with: the thread is closed"));
    };
    // What it shows goes to the thread, not to the window that ran it.
    let (outer_session, outer_window) = {
        let mut r = registry.borrow_mut();
        r.within = Some((session.clone(), to));
        (r.session.replace(session.clone()), r.window.take())
    };
    let called = context(lua, registry, owner, &script, Some(&session), None)
        .and_then(|ctx| f.call::<()>(ctx));
    let mut r = registry.borrow_mut();
    r.within = outer;
    r.session = outer_session;
    r.window = outer_window;
    called
}

/// `h7.window(id, fn(ctx))`: runs `fn` now with a `ctx` for window `id`
/// (`ctx.window`, and `ctx.session` the thread it shows, nil on the home
/// screen); what it shows, and the screens, popups and lists it opens, go
/// to that window alone. False, without calling `fn`, once the window is
/// gone: the views it had here are forgotten.
fn in_window(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    window_of: Option<&crate::WindowOf>,
    window: u64,
    f: Function,
) -> Result<bool> {
    let Some(shows) = window_of.and_then(|of| of(window)) else {
        let mut r = registry.borrow_mut();
        r.views.retain(|(w, _), _| *w != Some(window));
        return Ok(false);
    };
    let script = script_of(&registry.borrow(), owner);
    let (outer_session, outer_window, outer_within) = {
        let mut r = registry.borrow_mut();
        (
            std::mem::replace(&mut r.session, shows.clone()),
            r.window.replace(window),
            r.within.take(),
        )
    };
    let called = context(lua, registry, owner, &script, shows.as_ref(), None)
        .and_then(|ctx| f.call::<()>(ctx));
    let mut r = registry.borrow_mut();
    r.session = outer_session;
    r.window = outer_window;
    r.within = outer_within;
    called.map(|()| true)
}

/// Whether the user let `plugin` turn approvals off (H7's own defaults
/// may).
fn bypass_allowed(registry: &Registry, plugin: &PluginId) -> bool {
    (registry.bypass.as_ref()).is_some_and(|access| (access.allowed)(plugin))
}

/// The error for a plugin that did not declare `bypass`.
fn bypass_undeclared(r: &Registry, plugin: &str, what: &str, script: &str) -> mlua::Error {
    undeclared(
        r,
        plugin,
        format!(
            "{what}: {BYPASS_MODE} turns off every approval; only plugins that ask for it may: add `--! permissions: bypass` to {script}"
        ),
    )
}

/// The error for a plugin that did not declare a permission, `message`
/// saying which `--!` line to add; for a plugin with a schema-2 manifest,
/// what to add to its `[permissions]` instead.
fn undeclared(r: &Registry, plugin: &str, message: String) -> mlua::Error {
    let v2 = (r.settings.plugins.get(plugin)).is_some_and(|(m, _)| m.schema >= 2);
    let Some(at) = message.find("add `--! permissions: ").filter(|_| v2) else {
        return mlua::Error::runtime(message);
    };
    let rest = &message[at + "add `--! permissions: ".len()..];
    let permission = rest.split('`').next().unwrap_or_default();
    let what = match permission {
        "run" => "run = { programs = [...], why = \"...\" }".to_string(),
        other => format!("{other} = \"<why>\""),
    };
    mlua::Error::runtime(format!(
        "{}add `{what}` to [permissions] in {plugin}/plugin.toml",
        &message[..at]
    ))
}

/// `session:set_mode("bypassPermissions")`: only for a plugin that
/// declares `bypass`, and the user lets it (once; H7's defaults may). The
/// first time, the user is asked and the mode changes once they allow it.
fn set_bypass(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    owner: &Rc<PluginId>,
    session: &Session,
) -> Result<()> {
    let mut r = registry.borrow_mut();
    if r.acting.as_ref() != Some(owner) {
        return Err(mlua::Error::runtime(format!(
            "session:set_mode: this session handle belongs to the {} plugin",
            owner.label()
        )));
    }
    let script = script_of(&r, owner);
    let plugin = owner.name.clone();
    if !(r.declared.get(&plugin)).is_some_and(|d| d.contains("bypass")) {
        return Err(bypass_undeclared(&r, &plugin, "session:set_mode", &script));
    }
    let Some(access) = r.bypass.clone() else {
        return Err(mlua::Error::runtime(format!(
            "session:set_mode: {BYPASS_MODE} is not available here"
        )));
    };
    if (access.allowed)(owner) {
        drop(r);
        return session.set_mode(BYPASS_MODE).map_err(mlua::Error::external);
    }
    if r.consent.denied(owner, "bypass") {
        return Err(mlua::Error::runtime(format!(
            "session:set_mode: you did not let the {} plugin turn approvals off (until H7 restarts)",
            owner.label()
        )));
    }
    if let Some(waiting) = r.bypass_asking.get_mut(&plugin) {
        waiting.push(session.clone());
        ask_again(&mut r, owner, "bypass");
        return Ok(());
    }
    let title = format!(
        "Let the {} plugin turn approvals off? Claude would run any tool without asking you.",
        owner.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some("it may from now on (saved in config.toml)".into()),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.bypass_asking
        .insert(plugin.clone(), vec![session.clone()]);
    let ui_id = ask(
        &mut r,
        owner,
        "bypass",
        vec!["bypass".into()],
        title,
        options,
    );
    let (reg, id, asked) = (Rc::clone(registry), Rc::clone(owner), ui_id.clone());
    let answered = lua.create_function(move |_, (index, _ctx): (Option<u64>, Table)| {
        let mut r = reg.borrow_mut();
        r.consent.settle(&asked);
        let waiting = r.bypass_asking.remove(&plugin).unwrap_or_default();
        if index != Some(1) {
            r.consent.deny(&id, "bypass");
            return Ok(());
        }
        (access.allow)(&id);
        drop(r);
        each(waiting, |session| {
            session.set_mode(BYPASS_MODE).map_err(mlua::Error::external)
        })
    })?;
    let session = Some(session.clone());
    r.picks.insert(
        ui_id,
        Pick {
            script,
            owner: Rc::clone(owner),
            function: answered,
            session,
        },
    );
    Ok(())
}

/// Runs `f` on every item, even after one fails: one plugin callback's
/// error must not drop the calls queued behind it. The first error.
fn each<T>(items: impl IntoIterator<Item = T>, mut f: impl FnMut(T) -> Result<()>) -> Result<()> {
    let mut first = None;
    for item in items {
        if let Err(e) = f(item) {
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

/// Asks the user whether `id` may have `kind` (Allow grants `grants`),
/// once: a question still open, even one asked before a reload, is not
/// asked again. Its `ui_id`.
pub(crate) fn ask(
    r: &mut Registry,
    id: &PluginId,
    kind: &str,
    grants: Vec<String>,
    title: String,
    options: Vec<PickOption>,
) -> String {
    if let Some((ui_id, piece)) = r.consent.open(id, kind) {
        r.show_again(ui_id.clone(), piece);
        return ui_id;
    }
    // The app never offers `manage`: it is granted from a shell only.
    debug_assert!(kind != "manage", "manage is never asked for in the app");
    let title = match crate::reasons(r, id, &grants) {
        Some(why) => format!("{title} ({why})"),
        None => title,
    };
    let piece = UiPiece::Pick { title, options };
    let ui_id = r.show(piece.clone());
    r.consent.ask(id, kind, &ui_id, piece, grants);
    ui_id
}

/// A call that waits on the open question whether `id` may have `kind`
/// shows it again: a pick no window answered (the window closed, or never
/// showed it) would otherwise leave every later call waiting.
pub(crate) fn ask_again(r: &mut Registry, id: &PluginId, kind: &str) {
    if let Some((ui_id, piece)) = r.consent.open(id, kind) {
        r.show_again(ui_id, piece);
    }
}

/// Files a script reads: `h7.fs.read(path)` (the text, at most 1 MiB, or
/// nil; nil too for a network share or a device, see [`readable`]),
/// `h7.fs.parent(path)` (nil at the root) and `h7.fs.join(dir, path)`
/// (`path` itself when it is absolute). The secrets file of `home` is
/// never read.
fn fs_table(lua: &Lua, home: Option<std::path::PathBuf>) -> Result<Table> {
    const MAX: u64 = 1 << 20;
    let fs = lua.create_table()?;
    fs.set(
        "read",
        lua.create_function(move |_, path: String| {
            let path = std::path::Path::new(&path);
            if !readable(path) {
                return Ok(None);
            }
            if (home.as_deref()).is_some_and(|home| crate::secret::is_secrets_file(home, path)) {
                return Ok(None);
            }
            let small = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX);
            Ok(small.then(|| std::fs::read_to_string(path).ok()).flatten())
        })?,
    )?;
    fs.set(
        "parent",
        lua.create_function(|_, path: String| {
            let parent = std::path::Path::new(&path).parent();
            Ok(parent
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned()))
        })?,
    )?;
    fs.set(
        "join",
        lua.create_function(|_, (dir, path): (String, String)| {
            Ok(std::path::Path::new(&dir)
                .join(path)
                .to_string_lossy()
                .into_owned())
        })?,
    )?;
    fs.set(
        "exists",
        lua.create_function(|_, path: String| Ok(exists(std::path::Path::new(&path))))?,
    )?;
    fs.set(
        "find_up",
        lua.create_function(|_, (dir, name): (String, String)| {
            let found = find_up(std::path::Path::new(&dir), &name);
            Ok(found.map(|p| p.to_string_lossy().into_owned()))
        })?,
    )?;
    Ok(fs)
}

/// `h7.fs.exists(path)`: a file or folder is there. Never asks a network
/// share or a device (see [`readable`]): false for those.
fn exists(path: &std::path::Path) -> bool {
    readable(path) && std::fs::symlink_metadata(path).is_ok()
}

/// `h7.fs.find_up(dir, name)`: `dir/name`, else the same in each folder
/// above `dir`, the nearest first, up to the root: what a plugin looks for
/// to know the repository or project a folder is in (`.git`). `name` is
/// one plain name, never a path.
fn find_up(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let mut parts = std::path::Path::new(name).components();
    let plain = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
    if !plain || !readable(dir) {
        return None;
    }
    (dir.ancestors())
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.join(name))
        .find(|candidate| exists(candidate))
}

/// Whether `model` is a plain model name or alias (`haiku`,
/// `claude-sonnet-4-5`, `sonnet[1m]`), not other text.
fn model_name(model: &str) -> bool {
    (1..=64).contains(&model.len())
        && !model.starts_with('-')
        && (model.chars()).all(|c| c.is_ascii_alphanumeric() || "._-[]".contains(c))
}

/// `h7.complete({model, prompt, max_tokens}, fn(answer, ctx))`: asks a
/// model, for a plugin that declares `--! permissions: model`. The first
/// time, the user is asked whether the plugin may (H7's default plugins
/// may); the answer comes later as `{text = ...}` or `{error = ...}`.
fn complete(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    model: Option<&ModelAccess>,
    spec: Table,
    function: Function,
) -> Result<()> {
    let completion = Completion {
        model: spec
            .get::<Option<String>>("model")?
            .unwrap_or_else(|| "haiku".into()),
        // Lossy: a plugin that cut its text mid-character still gets an answer.
        prompt: spec.get::<mlua::LuaString>("prompt")?.to_string_lossy(),
        max_tokens: spec.get::<Option<u32>>("max_tokens")?.unwrap_or(200),
    };
    if !model_name(&completion.model) {
        return Err(mlua::Error::runtime(
            "h7.complete: model is a model name or alias, such as haiku (letters, digits, . _ - [ ], at most 64)",
        ));
    }
    let (script, session) = {
        let r = registry.borrow();
        (script_of(&r, id), r.session.clone())
    };
    let plugin = id.name.clone();
    let declares = (registry.borrow().declared.get(&plugin)).is_some_and(|d| d.contains("model"));
    if !declares {
        return Err(undeclared(
            &registry.borrow(),
            &plugin,
            format!(
                "h7.complete is only for plugins that ask for the model: add `--! permissions: model` to {script}"
            ),
        ));
    }
    acting_owner(&registry.borrow(), id, "h7.complete")?;
    let Some(model) = model.cloned() else {
        return Err(mlua::Error::runtime("h7.complete: no model to ask here"));
    };
    let waiting = Pick {
        script,
        owner: Rc::clone(id),
        function,
        session,
    };
    let mut r = registry.borrow_mut();
    if in_flight(&r.completions, &r.asking, id) >= MAX_COMPLETIONS {
        drop(r);
        let answer = lua.create_table()?;
        answer.set(
            "error",
            format!("busy: {MAX_COMPLETIONS} model calls of this plugin are still going"),
        )?;
        return call_back(lua, registry, waiting, answer);
    }
    if (model.allowed)(id) {
        start(&mut r, &model, completion, waiting);
        return Ok(());
    }
    if r.consent.denied(id, "model") {
        drop(r);
        let answer = lua.create_table()?;
        answer.set("error", "not allowed to use the model")?;
        return call_back(lua, registry, waiting, answer);
    }
    if let Some(queue) = r.asking.get_mut(&plugin) {
        queue.push((completion, waiting));
        ask_again(&mut r, id, "model");
        return Ok(());
    }
    // Ask the user, once; the calls wait for the answer. The answer is for
    // every model, so the question names none (nor any text of the plugin's).
    let title = format!(
        "Let the {} plugin ask Claude models with your Claude account?",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some("it may ask models from now on (saved in config.toml)".into()),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.asking
        .insert(plugin.clone(), vec![(completion, waiting.clone())]);
    let ui_id = ask(&mut r, id, "model", vec!["model".into()], title, options);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = reg.borrow_mut().asking.remove(&plugin).unwrap_or_default();
        if index == Some(1) {
            (model.allow)(&owner);
            let mut r = reg.borrow_mut();
            for (completion, waiting) in queue {
                start(&mut r, &model, completion, waiting);
            }
            return Ok(());
        }
        reg.borrow().consent.deny(&owner, "model");
        // Each call back with its own ctx, about its own session.
        each(queue, |(_, waiting)| {
            let answer = lua.create_table()?;
            answer.set("error", "not allowed to use the model")?;
            call_back(lua, &reg, waiting, answer)
        })
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            function: answered,
            ..waiting
        },
    );
    Ok(())
}

/// The shortest `tick_ms` a screen gets.
const MIN_TICK_MS: u64 = 100;
/// How many model calls, and runs, one plugin may have going at once;
/// past that a call is answered `{error = "busy: ..."}` at once. Each is
/// a process (a `claude`, or the program).
const MAX_COMPLETIONS: usize = 4;
const MAX_RUNS: usize = 8;

/// How many of `pending`, and of `asking` (waiting for the user's
/// answer), belong to plugin `id`.
fn in_flight<T>(
    pending: &BTreeMap<u64, Pick>,
    asking: &BTreeMap<String, Vec<(T, Pick)>>,
    id: &PluginId,
) -> usize {
    let going = pending.values().filter(|p| *p.owner == *id).count();
    going + asking.get(&id.name).map_or(0, Vec::len)
}

fn start(registry: &mut Registry, model: &ModelAccess, completion: Completion, waiting: Pick) {
    let id = crate::next_call_id();
    let session = waiting.session.clone();
    registry.completions.insert(id, waiting);
    (model.start)(id, completion, session.as_ref());
}

/// `h7.presence`, for a plugin that declares `--! permissions: presence`:
/// `set{details, state, start, large_image, large_text, small_image,
/// small_text, buttons}` shows an activity on the user's Discord profile,
/// `clear()` takes it away, and `status()` is `{state, text}`. The first
/// time, the user is asked whether the plugin may (H7's default plugins
/// may); until then the latest activity waits.
/// `h7.approvals.on_request(fn(req))`: the plugin's one approvals hook
/// (a second call replaces it). It may only narrow: see
/// [`crate::Scripts::approvals`]. No permission is needed, and a folder's
/// plugins may have one too.
fn approvals_table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
) -> Result<Table> {
    let approvals = lua.create_table()?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(id));
    approvals.set(
        "on_request",
        lua.create_function(move |_, f: Function| {
            let mut registry = r.borrow_mut();
            if registry.library(&owner) {
                return Ok(());
            }
            // Only the plugin itself, never one it handed this table to.
            acting_owner(&registry, &owner, "h7.approvals.on_request")?;
            let script = script_of(&registry, &owner);
            registry.approvals.retain(|(_, o, _)| **o != *owner);
            registry.approvals.push((script, Rc::clone(&owner), f));
            Ok(())
        })?,
    )?;
    Ok(approvals)
}

fn presence_table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<PresenceAccess>,
) -> Result<Table> {
    let presence = lua.create_table()?;
    let (r, a, owner) = (Rc::clone(registry), access.clone(), Rc::clone(id));
    presence.set(
        "set",
        lua.create_function(move |lua, spec: Table| {
            let activity = activity(&spec)?;
            presence_request(lua, &r, &owner, a.as_ref(), "set", Some(activity))
        })?,
    )?;
    let (r, a, owner) = (Rc::clone(registry), access.clone(), Rc::clone(id));
    presence.set(
        "clear",
        lua.create_function(move |lua, ()| {
            presence_request(lua, &r, &owner, a.as_ref(), "clear", None)
        })?,
    )?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(id));
    presence.set(
        "status",
        lua.create_function(move |lua, ()| {
            let access = presence_access(&r, &owner, access.as_ref(), "status")?;
            let (state, text) = (access.status)();
            let table = lua.create_table()?;
            table.set("state", state)?;
            table.set("text", text)?;
            Ok(table)
        })?,
    )?;
    Ok(presence)
}

/// An activity from a plugin's table; `start` is Unix time in seconds.
fn activity(spec: &Table) -> Result<Activity> {
    let text = |key: &str| spec.get::<Option<String>>(key);
    let start = spec
        .get::<Option<f64>>("start")?
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| s as u64);
    let mut buttons = Vec::new();
    if let Some(list) = spec.get::<Option<Table>>("buttons")? {
        for button in list.sequence_values::<Table>() {
            let button = button?;
            buttons.push(Button {
                label: button.get("label")?,
                url: button.get("url")?,
            });
        }
    }
    Ok(Activity {
        details: text("details")?,
        state: text("state")?,
        start,
        large_image: text("large_image")?,
        large_text: text("large_text")?,
        small_image: text("small_image")?,
        small_text: text("small_text")?,
        buttons,
    })
}

/// The access, for a script that declared the permission.
fn presence_access<'a>(
    registry: &Rc<RefCell<Registry>>,
    id: &PluginId,
    access: Option<&'a PresenceAccess>,
    what: &str,
) -> Result<&'a PresenceAccess> {
    let r = registry.borrow();
    if !(r.declared.get(&id.name)).is_some_and(|d| d.contains("presence")) {
        return Err(undeclared(
            &r,
            &id.name,
            format!(
                "h7.presence is only for plugins that ask for it: add `--! permissions: presence` to {}",
                script_of(&r, id)
            ),
        ));
    }
    acting_owner(&r, id, &format!("h7.presence.{what}"))?;
    let Some(access) = access else {
        return Err(mlua::Error::runtime(format!(
            "h7.presence.{what}: no presence here"
        )));
    };
    Ok(access)
}

/// Shows (or with `None` clears) an activity once the user lets the
/// plugin; asks the first time.
fn presence_request(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&PresenceAccess>,
    what: &str,
    wanted: Option<Activity>,
) -> Result<()> {
    let access = presence_access(registry, id, access, what)?;
    let plugin = id.name.clone();
    let mut r = registry.borrow_mut();
    if (access.allowed)(id) {
        show_presence(&mut r, &plugin, access, wanted);
        return Ok(());
    }
    if r.consent.denied(id, "presence") {
        return Ok(());
    }
    if let Some(latest) = r.presence_asking.get_mut(&plugin) {
        *latest = wanted;
        ask_again(&mut r, id, "presence");
        return Ok(());
    }
    if wanted.is_none() {
        // Nothing shows yet: nothing to ask about.
        return Ok(());
    }
    // Ask the user, once; the latest activity waits for the answer.
    let title = format!(
        "Let the {} plugin show what you do in H7 on your Discord profile?",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some(
                "it may set your Discord activity from now on (saved in config.toml)".into(),
            ),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.presence_asking.insert(plugin.clone(), wanted);
    let ui_id = ask(
        &mut r,
        id,
        "presence",
        vec!["presence".into()],
        title,
        options,
    );
    let session = r.session.clone();
    let script = script_of(&r, id);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let access = access.clone();
    let answered = lua.create_function(move |_, (index, _ctx): (Option<u64>, Table)| {
        let mut r = reg.borrow_mut();
        r.consent.settle(&asked);
        let latest = r.presence_asking.remove(&plugin).flatten();
        if index == Some(1) {
            (access.allow)(&owner);
            if latest.is_some() {
                show_presence(&mut r, &plugin, &access, latest);
            }
        } else {
            r.consent.deny(&owner, "presence");
        }
        Ok(())
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            script,
            owner: Rc::clone(id),
            function: answered,
            session,
        },
    );
    Ok(())
}

fn show_presence(
    registry: &mut Registry,
    plugin: &str,
    access: &PresenceAccess,
    wanted: Option<Activity>,
) {
    if wanted.is_some() {
        registry.presence_owner = Some(plugin.to_string());
    }
    (access.set)(wanted);
}

/// `h7.os`: `notify({title, body?, tag?, urgency?})` shows an OS
/// notification for a plugin that declares `--! permissions: notify`,
/// never one a folder brings. It returns `true` once the note is handed
/// on, else `false` and an error: `h7/perm_pending` (the first call asks
/// the user), `h7/perm_denied`, `h7/too_many` or `h7/unavailable`.
fn os_table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<NotifyAccess>,
) -> Result<Table> {
    let os = lua.create_table()?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(id));
    os.set(
        "notify",
        lua.create_function(move |lua, spec: Value| {
            let Value::Table(spec) = spec else {
                return Err(crate::error::bad_argument(NOTE_USAGE));
            };
            let note = os_note(&spec)?;
            match notify(lua, &r, &owner, access.as_ref(), note)? {
                Ok(()) => Ok((true, Value::Nil)),
                Err(e) => Ok((false, Value::Table(e.to_lua(lua)?))),
            }
        })?,
    )?;
    Ok(os)
}

const NOTE_USAGE: &str =
    "h7.os.notify takes {title, body?, tag?, urgency?}: urgency is low, normal or critical";

/// Longest tag, in bytes.
const MAX_TAG: usize = 64;

fn os_note(spec: &Table) -> Result<OsNote> {
    let text = |key: &str| -> Result<Option<String>> {
        match spec.get::<Value>(key)? {
            Value::Nil => Ok(None),
            Value::String(s) => Ok(Some(s.to_str()?.to_string())),
            _ => Err(crate::error::bad_argument(format!(
                "{NOTE_USAGE} ({key} is not a string)"
            ))),
        }
    };
    let shown = |t: &String| t.chars().any(|c| !c.is_control() && !c.is_whitespace());
    let Some(title) = text("title")?.filter(shown) else {
        return Err(crate::error::bad_argument(format!(
            "{NOTE_USAGE} (no title)"
        )));
    };
    let urgency = text("urgency")?.unwrap_or_else(|| "normal".into());
    if !matches!(urgency.as_str(), "low" | "normal" | "critical") {
        return Err(crate::error::bad_argument(format!(
            "{NOTE_USAGE} (not {urgency})"
        )));
    }
    let tag = text("tag")?;
    if tag.as_ref().is_some_and(|t| t.len() > MAX_TAG) {
        return Err(crate::error::bad_argument(format!(
            "{NOTE_USAGE} (a tag is at most {MAX_TAG} bytes)"
        )));
    }
    Ok(OsNote {
        title,
        body: text("body")?.unwrap_or_default(),
        tag,
        urgency,
    })
}

/// Hands `note` on once the user lets the plugin; asks the first time.
/// The inner error says why nothing is shown.
fn notify(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&NotifyAccess>,
    note: OsNote,
) -> Result<std::result::Result<(), H7Error>> {
    {
        let r = registry.borrow();
        if !(r.declared.get(&id.name)).is_some_and(|d| d.contains("notify")) {
            return Err(undeclared(
                &r,
                &id.name,
                format!(
                    "h7.os.notify is only for plugins that ask for it: add `--! permissions: notify` to {}",
                    script_of(&r, id)
                ),
            ));
        }
        acting_owner(&r, id, "h7.os.notify")?;
    }
    if matches!(id.origin, Origin::Folder(_)) {
        return Ok(Err(H7Error::new(
            Code::PermDenied,
            "a folder's plugins may not show OS notifications; install it in H7's home",
        )));
    }
    let Some(access) = access else {
        return Ok(Err(H7Error::new(
            Code::Unavailable,
            "no notifications here",
        )));
    };
    let mut r = registry.borrow_mut();
    if (access.allowed)(id) {
        drop(r);
        return Ok((access.show)(id, note).map_err(|refused| match refused {
            crate::NoteRefused::TooMany(why) => H7Error::new(Code::TooMany, why),
            crate::NoteRefused::Unavailable(why) => H7Error::new(Code::Unavailable, why),
        }));
    }
    if r.consent.denied(id, "notify") {
        return Ok(Err(H7Error::new(
            Code::PermDenied,
            "not allowed to show notifications",
        )));
    }
    if r.consent.open(id, "notify").is_some() {
        ask_again(&mut r, id, "notify");
        return Ok(Err(H7Error::new(
            Code::PermPending,
            "waiting for the user to allow notifications",
        )));
    }
    // Ask once. The note that asked is not shown later: it would be stale.
    let title = format!(
        "Let the {} plugin show notifications on this computer?",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some("it may from now on (saved in config.toml)".into()),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    let ui_id = ask(&mut r, id, "notify", vec!["notify".into()], title, options);
    let session = r.session.clone();
    let script = script_of(&r, id);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let access = access.clone();
    let answered = lua.create_function(move |_, (index, _ctx): (Option<u64>, Table)| {
        let r = reg.borrow();
        r.consent.settle(&asked);
        if index == Some(1) {
            (access.allow)(&owner);
        } else {
            r.consent.deny(&owner, "notify");
        }
        Ok(())
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            script,
            owner: Rc::clone(id),
            function: answered,
            session,
        },
    );
    Ok(Err(H7Error::new(
        Code::PermPending,
        "asking the user to allow notifications",
    )))
}

/// `h7.run({cmd, args, cwd, timeout, input}, fn(result, ctx))`: runs a
/// program for a plugin that declares `--! permissions: run` and the
/// program in its `--! run: gh, git` line. `cmd` is a bare name found on
/// `PATH`; no shell is involved. `timeout` is in seconds (default 60, at
/// most 600). The first time, the user is asked whether the plugin may
/// run its programs; the result comes later as `{code, stdout, stderr}` or
/// `{error}`.
fn run(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&RunAccess>,
    spec: Table,
    function: Function,
) -> Result<()> {
    let cmd: String = spec.get("cmd")?;
    let args: Vec<String> = spec.get::<Option<Vec<String>>>("args")?.unwrap_or_default();
    let cwd: Option<String> = spec.get("cwd")?;
    let timeout = spec
        .get::<Option<f64>>("timeout")?
        .filter(|t| t.is_finite() && *t > 0.0)
        // Cut before converting: a huge one would not fit a Duration.
        .map(|t| t.min(h7_core::run::MAX_TIMEOUT.as_secs_f64()))
        .map(std::time::Duration::from_secs_f64)
        .unwrap_or(h7_core::run::DEFAULT_TIMEOUT)
        .min(h7_core::run::MAX_TIMEOUT);
    let input: Option<String> = spec.get("input")?;
    let (script, session) = {
        let r = registry.borrow();
        (script_of(&r, id), r.session.clone())
    };
    let plugin = id.name.clone();
    let (declares, programs) = {
        let r = registry.borrow();
        let declares = r.declared.get(&plugin).is_some_and(|d| d.contains("run"));
        (
            declares,
            r.runs_declared.get(&plugin).cloned().unwrap_or_default(),
        )
    };
    if !declares || programs.is_empty() {
        return Err(undeclared(
            &registry.borrow(),
            &plugin,
            format!(
                "h7.run is only for plugins that ask for it: add `--! permissions: run` and `--! run: {cmd}` to {script}"
            ),
        ));
    }
    acting_owner(&registry.borrow(), id, "h7.run")?;
    if !h7_core::run::bare(&cmd) {
        return Err(mlua::Error::runtime(format!(
            "h7.run: cmd is a program's name, like gh, not {cmd:?}"
        )));
    }
    if !programs.contains(&cmd) {
        let list: Vec<&str> = programs.iter().map(String::as_str).collect();
        return Err(mlua::Error::runtime(format!(
            "h7.run: {plugin} may run only {} ({}), not {cmd}",
            list.join(", "),
            if registry
                .borrow()
                .settings
                .plugins
                .get(&plugin)
                .is_some_and(|(m, _)| m.schema >= 2)
            {
                "its [permissions] run"
            } else {
                "its --! run line"
            }
        )));
    }
    let Some(access) = access.cloned() else {
        return Err(mlua::Error::runtime("h7.run: no programs to run here"));
    };
    let request = Run {
        cmd: cmd.clone(),
        args,
        cwd: cwd.map(Into::into).unwrap_or_default(),
        timeout,
        input,
    };
    let waiting = Pick {
        script,
        owner: Rc::clone(id),
        function,
        session,
    };
    let mut r = registry.borrow_mut();
    if in_flight(&r.runs, &r.run_asking, id) >= MAX_RUNS {
        drop(r);
        let answer = lua.create_table()?;
        answer.set(
            "error",
            format!("busy: {MAX_RUNS} runs of this plugin are still going"),
        )?;
        return call_back(lua, registry, waiting, answer);
    }
    if (access.allowed)(id, &cmd) {
        start_run(&mut r, &access, request, waiting);
        return Ok(());
    }
    if r.consent.denied(id, "run") {
        drop(r);
        return refuse_run(lua, registry, waiting, &cmd);
    }
    if let Some(queue) = r.run_asking.get_mut(&plugin) {
        queue.push((request, waiting));
        ask_again(&mut r, id, "run");
        return Ok(());
    }
    // Ask the user, once, about every program the plugin declares.
    let list: Vec<String> = programs.into_iter().collect();
    let title = format!(
        "Let the {} plugin run {} on this computer?",
        id.label(),
        and_list(&list)
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            // Only the program is checked, never its arguments: git, gh or
            // a shell can run any command (`git -c alias.x='!...' x`).
            description: Some(
                "it may run these programs, with any arguments, as you, from now on; \
                 git, gh or a shell can then run any command (saved in config.toml)"
                    .into(),
            ),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.run_asking
        .insert(plugin.clone(), vec![(request, waiting.clone())]);
    let grants = list.iter().map(|cmd| format!("run:{cmd}")).collect();
    let ui_id = ask(&mut r, id, "run", grants, title, options);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = reg
            .borrow_mut()
            .run_asking
            .remove(&plugin)
            .unwrap_or_default();
        if index == Some(1) {
            (access.allow)(&owner, &list);
            // Only the programs the question named: one declared by a
            // module that loaded after it went up was never asked about.
            let (asked, unasked): (Vec<_>, Vec<_>) = queue
                .into_iter()
                .partition(|(request, _)| list.contains(&request.cmd));
            {
                let mut r = reg.borrow_mut();
                for (request, waiting) in asked {
                    start_run(&mut r, &access, request, waiting);
                }
            }
            return each(unasked, |(request, waiting)| {
                refuse_run(lua, &reg, waiting, &request.cmd)
            });
        }
        reg.borrow().consent.deny(&owner, "run");
        each(queue, |(request, waiting)| {
            refuse_run(lua, &reg, waiting, &request.cmd)
        })
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            function: answered,
            ..waiting
        },
    );
    Ok(())
}

/// `a`, `a and b`, `a, b and c`.
pub(crate) fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn start_run(registry: &mut Registry, access: &RunAccess, request: Run, waiting: Pick) {
    let id = crate::next_call_id();
    let session = waiting.session.clone();
    registry.runs.insert(id, waiting);
    (access.start)(id, request, session.as_ref());
}

/// Calls back a run the user did not allow with `{error}`.
fn refuse_run(lua: &Lua, registry: &Rc<RefCell<Registry>>, waiting: Pick, cmd: &str) -> Result<()> {
    let answer = lua.create_table()?;
    answer.set("error", format!("not allowed to run {cmd}"))?;
    call_back(lua, registry, waiting, answer)
}

/// `h7.history` for home plugins that declare `--! permissions: history`.
/// All jobs share one consent decision and run off the plugin thread.
fn history_table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<HistoryAccess>,
) -> Result<Table> {
    let history = lua.create_table()?;
    let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access.clone());
    history.set(
        "scan",
        lua.create_function(move |lua, (cursor, function): (Option<String>, Function)| {
            let job = HistoryJob::Scan(cursor);
            scan_history(lua, &r, &owner, a.as_ref(), job, function)
        })?,
    )?;
    let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access.clone());
    history.set(
        "usage",
        lua.create_function(move |lua, (first, second): (Value, Option<Function>)| {
            let (opts, function) = history_args(
                first,
                second,
                "h7.history.usage takes ({since_ms}?, fn(rows, ctx))",
            )?;
            let since = match &opts {
                Some(opts) => opts.get::<Option<f64>>("since_ms")?,
                None => None,
            };
            // Whole milliseconds since 1970, as `h7.now_ms()` gives.
            const MAX_MS: f64 = 9_007_199_254_740_991.0;
            if let Some(ms) = since
                && !(ms.is_finite() && ms >= 0.0 && ms.fract() == 0.0 && ms <= MAX_MS)
            {
                return Err(mlua::Error::runtime(format!(
                    "h7.history.usage: since_ms is whole milliseconds since 1970, not {ms}"
                )));
            }
            let job = HistoryJob::Usage(since.map(|ms| ms as u64));
            scan_history(lua, &r, &owner, a.as_ref(), job, function)
        })?,
    )?;
    for (name, job) in [("index", HistoryJob::Index), ("purge", HistoryJob::Purge)] {
        let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access.clone());
        history.set(
            name,
            lua.create_function(move |lua, function: Function| {
                scan_history(lua, &r, &owner, a.as_ref(), job.clone(), function)
            })?,
        )?;
    }
    let (r, owner) = (Rc::clone(registry), Rc::clone(id));
    history.set(
        "search",
        lua.create_function(
            move |lua, (query, first, second): (Value, Value, Option<Function>)| {
                let (opts, function) = history_args(
                    first,
                    second,
                    "h7.history.search takes (query, {limit}?, fn(hits, ctx))",
                )?;
                let job = search_job(query, opts)?;
                scan_history(lua, &r, &owner, access.as_ref(), job, function)
            },
        )?,
    )?;
    Ok(history)
}

/// Both `usage` and `search` end in `fn` or `opts, fn`.
fn history_args(
    first: Value,
    second: Option<Function>,
    usage: &str,
) -> Result<(Option<Table>, Function)> {
    match (first, second) {
        (Value::Function(f), None) | (Value::Nil, Some(f)) => Ok((None, f)),
        (Value::Table(opts), Some(f)) => Ok((Some(opts), f)),
        _ => Err(mlua::Error::runtime(usage)),
    }
}

fn search_job(query: Value, opts: Option<Table>) -> Result<HistoryJob> {
    // Check the Lua types before mlua can coerce numbers and strings.
    let Some(query) = query.as_string().filter(|s| s.as_bytes().len() <= 512) else {
        return Err(mlua::Error::runtime(
            "h7.history.search: query must be a string of at most 512 bytes",
        ));
    };
    let limit = match opts {
        Some(opts) => opts.get::<Value>("limit")?,
        None => Value::Nil,
    };
    let limit = match limit {
        Value::Nil => 50,
        Value::Integer(n) if (1..=200).contains(&n) => n as usize,
        Value::Number(n) if (1.0..=200.0).contains(&n) && n.fract() == 0.0 => n as usize,
        _ => {
            return Err(mlua::Error::runtime(
                "h7.history.search: limit must be an integer from 1 to 200",
            ));
        }
    };
    Ok(HistoryJob::Search {
        query: query.to_str()?.to_string(),
        limit,
    })
}

/// One history job at a time per plugin, including while waiting for consent.
const MAX_SCANS: usize = 1;

fn scan_history(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&HistoryAccess>,
    job: HistoryJob,
    function: Function,
) -> Result<()> {
    let (script, plugin, session) = {
        let r = registry.borrow();
        (script_of(&r, id), id.name.clone(), r.session.clone())
    };
    let declares = (registry.borrow().declared.get(&plugin)).is_some_and(|d| d.contains("history"));
    if !declares {
        return Err(mlua::Error::runtime(format!(
            "h7.history is only for plugins that ask for it: add `--! permissions: history` to {script}"
        )));
    }
    if matches!(id.origin, Origin::Folder(_)) {
        return Err(mlua::Error::runtime(
            "h7.history: a folder's plugins may not read every chat; install it in H7's home",
        ));
    }
    acting_owner(&registry.borrow(), id, "h7.history")?;
    let Some(access) = access.cloned() else {
        return Err(mlua::Error::runtime("h7.history: no chats here"));
    };
    let waiting = Pick {
        script,
        owner: Rc::clone(id),
        function,
        session,
    };
    let mut r = registry.borrow_mut();
    if in_flight(&r.scans, &r.history_asking, id) >= MAX_SCANS {
        drop(r);
        return refuse_scan(
            lua,
            registry,
            waiting,
            "busy: a scan of this plugin is still going",
        );
    }
    if (access.allowed)(id) {
        start_scan(&mut r, &access, job, waiting);
        return Ok(());
    }
    if r.consent.denied(id, "history") {
        drop(r);
        return refuse_scan(lua, registry, waiting, "not allowed to read your chats");
    }
    if let Some(queue) = r.history_asking.get_mut(&plugin) {
        queue.push((job, waiting));
        ask_again(&mut r, id, "history");
        return Ok(());
    }
    let title = format!(
        "Let the {} plugin read every Claude chat on this computer? It could read what you and Claude wrote in all your projects.",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some("it may from now on (saved in config.toml)".into()),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.history_asking
        .insert(plugin.clone(), vec![(job, waiting)]);
    let ui_id = ask(
        &mut r,
        id,
        "history",
        vec!["history".into()],
        title,
        options,
    );
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = (reg.borrow_mut().history_asking.remove(&plugin)).unwrap_or_default();
        if index == Some(1) {
            (access.allow)(&owner);
            let mut r = reg.borrow_mut();
            for (job, waiting) in queue {
                start_scan(&mut r, &access, job, waiting);
            }
            return Ok(());
        }
        reg.borrow().consent.deny(&owner, "history");
        each(queue, |(_, waiting)| {
            refuse_scan(lua, &reg, waiting, "not allowed to read your chats")
        })
    })?;
    let script = script_of(&r, id);
    r.picks.insert(
        ui_id,
        Pick {
            script,
            owner: Rc::clone(id),
            function: answered,
            session: None,
        },
    );
    Ok(())
}

fn start_scan(registry: &mut Registry, access: &HistoryAccess, job: HistoryJob, waiting: Pick) {
    let id = crate::next_call_id();
    let session = waiting.session.clone();
    registry.scans.insert(id, waiting);
    (access.start)(id, job, session.as_ref());
}

/// Calls back a scan that cannot run with `{error}`.
fn refuse_scan(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    waiting: Pick,
    why: &str,
) -> Result<()> {
    let answer = lua.create_table()?;
    answer.set("error", why)?;
    call_back(lua, registry, waiting, answer)
}

pub(crate) fn progress_table(lua: &Lua, progress: IndexProgress) -> Result<Table> {
    let t = lua.create_table()?;
    t.set("items", progress.items)?;
    t.set("chats", progress.chats)?;
    t.set("done", progress.done)?;
    Ok(t)
}

pub(crate) fn hits_table(lua: &Lua, hits: Vec<SearchHit>) -> Result<Table> {
    let list = lua.create_table_with_capacity(hits.len(), 0)?;
    for (i, hit) in hits.into_iter().enumerate() {
        let row = lua.create_table()?;
        row.set("chat_id", hit.chat_id)?;
        row.set("cwd", hit.cwd)?;
        row.set("entry_id", hit.entry_id)?;
        row.set("at_ms", hit.at_ms)?;
        row.set("role", hit.role)?;
        row.set("snippet", hit.snippet)?;
        row.set("score", hit.score)?;
        list.set(i + 1, row)?;
    }
    Ok(list)
}

/// Usage rows as the list `h7.history.usage` hands back: `{day, model,
/// input_tokens, output_tokens, cache_creation_tokens, cache_read_tokens,
/// messages}` each, oldest day first.
pub(crate) fn usage_table(lua: &Lua, rows: Vec<UsageRow>) -> Result<Table> {
    let list = lua.create_table_with_capacity(rows.len(), 0)?;
    for (i, row) in rows.into_iter().enumerate() {
        let t = lua.create_table()?;
        t.set("day", row.day)?;
        t.set("model", row.model)?;
        t.set("input_tokens", row.input_tokens)?;
        t.set("output_tokens", row.output_tokens)?;
        t.set("cache_creation_tokens", row.cache_creation_tokens)?;
        t.set("cache_read_tokens", row.cache_read_tokens)?;
        t.set("messages", row.messages)?;
        list.set(i + 1, t)?;
    }
    Ok(list)
}

/// A scan's batch as the table `h7.history.scan` hands back.
pub(crate) fn batch_table(lua: &Lua, batch: ScanBatch) -> Result<Table> {
    let t = lua.create_table()?;
    t.set("cursor", batch.cursor)?;
    t.set("done", batch.done)?;
    t.set("restarted", batch.restarted)?;
    t.set("reset", batch.reset)?;
    t.set("gone", batch.gone)?;
    let items = lua.create_table_with_capacity(batch.items.len(), 0)?;
    for (i, item) in batch.items.into_iter().enumerate() {
        let row = lua.create_table()?;
        row.set("chat_id", item.chat_id)?;
        row.set("cwd", item.cwd)?;
        row.set("entry_id", item.entry_id)?;
        row.set("at_ms", item.at_ms)?;
        row.set("role", item.role)?;
        row.set("text", item.text)?;
        items.set(i + 1, row)?;
    }
    t.set("items", items)?;
    Ok(t)
}

/// `h7.agents`, for a plugin that declares `--! permissions: agents`:
/// `start({cwd, prompt, name, model, mode}, fn(result, ctx))` starts a
/// Claude session in the background in `cwd` with `prompt` as its first
/// message; the agents dashboard lists it under `name`. `result` is
/// `{session_id}` or `{error}`. The first time, the user is asked whether
/// the plugin may.
fn agents_table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<AgentsAccess>,
) -> Result<Table> {
    let agents = lua.create_table()?;
    let (r, owner) = (Rc::clone(registry), Rc::clone(id));
    agents.set(
        "start",
        lua.create_function(move |lua, (spec, function): (Table, Option<Function>)| {
            let (function, future) = callback_or_future(lua, &r, function)?;
            start_agent(lua, &r, &owner, access.as_ref(), spec, function)?;
            Ok(future)
        })?,
    )?;
    Ok(agents)
}

fn start_agent(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&AgentsAccess>,
    spec: Table,
    function: Function,
) -> Result<()> {
    let (script, plugin, session) = {
        let r = registry.borrow();
        (script_of(&r, id), id.name.clone(), r.session.clone())
    };
    let declares = (registry.borrow().declared.get(&plugin)).is_some_and(|d| d.contains("agents"));
    if !declares {
        return Err(undeclared(
            &registry.borrow(),
            &plugin,
            format!(
                "h7.agents is only for plugins that ask for it: add `--! permissions: agents` to {script}"
            ),
        ));
    }
    acting_owner(&registry.borrow(), id, "h7.agents.start")?;
    let prompt: String = spec.get::<Option<String>>("prompt")?.unwrap_or_default();
    if prompt.trim().is_empty() {
        return Err(mlua::Error::runtime("h7.agents.start: prompt is empty"));
    }
    let mode: Option<String> = spec.get("mode")?;
    if let Some(mode) = &mode
        && !AGENT_MODES.contains(&mode.as_str())
    {
        return Err(mlua::Error::runtime(format!(
            "h7.agents.start: mode is one of {}, not {mode}",
            AGENT_MODES.join(", ")
        )));
    }
    let bypass = mode.as_deref() == Some(BYPASS_MODE);
    if bypass && !(registry.borrow().declared.get(&plugin)).is_some_and(|d| d.contains("bypass")) {
        return Err(bypass_undeclared(
            &registry.borrow(),
            &plugin,
            "h7.agents.start",
            &script,
        ));
    }
    let start = AgentStart {
        cwd: spec
            .get::<Option<String>>("cwd")?
            .map(Into::into)
            .unwrap_or_default(),
        prompt,
        name: spec
            .get::<Option<String>>("name")?
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| plugin.clone()),
        model: spec.get("model")?,
        mode,
    };
    let Some(access) = access.cloned() else {
        return Err(mlua::Error::runtime("h7.agents: no sessions here"));
    };
    let waiting = Pick {
        script,
        owner: Rc::clone(id),
        function,
        session,
    };
    let mut r = registry.borrow_mut();
    // The user lets a plugin start sessions, and separately turn their
    // approvals off; one question asks for what is missing.
    let agents_ok = (access.allowed)(id);
    let bypass_ok = !bypass || bypass_allowed(&r, id);
    if agents_ok && bypass_ok {
        drop(r);
        return started(lua, registry, &access, id, start, waiting);
    }
    let denied = if r.consent.denied(id, "agents") {
        Some("not allowed to start sessions".to_string())
    } else if bypass && r.consent.denied(id, "bypass") {
        Some(format!("not allowed to turn approvals off ({BYPASS_MODE})"))
    } else {
        None
    };
    if let Some(why) = denied {
        drop(r);
        return answer(lua, registry, waiting, Err(why));
    }
    if let Some(queue) = r.agents_asking.get_mut(&plugin) {
        queue.push((start, waiting));
        ask_again(&mut r, id, if agents_ok { "bypass" } else { "agents" });
        return Ok(());
    }
    let unattended = if bypass {
        " They may run any tool without asking you."
    } else {
        ""
    };
    let title = format!(
        "Let the {} plugin start Claude sessions in the background with your Claude account?{unattended}",
        id.label()
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some(
                "it may start them from now on; they show in the agents dashboard (saved in config.toml)"
                    .into(),
            ),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    r.agents_asking
        .insert(plugin.clone(), vec![(start, waiting.clone())]);
    // What is missing: Allow grants it; Don't allow denies the first.
    let kind = if agents_ok { "bypass" } else { "agents" };
    let mut grants = vec!["agents".to_string()];
    if bypass {
        grants.push("bypass".into());
    }
    let ui_id = ask(&mut r, id, kind, grants, title, options);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = reg
            .borrow_mut()
            .agents_asking
            .remove(&plugin)
            .unwrap_or_default();
        if index == Some(1) {
            (access.allow)(&owner);
            if bypass {
                let allow = reg.borrow().bypass.as_ref().map(|b| Arc::clone(&b.allow));
                if let Some(allow) = allow {
                    allow(&owner);
                }
            }
            return each(queue, |(start, waiting)| {
                started(lua, &reg, &access, &owner, start, waiting)
            });
        }
        // The question was about approvals only: the plugin may still
        // start sessions that keep them.
        reg.borrow().consent.deny(&owner, kind);
        each(queue, |(start, waiting)| {
            if agents_ok && start.mode.as_deref() != Some(BYPASS_MODE) {
                return started(lua, &reg, &access, &owner, start, waiting);
            }
            let why = if agents_ok {
                format!("not allowed to turn approvals off ({BYPASS_MODE})")
            } else {
                "not allowed to start sessions".into()
            };
            answer(lua, &reg, waiting, Err(why))
        })
    })?;
    r.picks.insert(
        ui_id,
        Pick {
            function: answered,
            ..waiting
        },
    );
    Ok(())
}

/// Starts a session and calls the script back with its id.
fn started(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    access: &AgentsAccess,
    plugin: &PluginId,
    start: AgentStart,
    waiting: Pick,
) -> Result<()> {
    // A start queued behind a question that did not ask about approvals.
    if start.mode.as_deref() == Some(BYPASS_MODE) && !bypass_allowed(&registry.borrow(), plugin) {
        let why = format!("not allowed to turn approvals off ({BYPASS_MODE})");
        return answer(lua, registry, waiting, Err(why));
    }
    let result = (access.start)(plugin, start, waiting.session.as_ref());
    answer(lua, registry, waiting, result)
}

/// Calls `waiting` back with `{session_id}` or `{error}`.
fn answer(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    waiting: Pick,
    result: std::result::Result<String, String>,
) -> Result<()> {
    let table = lua.create_table()?;
    match result {
        Ok(id) => table.set("session_id", id)?,
        Err(why) => table.set("error", why)?,
    }
    call_back(lua, registry, waiting, table)
}

/// Whether `h7.fs.read` may open `path`. On Windows it may not open a
/// network share (`\\host\share\...`), where opening a file connects to
/// that computer with the user's credentials and can block the plugins'
/// thread, a `\\?\` or `\\.\` device path, or a drive-relative `C:x`. A
/// path a plugin reads from a file (a `.git` file's `gitdir:`) can be any.
fn readable(path: &std::path::Path) -> bool {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_))
                && matches!(parts.next(), Some(Component::RootDir))
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{exists, find_up, readable};
    use std::path::Path;

    #[test]
    fn find_up_finds_the_nearest_and_stops_at_the_root() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let deep = repo.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(find_up(&deep, ".git"), Some(repo.join(".git")));
        assert_eq!(find_up(&repo, ".git"), Some(repo.join(".git")));
        // A nearer one wins.
        std::fs::write(deep.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(find_up(&deep, ".git"), Some(deep.join(".git")));
        // Not found anywhere up to the root.
        assert_eq!(find_up(&deep, "no-such-file-h7-test"), None);
        // From a root itself.
        let root = deep.ancestors().last().unwrap();
        assert_eq!(find_up(root, "no-such-file-h7-test"), None);
        // Only a plain name.
        assert_eq!(find_up(&deep, "../repo"), None);
        assert_eq!(find_up(&deep, "src/deep"), None);
        assert_eq!(find_up(&deep, ""), None);
    }

    #[test]
    fn find_up_follows_a_symlinked_folder_as_named() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        std::fs::create_dir_all(real.join("inner")).unwrap();
        std::fs::write(temp.path().join("marker"), "").unwrap();
        let link = temp.path().join("link");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&real, &link).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&real, &link).is_ok();
        // Windows without developer mode may not let a test make one.
        if !made {
            return;
        }
        let from = link.join("inner");
        assert_eq!(find_up(&from, "marker"), Some(temp.path().join("marker")));
        assert!(exists(&link));
    }

    #[test]
    fn network_shares_and_devices_are_never_looked_at() {
        if !cfg!(windows) {
            return;
        }
        assert!(!exists(Path::new(r"\\host\share\x")));
        assert_eq!(find_up(Path::new(r"\\host\share\repo"), ".git"), None);
        assert_eq!(find_up(Path::new(r"\\?\C:\repo"), ".git"), None);
    }

    #[test]
    fn local_files_are_readable() {
        assert!(readable(Path::new("src/lib.rs")));
        assert!(readable(Path::new("/home/me/repo/.git/HEAD")));
        if cfg!(windows) {
            assert!(readable(Path::new(r"C:\code\repo\.git\HEAD")));
            assert!(readable(Path::new("C:/code/repo/.git/HEAD")));
        }
    }

    #[cfg(windows)]
    #[test]
    fn shares_devices_and_drive_relative_paths_are_not() {
        for path in [
            r"\\host\share\repo\HEAD",
            "//host/share/repo/HEAD",
            r"\\host@SSL\DavWWWRoot\HEAD",
            r"\\?\UNC\host\share\HEAD",
            r"\\?\C:\code\HEAD",
            r"\\.\pipe\x",
            r"C:code\HEAD",
        ] {
            assert!(!readable(Path::new(path)), "{path}");
        }
    }
}
