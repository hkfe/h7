//! H7's own folder (`~/.h7` or `$H7_HOME`): settings and per-chat extras.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::rules::Rule;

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
    /// Reads `config.toml` in `home` (an edit kept in memory for lack of
    /// room, if one waits); a missing file is the default config.
    pub fn load(home: &Path) -> io::Result<Config> {
        let path = home.join("config.toml");
        match config_text(home) {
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
/// is. While the file does not parse (an edit half done) or cannot be read
/// (not UTF-8, say), the values of the last time it did: a typo must not
/// switch settings back to their defaults.
pub fn setting(home: &Path, key: &str) -> Option<toml::Value> {
    lookup(&config_table(home, true)?, key)
}

/// Like [`setting`], for keys that grant something (`plugins.allowed`,
/// `[approvals] allow`, `[hooks] enabled`): while the file cannot be read,
/// nothing, so a grant removed in a save H7 cannot read is not kept.
fn grant_setting(home: &Path, key: &str) -> Option<toml::Value> {
    lookup(&config_table(home, false)?, key)
}

fn lookup(table: &toml::Table, key: &str) -> Option<toml::Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value.clone())
}

/// `config.toml` as a table: the last one that parsed while it does not,
/// or, if `keep_unreadable`, cannot be read. `None` once it is gone.
fn config_table(home: &Path, keep_unreadable: bool) -> Option<toml::Table> {
    static LAST: Mutex<BTreeMap<PathBuf, toml::Table>> = Mutex::new(BTreeMap::new());
    let read = config_text(home);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let text = match read {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Forgotten, so a file made again that does not parse brings
            // nothing back.
            last.remove(home);
            return None;
        }
        Err(_) if keep_unreadable => return last.get(home).cloned(),
        Err(_) => return None,
    };
    match toml::from_str::<toml::Table>(&text) {
        Ok(table) => {
            last.insert(home.to_path_buf(), table.clone());
            Some(table)
        }
        Err(_) => last.get(home).cloned(),
    }
}

/// `config.toml`'s text: an edit kept in memory for lack of room, if one
/// waits (see [`crate::config::keep_unwritten`]).
fn config_text(home: &Path) -> io::Result<String> {
    match crate::config::unwritten_text(home) {
        Some(text) => Ok(text),
        None => fs::read_to_string(home.join("config.toml")),
    }
}

/// Whether config.toml's `[hooks] enabled` is true: new `claude`
/// processes register Claude's hooks and tell plugins about each call.
/// Off by default: the CLI's hook protocol is not a public contract.
/// Off too while the file cannot be read, like a grant.
pub fn hooks_enabled(home: &Path) -> bool {
    grant_setting(home, "hooks.enabled").and_then(|v| v.as_bool()) == Some(true)
}

/// Whether config.toml's `[plugins.allowed]` lets `plugin` have `permission`.
pub fn allowed(home: &Path, plugin: &str, permission: &str) -> bool {
    grant_setting(home, "plugins.allowed")
        .and_then(|t| t.get(plugin).and_then(|v| v.as_array().cloned()))
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(permission)))
}

/// Records in config.toml that the user let `plugin` have `permission`:
/// `name = ["model"]` under `[plugins.allowed]`. The rest of the file,
/// comments included, stays as it is. A file that cannot be read (not
/// UTF-8, say UTF-16 from Windows PowerShell) or is not valid TOML is an
/// error, and stays as it is.
pub fn allow(home: &Path, plugin: &str, permission: &str) -> io::Result<()> {
    crate::config::edit(home, None, |doc| {
        let table = crate::config::table_at(doc, &["plugins", "allowed"])?;
        let item = table
            .entry(plugin)
            .or_insert(toml_edit::Item::Value(toml_edit::Array::new().into()));
        let Some(list) = item.as_array_mut() else {
            return Err(crate::config::ConfigError::NotATable(format!(
                "plugins.allowed.{plugin}"
            )));
        };
        if !list.iter().any(|v| v.as_str() == Some(permission)) {
            list.push(permission);
        }
        Ok(())
    })
    .map(|_| ())
    .map_err(io::Error::from)
}

/// `error` about `path`, saying that nothing was changed.
fn unchanged(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{}: {error}; it was not changed", path.display()),
    )
}

/// Writes `path` whole (see [`crate::atomic`]): a full disk keeps the
/// old file. A file the user opened to others stays open to them.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::atomic::write_keeping_mode(path, bytes, || crate::testkit::fault("home.write"))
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

/// The folders the user trusted, in `trusted.json`.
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

/// Whether the user trusted `dir`, so its own Claude settings load.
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

/// Whether a `claude` started in folder `dir` with no `--permission-mode`
/// may start in `bypassPermissions`: its settings' `defaultMode` is that,
/// in the user's (`claude_dir`), the folder's own or the machine's managed
/// ones. Which of them wins is not worked out: any one that names it
/// counts, the folder's before it is trusted too.
pub fn may_start_in_bypass(claude_dir: &Path, dir: &Path) -> bool {
    let own = dir.join(".claude");
    let managed = Path::new(if cfg!(windows) {
        r"C:\Program Files\ClaudeCode"
    } else if cfg!(target_os = "macos") {
        "/Library/Application Support/ClaudeCode"
    } else {
        "/etc/claude-code"
    });
    let parts = fs::read_dir(managed.join("managed-settings.d"));
    let parts = parts.into_iter().flatten().flatten().map(|e| e.path());
    [
        claude_dir.join("settings.json"),
        own.join("settings.json"),
        own.join("settings.local.json"),
        managed.join("managed-settings.json"),
    ]
    .into_iter()
    .chain(parts)
    .any(|file| fs::read(file).is_ok_and(|text| names_bypass(&text)))
}

/// Whether Claude settings `text` have `bypassPermissions` as the mode to
/// start in. In a file that is no JSON to H7 the word alone counts: Claude
/// may read it all the same.
fn names_bypass(text: &[u8]) -> bool {
    const BYPASS: &str = "bypassPermissions";
    let text = String::from_utf8_lossy(text);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(settings) => settings["permissions"]["defaultMode"] == BYPASS,
        Err(_) => text.contains(BYPASS),
    }
}

/// `trusted.json` as a JSON object; an empty one when there is none or it
/// cannot be read.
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

/// Records that the user trusts `dir`'s own Claude settings, in
/// `trusted.json` (`{"version": 1, "folders": [...]}`); other keys are
/// kept.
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

/// Drops what `trusted.json` kept for folder *code*: 0.4's `allowed`, the
/// permissions given to a folder's `.h7/scripts` plugins, which 0.5.0 no
/// longer loads (spec 20.1). The folders trusted for their own Claude
/// settings stay, and so does any other key. True when something was
/// dropped. A file that cannot be read is an error and is left as it is.
pub fn drop_folder_code_trust(home: &Path) -> io::Result<bool> {
    if !home.join("trusted.json").exists() {
        return Ok(false);
    }
    let mut value = trusted_to_change(home)?;
    let dropped = (value.as_object_mut()).is_some_and(|map| map.remove("allowed").is_some());
    if dropped {
        write_trusted(home, &value)?;
    }
    Ok(dropped)
}

/// Whether the user let plugin `plugin`, loaded from dev folder `dir`
/// (`h7 plugin dev`), have `permission`: `"dev_allowed": {"<dir>":
/// {"<plugin>": [...]}}` in `trusted.json`. Kept by folder, never by name
/// alone, so a dev folder never gets what an installed plugin of its name
/// was given.
pub fn dev_allowed(home: &Path, dir: &Path, plugin: &str, permission: &str) -> bool {
    let value = read_trusted(home);
    (value["dev_allowed"][folder_key(dir)][plugin].as_array())
        .is_some_and(|list| list.iter().any(|p| p.as_str() == Some(permission)))
}

