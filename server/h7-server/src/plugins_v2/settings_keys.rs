//! The members of `Plugins` that read and write another plugin's
//! settings, keys and install grants in `config.toml`
//! (`apis/plugins/Plugins.d.luau`): `SettingsOf`, `SaveSettings`,
//! `KeysOf`, `Rebind`, `Grants` and `Revoke`. Each needs the `manage`
//! scope, which only official plugins hold ([`super::linked::refused`]).
//!
//! The reads are live read values that read `config.toml` again at each
//! poll. The checks that need no file run at the call; each write runs
//! on a thread of its own (it waits for the file's lock and the disk)
//! and settles its Future in the caller's VM after.
//!
//! What each fails with:
//! - thrown `h7/bad_argument`: a wrong self, a name that is no plugin
//!   name, a value of the wrong Luau type, a key that does not parse;
//! - thrown `h7/not_found`: `SettingsOf`, `SaveSettings` and `KeysOf` of
//!   a plugin that is not installed, `Rebind` of an action no loaded or
//!   lazy plugin declares;
//! - the Future of `SaveSettings`: `h7/stale_form` when `config.toml`
//!   changed since `rev` (checked first), `h7/setting_secret` for a
//!   secret, `h7/setting_invalid` for a key in both values and reset, a
//!   key that is no setting, a value its type refuses, and an unset
//!   (`h7.null`) that the setting cannot take;
//! - the Future of `Rebind`: `h7/key_reserved` for a key H7 keeps in the
//!   action's mode (the bare leader too);
//! - the Future of `Revoke`: `h7/grant_unknown` unless the rule is tagged
//!   `install:<name>`.
//!
//! The H7Test mock (`server/h7-lua/src/harness/fake.luau`) answers the
//! same; `server/h7-lua/tests/plugins_conformance.luau` runs on both.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Weak};

use h7_api::Grant;
use h7_api::error::{bad_argument, thrown};
use h7_api::glue::colon;
use h7_core::config::{self, ConfigError, Rev, SettingChange};
use h7_lua::keymap::{self, Mode};
use h7_manifest::{Kind, Manifest, Setting};
use mlua::{Lua, Table, Value};
use serde_json::{Map, Value as J, json};

use super::Inner;
use crate::services::{tasks, value};

pub(super) const NOT_FOUND: &str = "h7/not_found";
pub(super) const STALE_FORM: &str = "h7/stale_form";
pub(super) const SETTING_INVALID: &str = "h7/setting_invalid";
pub(super) const SETTING_SECRET: &str = "h7/setting_secret";
pub(super) const KEY_RESERVED: &str = "h7/key_reserved";
pub(super) const GRANT_UNKNOWN: &str = "h7/grant_unknown";
const FAILED: &str = "h7/failed";

/// The members this module adds, in `Plugins.d.luau` order.
pub(super) const MEMBERS: &[&str] = &[
    "SettingsOf",
    "SaveSettings",
    "KeysOf",
    "Rebind",
    "Grants",
    "Revoke",
];

/// A Future's failure: its code and message.
type Failure = (&'static str, String);

/// Adds the members to the `Plugins` table of the plugin holding `grant`.
pub(super) fn add(
    lua: &Lua,
    plugins: &Table,
    me: &Weak<Inner>,
    grant: &Arc<Grant>,
) -> mlua::Result<()> {
    for &member in MEMBERS {
        let (me, grant) = (me.clone(), Arc::clone(grant));
        let f = lua.create_function(move |lua, args: mlua::MultiValue| {
            let mut args = args.into_vec().into_iter();
            if !args.next().is_some_and(|this| this.is_table()) {
                return Err(colon("Plugins", member));
            }
            let inner = me
                .upgrade()
                .ok_or_else(|| thrown(FAILED, "Plugins: the server is stopping"))?;
            let official = inner.extra.official(&grant);
            if let Some(denied) = super::linked::refused(&grant, member, official) {
                return Err(denied);
            }
            let mut arg = || args.next().unwrap_or(Value::Nil);
            let cx = Cx {
                lua,
                me: &me,
                inner: &inner,
                caller: grant.plugin(),
            };
            match member {
                "SettingsOf" => settings_of(&cx, arg()),
                "SaveSettings" => save_settings(&cx, arg(), arg(), arg(), arg()),
                "KeysOf" => keys_of(&cx, arg(), arg()),
                "Rebind" => rebind(&cx, arg(), arg()),
                "Grants" => grants(&cx, arg()),
                _ => revoke(&cx, arg(), arg()),
            }
        })?;
        plugins.raw_set(member, f)?;
    }
    Ok(())
}

/// What a member works with: the caller's VM, the runtime and the
/// caller's name.
struct Cx<'a> {
    lua: &'a Lua,
    me: &'a Weak<Inner>,
    inner: &'a Inner,
    caller: &'a str,
}

