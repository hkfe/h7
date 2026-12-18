//! H7's own folder (`~/.h7` or `$H7_HOME`): settings and per-chat extras.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// `config.toml`. Keys H7 does not know are ignored: the folder may be
/// shared with other H7 versions.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The `claude` executable (default: `claude` on the PATH).
    pub claude: Option<PathBuf>,
    /// Model for new chats.
    pub model: Option<String>,
    /// Permission mode for new chats.
    pub permission_mode: Option<String>,
    /// Effort for new chats (`--effort`).
    pub effort: Option<String>,
}

impl Config {
    /// Reads `config.toml` in `home`; a missing file is the default config.
    pub fn load(home: &Path) -> io::Result<Config> {
        let path = home.join("config.toml");
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }
}

/// A value of `config.toml` by its dotted key (`thinking.summary`), read
/// now so edits apply without a restart. `None` when missing or the file
/// is. While the file does not parse (an edit half done), the values of
/// the last time it did: a typo must not switch settings back to their
/// defaults.
pub fn setting(home: &Path, key: &str) -> Option<toml::Value> {
    let table = config_table(home)?;
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value.clone())
}

/// `config.toml` as a table: the last one that parsed while it does not.
fn config_table(home: &Path) -> Option<toml::Table> {
    static LAST: Mutex<BTreeMap<PathBuf, toml::Table>> = Mutex::new(BTreeMap::new());
    let text = fs::read_to_string(home.join("config.toml")).ok()?;
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    match toml::from_str::<toml::Table>(&text) {
        Ok(table) => {
            last.insert(home.to_path_buf(), table.clone());
            Some(table)
        }
        Err(_) => last.get(home).cloned(),
    }
}

/// Whether config.toml's `[plugins.allowed]` lets `plugin` have `permission`.
pub fn allowed(home: &Path, plugin: &str, permission: &str) -> bool {
    setting(home, "plugins.allowed")
        .and_then(|t| t.get(plugin).and_then(|v| v.as_array().cloned()))
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(permission)))
}

/// Records in config.toml that the user let `plugin` have `permission`:
/// `name = ["model"]` under `[plugins.allowed]`. The rest of the file,
/// comments included, stays as it is. A file that cannot be read (not
/// UTF-8, say UTF-16 from Windows PowerShell) or is not valid TOML is an
/// error, and stays as it is.
pub fn allow(home: &Path, plugin: &str, permission: &str) -> io::Result<()> {
    let path = home.join("config.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(unchanged(&path, e)),
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let table: toml::Table = toml::from_str(text).map_err(|e| {
        unchanged(
            &path,
            io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
        )
    })?;
    // From the table: a name with a dot is one key, not two.
    let mut list: Vec<String> = (table.get("plugins"))
        .and_then(|p| p.get("allowed"))
        .and_then(|a| a.get(plugin))
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if list.iter().any(|p| p == permission) {
        return Ok(());
    }
    list.push(permission.into());
    let key = if plugin
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        plugin.to_string()
    } else {
        toml::Value::String(plugin.into()).to_string()
    };
    let line = format!(
        "{key} = {}",
        toml::Value::Array(list.into_iter().map(toml::Value::String).collect())
    );
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let header = lines.iter().position(|l| l.trim() == "[plugins.allowed]");
    match header {
        Some(at) => {
            // Its own line, replaced, or a new one at the end of the table.
            let end = (at + 1..lines.len())
                .find(|&i| lines[i].trim_start().starts_with('['))
                .unwrap_or(lines.len());
            let own = (at + 1..end).find(|&i| {
                let l = lines[i].trim_start();
                l.strip_prefix(key.as_str())
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
            });
            match own {
                Some(i) => lines[i] = line,
                None => {
                    let last = (at + 1..end)
                        .rev()
                        .find(|&i| !lines[i].trim().is_empty())
                        .unwrap_or(at);
                    lines.insert(last + 1, line);
                }
            }
        }
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[plugins.allowed]".into());
            lines.push(line);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    // Never write a file H7 cannot read back.
    toml::from_str::<toml::Table>(&out)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write_replacing(&path, out.as_bytes())
}

/// `error` about `path`, saying that nothing was changed.
fn unchanged(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{}: {error}; it was not changed", path.display()),
    )
}