/// Records that plugin `plugin` from dev folder `dir` may have
/// `permission`, in `trusted.json`; other keys are kept.
pub fn dev_allow(home: &Path, dir: &Path, plugin: &str, permission: &str) -> io::Result<()> {
    allow_in(home, "dev_allowed", dir, plugin, permission)
}

/// Adds `permission` to `<section>.<dir>.<plugin>` in `trusted.json`.
fn allow_in(
    home: &Path,
    section: &str,
    dir: &Path,
    plugin: &str,
    permission: &str,
) -> io::Result<()> {
    let mut value = trusted_to_change(home)?;
    let key = folder_key(dir);
    if !value[section].is_object() {
        value[section] = serde_json::json!({});
    }
    if !value[section][&key].is_object() {
        value[section][&key] = serde_json::json!({});
    }
    let list = &mut value[section][&key][plugin];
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

/// "Don't ask again" rules kept beyond one thread: `rules.json`, per
/// folder (by [`folder_key`]) and everywhere. Session rules stay in
/// `threads.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RulesFile {
    pub format: u32,
    #[serde(default)]
    pub folders: BTreeMap<String, Vec<Rule>>,
    #[serde(default)]
    pub global: Vec<Rule>,
}

fn rules_path(home: &Path) -> PathBuf {
    home.join("rules.json")
}

/// Held while `rules.json` is read, changed and written.
static RULES: Mutex<()> = Mutex::new(());

/// The kept rules. A missing file is none. One that does not parse is
/// copied aside once (`rules.json.bad-<unix time>`) and is an error: its
/// rules allow nothing, and nothing is written over it. A rule an older
/// build kept and this one retired ([`Rule::retired`]) is left out.
pub fn read_rules(home: &Path) -> io::Result<RulesFile> {
    let path = rules_path(home);
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(RulesFile::default()),
        Err(e) => return Err(e),
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let parsed = serde_json::from_str::<RulesFile>(text).map_err(|e| e.to_string());
    let parsed = parsed.map(|mut file| {
        for rules in file.folders.values_mut().chain([&mut file.global]) {
            rules.retain(|rule| !rule.retired());
        }
        file
    });
    parsed.and_then(|file| rules_problem(&file).map_or(Ok(file), Err)).map_err(|e| {
        let kept = match copy_aside_as(home, &path, &raw, "rules.json.bad-") {
            Ok(backup) => format!("a copy is at {}", backup.display()),
            Err(copy) => format!("it could not be copied aside: {copy}"),
        };
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} could not be read ({e}); {kept}. Its rules allow nothing, and H7 will not change it until it is fixed or removed",
                path.display()
            ),
        )
    })
}

/// Why a parsed `rules.json` cannot be used: a newer format, a rule "don't
/// ask again" could not have made, or a file rule everywhere that is not
/// about one absolute folder.
fn rules_problem(file: &RulesFile) -> Option<String> {
    if file.format > 1 {
        return Some(format!("format {} is newer than this H7's", file.format));
    }
    let folders = file.folders.values().flatten();
    if let Some(rule) = folders.chain(&file.global).find(|r| !r.is_valid()) {
        return Some(format!("{rule:?} is not a rule H7 keeps"));
    }
    (file.global.iter().find(|r| !everywhere_ok(r)))
        .map(|rule| format!("{} cannot apply everywhere", rule.label()))
}

/// A file rule everywhere must name one absolute folder (`C:\src`, not
/// `src` or `\src`), and a Codex patch's rule is never kept everywhere.
pub(crate) fn everywhere_ok(rule: &Rule) -> bool {
    match rule {
        Rule::Files { tool, .. } if tool == crate::rules::PATCH => false,
        Rule::Files { dir, .. } => dir.is_absolute(),
        _ => true,
    }
}

/// The kept rules that apply in folder `cwd`: its own, then those for
/// everywhere. None while the file cannot be read.
pub fn scoped_rules(home: &Path, cwd: &Path) -> (Vec<Rule>, Vec<Rule>) {
    let Ok(mut file) = read_rules(home) else {
        return (Vec::new(), Vec::new());
    };
    let folder = file.folders.remove(&folder_key(cwd)).unwrap_or_default();
    (folder, file.global)
}

/// Where a kept rule applies.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleHome<'a> {
    /// Threads in this folder.
    Folder(&'a Path),
    /// Every thread.
    Everywhere,
}

/// Keeps `rule` in `rules.json`. Refused, changing nothing, when the file
/// cannot be read, and for a file rule of a relative folder everywhere
/// (`Edit in src` would be every project's `src`).
pub fn add_rule(home: &Path, at: RuleHome, rule: &Rule) -> io::Result<()> {
    if !rule.is_valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{rule:?} is not a rule H7 keeps"),
        ));
    }
    if at == RuleHome::Everywhere && !everywhere_ok(rule) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is about a folder of each project; keep it for this folder",
                rule.label()
            ),
        ));
    }
    let _held = RULES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut file = read_rules(home)?;
    file.format = 1;
    let rules = match at {
        RuleHome::Folder(dir) => file.folders.entry(folder_key(dir)).or_default(),
        RuleHome::Everywhere => &mut file.global,
    };
    if !rules.contains(rule) {
        rules.push(rule.clone());
    }
    fs::create_dir_all(home)?;
    let text = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
    write_replacing(&rules_path(home), text.as_bytes())
}

/// `[approvals] allow` in the home's config.toml: the rules it names, and
/// why each entry that names none was refused ([`Rule::parse_spec`]).
///
/// An entry is a rule (`"Bash(cargo test)"`), or a table naming one and
/// who made it: `{ rule = "mcp__h7__git_status", by = "install:git" }`,
/// written when the user accepted a plugin's read-only tools at install
/// ([`crate::config::allow_install_rules`]). Such a rule is the user's all
/// the same, but it counts only while the plugin is installed and still
/// declares the tool `read_only` ([`install_rule_holds`]): a plugin
/// removed from a shell, or updated so the tool now writes, gets none.
pub fn config_allow(home: &Path) -> (Vec<Rule>, Vec<String>) {
    let (mut rules, mut errors) = (Vec::new(), Vec::new());
    let mut read_only = BTreeMap::new();
    for entry in config_entries(home, &mut errors) {
        match entry {
            Ok((rule, None)) => rules.push(rule),
            Ok((rule, Some(plugin))) => {
                if install_rule_holds(home, &plugin, &rule, &mut read_only) == Some(true) {
                    rules.push(rule);
                }
            }
            Err(why) => errors.push(why),
        }
    }
    (rules, errors)
}

/// The tools whose rules in `[approvals] allow` were written for
/// `plugin`'s install (`by = "install:<plugin>"`), in file order.
pub fn install_rules(home: &Path, plugin: &str) -> Vec<String> {
    (config_entries(home, &mut Vec::new()).into_iter())
        .filter_map(|entry| match entry {
            Ok((rule, Some(by))) if by == plugin => Some(rule.tool().to_string()),
            _ => None,
        })
        .collect()
}

/// The install rules that no longer hold ([`install_rule_holds`]), as
/// (plugin, rule), for [`crate::config::prune_install_rules`]. A rule
/// whose plugin folder is there but whose manifest cannot be read or
/// parsed is not stale: a typo in plugin.toml must not lose it for good.
pub(crate) fn stale_install_rules(home: &Path) -> Vec<(String, String)> {
    let mut read_only = BTreeMap::new();
    (config_entries(home, &mut Vec::new()).into_iter())
        .filter_map(|entry| match entry {
            Ok((rule, Some(plugin)))
                if install_rule_holds(home, &plugin, &rule, &mut read_only) == Some(false) =>
            {
                Some((plugin, rule.tool().to_string()))
            }
            _ => None,
        })
        .collect()
}