/// `value` as a plugin name, or the error `method` throws.
fn plugin_name(method: &str, value: Value) -> mlua::Result<String> {
    if let Value::String(s) = &value {
        let name = s.to_string_lossy();
        if h7_manifest::valid_name(&name) {
            return Ok(name);
        }
        return Err(bad_argument(format!(
            "Plugins:{method}: {name:?} is not a plugin name"
        )));
    }
    Err(bad_argument(format!(
        "Plugins:{method}: the name is a string, not a {}",
        value.type_name()
    )))
}

/// The manifest of installed plugin `name`: the runtime's, else its
/// folder's (a plugin turned off); `None` when it is not installed.
fn manifest_of(inner: &Inner, name: &str) -> Option<Manifest> {
    if let Some(p) = inner.state().plugins.get(name) {
        return Some(p.manifest.clone());
    }
    let dir = inner.home.join("scripts").join(name);
    if !h7_lua::harness::is_v2_folder(&dir) {
        return None;
    }
    h7_manifest::parse_dir(&dir).ok()
}

fn not_found(method: &str, name: &str) -> mlua::Error {
    thrown(
        NOT_FOUND,
        format!("Plugins:{method}: no plugin is named {name}"),
    )
}

/// A Future settled now with `outcome`.
fn settled(lua: &Lua, outcome: Result<(), Failure>) -> mlua::Result<Value> {
    let (handle, promise) = tasks::promise(lua)?;
    match outcome {
        Ok(()) => promise.resolve(lua, Value::Boolean(true)),
        Err((code, message)) => promise.fail(lua, code, &message)?,
    }
    Ok(handle)
}

/// A Future for a `config.toml` write: `work` runs off the VM's thread
/// (a write waits for the file's lock and the disk), and the Future
/// settles true, or fails as `work` says.
fn written(
    cx: &Cx<'_>,
    work: impl FnOnce() -> Result<(), Failure> + Send + 'static,
) -> mlua::Result<Value> {
    super::system::later(
        cx.lua,
        cx.me,
        cx.caller,
        move || work().map_err(|(code, message)| crate::services::error(code, message)),
        |_, ()| Ok(Value::Boolean(true)),
    )
}

// ---- SettingsOf, SaveSettings ----

fn settings_of(cx: &Cx<'_>, name: Value) -> mlua::Result<Value> {
    let (lua, inner) = (cx.lua, cx.inner);
    let name = plugin_name("SettingsOf", name)?;
    if manifest_of(inner, &name).is_none() {
        return Err(not_found("SettingsOf", &name));
    }
    let me = cx.me.clone();
    let get = lua.create_function(move |lua, ()| {
        let form = match me.upgrade() {
            Some(inner) => match manifest_of(&inner, &name) {
                Some(m) => form(&inner.home, &m),
                None => json!({ "Rev": rev_now(&inner.home), "Fields": [] }),
            },
            None => json!({ "Rev": "", "Fields": [] }),
        };
        h7_lua::json::decode(lua, &form)
    })?;
    value::read_value(lua, get)
}

fn rev_now(home: &Path) -> String {
    config::rev(home)
        .map(|r| r.as_str().to_string())
        .unwrap_or_default()
}

