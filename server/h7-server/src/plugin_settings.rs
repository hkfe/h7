//! Plugin settings live in one place: `<home>/plugins/<name>/settings.toml`,
//! the file the catalog and the config service write and the plugin host
//! reads. 0.5 kept them in `config.toml` under `[plugins.<name>]`; the 0.5
//! import writes them here ([`merge_into`]), and every start moves any such
//! table still in a 0.6 `config.toml` here once ([`move_out_of_config`]),
//! leaving a comment where it was. A value already in `settings.toml`
//! always wins. Values are never logged: they can hold tokens. The
//! catalog lists a moved key as `<name>/<key>` (contract spec 8.8), so
//! `[plugins.dispatch] model` becomes the setting `dispatch/model`.

use std::path::{Path, PathBuf};

/// `config.toml` in the home.
pub const CONFIG: &str = "config.toml";

/// The 0.5 plugin grants in `config.toml` (`[plugins.allowed]`): not a
/// plugin's settings, so never moved.
pub const GRANTS: &str = "allowed";

/// `[plugins] dev`, the dev plugin folders (`h7_config`): not a plugin's
/// settings, so never moved. A `[plugins.dev]` table is still a plugin's.
pub const DEV: &str = "dev";

/// A plugin's settings file under `home`.
pub fn file_of(home: &Path, plugin: &str) -> PathBuf {
    home.join("plugins").join(plugin).join("settings.toml")
}

/// Windows device names: a folder by one of these names cannot be made.
const DEVICES: &[&str] = &["con", "prn", "aux", "nul"];

/// The plugin name rule (the config service's): a-z first, then a-z, 0-9
/// and `-`, at most 40, and not a Windows device name.
pub fn valid_plugin(name: &str) -> bool {
    let b = name.as_bytes();
    let shaped = matches!(b.first(), Some(c) if c.is_ascii_lowercase())
        && b.len() <= 40
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    let device = DEVICES.contains(&name)
        || (b.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && b[3].is_ascii_digit());
    shaped && !device
}

/// What [`merge_into`] did with one plugin's values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merged {
    /// Keys written to `settings.toml`.
    pub added: usize,
    /// Keys `settings.toml` had already: its value was kept.
    pub kept: usize,
    /// The keys written, in order.
    pub keys: Vec<String>,
}

/// Why [`merge_into`] wrote nothing. Never quotes the file: settings can
/// hold tokens.
#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error("{name:?} is not a plugin name")]
    BadName { name: String },
    #[error("{} is not TOML; fix it by hand", file.display())]
    NotToml { file: PathBuf },
    #[error("the settings could not be written as TOML: {0}")]
    Encode(#[from] toml::ser::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Adds each of `values` that `plugin`'s `settings.toml` lacks, and writes
/// the file (made if missing) when one was added. A file that cannot be
/// read as TOML is an error and is not changed.
pub fn merge_into(home: &Path, plugin: &str, values: &toml::Table) -> Result<Merged, MergeError> {
    if !valid_plugin(plugin) {
        return Err(MergeError::BadName {
            name: plugin.to_string(),
        });
    }
    let file = file_of(home, plugin);
    let mut current = match std::fs::read_to_string(&file) {
        Ok(text) => toml::from_str::<toml::Table>(&text)
            .map_err(|_| MergeError::NotToml { file: file.clone() })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(e) => return Err(e.into()),
    };
    let mut merged = Merged::default();
    for (key, value) in values {
        if current.contains_key(key) {
            merged.kept += 1;
        } else {
            current.insert(key.clone(), value.clone());
            merged.added += 1;
            merged.keys.push(key.clone());
        }
    }
    if merged.added > 0 {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(&current)?;
        h7_store::atomic::write(&file, text.as_bytes())?;
    }
    Ok(merged)
}

/// What [`move_out_of_config`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    /// Plugins whose `[plugins.<name>]` table went to their `settings.toml`
    /// and out of `config.toml`.
    pub moved: Vec<String>,
    /// The setting ids written to a `settings.toml`, as the catalog lists
    /// them: `<name>/<key>`. A key the file had already is not here.
    pub ids: Vec<String>,
    /// What stayed in `config.toml`, and why (one line each, no values).
    pub left: Vec<String>,
}

/// The comment left in `config.toml` where `[plugins.<plugin>]` was.
pub fn moved_comment(plugin: &str) -> String {
    format!(
        "# [plugins.{plugin}] moved to plugins/{plugin}/settings.toml: H7 0.6 keeps each plugin's settings there"
    )
}