/// Writes `path` whole: through a temporary file of this writer's own,
/// renamed over it, so a reader never sees half of it and two writers
/// never share a temporary file. On Windows a program that has `path` open
/// for a moment (an indexer, an antivirus, an editor) makes the rename
/// fail: it is tried again a few times.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!("{name}.{}-{n}.tmp", std::process::id()));
    fs::write(&temp, bytes)?;
    let mut tries = 0;
    loop {
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(e)
                if cfg!(windows) && tries < 10 && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => {
                let _ = fs::remove_file(&temp);
                return Err(e);
            }
        }
    }
}

/// A folder as `trusted.json` keys it: resolved, without Windows' `\\?\`
/// prefix, lowercased on Windows (where case does not matter).
pub fn folder_key(dir: &Path) -> String {
    let resolved = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let text = resolved.to_string_lossy().into_owned();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// `trusted.json`'s text, without a byte order mark.
fn trusted_text(home: &Path) -> io::Result<String> {
    let text = fs::read_to_string(home.join("trusted.json"))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// The folders whose `.h7/scripts` the user trusted, in `trusted.json`.
fn trusted_folders(home: &Path) -> Vec<String> {
    trusted_text(home)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["folders"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// Whether the user trusted `dir`'s `.h7/scripts`.
pub fn trusted(home: &Path, dir: &Path) -> bool {
    let key = folder_key(dir);
    trusted_folders(home).contains(&key)
}

/// Whether folder `dir` brings Claude settings of its own that can run
/// commands: `.claude/settings.json` or `.claude/settings.local.json`
/// (hooks, permissions) or `.mcp.json` (MCP servers). `claude_dir`, the
/// user's own Claude folder, does not count.
pub fn brings_claude_config(claude_dir: &Path, dir: &Path) -> bool {
    let own = dir.join(".claude");
    let settings = folder_key(&own) != folder_key(claude_dir)
        && ["settings.json", "settings.local.json"]
            .iter()
            .any(|f| own.join(f).is_file());
    settings || dir.join(".mcp.json").is_file()
}

/// `trusted.json` as it is, or a fresh one.
fn read_trusted(home: &Path) -> serde_json::Value {
    trusted_text(home)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({"version": 1}))
}

/// `trusted.json` to change: a fresh one when there is none, an error when
/// it cannot be read or is not a JSON object, so what it holds is never
/// written over.
fn trusted_to_change(home: &Path) -> io::Result<serde_json::Value> {
    let path = home.join("trusted.json");
    let text = match trusted_text(home) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(serde_json::json!({"version": 1}));
        }
        Err(e) => return Err(unchanged(&path, e)),
    };
    let invalid = |why: String| unchanged(&path, io::Error::new(io::ErrorKind::InvalidData, why));
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    if !value.is_object() {
        return Err(invalid("not a JSON object".into()));
    }
    Ok(value)
}

fn write_trusted(home: &Path, value: &serde_json::Value) -> io::Result<()> {
    fs::create_dir_all(home)?;
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    write_replacing(&home.join("trusted.json"), (text + "\n").as_bytes())
}

/// Records that the user trusts `dir`'s `.h7/scripts`, in `trusted.json`
/// (`{"version": 1, "folders": [...]}`); other keys are kept.
pub fn trust(home: &Path, dir: &Path) -> io::Result<()> {
    let mut value = trusted_to_change(home)?;
    let key = folder_key(dir);
    let mut folders = value["folders"].as_array().cloned().unwrap_or_default();
    if !folders.iter().any(|f| f.as_str() == Some(key.as_str())) {
        folders.push(serde_json::json!(key));
    }
    value["folders"] = serde_json::Value::Array(folders);
    write_trusted(home, &value)
}

/// Whether the user let plugin `plugin` from folder `dir`'s `.h7/scripts`
/// have `permission`: `"allowed": {"<folder>": {"<plugin>": [...]}}` in
/// `trusted.json`. A folder no longer trusted allows nothing.
pub fn folder_allowed(home: &Path, dir: &Path, plugin: &str, permission: &str) -> bool {
    let key = folder_key(dir);
    if !trusted_folders(home).contains(&key) {
        return false;
    }
    let value = read_trusted(home);
    (value["allowed"][&key][plugin].as_array())
        .is_some_and(|list| list.iter().any(|p| p.as_str() == Some(permission)))
}

/// Records that plugin `plugin` from folder `dir`'s `.h7/scripts` may have
/// `permission`, in `trusted.json`; other keys are kept.
pub fn folder_allow(home: &Path, dir: &Path, plugin: &str, permission: &str) -> io::Result<()> {
    let mut value = trusted_to_change(home)?;
    let key = folder_key(dir);
    if !value["allowed"].is_object() {
        value["allowed"] = serde_json::json!({});
    }
    if !value["allowed"][&key].is_object() {
        value["allowed"][&key] = serde_json::json!({});
    }
    let list = &mut value["allowed"][&key][plugin];
    if !list.is_array() {
        *list = serde_json::json!([]);
    }
    if let Some(list) = list.as_array_mut()
        && !list.iter().any(|p| p.as_str() == Some(permission))
    {
        list.push(serde_json::json!(permission));
    }
    write_trusted(home, &value)
}

/// What H7 keeps about a chat, keyed by Claude's session id in `chats.json`.
/// Fields this version does not know are kept as they are: the folder may
/// be shared with a newer H7.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatExtras {
    pub name: Option<String>,
    /// Who gave the chat its name: the plugin that called
    /// `h7.rename_chat`, or none when the name came from elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named_by: Option<String>,
    pub pinned: bool,
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

pub type AllExtras = BTreeMap<String, ChatExtras>;

fn extras_path(home: &Path) -> PathBuf {
    home.join("chats.json")
}

/// The extras of every chat. A missing file is none. A file that cannot be
/// read or parsed is an error, and a parse error first copies the file
/// aside (`chats.json.bad-<unix time>`), so nothing is ever saved over it;
/// the same bad file is copied once.
pub fn read_extras(home: &Path) -> io::Result<AllExtras> {
    read_extras_keeping(home, true)
}

/// [`read_extras`] for showing: what can be read, or none. It changes
/// nothing, so a bad file is not copied aside on every list.
pub fn load_extras(home: &Path) -> AllExtras {
    read_extras_keeping(home, false).unwrap_or_default()
}

fn read_extras_keeping(home: &Path, keep_bad: bool) -> io::Result<AllExtras> {
    let path = extras_path(home);
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(AllExtras::new()),
        Err(e) => return Err(e),
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    serde_json::from_str(text).map_err(|e| {
        let kept = if !keep_bad {
            "it is left as it is".to_string()
        } else {
            match copy_aside(home, &path, &raw) {
                Ok(backup) => format!("a copy is at {}", backup.display()),
                Err(copy) => format!("it could not be copied aside: {copy}"),
            }
        };
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} could not be read ({e}); {kept}. H7 will not change it until it is fixed or removed",
                path.display()
            ),
        )
    })
}