/// The name a `SettingField` or `SettingItem` gives `kind`.
fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Bool => "bool",
        Kind::Int { .. } => "int",
        Kind::Float { .. } => "float",
        Kind::String { .. } => "string",
        Kind::Enum { .. } => "enum",
        Kind::List { .. } => "list",
        Kind::Path { .. } => "path",
        Kind::Model => "model",
    }
}

fn is_text(kind: &Kind) -> bool {
    matches!(kind, Kind::String { .. } | Kind::Path { .. } | Kind::Model)
}

/// A kind's own rules, as `SettingItem` (and `SettingField`) name them.
fn rules(out: &mut Map<String, J>, kind: &Kind) {
    match kind {
        Kind::Int { min, max } => {
            if let Some(min) = min {
                out.insert("Min".into(), json!(min));
            }
            if let Some(max) = max {
                out.insert("Max".into(), json!(max));
            }
        }
        Kind::Float { min, max } => {
            if let Some(min) = min {
                out.insert("Min".into(), json!(min));
            }
            if let Some(max) = max {
                out.insert("Max".into(), json!(max));
            }
        }
        Kind::String {
            pattern,
            min_len,
            max_len,
        } => {
            if let Some(p) = pattern {
                out.insert("Pattern".into(), json!(p.source));
            }
            if let Some(n) = min_len {
                out.insert("MinLen".into(), json!(n));
            }
            if let Some(n) = max_len {
                out.insert("MaxLen".into(), json!(n));
            }
        }
        Kind::Enum { values, labels } => {
            let choices: Vec<J> = (values.iter().enumerate())
                .map(|(i, v)| json!({ "Value": v, "Label": labels.get(i).unwrap_or(v) }))
                .collect();
            out.insert("Choices".into(), J::Array(choices));
        }
        Kind::Path { dir, must_exist } => {
            out.insert("Dir".into(), json!(dir));
            out.insert("MustExist".into(), json!(must_exist));
        }
        Kind::List {
            item,
            min_items,
            max_items,
            unique,
        } => {
            let mut it = Map::new();
            it.insert("Type".into(), json!(kind_name(item)));
            rules(&mut it, item);
            out.insert("Item".into(), J::Object(it));
            out.insert("Unique".into(), json!(unique));
            if let Some(n) = min_items {
                out.insert("MinItems".into(), json!(n));
            }
            if let Some(n) = max_items {
                out.insert("MaxItems".into(), json!(n));
            }
        }
        Kind::Bool | Kind::Model => {}
    }
}

fn to_json(v: &toml::Value) -> J {
    serde_json::to_value(v).unwrap_or(J::Null)
}

/// What `config.toml` (`cfg`) sets for `s` of plugin `plugin`, by the
/// order the settings are read in: `[plugins.<plugin>]`, its older name
/// there, then the legacy `[<plugin>]` table.
fn raw<'a>(cfg: &'a toml::Table, plugin: &str, s: &Setting) -> Option<&'a toml::Value> {
    let own = (cfg.get("plugins").and_then(toml::Value::as_table))
        .and_then(|p| p.get(plugin))
        .and_then(toml::Value::as_table);
    let legacy = cfg.get(plugin).and_then(toml::Value::as_table);
    let renamed = s.renamed_from.as_deref();
    [own, legacy]
        .into_iter()
        .flatten()
        .find_map(|t| t.get(&s.key).or_else(|| renamed.and_then(|r| t.get(r))))
}

/// Plugin `m`'s `SettingsForm` from `config.toml` now.
pub(super) fn form(home: &Path, m: &Manifest) -> J {
    let (cfg, rev) = match config::get_all(home) {
        Ok((cfg, rev)) => (cfg, rev.as_str().to_string()),
        // A file that does not parse: no values, and its revision still.
        Err(_) => (toml::Table::new(), rev_now(home)),
    };
    let fields: Vec<J> = (m.settings.iter())
        .map(|s| field(home, m, &cfg, s))
        .collect();
    json!({ "Rev": rev, "Fields": fields })
}