/// True while an install rule still means what the user agreed to: its
/// plugin is installed (`scripts/<plugin>/plugin.toml`) and declares the
/// tool `read_only = true`. None while that cannot be told: the plugin
/// folder is there but its manifest cannot be read or parsed (such a rule
/// allows nothing, yet is kept). `read_only` keeps each plugin's
/// read-only tools once read.
fn install_rule_holds(
    home: &Path,
    plugin: &str,
    rule: &Rule,
    read_only: &mut BTreeMap<String, Option<Vec<String>>>,
) -> Option<bool> {
    let tools = (read_only.entry(plugin.to_string()))
        .or_insert_with(|| read_only_tools(home, plugin))
        .as_ref()?;
    let tool = (rule.tool().strip_prefix(crate::rules::H7_TOOLS))
        .and_then(|name| name.strip_prefix(plugin))
        .and_then(|rest| rest.strip_prefix('_'));
    Some(tool.is_some_and(|tool| tools.iter().any(|t| t == tool)))
}

/// The tools `plugin`'s installed manifest declares `read_only = true`
/// (`[tools.<name>]`); none if it is not installed (no `scripts/<plugin>`
/// folder); None if the folder is there but its manifest cannot be read
/// or parsed, or the folder cannot be checked (a dangling link, denied).
fn read_only_tools(home: &Path, plugin: &str) -> Option<Vec<String>> {
    let dir = home.join("scripts").join(plugin);
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
        Ok(_) => {}
    }
    let text = fs::read_to_string(dir.join("plugin.toml")).ok()?;
    let manifest = toml::from_str::<toml::Table>(&text).ok()?;
    let Some(tools) = manifest.get("tools").and_then(toml::Value::as_table) else {
        return Some(Vec::new());
    };
    let read_only = (tools.iter())
        .filter(|(_, t)| t.get("read_only").and_then(toml::Value::as_bool) == Some(true))
        .map(|(name, _)| name.clone())
        .collect();
    Some(read_only)
}

/// The `by` of a rule written for `plugin`'s install.
pub(crate) fn install_by(plugin: &str) -> String {
    format!("install:{plugin}")
}

/// `[approvals] allow`'s entries: each rule and the plugin whose install
/// wrote it, or why it names none. A value that is not a list is one
/// error in `errors`.
fn config_entries(
    home: &Path,
    errors: &mut Vec<String>,
) -> Vec<Result<(Rule, Option<String>), String>> {
    let Some(value) = grant_setting(home, "approvals.allow") else {
        return Vec::new();
    };
    let Some(list) = value.as_array() else {
        errors.push("[approvals] allow is a list of rules".into());
        return Vec::new();
    };
    list.iter().map(allow_entry).collect()
}

/// One entry of `[approvals] allow`: a rule, or `{ rule, by }` where `by`
/// is `install:<plugin>` and the rule is one of that plugin's tools; with
/// the plugin, if tagged.
pub(crate) fn allow_entry(entry: &toml::Value) -> Result<(Rule, Option<String>), String> {
    if let Some(spec) = entry.as_str() {
        return Rule::parse_spec(spec).map(|rule| (rule, None));
    }
    let Some(table) = entry.as_table() else {
        return Err(format!("{entry} is not a rule"));
    };
    if let Some(key) = table.keys().find(|k| *k != "rule" && *k != "by") {
        return Err(format!(
            "{entry}: unknown key {key:?} (an entry has rule and by)"
        ));
    }
    let Some(spec) = table.get("rule").and_then(toml::Value::as_str) else {
        return Err(format!("{entry}: rule is missing or not text"));
    };
    let rule = Rule::parse_spec(spec)?;
    let Some(by) = table.get("by") else {
        return Ok((rule, None));
    };
    let plugin = (by.as_str())
        .and_then(|by| by.strip_prefix("install:"))
        .filter(|p| valid_plugin(p));
    let Some(plugin) = plugin else {
        return Err(format!("{entry}: by is install:<plugin>"));
    };
    let own = (rule.tool().strip_prefix(crate::rules::H7_TOOLS))
        .and_then(|name| name.strip_prefix(plugin))
        .and_then(|rest| rest.strip_prefix('_'))
        .is_some_and(|tool| !tool.is_empty());
    if !matches!(rule, Rule::Tool(_)) || !own {
        return Err(format!("{entry}: not one of {plugin}'s tools"));
    }
    Ok((rule, Some(plugin.to_string())))
}

/// A plugin name as manifests and h7pkg take it: `^[a-z][a-z0-9-]{0,39}$`.
/// It has no `_`, so `mcp__h7__<plugin>_<tool>` names one plugin.
pub(crate) fn valid_plugin(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=40).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && (b.iter()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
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

/// The bundled plugin that names chats by itself: its names are no user's.
const AUTOTITLE: &str = "autotitle";

impl ChatExtras {
    /// Whether its name is one autotitle gave, not the user.
    pub fn named_automatically(&self) -> bool {
        self.named_by.as_deref() == Some(AUTOTITLE)
    }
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
    if let Some((waiting, checked)) = kept_extras(&path) {
        // The file cannot be read: whether it changed is not known, so a
        // change is refused, as it would be with nothing kept.
        if keep_bad && !checked {
            return Err(io::Error::other(format!(
                "{} cannot be read now, so it is not changed",
                path.display()
            )));
        }
        return Ok(waiting);
    }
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
    copy_aside_as(home, path, text, "chats.json.bad-")
}

/// [`copy_aside`], the copy named `<prefix><unix time>`.
fn copy_aside_as(home: &Path, path: &Path, text: &str, prefix: &str) -> io::Result<PathBuf> {
    for entry in fs::read_dir(home)?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(prefix)
            && fs::read(entry.path()).is_ok_and(|kept| kept == text.as_bytes())
        {
            return Ok(entry.path());
        }
    }
    let stamp = crate::testkit::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = home.join(format!("{prefix}{stamp}"));
    fs::copy(path, &backup)?;
    Ok(backup)
}

/// Held while a home's `chats.json` is read, changed and written, so two
/// threads that change it never lose each other's change. One lock for
/// each file, by its path as [`unwritten`] keeps it: a write in one home
/// never waits for another home's. Each is made once and lives as long as
/// the process (a server has one home; tests a few hundred).
fn extras_lock(home: &Path) -> &'static Mutex<()> {
    static EXTRAS: Mutex<BTreeMap<PathBuf, &'static Mutex<()>>> = Mutex::new(BTreeMap::new());
    let mut locks = EXTRAS.lock().unwrap_or_else(PoisonError::into_inner);
    let made = || &*Box::leak(Box::new(Mutex::new(())));
    locks.entry(extras_path(home)).or_insert_with(made)
}

fn extras_held(home: &Path) -> std::sync::MutexGuard<'static, ()> {
    extras_lock(home)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `lock` ([`extras_lock`]), waiting at most `wait`: `None` if another
/// still holds it then.
fn held_within(lock: &Mutex<()>, wait: Duration) -> Option<std::sync::MutexGuard<'_, ()>> {
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(held) => return Some(held),
            Err(std::sync::TryLockError::Poisoned(p)) => return Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::sync::TryLockError::WouldBlock) => return None,
        }
    }
}

/// How long writing chats.json kept in memory waits for another writer
/// of the same file. Each write is synced: on a slow disk one can take
/// more than a tenth of a second.
const EXTRAS_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(1000)
} else {
    Duration::from_secs(2)
};

/// Changes one chat's extras: read, change, written through a temporary
/// file. Refuses, changing nothing, when the file cannot be read.
pub fn update_extras(
    home: &Path,
    id: &str,
    change: impl FnOnce(&mut ChatExtras),
) -> io::Result<()> {
    let _held = extras_held(home);
    let mut extras = read_extras(home)?;
    change(extras.entry(id.to_string()).or_default());
    save_extras(home, &extras)
}

/// Removes the names autotitle gave the chats `ids`, all in one write; none
/// if none has one now.
pub fn drop_automatic_names(home: &Path, ids: &[String]) -> io::Result<()> {
    let _held = extras_held(home);
    let mut extras = read_extras(home)?;
    let mut any = false;
    for id in ids {
        if let Some(extra) = extras.get_mut(id).filter(|e| e.named_automatically()) {
            extra.name = None;
            extra.named_by = None;
            any = true;
        }
    }
    if any {
        save_extras(home, &extras)
    } else {
        Ok(())
    }
}