/// Copies the bad `path` (holding `text`) aside, unless a copy of the same
/// text is there already: then that copy.
fn copy_aside(home: &Path, path: &Path, text: &str) -> io::Result<PathBuf> {
    for entry in fs::read_dir(home)?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("chats.json.bad-")
            && fs::read(entry.path()).is_ok_and(|kept| kept == text.as_bytes())
        {
            return Ok(entry.path());
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = home.join(format!("chats.json.bad-{stamp}"));
    fs::copy(path, &backup)?;
    Ok(backup)
}

/// Held while `chats.json` is read, changed and written, so two threads
/// that change it never lose each other's change.
static EXTRAS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn extras_held() -> std::sync::MutexGuard<'static, ()> {
    EXTRAS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Changes one chat's extras: read, change, written through a temporary
/// file. Refuses, changing nothing, when the file cannot be read.
pub fn update_extras(
    home: &Path,
    id: &str,
    change: impl FnOnce(&mut ChatExtras),
) -> io::Result<()> {
    let _held = extras_held();
    let mut extras = read_extras(home)?;
    change(extras.entry(id.to_string()).or_default());
    save_extras(home, &extras)
}

/// Moves chat `from`'s extras to `to`, when Claude gives a resumed chat a
/// new id: its name (and who named it) and pin follow it. What `to`
/// already has wins.
pub fn move_extras(home: &Path, from: &str, to: &str) -> io::Result<()> {
    let _held = extras_held();
    let mut extras = read_extras(home)?;
    let Some(old) = extras.remove(from) else {
        return Ok(());
    };
    let new = extras.entry(to.to_string()).or_default();
    if new.name.is_none() {
        new.name = old.name;
        new.named_by = old.named_by;
    }
    new.pinned |= old.pinned;
    for (key, value) in old.other {
        // Each plugin's meta follows on its own: what `to` has wins.
        if key == PLUGINS
            && let Some(Value::Object(mine)) = new.other.get_mut(PLUGINS)
        {
            if let Value::Object(theirs) = value {
                for (plugin, meta) in theirs {
                    merge_meta(mine, plugin, meta);
                }
            }
            continue;
        }
        new.other.entry(key).or_insert(value);
    }
    save_extras(home, &extras)
}

/// Where plugins keep what they know of a chat: `plugins.<name>` of its
/// extras.
const PLUGINS: &str = "plugins";

/// The keys of a plugin's meta that a fork of the chat gets too.
const INHERIT: &str = "__inherit";

/// The most one plugin keeps about one chat, as JSON.
pub const PLUGIN_META_MAX: usize = 4096;

/// The deepest a meta value nests: well under what chats.json can be
/// read back with.
pub const PLUGIN_META_DEPTH: usize = 32;

fn depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

fn meta_size(meta: &Map<String, Value>) -> usize {
    serde_json::to_string(meta).map_or(usize::MAX, |text| text.len())
}

/// Adds plugin `plugin`'s `meta` to `all`, keeping what is there: a key
/// `all` has keeps its value and whether a fork gets it. A key that would
/// take the plugin's meta past [`PLUGIN_META_MAX`] is left out.
fn merge_meta(all: &mut Map<String, Value>, plugin: String, meta: Value) {
    let Value::Object(mut meta) = meta else {
        return;
    };
    let inherited: Vec<Value> = (meta.remove(INHERIT))
        .and_then(|k| k.as_array().cloned())
        .unwrap_or_default();
    match all.get(&plugin) {
        Some(Value::Object(_)) => {}
        // Not a plugin's meta: left as it is.
        Some(_) => return,
        None => {
            all.insert(plugin.clone(), Value::Object(Map::new()));
        }
    }
    let Some(Value::Object(mine)) = all.get_mut(&plugin) else {
        return;
    };
    for (key, value) in meta {
        if mine.contains_key(&key) {
            continue;
        }
        let mut next = mine.clone();
        next.insert(key.clone(), value);
        let inherits = inherited.iter().any(|k| k.as_str() == Some(key.as_str()));
        if inherits {
            let keys = next
                .entry(INHERIT.to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(keys) = keys {
                keys.push(Value::from(key.as_str()));
            }
        }
        if meta_size(&next) <= PLUGIN_META_MAX {
            *mine = next;
        }
    }
    if mine.is_empty() {
        all.remove(&plugin);
    }
}

/// What plugin `plugin` keeps about a chat (from its extras), without the
/// list of inherited keys.
pub fn plugin_meta(extras: &ChatExtras, plugin: &str) -> Map<String, Value> {
    let mut meta = (extras.other.get(PLUGINS))
        .and_then(|all| all.get(plugin))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    meta.remove(INHERIT);
    meta
}

/// Sets (or, with `None`, removes) `key` of plugin `plugin`'s meta of chat
/// `chat`; with `inherit`, a fork of the chat gets it too. Refused, changing
/// nothing, when the plugin's meta would pass [`PLUGIN_META_MAX`].
pub fn update_plugin_meta(
    home: &Path,
    chat: &str,
    plugin: &str,
    key: &str,
    value: Option<Value>,
    inherit: bool,
) -> io::Result<()> {
    if key == INHERIT || key.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{key:?} is not a meta key"),
        ));
    }
    if value.as_ref().is_some_and(|v| depth(v) > PLUGIN_META_DEPTH) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a meta value nests at most {PLUGIN_META_DEPTH} tables deep"),
        ));
    }
    let _held = extras_held();
    let mut extras = read_extras(home)?;
    let entry = extras.entry(chat.to_string()).or_default();
    let all = (entry.other.entry(PLUGINS.to_string())).or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(all) = all else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "chats.json: `plugins` of this chat is not an object; it is left as it is",
        ));
    };
    let mut meta = match all.get(plugin) {
        Some(Value::Object(meta)) => meta.clone(),
        None => Map::new(),
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "chats.json: `plugins.{plugin}` of this chat is not an object; it is left as it is"
                ),
            ));
        }
    };
    let mut keys: Vec<Value> = (meta.remove(INHERIT))
        .and_then(|k| k.as_array().cloned())
        .unwrap_or_default();
    keys.retain(|k| k.as_str() != Some(key));
    match value {
        Some(value) => {
            meta.insert(key.to_string(), value);
            if inherit {
                keys.push(Value::from(key));
            }
        }
        None => {
            meta.remove(key);
        }
    }
    if !keys.is_empty() {
        meta.insert(INHERIT.to_string(), Value::Array(keys));
    }
    let size = meta_size(&meta);
    if size > PLUGIN_META_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a plugin keeps at most {PLUGIN_META_MAX} bytes about a chat; this is {size}"),
        ));
    }
    if meta.is_empty() {
        all.remove(plugin);
    } else {
        all.insert(plugin.to_string(), Value::Object(meta));
    }
    if all.is_empty() {
        entry.other.remove(PLUGINS);
    }
    save_extras(home, &extras)
}