fn field(home: &Path, m: &Manifest, cfg: &toml::Table, s: &Setting) -> J {
    let mut f = Map::new();
    f.insert("Key".into(), json!(s.key));
    let kind = if s.secret {
        "secret"
    } else {
        kind_name(&s.kind)
    };
    f.insert("Type".into(), json!(kind));
    let title = if s.title.is_empty() { &s.key } else { &s.title };
    f.insert("Title".into(), json!(title));
    let help = match (&s.help, &s.deprecated) {
        (Some(h), Some(why)) => Some(format!("{h} Deprecated: {why}")),
        (None, Some(why)) => Some(format!("Deprecated: {why}")),
        (help, None) => help.clone(),
    };
    if let Some(help) = help {
        f.insert("Help".into(), json!(help));
    }
    if let Some(group) = &s.group {
        f.insert("Group".into(), json!(group));
    }
    f.insert("Advanced".into(), json!(s.advanced));
    if !s.secret {
        rules(&mut f, &s.kind);
    }
    let is_set = if s.secret {
        let value = |key: &str| h7_lua::secret::value(home, &m.name, key);
        value(&s.key)
            .or_else(|| s.renamed_from.as_deref().and_then(value))
            .is_some()
    } else {
        if let Some(default) = &s.default {
            f.insert("Default".into(), to_json(default));
        }
        let found = raw(cfg, &m.name, s);
        // An optional text setting unset over its default holds "".
        let unset = s.optional && is_text(&s.kind) && found.and_then(|v| v.as_str()) == Some("");
        let value = match found {
            Some(_) if unset => Some(toml::Value::String(String::new())),
            Some(v) => h7_manifest::validate_value(s, v).ok(),
            None => None,
        };
        if let Some(v) = &value {
            f.insert("Value".into(), to_json(v));
        }
        value.is_some()
    };
    f.insert("IsSet".into(), json!(is_set));
    f.insert("Optional".into(), json!(s.optional));
    f.insert("Folder".into(), json!(s.folder));
    J::Object(f)
}

fn save_settings(
    cx: &Cx<'_>,
    name: Value,
    values: Value,
    rev: Value,
    reset: Value,
) -> mlua::Result<Value> {
    let (lua, inner) = (cx.lua, cx.inner);
    let name = plugin_name("SaveSettings", name)?;
    let Value::Table(_) = &values else {
        return Err(bad_argument(format!(
            "Plugins:SaveSettings: values is a table of setting keys, not a {}",
            values.type_name()
        )));
    };
    let values = match h7_lua::json::encode(lua, &values) {
        Ok(J::Object(map)) => map,
        Ok(_) => {
            return Err(bad_argument(
                "Plugins:SaveSettings: values is a table of setting keys",
            ));
        }
        Err(e) => {
            return Err(bad_argument(format!("Plugins:SaveSettings: values: {e}")));
        }
    };
    let Value::String(rev) = rev else {
        return Err(bad_argument(
            "Plugins:SaveSettings: rev is the form's Rev, a string",
        ));
    };
    let rev = rev.to_string_lossy();
    let reset: Vec<String> = match reset {
        Value::Nil => Vec::new(),
        Value::Table(t) => (t.sequence_values::<Value>())
            .map(|v| match v? {
                Value::String(s) => Ok(s.to_string_lossy()),
                other => Err(bad_argument(format!(
                    "Plugins:SaveSettings: reset lists setting keys, not a {}",
                    other.type_name()
                ))),
            })
            .collect::<mlua::Result<_>>()?,
        other => {
            return Err(bad_argument(format!(
                "Plugins:SaveSettings: reset is a list of setting keys, not a {}",
                other.type_name()
            )));
        }
    };
    let Some(m) = manifest_of(inner, &name) else {
        return Err(not_found("SaveSettings", &name));
    };
    let home = inner.home.clone();
    written(cx, move || save(&home, &m, &values, &rev, &reset))
}

