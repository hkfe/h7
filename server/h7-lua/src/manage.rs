//! `h7.plugins`: what a plugin manager reads and changes, for a plugin
//! with the `manage` permission (declared in its `plugin.toml`; H7's own
//! default plugins have it, others only from a shell with
//! `h7-server plugin allow <name> manage`; a project folder's plugin
//! never). Typed calls only, no command line:
//!
//! - `h7.plugins.list()`: every plugin here, `{ name, version?,
//!   description?, schema?, state, why?, origin, default, lazy }`, `state`
//!   one of `loaded`, `lazy`, `waiting`, `failed`, `blocked`, `disabled`,
//!   `off`, `unreadable`, `needs-migrate` (plugin API v1 code this H7
//!   does not load: `why` says to run `h7 plugin migrate`);
//! - `h7.plugins.stats()`: by name, `{ load_ms?, overruns, errors,
//!   entries = { [kind] = { count, total_ms, max_ms, p95_ms? } } }`, kind
//!   one of `event`, `key`, `call` (commands and callbacks), `timer`,
//!   `approval`;
//! - `h7.plugins.log(name, n?)`: its last `n` log lines (at most 200);
//! - `h7.plugins.help(code)`: H7's catalog entry for `h7/<code>`,
//!   `{ level, message, help }`, or nil;
//! - `h7.plugins.health(name, done)`: H7's checks of plugin `name` and its
//!   own `health()`, later (the host runs them between entry points):
//!   `done({ name, checks = { {level?, text, code?} } }, ctx)`; at most 8
//!   wait at once per manager;
//! - `h7.plugins.registry(done)`: what the plugin registry has, later:
//!   `done({ plugins = { {name, version, description, default, requires,
//!   min_h7?, notes?, installed?, edited?} } }, ctx)` or `done({ error })`;
//!   one read at a time per manager;
//! - `h7.plugins.enable(name, on)`: takes `name` out of, or puts it in,
//!   `plugins.disabled` in `config.toml`; the plugins reload with it.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Lua, Result, Table, Value};

use crate::{Origin, PluginId, Registry, Setup, Source};

/// The most `h7.plugins.health` calls of one plugin that wait at once.
const MAX_HEALTH_ASKS: usize = 8;

/// A name a plugin can have here (old plugins too: `my_tool`, `tool.v1`),
/// never a path.
fn plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Whether plugin `id` may use `h7.plugins`, or why not.
fn may(registry: &Registry, setup: &Setup, id: &PluginId, call: &str) -> Result<()> {
    if matches!(id.origin, Origin::Folder(_)) {
        return Err(mlua::Error::runtime(format!(
            "h7.plugins.{call}: a project folder's plugin never manages plugins"
        )));
    }
    if matches!(id.origin, Origin::Dev(_)) {
        return Err(mlua::Error::runtime(format!(
            "h7.plugins.{call}: a dev plugin never manages plugins; install it from the registry"
        )));
    }
    let declared = (registry.declared.get(&id.name)).is_some_and(|d| d.contains("manage"));
    if !declared {
        return Err(mlua::Error::runtime(format!(
            "h7.plugins.{call} is for plugin managers: add manage under [permissions] in {}'s plugin.toml",
            id.name
        )));
    }
    let allowed = (setup.manage.as_ref()).is_some_and(|m| (m.allowed)(id));
    if !allowed {
        return Err(mlua::Error::runtime(format!(
            "h7.plugins.{call}: {} may not manage plugins; from a shell: h7-server plugin allow {} manage",
            id.name, id.name
        )));
    }
    Ok(())
}

