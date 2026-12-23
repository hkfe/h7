//! Plugin settings: what a plugin's `plugin.toml` declares under
//! `[settings.<key>]`, read from `config.toml` (`[plugins.<name>]`, then a
//! `renamed_from` key, then the legacy `[<name>]` table, then the default)
//! and checked (`h7_manifest::effective_settings`). A plugin reads them as
//! `h7.settings.<key>`, a read-only snapshot. When `config.toml` changes,
//! the snapshot is worked out again: a plugin whose values changed gets
//! `settings_changed` (`{ kind, keys }`), or reloads when one of the keys
//! changed is a `reload = true` setting.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use h7_core::Core;
use h7_manifest::Manifest;

/// A setting's value: `None` for an optional one that is unset.
pub type Values = BTreeMap<String, Option<toml::Value>>;

/// What a plugin's `plugin.toml` says, for its settings.
pub enum Read {
    /// No manifest, or an old one without settings: nothing to do.
    Nothing,
    /// One with settings, or a schema-2 one.
    Valid(Box<Manifest>),
    /// An old one without settings: it only counts for the plugins that
    /// need it (`check_set`).
    Old(Box<Manifest>),
    /// One that is wrong: each problem, one line. A schema-2 plugin with
    /// one does not load, nor one with its code in src/; an old one loads
    /// as it always has.
    Invalid {
        schema_2: bool,
        problems: Vec<String>,
    },
}

/// The plugin folder of entry file `entry`: the folder that holds it, or
/// for a plugin with its code in src/ (`src`), the folder above (its
/// `plugin.toml` there is the manifest, never one in src/).
pub fn plugin_folder(entry: &Path, src: bool) -> Option<&Path> {
    let dir = entry.parent()?;
    if src { dir.parent() } else { Some(dir) }
}

/// The problem for code in src/ beside a manifest that is not schema 3.
const SRC_NEEDS_SCHEMA_3: &str =
    "h7/manifest_invalid: its code is in src/, which needs schema = 3 in plugin.toml (at schema)";

/// The manifest of plugin `name`, whose entry file is `entry`: a plugin
/// folder's `init.luau` (or, when `src`, `src/init.luau`) with a
/// `plugin.toml`. Code in src/ is the schema-3 layout: a manifest that is
/// not schema 3 there is refused, so the plugin does not load.
pub fn manifest_for(entry: &Path, name: &str, src: bool) -> Read {
    if entry.file_name().is_none_or(|f| f != "init.luau") {
        return Read::Nothing;
    }
    let Some(dir) = plugin_folder(entry, src) else {
        return Read::Nothing;
    };
    let file = dir.join("plugin.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        // Code in src/ loads only on a schema-3 manifest: one that cannot
        // be read (not UTF-8, locked) does not count as one.
        Err(e) if src => {
            return Read::Invalid {
                schema_2: true,
                problems: vec![format!("plugin.toml cannot be read: {e}")],
            };
        }
        Err(_) => return Read::Nothing,
    };
    let schema = match toml::from_str::<toml::Table>(&text) {
        // A schema that is not a number is a new manifest gone wrong.
        Ok(table) => match table.get("schema") {
            None => 1,
            Some(v) => v.as_integer().unwrap_or(2),
        },
        Err(e) => {
            return Read::Invalid {
                schema_2: src,
                problems: vec![format!("plugin.toml is not valid TOML: {}", e.message())],
            };
        }
    };
    if src && schema != 3 {
        return Read::Invalid {
            schema_2: true,
            problems: vec![SRC_NEEDS_SCHEMA_3.into()],
        };
    }
    let schema_2 = schema >= 2;
    match h7_manifest::parse_dir(dir) {
        // parse_dir reads plugin.toml again: a save in between may have
        // changed the schema, so check the manifest it really read.
        Ok(m) if src && m.schema != 3 => Read::Invalid {
            schema_2: true,
            problems: vec![SRC_NEEDS_SCHEMA_3.into()],
        },
        Ok(m) if m.name != name => Read::Invalid {
            schema_2,
            problems: vec![format!(
                "h7/manifest_invalid: plugin.toml names it {}, but it loads as {name}",
                m.name
            )],
        },
        Ok(m) if m.schema >= 2 || !m.settings.is_empty() => Read::Valid(Box::new(m)),
        Ok(m) => Read::Old(Box::new(m)),
        Err(problems) if schema_2 => Read::Invalid {
            schema_2,
            problems: problems.iter().map(|p| p.to_string()).collect(),
        },
        // An old manifest H7 never checked: it loads as before.
        Err(_) => Read::Nothing,
    }
}

/// A manifest read already (a bundled plugin's), as [`manifest_for`]
/// would take it.
pub fn given(m: &Manifest, name: &str) -> Read {
    if m.name != name {
        return Read::Invalid {
            schema_2: m.schema >= 2,
            problems: vec![format!(
                "h7/manifest_invalid: plugin.toml names it {}, but it loads as {name}",
                m.name
            )],
        };
    }
    if m.schema >= 2 || !m.settings.is_empty() {
        Read::Valid(Box::new(m.clone()))
    } else {
        Read::Old(Box::new(m.clone()))
    }
}

/// The parts of `config.toml` plugin `name`'s settings are read from:
/// `[plugins.<name>]` and the legacy `[<name>]` (the values of the last
/// time the file parsed, while it does not).
fn config_of(core: Option<&Core>, name: &str) -> toml::Table {
    let mut table = toml::Table::new();
    let Some(core) = core else {
        return table;
    };
    if let Some(own) = core.setting(&format!("plugins.{name}")) {
        let mut plugins = toml::Table::new();
        plugins.insert(name.to_string(), own);
        table.insert("plugins".into(), toml::Value::Table(plugins));
    }
    if let Some(legacy) = core.setting(name) {
        table.insert(name.to_string(), legacy);
    }
    table
}