/// `Plugins:SaveSettings` of plugin `m`: every key checked, then one
/// write based on `rev`.
pub(super) fn save(
    home: &Path,
    m: &Manifest,
    values: &Map<String, J>,
    rev: &str,
    reset: &[String],
) -> Result<(), Failure> {
    let based_on = Rev::from_text(rev);
    let stale = || {
        (
            STALE_FORM,
            "config.toml changed since the form was read; nothing was saved".to_string(),
        )
    };
    match config::rev(home) {
        Ok(now) if now == based_on => {}
        Ok(_) => return Err(stale()),
        Err(e) => return Err((FAILED, format!("config.toml cannot be read: {e}"))),
    }
    let setting = |key: &str| -> Result<&Setting, Failure> {
        let s = (m.settings.iter()).find(|s| s.key == key).ok_or_else(|| {
            (
                SETTING_INVALID,
                format!("{key} is not a setting of {}", m.name),
            )
        })?;
        if s.secret {
            return Err((
                SETTING_SECRET,
                format!("{key} is a secret: the client's secret prompt sets it, not a plugin"),
            ));
        }
        Ok(s)
    };
    let mut changes = Vec::new();
    for key in reset {
        if values.contains_key(key) {
            return Err((
                SETTING_INVALID,
                format!("{key} is in both values and reset"),
            ));
        }
        let s = setting(key)?;
        changes.push(SettingChange {
            key: key.clone(),
            old_names: h7_lua::old_names(m, s),
            value: None,
        });
    }
    for (key, value) in values {
        let s = setting(key)?;
        let value = h7_lua::change_for(s, value)
            .map_err(|why| (SETTING_INVALID, format!("{key}: {why}")))?;
        changes.push(SettingChange {
            key: key.clone(),
            old_names: h7_lua::old_names(m, s),
            value,
        });
    }
    match config::set_plugin_settings(home, &m.name, &changes, Some(&based_on)) {
        Ok(_) => Ok(()),
        Err(ConfigError::Stale { .. }) => Err(stale()),
        Err(e) => Err((FAILED, format!("not saved: {e}"))),
    }
}

// ---- KeysOf, Rebind ----

fn keys_of(cx: &Cx<'_>, name: Value, win: Value) -> mlua::Result<Value> {
    let name = plugin_name("KeysOf", name)?;
    if !matches!(win, Value::Nil | Value::Table(_)) {
        return Err(bad_argument("Plugins:KeysOf: win is a Window, or nil"));
    }
    if manifest_of(cx.inner, &name).is_none() {
        return Err(not_found("KeysOf", &name));
    }
    // No folder narrows keys yet, so every window sees the same, as
    // Input:BindingsIn.
    super::views::bindings_value(cx.lua, cx.me, &name)
}

fn rebind(cx: &Cx<'_>, action: Value, keys: Value) -> mlua::Result<Value> {
    let (lua, inner) = (cx.lua, cx.inner);
    let Value::String(action) = action else {
        return Err(bad_argument(
            "Plugins:Rebind: the action is a string, \"<plugin>.<name>\"",
        ));
    };
    let action = action.to_string_lossy();
    let keys: Option<Vec<String>> = match keys {
        Value::Nil => None,
        Value::Table(t) => Some(
            (t.sequence_values::<Value>())
                .map(|v| match v? {
                    Value::String(s) => Ok(s.to_string_lossy()),
                    other => Err(bad_argument(format!(
                        "Plugins:Rebind: keys lists keys, not a {}",
                        other.type_name()
                    ))),
                })
                .collect::<mlua::Result<_>>()?,
        ),
        other => {
            return Err(bad_argument(format!(
                "Plugins:Rebind: keys is a list of keys, or nil, not a {}",
                other.type_name()
            )));
        }
    };
    let decl = (action.split_once('.'))
        .filter(|(plugin, _)| h7_manifest::valid_name(plugin))
        .and_then(|(plugin, name)| inner.key_decl(plugin, name));
    let Some(decl) = decl else {
        return Err(thrown(
            NOT_FOUND,
            format!("Plugins:Rebind: no plugin declares the action {action:?}"),
        ));
    };
    let leader = inner.leader();
    let mut normal = Vec::new();
    for key in keys.iter().flatten() {
        let key = keymap::normalize(key, &leader)
            .map_err(|why| bad_argument(format!("Plugins:Rebind: {key:?}: {why}")))?;
        normal.push(key);
    }
    let mode = super::v2_mode(decl.mode.as_deref());
    if let Some(key) = normal.iter().find(|k| reserved(k, mode, &leader)) {
        return settled(
            lua,
            Err((
                KEY_RESERVED,
                format!("{key} is a key H7 keeps for itself, so {action} cannot have it"),
            )),
        );
    }
    let home = inner.home.clone();
    written(cx, move || {
        config::set_key_override(&home, &action, keys.as_deref())
            .map(drop)
            .map_err(|e| (FAILED, format!("[keys] was not changed: {e}")))
    })
}