/// Gives chat `to` (a fork of `from`) the meta keys plugins marked to be
/// inherited; what `to` has already wins.
pub fn copy_inheritable(home: &Path, from: &str, to: &str) -> io::Result<()> {
    let _held = extras_held();
    let mut extras = read_extras(home)?;
    let Some(all) = (extras.get(from))
        .and_then(|e| e.other.get(PLUGINS))
        .and_then(Value::as_object)
    else {
        return Ok(());
    };
    let mut copied = Map::new();
    for (plugin, meta) in all {
        let Some(meta) = meta.as_object() else {
            continue;
        };
        let keys = meta
            .get(INHERIT)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut kept = Map::new();
        for key in keys.iter().filter_map(Value::as_str) {
            if let Some(value) = meta.get(key) {
                kept.insert(key.to_string(), value.clone());
            }
        }
        if !kept.is_empty() {
            kept.insert(INHERIT.to_string(), Value::Array(keys));
            copied.insert(plugin.clone(), Value::Object(kept));
        }
    }
    if copied.is_empty() {
        return Ok(());
    }
    let entry = extras.entry(to.to_string()).or_default();
    match entry.other.get_mut(PLUGINS) {
        Some(Value::Object(mine)) => {
            for (plugin, meta) in copied {
                merge_meta(mine, plugin, meta);
            }
        }
        Some(_) => {}
        None => {
            entry
                .other
                .insert(PLUGINS.to_string(), Value::Object(copied));
        }
    }
    save_extras(home, &extras)
}

