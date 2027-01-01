//! The 0.5 settings 0.6 reads the same way: the kept rules (`rules.json`
//! to `threads/rules.json`) and, from `config.toml`, `[approvals] allow`
//! (to the 0.6 `config.toml`) and the plugins' `[plugins.<name>]` settings
//! (to `plugins/<name>/settings.toml`, where 0.6 keeps them). A 0.6 file
//! or value that is there already is never changed: the person's 0.6
//! settings win.

use std::path::Path;

use h7_threads::approval::kept::{RULES_FILE, RulesFile, everywhere_ok};
use h7_threads::approval::rules::Rule;

use super::ImportError;
use super::old::{CONFIG, RULES, Unreadable, read_text};
use crate::plugin_settings::{GRANTS, merge_into};

/// What happened to one settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Carried {
    /// Nothing to carry (no 0.5 file, or nothing 0.6 reads in it).
    Nothing,
    /// Written to the 0.6 home; what was carried.
    Written(String),
    /// The 0.6 file is there already and was left as it is.
    Kept,
}

fn unreadable(item: &str, why: impl ToString) -> Unreadable {
    Unreadable {
        item: item.to_string(),
        why: why.to_string(),
    }
}

/// Why a rules file 0.6 would refuse is refused (the 0.6 `rules_problem`).
fn rules_problem(file: &RulesFile) -> Option<String> {
    let mut all = file.folders.values().flatten().chain(&file.global);
    if let Some(rule) = all.find(|r| !r.is_valid()) {
        return Some(format!("{} is not a rule H7 keeps", rule.label()));
    }
    file.global
        .iter()
        .find(|r| !everywhere_ok(r))
        .map(|r| format!("{} cannot apply everywhere", r.label()))
}

/// `rules.json` of the backup to `<home>/threads/rules.json`, checked as
/// 0.6 checks it, unless the 0.6 file is there.
pub fn carry_rules(backup: &Path, home: &Path) -> Result<Carried, Unreadable> {
    let Some(text) = read_text(backup, RULES)? else {
        return Ok(Carried::Nothing);
    };
    let to = home.join(RULES_FILE);
    if to.exists() {
        return Ok(Carried::Kept);
    }
    let mut file: RulesFile = serde_json::from_str(&text).map_err(|e| unreadable(RULES, e))?;
    file.drop_retired();
    if let Some(why) = rules_problem(&file) {
        return Err(unreadable(RULES, why));
    }
    let n = file.folders.values().map(Vec::len).sum::<usize>() + file.global.len();
    if n == 0 {
        return Ok(Carried::Nothing);
    }
    let bytes = serde_json::to_vec_pretty(&file).map_err(|e| unreadable(RULES, e))?;
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| unreadable(RULES, e))?;
    }
    h7_store::atomic::write(&to, &bytes).map_err(|e| unreadable(RULES, e))?;
    Ok(Carried::Written(format!("{n} kept rule(s)")))
}

/// The `[approvals] allow` rules of a 0.5 `config.toml` that 0.6 accepts
/// (an install rule, `{ rule, by }`, is left out: plugins are installed
/// again), as a 0.6 `config.toml` table.
pub fn carried_config(text: &str) -> Result<toml::Table, ImportError> {
    let old: toml::Table = toml::from_str(text)?;
    let mut out = toml::Table::new();
    let allow: Vec<toml::Value> = old
        .get("approvals")
        .and_then(|a| a.get("allow"))
        .and_then(toml::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(toml::Value::as_str)
                .filter(|spec| Rule::parse_spec(spec).is_ok())
                .map(|spec| toml::Value::String(spec.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if !allow.is_empty() {
        let mut approvals = toml::Table::new();
        approvals.insert("allow".into(), toml::Value::Array(allow));
        out.insert("approvals".into(), toml::Value::Table(approvals));
    }
    Ok(out)
}

/// Each plugin's `[plugins.<name>]` table of a 0.5 `config.toml` (not
/// `[plugins.allowed]`, the 0.5 grants), by plugin name.
pub fn plugin_settings(text: &str) -> Result<toml::Table, ImportError> {
    let old: toml::Table = toml::from_str(text)?;
    Ok(old
        .get("plugins")
        .and_then(toml::Value::as_table)
        .map(|plugins| {
            plugins
                .iter()
                .filter(|(name, v)| name.as_str() != GRANTS && v.is_table())
                .map(|(name, v)| (name.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default())
}

/// The carried parts of the backup's `config.toml` as the 0.6
/// `config.toml`, unless that is there.
pub fn carry_config(backup: &Path, home: &Path) -> Result<Carried, Unreadable> {
    let Some(text) = read_text(backup, CONFIG)? else {
        return Ok(Carried::Nothing);
    };
    let table = carried_config(&text).map_err(|why| unreadable(CONFIG, why))?;
    if table.is_empty() {
        return Ok(Carried::Nothing);
    }
    let to = home.join(CONFIG);
    if to.exists() {
        return Ok(Carried::Kept);
    }
    let keys: Vec<String> = table.keys().map(|k| format!("[{k}]")).collect();
    let mut body = String::from(
        "# Carried from the H7 0.5 config.toml by the 0.5 import; the rest of it is in the backup.\n",
    );
    body.push_str(&toml::to_string(&table).map_err(|e| unreadable(CONFIG, e))?);
    h7_store::atomic::write(&to, body.as_bytes()).map_err(|e| unreadable(CONFIG, e))?;
    Ok(Carried::Written(keys.join(", ")))
}

/// What [`carry_plugin_settings`] did, plugin by plugin (names only).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginsCarried {
    /// Plugins with at least one value written to their `settings.toml`.
    pub written: Vec<String>,
    /// Plugins whose every value the 0.6 `settings.toml` had already.
    pub kept: Vec<String>,
    /// Plugins whose settings could not be written, and why.
    pub failed: Vec<Unreadable>,
}

/// Each plugin's `[plugins.<name>]` settings of the backup's `config.toml`
/// into `<home>/plugins/<name>/settings.toml`: a value that file has
/// already is kept.
pub fn carry_plugin_settings(backup: &Path, home: &Path) -> Result<PluginsCarried, Unreadable> {
    let mut out = PluginsCarried::default();
    let Some(text) = read_text(backup, CONFIG)? else {
        return Ok(out);
    };
    let plugins = plugin_settings(&text).map_err(|why| unreadable(CONFIG, why))?;
    for (name, values) in &plugins {
        let Some(values) = values.as_table() else {
            continue;
        };
        match merge_into(home, name, values) {
            Ok(m) if m.added > 0 => out.written.push(name.clone()),
            Ok(_) => out.kept.push(name.clone()),
            Err(e) => out
                .failed
                .push(unreadable(&format!("config.toml [plugins.{name}]"), e)),
        }
    }
    Ok(out)
}