/// The values of `m`'s settings now, and what is wrong with them (one
/// line each).
pub fn effective(m: &Manifest, core: Option<&Core>) -> (Values, Vec<String>) {
    let found = h7_manifest::effective_settings(m, &config_of(core, &m.name));
    let problems = found.problems.iter().map(|p| p.to_string()).collect();
    (found.values, problems)
}

/// Every plugin that declares settings: its manifest and values.
#[derive(Default)]
pub struct Book {
    pub plugins: BTreeMap<String, (Rc<Manifest>, Values)>,
    /// What was wrong with each plugin's values when last read.
    pub problems: BTreeMap<String, Vec<String>>,
    /// The plugins each schema-2 plugin needs, loaded before it.
    pub needs: BTreeMap<String, Vec<String>>,
    /// Each manifest read, loaded or not: its schema and version.
    pub read: BTreeMap<String, (u32, String)>,
    /// Each manifest read: its description, and whether H7 ships it.
    pub about: BTreeMap<String, (String, bool)>,
    /// Why each refused plugin did not load, one line.
    pub why_not: BTreeMap<String, String>,
}

/// An old plugin's manifest as the check of the plugins together sees it:
/// its name and version only, so it is never blocked.
pub fn passive(m: &Manifest) -> Manifest {
    let mut m = m.clone();
    m.dependencies.clear();
    m.conflicts.clear();
    m.h7.api = semver::VersionReq::STAR;
    m.h7.min = None;
    m
}

/// A plugin without a manifest, for the same check: its name, version
/// 0.0.0. `None` for a name a manifest could not have.
pub fn stub(name: &str) -> Option<Manifest> {
    let text = format!(
        "schema = 2\nname = \"{name}\"\nversion = \"0.0.0\"\ndescription = \"-\"\n\n[h7]\napi = \"*\"\n"
    );
    let m = h7_manifest::parse(&text, "plugin.toml").ok()?;
    Some(passive(&Manifest { schema: 1, ..m }))
}

/// What changed for one plugin since its values were last read.
pub enum Change {
    /// These keys, none of them `reload = true`.
    Keys(Vec<String>),
    /// A `reload = true` key: the plugin reloads.
    Reload,
}

impl Book {
    /// Plugin `name`'s value of `key`.
    pub fn get(&self, name: &str, key: &str) -> Option<toml::Value> {
        let (_, values) = self.plugins.get(name)?;
        values.get(key).cloned().flatten()
    }

    /// Reads every plugin's values again; what changed, by plugin, and
    /// what is newly wrong (plugin, problem).
    pub fn refresh(
        &mut self,
        core: Option<&Core>,
    ) -> (BTreeMap<String, Change>, Vec<(String, String)>) {
        let mut changes = BTreeMap::new();
        let mut said = Vec::new();
        for (name, (m, values)) in &mut self.plugins {
            let (now, problems) = effective(m, core);
            let before = self.problems.insert(name.clone(), problems.clone());
            for p in problems {
                if !before.as_ref().is_some_and(|b| b.contains(&p)) {
                    said.push((name.clone(), p));
                }
            }
            if now == *values {
                continue;
            }
            let keys: Vec<String> = (m.settings.iter())
                .filter(|s| now.get(&s.key) != values.get(&s.key))
                .map(|s| s.key.clone())
                .collect();
            let reload = (m.settings.iter()).any(|s| s.reload && keys.contains(&s.key));
            *values = now;
            changes.insert(
                name.clone(),
                if reload {
                    Change::Reload
                } else {
                    Change::Keys(keys)
                },
            );
        }
        (changes, said)
    }

    /// `value`, read with `h7.config(key)` by plugin `name`, without the
    /// values of its secret settings (they never come from config.toml).
    pub fn scrub(&self, name: &str, key: &str, value: toml::Value) -> Option<toml::Value> {
        let Some((m, _)) = self.plugins.get(name) else {
            return Some(value);
        };
        let secret: Vec<&str> = (m.settings.iter().filter(|s| s.secret))
            .flat_map(|s| std::iter::once(s.key.as_str()).chain(s.renamed_from.as_deref()))
            .collect();
        if secret.is_empty() {
            return Some(value);
        }
        let own = format!("plugins.{name}");
        if key == own {
            let mut value = value;
            if let Some(table) = value.as_table_mut() {
                table.retain(|k, _| !secret.contains(&k));
            }
            return Some(value);
        }
        match key
            .strip_prefix(&own)
            .and_then(|rest| rest.strip_prefix('.'))
        {
            Some(rest) if secret.contains(&rest.split('.').next().unwrap_or(rest)) => None,
            _ => Some(value),
        }
    }
}

/// Whether a schema-2 plugin `name` may read `key` with `h7.config`: its
/// own `plugins.<name>` keys, and `model`, `effort` and `theme`.
pub fn config_key_allowed(name: &str, key: &str) -> bool {
    let own = format!("plugins.{name}");
    key == own
        || key
            .strip_prefix(&own)
            .is_some_and(|rest| rest.starts_with('.'))
        || matches!(key, "model" | "effort" | "theme")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_2_plugin_reads_only_its_own_keys() {
        assert!(config_key_allowed("discord", "plugins.discord.client_id"));
        assert!(config_key_allowed("discord", "plugins.discord"));
        assert!(config_key_allowed("discord", "model"));
        assert!(!config_key_allowed("discord", "plugins.discordx.a"));
        assert!(!config_key_allowed("discord", "plugins.allowed"));
        assert!(!config_key_allowed("discord", "dispatch.agent_mode"));
    }
}