/// Moves each `[plugins.<name>]` table of `<home>/config.toml` (not
/// `[plugins.allowed]`, and not the `[plugins] dev` list) into
/// `<home>/plugins/<name>/settings.toml`, then takes it out of `config.toml`, leaving [`moved_comment`] in its place.
/// The rest of `config.toml`, comments included, is kept as it was. A `config.toml` that
/// is missing or not TOML is left alone (the config loader reports the
/// latter). When the tables cannot be taken out of the text cleanly (an
/// inline or dotted form), the values are still in `settings.toml`, which
/// wins, and `config.toml` is not changed.
pub fn move_out_of_config(home: &Path) -> Moved {
    let mut out = Moved::default();
    let path = home.join(CONFIG);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return out;
    };
    let Ok(table) = toml::from_str::<toml::Table>(&text) else {
        return out;
    };
    let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) else {
        return out;
    };
    for (name, value) in plugins {
        if name == GRANTS || (name == DEV && !value.is_table()) {
            continue;
        }
        let Some(values) = value.as_table() else {
            out.left
                .push(format!("config.toml: plugins.{name} is not a table"));
            continue;
        };
        if !valid_plugin(name) {
            out.left
                .push(format!("config.toml: [plugins.{name}]: not a plugin name"));
            continue;
        }
        match merge_into(home, name, values) {
            Ok(m) => {
                out.moved.push(name.clone());
                out.ids
                    .extend(m.keys.iter().map(|k| h7_svc_catalog::setting_id(name, k)));
            }
            Err(e) => out.left.push(format!("config.toml: [plugins.{name}]: {e}")),
        }
    }
    if out.moved.is_empty() {
        return out;
    }
    match without_tables(&text, &table, &out.moved) {
        Some(new_text) => {
            if let Err(e) = h7_store::atomic::write(&path, new_text.as_bytes()) {
                out.left.push(format!(
                    "config.toml could not be rewritten ({}); its [plugins.<name>] tables are copied to settings.toml, which wins",
                    e.kind()
                ));
            }
        }
        None => out.left.push(
            "config.toml sets plugin settings in a form H7 cannot take out cleanly; they are copied to settings.toml, which wins: remove them from config.toml by hand".into(),
        ),
    }
    out
}

/// The header name of a `[a.b]` or `[[a.b]]` line, split on dots, with
/// quotes and spaces taken off each part; `None` for any other line.
fn header(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    let inner = t.strip_prefix("[[").or_else(|| t.strip_prefix('['))?;
    let end = inner.find(']')?;
    Some(
        inner[..end]
            .split('.')
            .map(|p| p.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
            .collect(),
    )
}

/// `text` without the `[plugins.<name>]` sections (and their sub-tables)
/// of `moved`, each replaced by its comment. `None` unless the result
/// parses to exactly `table` without those plugins: anything this line
/// scan could get wrong leaves the file as it is.
fn without_tables(text: &str, table: &toml::Table, moved: &[String]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    // Comment and blank lines met while skipping: they may sit above the
    // next kept section, so they are kept unless a key line follows them.
    let mut held = String::new();
    let mut said: Vec<&str> = Vec::new();
    for line in text.split_inclusive('\n') {
        if let Some(parts) = header(line) {
            let owner = (parts.len() >= 2 && parts[0] == "plugins")
                .then(|| moved.iter().find(|m| **m == parts[1]))
                .flatten();
            if let Some(name) = owner {
                skipping = true;
                held.clear();
                if !said.contains(&name.as_str()) {
                    said.push(name.as_str());
                    out.push_str(&moved_comment(name));
                    out.push('\n');
                }
                continue;
            }
            skipping = false;
            out.push_str(&held);
            held.clear();
        }
        if !skipping {
            out.push_str(line);
            continue;
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            held.push_str(line);
        } else {
            held.clear();
        }
    }
    out.push_str(&held);
    let mut want = table.clone();
    if let Some(toml::Value::Table(plugins)) = want.get_mut("plugins") {
        for name in moved {
            plugins.remove(name);
        }
    }
    let mut got: toml::Table = toml::from_str(&out).ok()?;
    for t in [&mut want, &mut got] {
        if t.get("plugins")
            .and_then(toml::Value::as_table)
            .is_some_and(toml::Table::is_empty)
        {
            t.remove("plugins");
        }
    }
    (got == want).then_some(out)
}