/// Whether `key` (normalized) is one no action of mode `mode` may have,
/// as the key map decides: H7's own first key, the bare leader, or a
/// chord that has esc or ctrl+c after its first key.
fn reserved(key: &str, mode: Mode, leader: &str) -> bool {
    let mut parts = key.split(' ');
    let first = parts.next().unwrap_or_default();
    let late = parts.any(|k| k == "esc" || k.ends_with("+esc") || k == "ctrl+c");
    h7_manifest::keys::reserved(first, mode == Mode::Surface) || key == leader || late
}

// ---- Grants, Revoke ----

/// The tool `rule` allows, when it is one of `plugin`'s
/// (`mcp__h7__<plugin>_<tool>`).
fn tool_of<'a>(plugin: &str, rule: &'a str) -> Option<&'a str> {
    (rule.strip_prefix(h7_core::rules::H7_TOOLS))
        .and_then(|r| r.strip_prefix(plugin))
        .and_then(|r| r.strip_prefix('_'))
        .filter(|t| !t.is_empty())
}

/// `InstallGrant`s of plugin `plugin` now, in file order.
pub(super) fn grant_list(home: &Path, plugin: &str) -> Vec<J> {
    let mut seen = BTreeMap::new();
    (config::install_rules(home, plugin).into_iter())
        .filter(|rule| seen.insert(rule.clone(), ()).is_none())
        .filter_map(|rule| {
            let tool = tool_of(plugin, &rule)?.to_string();
            Some(json!({ "Rule": rule, "Tool": tool, "Scope": "global" }))
        })
        .collect()
}

fn grants(cx: &Cx<'_>, name: Value) -> mlua::Result<Value> {
    let lua = cx.lua;
    let name = plugin_name("Grants", name)?;
    let home = cx.inner.home.clone();
    let get = lua.create_function(move |lua, ()| {
        h7_lua::json::decode(lua, &J::Array(grant_list(&home, &name)))
    })?;
    value::read_value(lua, get)
}

fn revoke(cx: &Cx<'_>, name: Value, rule: Value) -> mlua::Result<Value> {
    let (lua, inner) = (cx.lua, cx.inner);
    let name = plugin_name("Revoke", name)?;
    let Value::String(rule) = rule else {
        return Err(bad_argument("Plugins:Revoke: the rule is a string"));
    };
    let rule = rule.to_string_lossy();
    let held = config::install_rules(&inner.home, &name).contains(&rule);
    let Some(tool) = tool_of(&name, &rule).filter(|_| held).map(str::to_string) else {
        return settled(
            lua,
            Err((
                GRANT_UNKNOWN,
                format!("{rule} is not an install grant of {name}"),
            )),
        );
    };
    let home = inner.home.clone();
    written(cx, move || {
        config::revoke_install_rules(&home, &name, Some(&tool))
            .map_err(|e| (FAILED, format!("[approvals] allow was not changed: {e}")))
    })
}

#[cfg(test)]
mod tests;