pub fn save_extras(home: &Path, extras: &AllExtras) -> io::Result<()> {
    fs::create_dir_all(home)?;
    let text = serde_json::to_string_pretty(extras).map_err(io::Error::other)?;
    write_replacing(&extras_path(home), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta_of(home: &Path, chat: &str, plugin: &str) -> Map<String, Value> {
        let extras = read_extras(home).unwrap().remove(chat).unwrap_or_default();
        plugin_meta(&extras, plugin)
    }

    #[test]
    fn plugin_meta_is_kept_per_plugin_and_capped() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        update_plugin_meta(home, "c1", "a", "k", Some(json!(1)), false).unwrap();
        update_plugin_meta(home, "c1", "b", "k", Some(json!("b's")), true).unwrap();
        assert_eq!(
            meta_of(home, "c1", "a"),
            json!({"k": 1}).as_object().unwrap().clone()
        );
        assert_eq!(meta_of(home, "c1", "b")["k"], "b's");
        // Over the cap: refused, nothing changes.
        let big = Value::from("x".repeat(PLUGIN_META_MAX));
        let e = update_plugin_meta(home, "c1", "a", "big", Some(big), false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(meta_of(home, "c1", "a").len(), 1);
        assert!(update_plugin_meta(home, "c1", "a", INHERIT, Some(json!(1)), false).is_err());
        // Removing the last key removes the plugin, then `plugins`.
        update_plugin_meta(home, "c1", "a", "k", None, false).unwrap();
        update_plugin_meta(home, "c1", "b", "k", None, false).unwrap();
        let extras = read_extras(home).unwrap().remove("c1").unwrap();
        assert!(!extras.other.contains_key(PLUGINS), "{extras:?}");
    }

    #[test]
    fn an_older_h7_keeps_plugin_meta_it_does_not_know() {
        let text = r#"{"name":"x","pinned":false,"plugins":{"a":{"k":1}}}"#;
        let extras: ChatExtras = serde_json::from_str(text).unwrap();
        let back: Value = serde_json::to_value(&extras).unwrap();
        assert_eq!(back["plugins"], json!({"a": {"k": 1}}));
    }

    #[test]
    fn a_moved_chat_keeps_every_plugins_meta() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        update_plugin_meta(home, "old", "a", "k", Some(json!("old a")), true).unwrap();
        update_plugin_meta(home, "old", "b", "k", Some(json!("old b")), false).unwrap();
        update_plugin_meta(home, "new", "a", "k", Some(json!("new a")), false).unwrap();
        update_plugin_meta(home, "new", "a", "n", Some(json!(2)), true).unwrap();
        move_extras(home, "old", "new").unwrap();
        // What `new` had wins, key by key; `b` comes along whole.
        assert_eq!(meta_of(home, "new", "a")["k"], "new a");
        assert_eq!(meta_of(home, "new", "a")["n"], 2);
        assert_eq!(meta_of(home, "new", "b")["k"], "old b");
        // `k` keeps `new`'s choice: not inherited.
        let extras = read_extras(home).unwrap().remove("new").unwrap();
        assert_eq!(extras.other[PLUGINS]["a"][INHERIT], json!(["n"]));
    }

    #[test]
    fn a_merge_never_takes_a_plugins_meta_past_the_cap() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let half = Value::from("x".repeat(PLUGIN_META_MAX / 2 + 10));
        update_plugin_meta(home, "old", "a", "o", Some(half.clone()), true).unwrap();
        update_plugin_meta(home, "new", "a", "n", Some(half), false).unwrap();
        move_extras(home, "old", "new").unwrap();
        let meta = meta_of(home, "new", "a");
        assert!(meta.contains_key("n"));
        assert!(!meta.contains_key("o"));
        // It can still be written.
        update_plugin_meta(home, "new", "a", "m", Some(json!(1)), false).unwrap();
    }

    #[test]
    fn a_deep_value_is_refused_and_chats_json_stays_readable() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let mut deep = json!(1);
        for _ in 0..(PLUGIN_META_DEPTH + 1) {
            deep = json!([deep]);
        }
        assert!(update_plugin_meta(home, "c", "a", "k", Some(deep), false).is_err());
        let mut ok = json!(1);
        for _ in 0..PLUGIN_META_DEPTH {
            ok = json!([ok]);
        }
        update_plugin_meta(home, "c", "a", "k", Some(ok), false).unwrap();
        assert!(read_extras(home).is_ok());
        assert!(meta_of(home, "c", "a").contains_key("k"));
    }

    #[test]
    fn a_fork_gets_only_the_inheritable_meta() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        update_plugin_meta(home, "c1", "groups", "group", Some(json!("work")), true).unwrap();
        update_plugin_meta(home, "c1", "groups", "seen", Some(json!(3)), false).unwrap();
        update_plugin_meta(home, "c1", "other", "x", Some(json!(1)), false).unwrap();
        copy_inheritable(home, "c1", "fork").unwrap();
        assert_eq!(
            meta_of(home, "fork", "groups"),
            json!({"group": "work"}).as_object().unwrap().clone()
        );
        assert!(meta_of(home, "fork", "other").is_empty());
        // The parent is unchanged.
        assert_eq!(meta_of(home, "c1", "groups").len(), 2);
    }

    #[test]
    fn a_config_that_does_not_parse_keeps_the_last_values_that_did() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        fs::write(
            &config,
            "[discord]\nclient_id = \"123\"\nshow_title = true\n",
        )
        .unwrap();
        let id = || setting(home.path(), "discord.client_id");
        assert_eq!(id(), Some(toml::Value::String("123".into())));
        // Half an edit: the old values stand.
        fs::write(&config, "[discord\nclient_id = \"456\"\n").unwrap();
        assert_eq!(id(), Some(toml::Value::String("123".into())));
        assert_eq!(
            setting(home.path(), "discord.show_title"),
            Some(toml::Value::Boolean(true))
        );
        // Fixed: the new ones.
        fs::write(&config, "[discord]\nclient_id = \"456\"\n").unwrap();
        assert_eq!(id(), Some(toml::Value::String("456".into())));
        assert_eq!(setting(home.path(), "discord.show_title"), None);
        // Gone: nothing.
        fs::remove_file(&config).unwrap();
        assert_eq!(id(), None);
    }

    #[test]
    fn folder_allowances_are_kept_per_folder_and_old_files_still_read() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = (home.path().join("a"), home.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        // A trusted.json from before allowances.
        let old = format!(
            "{{\"version\": 1, \"folders\": [{}]}}",
            serde_json::json!(folder_key(&a))
        );
        fs::write(home.path().join("trusted.json"), old).unwrap();
        assert!(trusted(home.path(), &a));
        assert!(!folder_allowed(home.path(), &a, "dispatch", "agents"));
        folder_allow(home.path(), &a, "dispatch", "agents").unwrap();
        folder_allow(home.path(), &a, "dispatch", "agents").unwrap();
        assert!(folder_allowed(home.path(), &a, "dispatch", "agents"));
        assert!(!folder_allowed(home.path(), &a, "dispatch", "bypass"));
        assert!(!folder_allowed(home.path(), &a, "other", "agents"));
        // Another folder, even trusted, has its own.
        trust(home.path(), &b).unwrap();
        assert!(!folder_allowed(home.path(), &b, "dispatch", "agents"));
        assert!(trusted(home.path(), &a), "trust kept");
        let value = read_trusted(home.path());
        assert_eq!(
            value["allowed"][folder_key(&a)]["dispatch"],
            serde_json::json!(["agents"])
        );
        // The config's allowances are another thing.
        assert!(!allowed(home.path(), "dispatch", "agents"));
    }

    #[test]
    fn letting_a_plugin_use_the_model_is_saved_in_config_toml_keeping_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        assert!(!allowed(dir.path(), "autotitle", "model"));
        allow(dir.path(), "autotitle", "model").unwrap();
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "[plugins.allowed]\nautotitle = [\"model\"]\n"
        );
        assert!(allowed(dir.path(), "autotitle", "model"));

        let before = "# mine\nmodel = 'opus'\n\n[plugins]\ndisabled = ['saver']\n\n[plugins.allowed]\nold = [\"model\"]\n\n[working]\nevery_s = 2\n";
        fs::write(&config, before).unwrap();
        allow(dir.path(), "autotitle", "model").unwrap();
        allow(dir.path(), "autotitle", "model").unwrap();
        allow(dir.path(), "old", "run").unwrap();
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# mine\nmodel = 'opus'\n\n[plugins]\ndisabled = ['saver']\n\n[plugins.allowed]\nold = [\"model\", \"run\"]\nautotitle = [\"model\"]\n\n[working]\nevery_s = 2\n"
        );
        assert!(allowed(dir.path(), "old", "run"));
        assert!(!allowed(dir.path(), "saver", "model"));
        assert_eq!(
            setting(dir.path(), "working.every_s"),
            Some(toml::Value::Integer(2))
        );
    }

    // A name with a dot is one key: a second permission adds to the first.
    #[test]
    fn a_plugin_with_a_dot_in_its_name_keeps_its_permissions() {
        let dir = tempfile::tempdir().unwrap();
        allow(dir.path(), "my.tool", "model").unwrap();
        allow(dir.path(), "my.tool", "agents").unwrap();
        assert!(allowed(dir.path(), "my.tool", "model"));
        assert!(allowed(dir.path(), "my.tool", "agents"));
        assert_eq!(
            fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            "[plugins.allowed]\n\"my.tool\" = [\"model\", \"agents\"]\n"
        );
    }

    // Windows PowerShell 5.1 writes UTF-16: such a file, or one that is not
    // TOML, is never replaced by one that holds only the new permission.
    #[test]
    fn a_config_that_cannot_be_read_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("model = 'opus'\n".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(&config, &utf16).unwrap();
        let error = allow(dir.path(), "autotitle", "model").unwrap_err();
        assert!(error.to_string().contains("config.toml"), "{error}");
        assert_eq!(fs::read(&config).unwrap(), utf16);

        fs::write(&config, "model = \n").unwrap();
        assert!(allow(dir.path(), "autotitle", "model").is_err());
        assert_eq!(fs::read_to_string(&config).unwrap(), "model = \n");

        // A byte order mark is not an error.
        fs::write(&config, "\u{feff}model = 'opus'\n").unwrap();
        allow(dir.path(), "autotitle", "model").unwrap();
        assert!(allowed(dir.path(), "autotitle", "model"));
        assert_eq!(
            setting(dir.path(), "model"),
            Some(toml::Value::String("opus".into()))
        );
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "no temporary file is left");
    }

    #[test]
    fn a_trusted_json_that_cannot_be_read_is_never_written_over() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = (home.path().join("a"), home.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let file = home.path().join("trusted.json");
        fs::write(&file, "{\"folders\": [").unwrap();
        assert!(trust(home.path(), &a).is_err());
        assert!(folder_allow(home.path(), &a, "dispatch", "agents").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"folders\": [");

        // With a byte order mark it is read, and its folders are kept.
        let old = format!(
            "\u{feff}{{\"folders\": [{}]}}",
            serde_json::json!(folder_key(&a))
        );
        fs::write(&file, old).unwrap();
        assert!(trusted(home.path(), &a));
        trust(home.path(), &b).unwrap();
        assert!(trusted(home.path(), &a));
        assert!(trusted(home.path(), &b));
    }

    #[test]
    fn a_setting_is_found_by_its_dotted_key() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(setting(dir.path(), "thinking.summary"), None);
        fs::write(
            dir.path().join("config.toml"),
            "model = 'haiku'\n[thinking]\nsummary = 'off'\n",
        )
        .unwrap();
        let summary = setting(dir.path(), "thinking.summary");
        assert_eq!(
            summary
                .and_then(|v| v.as_str().map(str::to_owned))
                .as_deref(),
            Some("off")
        );
        assert_eq!(setting(dir.path(), "thinking.nope"), None);
    }

    #[test]
    fn a_missing_config_is_the_default_unknown_keys_are_ignored_and_a_bad_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), Config::default());
        fs::write(
            dir.path().join("config.toml"),
            "model = \"haiku\"\ntheme = \"light\"\n[plugins.other]\nrepo = \"r\"\n",
        )
        .unwrap();
        let config = Config::load(dir.path()).unwrap();
        assert_eq!(config.model.as_deref(), Some("haiku"));
        fs::write(dir.path().join("config.toml"), "model = 1\n").unwrap();
        assert!(Config::load(dir.path()).is_err());
    }

    #[test]
    fn extras_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        assert!(load_extras(&home).is_empty());
        let mut extras = AllExtras::new();
        extras.insert(
            "id1".into(),
            ChatExtras {
                name: Some("Mine".into()),
                pinned: true,
                ..ChatExtras::default()
            },
        );
        save_extras(&home, &extras).unwrap();
        assert_eq!(load_extras(&home), extras);
    }

    #[test]
    fn old_chats_json_without_named_by_reads() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(
            home.join("chats.json"),
            "{\"a\": {\"name\": \"Old\", \"pinned\": true, \"later\": 1}}",
        )
        .unwrap();
        let extras = read_extras(home).unwrap();
        assert_eq!(extras["a"].name.as_deref(), Some("Old"));
        assert_eq!(extras["a"].named_by, None);
        assert!(extras["a"].pinned);
        // Saving it back adds no `named_by` key and keeps unknown ones.
        save_extras(home, &extras).unwrap();
        let text = fs::read_to_string(home.join("chats.json")).unwrap();
        assert!(!text.contains("named_by"), "{text}");
        assert!(text.contains("later"), "{text}");
    }

    #[test]
    fn a_bad_chats_json_is_copied_aside_and_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bad = "{\"a\": {\"name\": \"Keep me\", \"pinned\": true},}";
        fs::write(home.join("chats.json"), bad).unwrap();
        let error = update_extras(home, "b", |e| e.pinned = true).unwrap_err();
        assert!(error.to_string().contains("will not change it"), "{error}");
        assert_eq!(fs::read_to_string(home.join("chats.json")).unwrap(), bad);
        let backups: Vec<_> = fs::read_dir(home)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("chats.json.bad-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), bad);
        // Showing still works, with nothing.
        assert!(load_extras(home).is_empty());
    }

    // Every list read copied a bad file aside again, a new copy each second.
    #[test]
    fn a_bad_chats_json_is_copied_aside_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(home.join("chats.json"), "{,}").unwrap();
        let backups = || {
            (fs::read_dir(home).unwrap().filter_map(|e| e.ok()))
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("chats.json.bad-")
                })
                .count()
        };
        assert!(load_extras(home).is_empty());
        assert_eq!(backups(), 0);
        update_extras(home, "a", |e| e.pinned = true).unwrap_err();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        update_extras(home, "a", |e| e.pinned = true).unwrap_err();
        assert_eq!(backups(), 1);
    }

    #[test]
    fn fields_a_newer_h7_wrote_survive_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        fs::write(
            home.join("chats.json"),
            "\u{feff}{\"a\": {\"name\": \"A\", \"colour\": \"red\", \"tags\": [1, 2]}}",
        )
        .unwrap();
        update_extras(home, "a", |e| e.pinned = true).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join("chats.json")).unwrap()).unwrap();
        assert_eq!(
            saved["a"],
            serde_json::json!({"name": "A", "pinned": true, "colour": "red", "tags": [1, 2]})
        );
    }
}