/// Moves chat `from`'s extras to `to`, when Claude gives a resumed chat a
/// new id: its name (and who named it) and pin follow it. What `to`
/// already has wins.
pub fn move_extras(home: &Path, from: &str, to: &str) -> io::Result<()> {
    let _held = extras_held(home);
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
    let _held = extras_held(home);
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
    let _held = extras_held(home);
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

/// Writes `extras` as chats.json. While [`keep_unwritten_extras`] is on,
/// a write that fails for lack of room keeps them in memory instead:
/// read from there, and written by [`write_unwritten_extras`].
pub fn save_extras(home: &Path, extras: &AllExtras) -> io::Result<()> {
    let path = extras_path(home);
    let text = serde_json::to_string_pretty(extras).map_err(io::Error::other)?;
    let written = fs::create_dir_all(home).and_then(|()| write_extras(&path, text.as_bytes()));
    settle(
        path,
        extras,
        written,
        KEEP_UNWRITTEN.load(Ordering::Relaxed),
    )
}

/// What a write of `extras` to `path` comes to: one that failed for lack
/// of room is kept in memory if `keep`.
fn settle(
    path: PathBuf,
    extras: &AllExtras,
    written: io::Result<()>,
    keep: bool,
) -> io::Result<()> {
    match written {
        Ok(()) => {
            unwritten().remove(&path);
            Ok(())
        }
        Err(e) if keep && crate::atomic::is_disk_full(&e) => {
            // What is on disk: the file read, unless a change still waits.
            // Read without UNWRITTEN held: a slow disk must not hold up
            // the server's stop (see [`write_unwritten_held`]).
            let before = unwritten().get(&path).map(|w| w.on.clone());
            let on = before.unwrap_or_else(|| on_disk_steady(&path));
            let mut waiting = unwritten();
            let on = waiting.get(&path).map_or(on, |w| w.on.clone());
            let extras = extras.clone();
            let generation = NEXT_KEPT.fetch_add(1, Ordering::Relaxed);
            waiting.insert(
                path,
                Unwritten {
                    on,
                    extras,
                    generation,
                },
            );
            drop(waiting);
            // Tried again soon, even if the disk was full already.
            crate::atomic::nudge();
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// From now on, a change to chats.json that finds the disk full is kept
/// in memory and written later (see [`write_unwritten_extras`]): for the
/// server, which lives on. A command that exits says the error instead.
pub fn keep_unwritten_extras() {
    KEEP_UNWRITTEN.store(true, Ordering::Relaxed);
}

/// Writes the chats.json kept in memory for lack of room, if there is
/// one. An error while it still cannot be written: it stays in memory.
pub fn write_unwritten_extras(home: &Path) -> io::Result<()> {
    write_unwritten_held(home, extras_lock(home))
}

/// [`write_unwritten_extras`] at the server's stop. A write of chats.json
/// still at work (a chat moved on another thread) may yet keep a change
/// for lack of room, so it is waited for (a bounded time) first: an
/// error if it is still at work then.
pub fn write_unwritten_extras_last(home: &Path) -> io::Result<()> {
    write_settled(home, extras_lock(home))
}

/// [`write_unwritten_extras_last`], with `lock` held as [`extras_lock`].
fn write_settled(home: &Path, lock: &Mutex<()>) -> io::Result<()> {
    let settled = held_within(lock, EXTRAS_WAIT).is_some();
    if !settled {
        return Err(busy());
    }
    write_unwritten_held(home, lock)
}

/// Another write of chats.json held the lock too long.
fn busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "another write of chats.json is still at work",
    )
}

/// [`write_unwritten_extras`], with `lock` held as [`extras_lock`]. A try
/// that leaves the change waiting says so, so the disk is not reported
/// to have room meanwhile.
fn write_unwritten_held(home: &Path, lock: &Mutex<()>) -> io::Result<()> {
    let path = extras_path(home);
    // Most of the time nothing waits: the lock is not even taken.
    if !unwritten().contains_key(&path) {
        return Ok(());
    }
    let written = write_kept(&path, lock);
    if written.is_err() && unwritten().contains_key(&path) {
        crate::atomic::still_waiting(&path);
    }
    written
}

fn write_kept(path: &Path, lock: &Mutex<()>) -> io::Result<()> {
    write_kept_reading(path, lock, on_disk)
}

/// [`write_kept`], reading the file on disk with `read`.
fn write_kept_reading(
    path: &Path,
    lock: &Mutex<()>,
    read: fn(&Path) -> io::Result<Option<Vec<u8>>>,
) -> io::Result<()> {
    // Bounded: a plugin stuck inside a write of chats.json holds it, and
    // the server's stop must not wait for it for ever.
    let Some(_held) = held_within(lock, EXTRAS_WAIT) else {
        return Err(busy());
    };
    // Changed on disk meanwhile (by hand): that change wins.
    let Some((kept, checked)) = kept(path, read) else {
        return Ok(());
    };
    // The file cannot be read now: whether it changed is not known, so
    // it is not written over. The change waits for the next try.
    if !checked {
        return Err(io::Error::other(
            "chats.json cannot be read, so the change kept for it waits",
        ));
    }
    let text = serde_json::to_string_pretty(&kept.extras).map_err(io::Error::other)?;
    write_extras(path, text.as_bytes())?;
    remove_if_same(path, kept.generation);
    Ok(())
}

/// Forgets the change to `path` kept in memory, if it is still the one
/// numbered `generation`: a newer one waits on.
fn remove_if_same(path: &Path, generation: u64) {
    let mut waiting = unwritten();
    if waiting
        .get(path)
        .is_some_and(|w| w.generation == generation)
    {
        waiting.remove(path);
    }
}

/// [`write_replacing`] for chats.json: a fault at `chats.write` fails it.
fn write_extras(path: &Path, bytes: &[u8]) -> io::Result<()> {
    crate::atomic::write_keeping_mode(path, bytes, || {
        crate::testkit::fault("home.write")?;
        crate::testkit::fault("chats.write")
    })
}

static KEEP_UNWRITTEN: AtomicBool = AtomicBool::new(false);

/// A chats.json changed while the disk was full: what it holds now, the
/// file on disk it replaces, and which change it is.
#[derive(Clone)]
struct Unwritten {
    /// The bytes on disk it replaces (`Some(None)`: no file), or `None`
    /// when they could not be read: then whatever is read later may be
    /// a change made meanwhile, so it holds (see [`judge`]).
    on: Option<Option<Vec<u8>>>,
    extras: AllExtras,
    /// Numbers each change kept, so a reader that saw an older one never
    /// forgets a newer one.
    generation: u64,
}

static NEXT_KEPT: AtomicU64 = AtomicU64::new(0);

/// chats.json files changed while the disk was full, by path.
static UNWRITTEN: Mutex<BTreeMap<PathBuf, Unwritten>> = Mutex::new(BTreeMap::new());

fn unwritten() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Unwritten>> {
    UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bytes of `path` on disk: none when there is no file, an error
/// when it cannot be read.
fn on_disk(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// [`on_disk`], tried again a few times when the file cannot be read
/// (shared for a moment on Windows): `None` if it still cannot.
fn on_disk_steady(path: &Path) -> Option<Option<Vec<u8>>> {
    for _ in 0..3 {
        if let Ok(bytes) = on_disk(path) {
            return Some(bytes);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// What chats.json at `path` holds in memory, and whether that was
/// checked against the disk (see [`kept`]).
fn kept_extras(path: &Path) -> Option<(AllExtras, bool)> {
    kept(path, on_disk).map(|(kept, checked)| (kept.extras, checked))
}

/// The change to chats.json at `path` kept in memory, if one waits for
/// room and the file on disk (read with `read`) is still the one it
/// replaces, and whether that was checked: not while the file cannot be
/// read. One the file changed under (by hand) is dropped: that change
/// wins, and the server tells the windows (see [`take_dropped_extras`]).
/// Called without [`extras_lock`] held too (a list), so a retry or a newer
/// change may come while the disk is read.
fn kept(path: &Path, read: fn(&Path) -> io::Result<Option<Vec<u8>>>) -> Option<(Unwritten, bool)> {
    for _ in 0..3 {
        let waiting = unwritten().get(path)?.clone();
        match judge(path, &waiting, read(path)) {
            Judged::Kept(kept) => return Some((kept, true)),
            Judged::Unknown(kept) => return Some((kept, false)),
            Judged::Gone => return None,
            Judged::Newer => continue,
        }
    }
    // Changed again and again while read: the newest is what holds, not
    // checked against the disk.
    unwritten().get(path).cloned().map(|kept| (kept, false))
}

/// What [`kept`] makes of `waiting`, with `path` read as `read`.
enum Judged {
    /// It waits, and the file on disk is still the one it replaces.
    Kept(Unwritten),
    /// It waits, but the file cannot be read: whether it changed is not
    /// known. Shown, but not written over the file.
    Unknown(Unwritten),
    /// Written or dropped: the file on disk holds.
    Gone,
    /// A newer change came while the disk was read: judge that one.
    Newer,
}

fn judge(path: &Path, waiting: &Unwritten, read: io::Result<Option<Vec<u8>>>) -> Judged {
    let mut all = unwritten();
    let entry = match all.get(path) {
        None => return Judged::Gone,
        Some(entry) if entry.generation != waiting.generation => return Judged::Newer,
        Some(entry) => entry,
    };
    let Ok(now) = read else {
        return Judged::Unknown(entry.clone());
    };
    // What it replaces is known and still there. When it could not be
    // read as the change was kept, what is read now may be a change made
    // meanwhile: it is not taken for it, and holds.
    if entry.on.as_ref() == Some(&now) {
        return Judged::Kept(entry.clone());
    }
    // The file changed. To this very change (the retry wrote it): it no
    // longer waits, and nothing was lost.
    let own = serde_json::to_string_pretty(&waiting.extras).ok();
    let written = own.is_some_and(|text| now.as_deref() == Some(text.as_bytes()));
    all.remove(path);
    drop(all);
    if !written {
        DROPPED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), waiting.extras.clone());
    }
    // No longer waits for room.
    crate::atomic::note(path, &Ok(()));
    crate::atomic::nudge();
    Judged::Gone
}

/// The change to `home`'s chats.json kept in memory (what was shown), if
/// it was dropped since the last call, the file having changed on disk
/// meanwhile.
pub fn take_dropped_extras(home: &Path) -> Option<AllExtras> {
    DROPPED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&extras_path(home))
}

static DROPPED: Mutex<BTreeMap<PathBuf, AllExtras>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta_of(home: &Path, chat: &str, plugin: &str) -> Map<String, Value> {
        let extras = read_extras(home).unwrap().remove(chat).unwrap_or_default();
        plugin_meta(&extras, plugin)
    }

    // The lock on chats.json is one for each home: tests (or anything
    // else) writing chats.json in other homes never hold up this one's
    // writers, while two writers of one home still take turns.
    #[test]
    fn a_write_of_chats_json_waits_only_for_its_own_home() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, b) = (a.path(), b.path());
        assert!(std::ptr::eq(extras_lock(a), extras_lock(a)));
        assert!(!std::ptr::eq(extras_lock(a), extras_lock(b)));
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        let mut extras = AllExtras::new();
        extras.entry("c1".into()).or_default().name = Some("kept".into());
        settle(extras_path(a), &extras, full(), true).unwrap();
        settle(extras_path(b), &extras, full(), true).unwrap();
        // Another thread is in the middle of a write of a's chats.json.
        let held = extras_held(a);
        // b's kept change is written at once, and b's writers go ahead.
        write_unwritten_extras(b).unwrap();
        assert!(fs::read_to_string(extras_path(b)).unwrap().contains("kept"));
        let (done, finished) = std::sync::mpsc::channel();
        let b_home = b.to_path_buf();
        std::thread::spawn(move || {
            let renamed = update_extras(&b_home, "c1", |e| e.name = Some("renamed".into()));
            done.send(renamed.is_ok()).unwrap();
        });
        let renamed = finished.recv_timeout(Duration::from_secs(30));
        assert_eq!(renamed, Ok(true), "a write in b waited for a's lock");
        // a's own writer still waits its turn, and says so.
        let error = write_unwritten_extras(a).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(held);
        write_unwritten_extras(a).unwrap();
        assert!(fs::read_to_string(extras_path(a)).unwrap().contains("kept"));
    }

    #[test]
    fn chats_kept_for_lack_of_room_are_read_from_memory_and_written_later() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        fs::write(&path, r#"{"c1": {"name": "old"}}"#).unwrap();
        let mut extras = read_extras(home).unwrap();
        extras.get_mut("c1").unwrap().name = Some("new".into());
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        // A command that exits is told.
        assert!(settle(path.clone(), &extras, full(), false).is_err());
        assert_eq!(
            read_extras(home).unwrap()["c1"].name.as_deref(),
            Some("old")
        );
        // The server keeps the change: read from memory, the old file kept.
        settle(path.clone(), &extras, full(), true).unwrap();
        assert_eq!(
            read_extras(home).unwrap()["c1"].name.as_deref(),
            Some("new")
        );
        assert_eq!(load_extras(home)["c1"].name.as_deref(), Some("new"));
        assert!(fs::read_to_string(&path).unwrap().contains("old"));
        write_unwritten_extras(home).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("new"));
        assert!(!unwritten().contains_key(&path));
        // Nothing waits: nothing is written.
        fs::remove_file(&path).unwrap();
        write_unwritten_extras(home).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn chats_kept_for_lack_of_room_give_way_to_a_change_made_on_disk() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        fs::write(&path, r#"{"c1": {"name": "old"}}"#).unwrap();
        let mut extras = read_extras(home).unwrap();
        extras.get_mut("c1").unwrap().name = Some("kept".into());
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        settle(path.clone(), &extras, full(), true).unwrap();
        // A second change while full still replaces the same file.
        extras.get_mut("c1").unwrap().pinned = true;
        settle(path.clone(), &extras, full(), true).unwrap();
        assert!(read_extras(home).unwrap()["c1"].pinned);
        assert!(take_dropped_extras(home).is_none());
        // Renamed by hand meanwhile: the hand's name is read, the retry
        // writes nothing over it, and that is news once.
        fs::write(&path, r#"{"c1": {"name": "by hand"}}"#).unwrap();
        assert_eq!(
            read_extras(home).unwrap()["c1"].name.as_deref(),
            Some("by hand")
        );
        write_unwritten_extras(home).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("by hand"));
        assert!(take_dropped_extras(home).is_some());
        assert!(take_dropped_extras(home).is_none());
        // Dropped at the retry too, when nothing read it first.
        settle(path.clone(), &extras, full(), true).unwrap();
        fs::write(&path, r#"{"c1": {"name": "again"}}"#).unwrap();
        write_unwritten_extras(home).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("again"));
        assert!(take_dropped_extras(home).is_some());
    }

    #[test]
    fn a_reader_racing_the_retry_neither_loses_a_newer_change_nor_cries_drop() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        fs::write(&path, r#"{"c1": {"name": "old"}}"#).unwrap();
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        let mut extras = read_extras(home).unwrap();
        extras.get_mut("c1").unwrap().name = Some("a".into());
        settle(path.clone(), &extras, full(), true).unwrap();
        // The retry has written the kept change, not yet forgotten it: a
        // reader sees its own text, which is no drop.
        let a = serde_json::to_string_pretty(&extras).unwrap();
        fs::write(&path, &a).unwrap();
        assert_eq!(load_extras(home)["c1"].name.as_deref(), Some("a"));
        assert!(!unwritten().contains_key(&path));
        assert!(take_dropped_extras(home).is_none());
        // A reader saw change A; meanwhile the retry wrote A and a newer
        // change B was kept over it. The stale reader leaves B alone.
        settle(path.clone(), &extras, full(), true).unwrap();
        let stale = unwritten()[&path].clone();
        extras.get_mut("c1").unwrap().pinned = true;
        settle(path.clone(), &extras, full(), true).unwrap();
        let read = Ok(Some(b"{\"c1\": {\"name\": \"b\"}}".to_vec()));
        assert!(matches!(judge(&path, &stale, read), Judged::Newer));
        assert!(read_extras(home).unwrap()["c1"].pinned);
        assert!(take_dropped_extras(home).is_none());
        write_unwritten_extras(home).unwrap();
        assert!(read_extras(home).unwrap()["c1"].pinned);
    }

    #[test]
    fn a_file_unreadable_when_the_change_was_kept_gives_way_to_what_is_read_later() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        // A folder in its place: it cannot be read, nor is it missing.
        fs::create_dir(&path).unwrap();
        let mut extras = AllExtras::new();
        extras.entry("c1".into()).or_default().name = Some("kept".into());
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        settle(path.clone(), &extras, full(), true).unwrap();
        assert!(unwritten()[&path].on.is_none());
        // Readable again: what it holds may be a change made meanwhile,
        // so it holds, and the kept change is dropped, which is news.
        fs::remove_dir(&path).unwrap();
        fs::write(&path, r#"{"c1": {"name": "by hand"}}"#).unwrap();
        assert_eq!(
            read_extras(home).unwrap()["c1"].name.as_deref(),
            Some("by hand")
        );
        assert!(take_dropped_extras(home).is_some());
        write_unwritten_extras(home).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("by hand"));
        assert!(!unwritten().contains_key(&path));
    }

    #[test]
    fn a_retry_never_writes_over_a_file_it_cannot_read() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        // The home's lock's stand-in, which the test holds itself.
        static LOCK: Mutex<()> = Mutex::new(());
        fs::write(&path, r#"{"c1": {"name": "old"}}"#).unwrap();
        let mut extras = read_extras(home).unwrap();
        extras.get_mut("c1").unwrap().name = Some("kept".into());
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        settle(path.clone(), &extras, full(), true).unwrap();
        // Shared for a while (another program has it open): not written
        // over, still kept, still shown.
        let shared = |_: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(write_kept_reading(&path, &LOCK, shared).is_err());
        assert!(fs::read_to_string(&path).unwrap().contains("old"));
        assert!(unwritten().contains_key(&path));
        let waiting = unwritten()[&path].clone();
        assert!(matches!(
            judge(&path, &waiting, shared(&path)),
            Judged::Unknown(_)
        ));
        assert!(take_dropped_extras(home).is_none());
        // Readable again and unchanged: written.
        write_kept_reading(&path, &LOCK, on_disk).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("kept"));
        assert!(!unwritten().contains_key(&path));
        assert!(take_dropped_extras(home).is_none());
    }

    #[test]
    fn an_edit_never_goes_ahead_while_the_file_under_a_kept_change_cannot_be_read() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        fs::write(&path, r#"{"c1": {"name": "old"}}"#).unwrap();
        let mut extras = read_extras(home).unwrap();
        extras.get_mut("c1").unwrap().name = Some("kept".into());
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        settle(path.clone(), &extras, full(), true).unwrap();
        // A folder in its place: it cannot be read, nor is it missing.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        // Shown as kept, but an edit is refused and changes nothing.
        assert_eq!(load_extras(home)["c1"].name.as_deref(), Some("kept"));
        assert!(update_extras(home, "c1", |c| c.pinned = true).is_err());
        assert!(path.is_dir());
        assert!(!unwritten()[&path].extras["c1"].pinned);
        assert!(take_dropped_extras(home).is_none());
        unwritten().remove(&path);
    }

    #[test]
    fn chats_kept_in_memory_never_wait_for_ever_on_a_stuck_writer() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let path = extras_path(home);
        // The home's lock's stand-in, which the test holds itself.
        static LOCK: Mutex<()> = Mutex::new(());
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (taken, is_taken) = std::sync::mpsc::channel::<()>();
        // A writer stuck inside a write of chats.json.
        let stuck = std::thread::spawn(move || {
            let _held = LOCK.lock().unwrap();
            taken.send(()).unwrap();
            let _ = wait.recv();
        });
        is_taken.recv().unwrap();
        // Nothing waits: done at once, the lock not taken.
        write_unwritten_held(home, &LOCK).unwrap();
        // Something waits: given up on in time, still kept.
        let extras = AllExtras::new();
        let on = Some(on_disk(&path).unwrap());
        unwritten().insert(
            path.clone(),
            Unwritten {
                on,
                extras,
                generation: NEXT_KEPT.fetch_add(1, Ordering::Relaxed),
            },
        );
        let started = Instant::now();
        let error = write_unwritten_held(home, &LOCK).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(unwritten().contains_key(&path));
        drop(release);
        stuck.join().unwrap();
        write_unwritten_held(home, &LOCK).unwrap();
        assert!(!unwritten().contains_key(&path));
    }

    #[test]
    fn the_last_write_at_stop_waits_for_a_write_still_at_work() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().to_path_buf();
        let path = extras_path(&home);
        // The home's lock's stand-in, which the test holds itself.
        static LOCK: Mutex<()> = Mutex::new(());
        let (taken, is_taken) = std::sync::mpsc::channel::<()>();
        // A write at work on another thread, which then finds the disk
        // full and keeps its change in memory.
        let writer = {
            let path = path.clone();
            std::thread::spawn(move || {
                let _held = LOCK.lock().unwrap();
                taken.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                let mut extras = AllExtras::new();
                extras.entry("c1".into()).or_default().name = Some("moved".into());
                let full = Err(io::Error::from(io::ErrorKind::StorageFull));
                settle(path, &extras, full, true).unwrap();
            })
        };
        is_taken.recv().unwrap();
        // Nothing waits yet; the last write sees the change all the same.
        write_settled(&home, &LOCK).unwrap();
        writer.join().unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("moved"));
        assert!(!unwritten().contains_key(&path));
        // A writer stuck for good: the last write says so.
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (taken, is_taken) = std::sync::mpsc::channel::<()>();
        let stuck = std::thread::spawn(move || {
            let _held = LOCK.lock().unwrap();
            taken.send(()).unwrap();
            let _ = wait.recv();
        });
        is_taken.recv().unwrap();
        let error = write_settled(&home, &LOCK).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(release);
        stuck.join().unwrap();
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

    fn cargo_test() -> Rule {
        Rule::Command {
            tool: "Bash".into(),
            words: vec!["cargo".into(), "test".into()],
        }
    }

    #[test]
    fn rules_are_kept_per_folder_and_everywhere() {
        let home = tempfile::tempdir().unwrap();
        let (home, a, b) = (home.path(), home.path().join("a"), home.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        add_rule(home, RuleHome::Folder(&a), &cargo_test()).unwrap();
        add_rule(home, RuleHome::Folder(&a), &cargo_test()).unwrap();
        let web = Rule::Host {
            tool: "WebFetch".into(),
            host: "docs.rs".into(),
        };
        add_rule(home, RuleHome::Everywhere, &web).unwrap();
        assert_eq!(
            scoped_rules(home, &a),
            (vec![cargo_test()], vec![web.clone()])
        );
        assert_eq!(scoped_rules(home, &b), (vec![], vec![web]));
        let file = read_rules(home).unwrap();
        assert_eq!(file.format, 1);
        // A relative folder everywhere would be every project's: refused.
        let src = Rule::Files {
            tool: "Edit".into(),
            dir: PathBuf::from("src"),
        };
        assert!(add_rule(home, RuleHome::Everywhere, &src).is_err());
        add_rule(home, RuleHome::Folder(&a), &src).unwrap();
    }

    #[test]
    fn a_patch_rule_is_kept_for_a_folder_never_everywhere() {
        let home = tempfile::tempdir().unwrap();
        let (home, a) = (home.path(), home.path().join("a"));
        let patch = Rule::Files {
            tool: crate::rules::PATCH.into(),
            dir: a.join("src"),
        };
        assert!(!everywhere_ok(&patch));
        assert!(add_rule(home, RuleHome::Everywhere, &patch).is_err());
        add_rule(home, RuleHome::Folder(&a), &patch).unwrap();
        assert_eq!(scoped_rules(home, &a), (vec![patch.clone()], vec![]));
        // Nor read from a file that has one everywhere.
        let file =
            json!({"format": 1, "global": [{"files": {"tool": "Patch", "dir": a.join("src")}}]});
        fs::write(home.join("rules.json"), file.to_string()).unwrap();
        assert!(read_rules(home).is_err());
    }

    // An earlier build kept "don't ask again" on a Codex patch or
    // permission request as the whole tool. Such a rule allows nothing
    // now, and the file's other rules still count.
    #[test]
    fn a_retired_whole_tool_codex_rule_is_dropped_and_the_rest_kept() {
        let home = tempfile::tempdir().unwrap();
        let (home, a) = (home.path(), home.path().join("a"));
        let file = json!({"format": 1,
            "folders": {folder_key(&a): [{"tool": "Patch"}, {"command": {"tool": "Bash", "words": ["cargo", "test"]}}]},
            "global": [{"tool": "Permissions"}, {"tool": "Patch"}, {"tool": "Glob"}]});
        fs::write(home.join("rules.json"), file.to_string()).unwrap();
        assert_eq!(
            scoped_rules(home, &a),
            (vec![cargo_test()], vec![Rule::Tool("Glob".into())])
        );
        // Written back without them.
        add_rule(home, RuleHome::Folder(&a), &Rule::Tool("Grep".into())).unwrap();
        let text = fs::read_to_string(home.join("rules.json")).unwrap();
        assert!(
            !text.contains("Patch") && !text.contains("Permissions"),
            "{text}"
        );
        for retired in ["Patch", "Permissions"] {
            assert!(add_rule(home, RuleHome::Folder(&a), &Rule::Tool(retired.into())).is_err());
        }
    }

    #[test]
    fn a_bad_rules_file_allows_nothing_and_is_never_written_over() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let bad = r#"{"format":1,"global":[{"tool":"#;
        fs::write(home.join("rules.json"), bad).unwrap();
        assert_eq!(scoped_rules(home, home), (vec![], vec![]));
        assert!(read_rules(home).is_err());
        assert!(add_rule(home, RuleHome::Everywhere, &cargo_test()).is_err());
        assert_eq!(fs::read_to_string(home.join("rules.json")).unwrap(), bad);
        let copies = (fs::read_dir(home).unwrap().flatten())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("rules.json.bad-")
            })
            .count();
        assert_eq!(copies, 1);
    }

    #[test]
    fn a_rules_file_with_a_rule_h7_would_not_keep_allows_nothing() {
        for bad in [
            // A whole shell.
            r#"{"format":1,"global":[{"tool":"Bash"}]}"#,
            // A program that decides what runs.
            r#"{"format":1,"folders":{"x":[{"command":{"tool":"Bash","words":["git"]}}]}}"#,
            // A relative folder everywhere.
            r#"{"format":1,"global":[{"files":{"tool":"Edit","dir":"src"}}]}"#,
            // A newer format.
            r#"{"format":2,"global":[]}"#,
        ] {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            fs::write(home.join("rules.json"), bad).unwrap();
            assert!(read_rules(home).is_err(), "{bad}");
            assert_eq!(scoped_rules(home, home), (vec![], vec![]), "{bad}");
            assert!(add_rule(home, RuleHome::Everywhere, &cargo_test()).is_err());
            assert_eq!(fs::read_to_string(home.join("rules.json")).unwrap(), bad);
        }
        // Nor is such a rule written.
        let home = tempfile::tempdir().unwrap();
        let shell = Rule::Tool("Bash".into());
        assert!(add_rule(home.path(), RuleHome::Folder(home.path()), &shell).is_err());
        assert!(!home.path().join("rules.json").exists());
    }

    #[test]
    fn config_allow_keeps_only_rules_dont_ask_again_could_make() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [\"Bash(cargo test)\", \"Bash(bash -c x)\", \"WebFetch(docs.rs)\"]\n",
        )
        .unwrap();
        let (rules, errors) = config_allow(home);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0], cargo_test());
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("bash -c x"), "{errors:?}");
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
    fn dev_allowances_are_kept_per_dev_folder() {
        let home = tempfile::tempdir().unwrap();
        let a = home.path().join("code").join("git");
        let b = home.path().join("other").join("git");
        assert!(!dev_allowed(home.path(), &a, "git", "run:git"));
        dev_allow(home.path(), &a, "git", "run:git").unwrap();
        assert!(dev_allowed(home.path(), &a, "git", "run:git"));
        assert!(!dev_allowed(home.path(), &b, "git", "run:git"));
        assert!(!dev_allowed(home.path(), &a, "git", "network"));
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
        // The writers' lock file stays; no temporary file does.
        let left: Vec<_> = (fs::read_dir(dir.path()).unwrap())
            .map(|e| e.unwrap().file_name())
            .filter(|n| n != "config.toml.lock")
            .collect();
        assert_eq!(left.len(), 1, "no temporary file is left: {left:?}");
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
    fn folder_code_trust_is_dropped_and_folder_trust_stays() {
        let home = tempfile::tempdir().unwrap();
        let a = home.path().join("a");
        fs::create_dir_all(&a).unwrap();
        // No file: nothing to drop, and none is made.
        assert!(!drop_folder_code_trust(home.path()).unwrap());
        assert!(!home.path().join("trusted.json").exists());

        // A 0.4 trusted.json: v1 folder plugins' permissions under
        // `allowed`, and a key of a newer H7.
        let key = folder_key(&a);
        let old = json!({
            "version": 1,
            "folders": [key],
            "allowed": {key.clone(): {"hello": ["http"]}},
            "newer": true,
        });
        let file = home.path().join("trusted.json");
        fs::write(&file, old.to_string()).unwrap();
        assert!(drop_folder_code_trust(home.path()).unwrap());
        let now: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(now, json!({"version": 1, "folders": [key], "newer": true}));
        assert!(trusted(home.path(), &a));
        // Once is enough.
        assert!(!drop_folder_code_trust(home.path()).unwrap());

        // One that cannot be read is left as it is.
        fs::write(&file, "{\"allowed\": [").unwrap();
        assert!(drop_folder_code_trust(home.path()).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"allowed\": [");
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
    fn a_config_that_cannot_be_read_keeps_the_last_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        fs::write(&config, "model = 'haiku'\n").unwrap();
        let model = || setting(dir.path(), "model").and_then(|v| v.as_str().map(str::to_owned));
        assert_eq!(model().as_deref(), Some("haiku"));
        // Saved as UTF-16 (Windows PowerShell): not UTF-8.
        let utf16: Vec<u8> = (b"\xff\xfe".iter().copied())
            .chain("model = 'opus'\n".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(&config, utf16).unwrap();
        assert_eq!(model().as_deref(), Some("haiku"));
        // Gone: no settings.
        fs::remove_file(&config).unwrap();
        assert_eq!(model(), None);
        // Made again, unreadable: the old settings do not come back.
        fs::write(&config, b"\xff\xfe").unwrap();
        assert_eq!(model(), None);
    }

    #[test]
    fn config_allow_reads_install_rules_tagged_with_their_plugin() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        manifest(home, "git", "[tools.status]\nread_only = true\n");
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [\n  \"mcp__h7__git_diff\",\n  \
             { rule = \"mcp__h7__git_status\", by = \"install:git\" },\n  \
             { rule = \"mcp__h7__git_push\", by = \"install:other\" },\n  \
             { rule = \"Bash(cargo test)\", by = \"install:git\" },\n  \
             { rule = \"mcp__h7__git_log\", by = 3 },\n  \
             { rule = \"mcp__h7__git_log\", by = \"me\" },\n  \
             { rule = \"mcp__h7__git_log\", by = \"install:git\", scope = \"x\" },\n  \
             { by = \"install:git\" },\n  \
             { rule = \"mcp__h7__git_x_status\", by = \"install:git_x\" },\n  \
             { rule = \"mcp__h7__Git_status\", by = \"install:Git\" },\n]\n",
        )
        .unwrap();
        let (rules, errors) = config_allow(home);
        assert_eq!(
            rules,
            vec![
                Rule::Tool("mcp__h7__git_diff".into()),
                Rule::Tool("mcp__h7__git_status".into()),
            ]
        );
        assert_eq!(errors.len(), 8, "{errors:?}");
        assert_eq!(
            install_rules(home, "git"),
            vec!["mcp__h7__git_status".to_string()]
        );
        assert!(install_rules(home, "other").is_empty());
    }

    /// `scripts/<plugin>/plugin.toml` in `home`, with `tools` in it.
    fn manifest(home: &Path, plugin: &str, tools: &str) {
        let dir = home.join("scripts").join(plugin);
        fs::create_dir_all(&dir).unwrap();
        let text = format!("schema = 2\nname = \"{plugin}\"\n{tools}");
        fs::write(dir.join("plugin.toml"), text).unwrap();
    }

    // Removed from a shell, or the folder deleted: the rule stays in the
    // file but allows nothing, nor for a later plugin of that name until
    // it declares the tool read-only itself.
    #[test]
    fn an_install_rule_allows_nothing_once_its_plugin_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        manifest(home, "git", "[tools.status]\nread_only = true\n");
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [{ rule = \"mcp__h7__git_status\", by = \"install:git\" }]\n",
        )
        .unwrap();
        let status = Rule::Tool("mcp__h7__git_status".into());
        assert_eq!(config_allow(home).0, vec![status.clone()]);
        fs::remove_dir_all(home.join("scripts").join("git")).unwrap();
        assert_eq!(config_allow(home), (vec![], vec![]));
        assert_eq!(
            stale_install_rules(home),
            vec![("git".to_string(), "mcp__h7__git_status".to_string())]
        );
        // Still listed for its Permissions, so it can be revoked.
        assert_eq!(install_rules(home, "git"), ["mcp__h7__git_status"]);
        // Back, with the tool read-only again.
        manifest(home, "git", "[tools.status]\nread_only = true\n");
        assert_eq!(config_allow(home).0, vec![status]);
    }

    // An update that makes the tool write, or drops it, keeps no rule the
    // user gave a read-only tool.
    #[test]
    fn an_install_rule_allows_nothing_once_the_tool_is_not_read_only() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [{ rule = \"mcp__h7__git_status\", by = \"install:git\" }]\n",
        )
        .unwrap();
        for tools in [
            "[tools.status]\nread_only = false\n",
            "[tools.status]\n",
            "[tools.diff]\nread_only = true\n",
            "tools = 3\n",
            "[tools.status]\nread_only = true\n[",
        ] {
            manifest(home, "git", tools);
            assert_eq!(config_allow(home), (vec![], vec![]), "{tools}");
        }
    }

    // A typo in plugin.toml allows nothing, but the prune at server start
    // or after /plugin must not lose the rule for good.
    #[test]
    fn a_broken_manifest_keeps_its_install_rules() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [{ rule = \"mcp__h7__git_status\", by = \"install:git\" }]\n",
        )
        .unwrap();
        manifest(home, "git", "[tools.status]\nread_only = true\n[");
        assert_eq!(config_allow(home), (vec![], vec![]));
        assert!(stale_install_rules(home).is_empty());
        // Fixed: the rule allows again.
        manifest(home, "git", "[tools.status]\nread_only = true\n");
        let status = Rule::Tool("mcp__h7__git_status".into());
        assert_eq!(config_allow(home).0, vec![status]);
    }

    // A plugin folder linked elsewhere whose target is briefly missing
    // allows nothing, but its rule is kept.
    #[test]
    fn a_dangling_plugin_link_keeps_its_install_rules() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        fs::write(
            home.join("config.toml"),
            "[approvals]\nallow = [{ rule = \"mcp__h7__git_status\", by = \"install:git\" }]\n",
        )
        .unwrap();
        fs::create_dir_all(home.join("scripts")).unwrap();
        let link = home.join("scripts").join("git");
        let target = home.join("elsewhere");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            return; // No symlink privilege on this machine.
        }
        assert_eq!(config_allow(home), (vec![], vec![]));
        assert!(stale_install_rules(home).is_empty());
        // The target is back: the rule allows again.
        fs::create_dir_all(&target).unwrap();
        let text = "schema = 2\nname = \"git\"\n[tools.status]\nread_only = true\n";
        fs::write(target.join("plugin.toml"), text).unwrap();
        let status = Rule::Tool("mcp__h7__git_status".into());
        assert_eq!(config_allow(home).0, vec![status]);
    }

    #[test]
    fn a_config_that_cannot_be_read_grants_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = home.join("config.toml");
        fs::write(
            &config,
            "[plugins.allowed]\nx = [\"model\"]\n[approvals]\nallow = [\"Bash(cargo test)\"]\n\
             [hooks]\nenabled = true\n",
        )
        .unwrap();
        assert!(allowed(home, "x", "model"));
        assert_eq!(config_allow(home).0, vec![cargo_test()]);
        assert!(hooks_enabled(home));
        // All grants removed, saved as UTF-16 (Windows PowerShell).
        let utf16: Vec<u8> = (b"\xff\xfe".iter().copied())
            .chain("model = 'opus'\n".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(&config, utf16).unwrap();
        assert!(!allowed(home, "x", "model"));
        assert_eq!(config_allow(home), (vec![], vec![]));
        assert!(!hooks_enabled(home));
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
    fn claude_settings_that_name_bypass_are_found_wherever_claude_reads_them() {
        let temp = tempfile::tempdir().unwrap();
        let (user, dir) = (temp.path().join("claude"), temp.path().join("work"));
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(dir.join(".claude")).unwrap();
        let bypass = r#"{"permissions": {"defaultMode": "bypassPermissions"}}"#;
        assert!(!may_start_in_bypass(&user, &dir));
        for file in [
            user.join("settings.json"),
            dir.join(".claude/settings.json"),
            dir.join(".claude/settings.local.json"),
        ] {
            for (text, may) in [
                (bypass.to_string(), true),
                (format!("\u{feff}{bypass}"), true),
                (format!("// mine\n{bypass}"), true),
                (bypass.replace("bypassPermissions", "acceptEdits"), false),
                (bypass.replace("bypassPermissions", "plan"), false),
                (
                    r#"{"permissions": {"deny": ["bypassPermissions"]}}"#.into(),
                    false,
                ),
                ("[]".into(), false),
                (String::new(), false),
            ] {
                fs::write(&file, &text).unwrap();
                let found = may_start_in_bypass(&user, &dir);
                assert_eq!(found, may, "{}: {text}", file.display());
            }
        }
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

    /// A scanner that holds the file for a moment, sharing nothing (the
    /// rename then fails with access denied or a sharing violation): the
    /// write waits for it instead of failing.
    #[cfg(windows)]
    #[test]
    fn a_write_waits_out_a_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("digest");
        fs::write(&path, "old").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(held);
        });
        write_replacing(&path, b"new").unwrap();
        release.join().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }
}
