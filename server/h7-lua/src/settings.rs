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

/// The manifest of the plugin whose entry file is `entry`, when it is a
/// plugin folder's `init.luau` beside a `plugin.toml` that declares
/// settings or is schema 2. A manifest that does not parse: its problems,
/// one line each.
pub fn manifest_for(entry: &Path) -> Option<Result<Manifest, Vec<String>>> {
    if entry.file_name()? != "init.luau" {
        return None;
    }
    let dir = entry.parent()?;
    if !dir.join("plugin.toml").is_file() {
        return None;
    }
    match h7_manifest::parse_dir(dir) {
        Ok(m) if m.schema >= 2 || !m.settings.is_empty() => Some(Ok(m)),
        Ok(_) => None,
        // An old manifest that does not parse loads as before (it
        // declares no settings); a schema-2 one is said.
        Err(_) if !schema_2(&dir.join("plugin.toml")) => None,
        Err(problems) => Some(Err(problems.iter().map(|p| p.to_string()).collect())),
    }
}

/// Whether the manifest says `schema = 2` (or later).
fn schema_2(file: &Path) -> bool {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let table: Option<toml::Table> = toml::from_str(&text).ok();
    (table.and_then(|t| t.get("schema").and_then(toml::Value::as_integer))).is_some_and(|n| n >= 2)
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

    /// Reads every plugin's values again; what changed, by plugin.
    pub fn refresh(&mut self, core: Option<&Core>) -> BTreeMap<String, Change> {
        let mut changes = BTreeMap::new();
        for (name, (m, values)) in &mut self.plugins {
            let (now, _) = effective(m, core);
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
        changes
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