fn origin_name(origin: &Origin) -> &'static str {
    match origin {
        Origin::Builtin => "builtin",
        Origin::Home => "home",
        Origin::Folder(_) => "folder",
        Origin::Dev(_) => "dev",
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The plugins' state now, as `h7.plugins.list()` gives it.
fn list(lua: &Lua, r: &Registry) -> Result<Table> {
    let out = lua.create_table()?;
    for (name, source) in &r.sources {
        // A library's other files load as part of it.
        if name.contains('/') {
            continue;
        }
        // A bridge (h7-server's stand-in for a plugin API v2 one, for the
        // v1 scripts that require it) is listed once one did: until then
        // it would read as an installed plugin that never loads.
        let bridge = matches!(source, Source::Code(_, _, Origin::Builtin))
            && (r.setup.bridges.iter()).any(|(b, _)| b == name);
        if bridge && !r.modules.contains_key(name) {
            continue;
        }
        let item = lua.create_table()?;
        item.set("name", name.as_str())?;
        if let Some((schema, version)) = r.settings.read.get(name) {
            item.set("schema", *schema)?;
            item.set("version", version.as_str())?;
        }
        if let Some((description, default)) = r.settings.about.get(name) {
            item.set("description", description.as_str())?;
            item.set("default", *default)?;
        } else {
            item.set("default", false)?;
        }
        let why = r.settings.why_not.get(name).cloned();
        let (state, origin) = match source {
            Source::Code(_, _, origin) => {
                let state = if r.modules.contains_key(name) {
                    "loaded"
                } else if r.failed.contains(name) && why.is_some() {
                    "blocked"
                } else if r.failed.contains(name) {
                    "failed"
                } else if r.lazy.contains(name) {
                    "lazy"
                } else {
                    "waiting"
                };
                (state, Some(origin))
            }
            Source::Disabled => ("disabled", None),
            Source::Off => ("off", None),
            // A plugin.toml or dependency H7 refused reads as unreadable
            // here, with why.
            Source::Unreadable(text, origin) => {
                item.set("why", text.as_str())?;
                let state = if r.needs_migrate.contains(name) {
                    "needs-migrate"
                } else if why.is_some() {
                    "blocked"
                } else {
                    "unreadable"
                };
                (state, Some(origin))
            }
        };
        item.set("state", state)?;
        if let Some(why) = why {
            item.set("why", why)?;
        }
        item.set("origin", origin.map_or("home", origin_name))?;
        item.set("lazy", r.lazy.contains(name))?;
        out.push(item)?;
    }
    crate::json::mark_array(lua, &out)?;
    Ok(out)
}

/// The plugins' costs, by name.
fn stats(lua: &Lua, r: &Registry) -> Result<Table> {
    let out = lua.create_table()?;
    for (id, s) in r.stats.all() {
        // This runtime's plugins: the stats of another's (a folder's copy)
        // are not these, nor are their logs here.
        let here = match r.sources.get(&id.name) {
            Some(Source::Code(_, _, origin) | Source::Unreadable(_, origin)) => {
                *origin == id.origin
            }
            _ => id.origin == Origin::Home,
        };
        if !here {
            continue;
        }
        let item = lua.create_table()?;
        if let Some(load) = s.load {
            item.set("load_ms", ms(load))?;
        }
        item.set("overruns", s.overruns)?;
        item.set("errors", s.errors)?;
        let entries = lua.create_table()?;
        for (kind, t) in &s.entries {
            let e = lua.create_table()?;
            e.set("count", t.count)?;
            e.set("total_ms", ms(t.total))?;
            e.set("max_ms", ms(t.max))?;
            if let Some(p95) = t.p95_ms() {
                e.set("p95_ms", p95)?;
            }
            entries.set(kind.as_str(), e)?;
        }
        item.set("entries", entries)?;
        out.set(id.name.as_str(), item)?;
    }
    Ok(out)
}

/// `h7.plugins`, for plugin `id`.
pub(crate) fn table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    setup: &Rc<Setup>,
    id: &Rc<PluginId>,
) -> Result<Table> {
    let plugins = lua.create_table()?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "list",
        lua.create_function(move |lua, ()| {
            let r = r.borrow();
            may(&r, &s, &owner, "list")?;
            list(lua, &r)
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "stats",
        lua.create_function(move |lua, ()| {
            let r = r.borrow();
            may(&r, &s, &owner, "stats")?;
            stats(lua, &r)
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "log",
        lua.create_function(move |lua, (name, n): (String, Option<usize>)| {
            let r = r.borrow();
            may(&r, &s, &owner, "log")?;
            let n = n.unwrap_or(200).min(200);
            let origin = match r.sources.get(&name) {
                Some(Source::Code(_, _, origin) | Source::Unreadable(_, origin)) => origin.clone(),
                _ => Origin::Home,
            };
            let id = PluginId { name, origin };
            let lines: Vec<String> = (r.stats.get(&id))
                .map(|s| s.log.iter().rev().take(n).rev().cloned().collect())
                .unwrap_or_default();
            let out = lua.create_sequence_from(lines)?;
            crate::json::mark_array(lua, &out)?;
            Ok(out)
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "help",
        lua.create_function(move |lua, code: String| {
            may(&r.borrow(), &s, &owner, "help")?;
            let code = code.strip_prefix("h7/").unwrap_or(&code);
            let Some(doc) = h7_manifest::core_error(code) else {
                return Ok(Value::Nil);
            };
            let out = lua.create_table()?;
            out.set("level", format!("{:?}", doc.level).to_lowercase())?;
            out.set("message", doc.message.as_str())?;
            out.set("help", doc.help.as_str())?;
            Ok(Value::Table(out))
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "health",
        lua.create_function(move |_, (name, done): (String, mlua::Function)| {
            let mut r = r.borrow_mut();
            may(&r, &s, &owner, "health")?;
            let waiting = (r.health_asks.iter())
                .filter(|(_, p)| p.owner == owner)
                .count();
            if waiting >= MAX_HEALTH_ASKS {
                return Err(mlua::Error::runtime(
                    "h7.plugins.health: busy: 8 asks of this plugin still wait",
                ));
            }
            let pick = crate::Pick {
                script: crate::api::script_of(&r, &owner),
                owner: Rc::clone(&owner),
                function: done,
                session: r.session.clone(),
            };
            r.health_asks.push((name, pick));
            Ok(())
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "registry",
        lua.create_function(move |_, done: mlua::Function| {
            let mut r = r.borrow_mut();
            may(&r, &s, &owner, "registry")?;
            let Some(start) = s.manage.as_ref().and_then(|m| m.registry.clone()) else {
                return Err(mlua::Error::runtime(
                    "h7.plugins.registry: this H7 cannot read the registry",
                ));
            };
            if r.registry_reads.values().any(|p| p.owner == owner) {
                return Err(mlua::Error::runtime(
                    "h7.plugins.registry: busy: a read of this plugin still waits",
                ));
            }
            let id = crate::next_call_id();
            let pick = crate::Pick {
                script: crate::api::script_of(&r, &owner),
                owner: Rc::clone(&owner),
                function: done,
                session: r.session.clone(),
            };
            let session = pick.session.clone();
            r.registry_reads.insert(id, pick);
            drop(r);
            start(id, session.as_ref());
            Ok(())
        })?,
    )?;
    let (r, s, owner) = (Rc::clone(registry), Rc::clone(setup), Rc::clone(id));
    plugins.set(
        "enable",
        lua.create_function(move |_, (name, on): (String, Value)| {
            may(&r.borrow(), &s, &owner, "enable")?;
            // A missing or "false" on never turns a plugin off by mistake.
            let Value::Boolean(on) = on else {
                return Err(crate::error::bad_argument(
                    "h7.plugins.enable(name, on): on must be true or false",
                ));
            };
            // H7 always loads builtin: plugins.disabled cannot turn it off.
            if name == "builtin" {
                return Err(mlua::Error::runtime(
                    "h7.plugins.enable: builtin is part of H7 and cannot be turned off",
                ));
            }
            if !plugin_name(&name) {
                return Err(crate::error::bad_argument(format!(
                    "h7.plugins.enable: {name:?} is not a plugin name"
                )));
            }
            let core = (s.core.as_ref())
                .ok_or_else(|| mlua::Error::runtime("h7.plugins.enable: no H7 home here"))?;
            h7_core::config::set_disabled(core.h7_home(), &name, !on)
                .map_err(|e| mlua::Error::runtime(format!("h7.plugins.enable: {e}")))?;
            Ok(())
        })?,
    )?;
    plugins.set_readonly(true);
    Ok(plugins)
}
