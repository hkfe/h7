//! Reading and writing `config.toml` by key, for plugin settings and the
//! settings forms.
//!
//! Every write keeps the rest of the file as it is (comments, order,
//! formatting), never writes a file it could not read back, and replaces
//! the file whole (a reader never sees half of it). A write may name the
//! [`Rev`] of the file it was based on: when the file changed since, the
//! write is refused ([`ConfigError::Stale`]) instead of undoing the other
//! change (two windows' settings forms).

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, Table, TableLike};

/// Which version of `config.toml` a change was based on: a hash of its
/// bytes (empty bytes when there is no file).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Rev(String);

impl Rev {
    fn of(bytes: &[u8]) -> Rev {
        let digest = Sha256::digest(bytes);
        Rev(digest.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// A revision from its text, as a client sent it back.
    pub fn from_text(text: &str) -> Rev {
        Rev(text.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Rev {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why `config.toml` was not written.
#[derive(Debug)]
pub enum ConfigError {
    /// It changed since the revision the change was based on.
    Stale {
        current: Rev,
    },
    /// It cannot be read as TOML (or as UTF-8): it is left as it is
    /// (`h7/config_invalid`).
    Invalid(String),
    /// The key path goes through a value that is not a table.
    NotATable(String),
    /// A plugin name that is H7's own table (`allowed`, `model`...).
    Reserved(String),
    Io(io::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Stale { .. } => write!(
                f,
                "config.toml changed in the meantime; nothing was written"
            ),
            ConfigError::Invalid(e) => {
                write!(f, "config.toml is not valid TOML ({e}); it was not changed")
            }
            ConfigError::Reserved(name) => {
                write!(
                    f,
                    "config.toml: {name} is H7's own, not a plugin's; it was not changed"
                )
            }
            ConfigError::NotATable(key) => {
                write!(f, "config.toml: {key} is not a table; it was not changed")
            }
            // An edit is the user's, told at once: kept nowhere else, it
            // is theirs to make again.
            ConfigError::Io(e) if crate::atomic::is_disk_full(e) => write!(
                f,
                "config.toml: the disk is full ({e}); it was not changed: try again once there is room"
            ),
            ConfigError::Io(e) => write!(f, "config.toml: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<ConfigError> for io::Error {
    fn from(e: ConfigError) -> io::Error {
        match e {
            ConfigError::Io(ref inner) if crate::atomic::is_disk_full(inner) => {
                io::Error::new(inner.kind(), e.to_string())
            }
            ConfigError::Io(e) => {
                io::Error::new(e.kind(), format!("config.toml: {e}; it was not changed"))
            }
            ConfigError::Invalid(_) | ConfigError::NotATable(_) | ConfigError::Reserved(_) => {
                io::Error::new(io::ErrorKind::InvalidData, e.to_string())
            }
            ConfigError::Stale { .. } => io::Error::other(e.to_string()),
        }
    }
}

pub fn path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

/// The file's bytes; none when it does not exist.
fn read(home: &Path) -> Result<Vec<u8>, ConfigError> {
    match fs::read(path(home)) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(ConfigError::Io(e)),
    }
}

/// The current revision of `config.toml`.
pub fn rev(home: &Path) -> Result<Rev, ConfigError> {
    read(home).map(|bytes| Rev::of(&bytes))
}

/// The whole file as a table, and its revision.
pub fn get_all(home: &Path) -> Result<(toml::Table, Rev), ConfigError> {
    let bytes = read(home)?;
    let text = text_of(&bytes)?;
    let table = toml::from_str(text).map_err(|e| ConfigError::Invalid(e.message().to_string()))?;
    Ok((table, Rev::of(&bytes)))
}

/// The value at `key` (each item one TOML key), if any.
pub fn get(home: &Path, key: &[&str]) -> Result<Option<toml::Value>, ConfigError> {
    let (table, _) = get_all(home)?;
    let Some((first, rest)) = key.split_first() else {
        return Ok(Some(toml::Value::Table(table)));
    };
    let mut value = table.get(*first);
    for part in rest {
        value = value.and_then(|v| v.get(part));
    }
    Ok(value.cloned())
}

fn text_of(bytes: &[u8]) -> Result<&str, ConfigError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ConfigError::Invalid("it is not UTF-8 (save it as UTF-8)".into()))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// One writer at a time: in this process, a mutex; across processes (the
/// server and `h7-server config`), a lock on `<home>/config.toml.lock`
/// held for the whole read, change and write.
static WRITING: Mutex<()> = Mutex::new(());

/// Keys H7 itself reads at the top of `config.toml`, and names under
/// `[plugins]` that are H7's (`allowed`, `disabled`): a plugin's settings
/// never live there.
pub const RESERVED: &[&str] = &[
    "allowed",
    "disabled",
    "dev",
    "h7",
    "core",
    "plugins",
    "registry",
    "settings",
    "lock",
    "builtin",
    "channel",
    "manager-core",
    "claude",
    "model",
    "permission_mode",
    "effort",
    "theme",
    "backends",
    "hooks",
    "approvals",
    "registry_ref",
    "registry_repo",
];

/// How long a writer waits for another to finish (a stopped `h7-server
/// config` holding the lock must not hang the server).
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Takes `<home>/config.toml.lock`, waiting at most [`LOCK_WAIT`].
fn lock_file(home: &Path) -> Result<fs::File, ConfigError> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("config.toml.lock"))
        .map_err(ConfigError::Io)?;
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(ConfigError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another program is writing it (config.toml.lock)",
                )));
            }
            Err(fs::TryLockError::Error(e)) => return Err(ConfigError::Io(e)),
        }
    }
}

/// What H7 reads under `[plugins]` has the shape it expects: a wrong one
/// would quietly turn plugins back on (`disabled = "saver"`) or break the
/// install handler.
fn check_owned(table: &toml::Table) -> Result<(), String> {
    let Some(plugins) = table.get("plugins") else {
        return Ok(());
    };
    let Some(plugins) = plugins.as_table() else {
        return Err("plugins must be a table".into());
    };
    let strings = |v: &toml::Value| v.as_array().is_some_and(|a| a.iter().all(|x| x.is_str()));
    if let Some(disabled) = plugins.get("disabled")
        && !strings(disabled)
    {
        return Err("plugins.disabled must be a list of names".into());
    }
    if let Some(allowed) = plugins.get("allowed") {
        let ok = allowed.as_table().is_some_and(|t| t.values().all(strings));
        if !ok {
            return Err("plugins.allowed must be a table of lists of permissions".into());
        }
    }
    for key in ["registry", "registry_ref", "registry_repo"] {
        if plugins.get(key).is_some_and(|v| !v.is_str()) {
            return Err(format!("plugins.{key} must be a string"));
        }
    }
    Ok(())
}

/// Applies `change` to the document and writes it, unless the file
/// changed since `based_on`. The new revision. Nothing is written when the
/// change changes nothing, or when the result would not load as H7's
/// config (a wrong type for `model`, say, which would stop the server).
pub fn edit(
    home: &Path,
    based_on: Option<&Rev>,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), ConfigError>,
) -> Result<Rev, ConfigError> {
    let _one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    fs::create_dir_all(home).map_err(ConfigError::Io)?;
    let guard = lock_file(home)?;
    let bytes = read(home)?;
    let current = Rev::of(&bytes);
    if let Some(based_on) = based_on
        && *based_on != current
    {
        return Err(ConfigError::Stale { current });
    }
    let text = text_of(&bytes)?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Invalid(e.message().to_string()))?;
    let before: Option<toml::Table> = toml::from_str(text).ok();
    change(&mut doc)?;
    let mut out = doc.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    // Never write a file H7 cannot read back, or one it would refuse.
    let after: toml::Table = toml::from_str(&out).map_err(|e| {
        ConfigError::Invalid(format!("the change would not parse: {}", e.message()))
    })?;
    toml::from_str::<crate::home::Config>(&out).map_err(|e| {
        ConfigError::Invalid(format!("H7 would not accept the change: {}", e.message()))
    })?;
    check_owned(&after).map_err(ConfigError::Invalid)?;
    // The same values (`'opus'` set to `"opus"`): the file stays as it is,
    // and so does its revision.
    if before.as_ref() == Some(&after) {
        return Ok(current);
    }
    if bytes.starts_with("\u{feff}".as_bytes()) {
        out.insert(0, '\u{feff}');
    }
    crate::home::write_replacing(&path(home), out.as_bytes()).map_err(ConfigError::Io)?;
    drop(guard);
    Ok(Rev::of(out.as_bytes()))
}

/// The table at `key` (a `[table]` or an inline one), made when missing
/// (as `[a.b]`, its parents implicit).
pub(crate) fn table_at<'a>(
    doc: &'a mut DocumentMut,
    key: &[&str],
) -> Result<&'a mut dyn TableLike, ConfigError> {
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for (i, part) in key.iter().enumerate() {
        let last = i + 1 == key.len();
        if !table.contains_key(part) {
            let mut new = Table::new();
            new.set_implicit(!last);
            table.insert(part, Item::Table(new));
        }
        let shown = key[..=i].join(".");
        table = match table.get_mut(part).and_then(Item::as_table_like_mut) {
            Some(t) => t,
            None => return Err(ConfigError::NotATable(shown)),
        };
    }
    Ok(table)
}

/// Sets (or, with `None`, removes) the value at `key`; the parent tables
/// are made when missing. `based_on`: refuse if the file changed since.
pub fn set(
    home: &Path,
    key: &[&str],
    value: Option<toml_edit::Value>,
    based_on: Option<&Rev>,
) -> Result<Rev, ConfigError> {
    let Some((last, parents)) = key.split_last() else {
        return Err(ConfigError::NotATable(String::new()));
    };
    edit(home, based_on, |doc| {
        match value {
            Some(value) => {
                let table = table_at(doc, parents)?;
                match table.get_mut(last) {
                    // Keep the key's own formatting and comments.
                    Some(Item::Value(old)) => {
                        let decor = old.decor().clone();
                        *old = value;
                        *old.decor_mut() = decor;
                    }
                    _ => {
                        table.insert(last, Item::Value(value));
                    }
                }
            }
            None => {
                if let Some(table) = existing_table(doc, parents) {
                    remove_keeping_comments(table, last);
                }
            }
        }
        Ok(())
    })
}

/// Removes `key`; the comments above it stay, above the key after it.
fn remove_keeping_comments(table: &mut dyn TableLike, key: &str) {
    let prefix = (table.key(key))
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .map(String::from)
        .unwrap_or_default();
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_string()).collect();
    let next = (keys.iter())
        .skip_while(|k| *k != key)
        .nth(1)
        .filter(|k| table.get(k).is_some_and(Item::is_value))
        .cloned();
    table.remove(key);
    if !prefix.contains('#') {
        return;
    }
    if let Some(next) = next
        && let Some(mut k) = table.key_mut(&next)
    {
        let own = (k.leaf_decor().prefix())
            .and_then(|p| p.as_str())
            .unwrap_or_default()
            .to_string();
        k.leaf_decor_mut().set_prefix(format!("{prefix}{own}"));
    }
}

fn existing_table<'a>(doc: &'a mut DocumentMut, key: &[&str]) -> Option<&'a mut dyn TableLike> {
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for part in key {
        table = table.get_mut(part)?.as_table_like_mut()?;
    }
    Some(table)
}

/// A value typed on a command line: TOML (`2`, `true`, `["a"]`,
/// `"quoted"`), else the text itself as a string.
pub fn parse_value(raw: &str) -> toml_edit::Value {
    match raw.trim().parse::<toml_edit::Value>() {
        Ok(value) => {
            let mut value = value;
            value.decor_mut().clear();
            value
        }
        Err(_) => raw.into(),
    }
}

/// A dotted key (`plugins.discord.client_id`) as its parts; a part may be
/// quoted (`plugins."my.tool".x`).
pub fn split_key(key: &str) -> Option<Vec<String>> {
    let parsed: Vec<toml_edit::Key> = toml_edit::Key::parse(key).ok()?;
    Some(parsed.iter().map(|k| k.get().to_string()).collect())
}

/// Resets settings of `plugin` to their defaults, in one write: each of
/// `keys` (a setting and its `renamed_from` name, say) is removed from
/// `[plugins.<plugin>]` and from the legacy `[<plugin>]` table.
pub fn reset(
    home: &Path,
    plugin: &str,
    keys: &[&str],
    based_on: Option<&Rev>,
) -> Result<Rev, ConfigError> {
    if RESERVED.contains(&plugin) {
        return Err(ConfigError::Reserved(plugin.to_string()));
    }
    edit(home, based_on, |doc| {
        for at in [vec!["plugins", plugin], vec![plugin]] {
            if let Some(table) = existing_table(doc, &at) {
                for key in keys {
                    remove_keeping_comments(table, key);
                }
            }
        }
        Ok(())
    })
}

/// Puts plugin `name` in `plugins.disabled` (`off`), or takes it out; the
/// rest of the file stays as it is.
pub fn set_disabled(home: &Path, name: &str, off: bool) -> Result<Rev, ConfigError> {
    edit(home, None, |doc| {
        let plugins = table_at(doc, &["plugins"])?;
        let item = plugins
            .entry("disabled")
            .or_insert(Item::Value(toml_edit::Array::new().into()));
        let Some(list) = item.as_array_mut() else {
            return Err(ConfigError::NotATable("plugins.disabled".into()));
        };
        // `name` or `name.luau`: H7 reads both.
        let is = |v: &toml_edit::Value| {
            (v.as_str()).is_some_and(|s| s.strip_suffix(".luau").unwrap_or(s) == name)
        };
        let there = list.iter().any(is);
        if off && !there {
            list.push(name);
        } else if !off && there {
            list.retain(|v| !is(v));
        }
        Ok(())
    })
}

/// One setting of a plugin to save: its key, the older names it was read
/// from (its `renamed_from`), and the value (`None`: back to the default).
pub struct SettingChange {
    pub key: String,
    pub old_names: Vec<String>,
    pub value: Option<toml::Value>,
}

/// Saves settings of `plugin` in one write, unless the file changed since
/// `based_on`. Each goes to `[plugins.<plugin>]`, or is removed there for
/// the default; its older names there, and its keys in the legacy
/// `[<plugin>]` table, go, so the file has one place for it. A plugin
/// named like one of H7's own tables (`theme`) has no legacy table: that
/// one is H7's, and is left alone.
pub fn set_plugin_settings(
    home: &Path,
    plugin: &str,
    changes: &[SettingChange],
    based_on: Option<&Rev>,
) -> Result<Rev, ConfigError> {
    if plugin == "plugins" || plugin.is_empty() {
        return Err(ConfigError::Reserved(plugin.to_string()));
    }
    let legacy = !RESERVED.contains(&plugin);
    let mut values = Vec::new();
    for change in changes {
        let value = match &change.value {
            Some(v) => Some(
                v.to_string()
                    .parse::<toml_edit::Value>()
                    .map_err(|e| ConfigError::Invalid(e.to_string()))?,
            ),
            None => None,
        };
        values.push(value);
    }
    edit(home, based_on, |doc| {
        for (change, value) in changes.iter().zip(values) {
            let mut gone: Vec<(Vec<&str>, &str)> = Vec::new();
            for old in &change.old_names {
                gone.push((vec!["plugins", plugin], old.as_str()));
                if legacy {
                    gone.push((vec![plugin], old.as_str()));
                }
            }
            if legacy {
                gone.push((vec![plugin], change.key.as_str()));
            }
            for (at, key) in gone {
                if let Some(table) = existing_table(doc, &at) {
                    remove_keeping_comments(table, key);
                }
            }
            match value {
                Some(value) => {
                    let table = table_at(doc, &["plugins", plugin])?;
                    match table.get_mut(&change.key) {
                        Some(Item::Value(old)) => {
                            let decor = old.decor().clone();
                            *old = value;
                            *old.decor_mut() = decor;
                        }
                        _ => {
                            table.insert(&change.key, Item::Value(value));
                        }
                    }
                }
                None => {
                    if let Some(table) = existing_table(doc, &["plugins", plugin]) {
                        remove_keeping_comments(table, &change.key);
                    }
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn an_edit_that_finds_the_disk_full_says_so_and_that_nothing_changed() {
        let full = || ConfigError::Io(io::ErrorKind::StorageFull.into());
        for said in [full().to_string(), io::Error::from(full()).to_string()] {
            assert!(said.contains("the disk is full"), "{said}");
            assert!(said.contains("it was not changed"), "{said}");
        }
        assert!(crate::atomic::is_disk_full(&io::Error::from(full())));
    }

    fn home(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if !text.is_empty() {
            fs::write(dir.path().join("config.toml"), text).unwrap();
        }
        dir
    }

    fn text(home: &tempfile::TempDir) -> String {
        fs::read_to_string(home.path().join("config.toml")).unwrap()
    }

    #[test]
    fn plugin_settings_are_saved_in_one_place() {
        let home = home(
            "model = \"opus\"\n\n[discord]\nclient_id = \"1\"\nold_name = 2\n\n[plugins.discord]\n# shown\nshow_model = true\nevery = 3\n",
        );
        let rev = rev(home.path()).unwrap();
        let changes = [
            SettingChange {
                key: "client_id".into(),
                old_names: vec![],
                value: Some(toml::Value::String("42".into())),
            },
            SettingChange {
                key: "every".into(),
                old_names: vec!["old_name".into()],
                value: None,
            },
        ];
        let next = set_plugin_settings(home.path(), "discord", &changes, Some(&rev)).unwrap();
        assert_ne!(next, rev);
        let written = text(&home);
        let table: toml::Table = toml::from_str(&written).unwrap();
        assert_eq!(
            table["plugins"]["discord"]["client_id"].as_str(),
            Some("42")
        );
        assert!(table["plugins"]["discord"].get("every").is_none());
        assert!(table["discord"].get("client_id").is_none());
        assert!(table["discord"].get("old_name").is_none());
        assert!(written.contains("# shown"), "{written}");
        assert_eq!(table["model"].as_str(), Some("opus"));
        // Based on the old revision: refused, nothing written.
        let again = set_plugin_settings(home.path(), "discord", &changes, Some(&rev));
        assert!(matches!(again, Err(ConfigError::Stale { .. })));
        assert_eq!(text(&home), written);
        assert!(set_plugin_settings(home.path(), "plugins", &changes, None).is_err());
        // A plugin named like H7's own table: [theme] is H7's, untouched.
        let home = self::home("[theme]\nclient_id = \"keep\"\n");
        set_plugin_settings(home.path(), "theme", &changes, None).unwrap();
        let table: toml::Table = toml::from_str(&text(&home)).unwrap();
        assert_eq!(table["theme"]["client_id"].as_str(), Some("keep"));
        assert_eq!(table["plugins"]["theme"]["client_id"].as_str(), Some("42"));
        // [backends.<id>] is H7's too: a plugin named backends with a
        // setting called like a backend never removes that backend's table.
        let home = self::home("[backends.codex]\nprogram = \"C:/tools/codex.exe\"\n");
        let codex = [SettingChange {
            key: "codex".into(),
            old_names: vec![],
            value: Some(toml::Value::Boolean(true)),
        }];
        set_plugin_settings(home.path(), "backends", &codex, None).unwrap();
        let table: toml::Table = toml::from_str(&text(&home)).unwrap();
        assert_eq!(
            table["backends"]["codex"]["program"].as_str(),
            Some("C:/tools/codex.exe")
        );
        assert_eq!(table["plugins"]["backends"]["codex"].as_bool(), Some(true));
        assert!(matches!(
            reset(home.path(), "backends", &["codex"], None),
            Err(ConfigError::Reserved(_))
        ));
        assert!(text(&home).contains("C:/tools/codex.exe"));
    }

    #[test]
    fn set_keeps_comments_and_order() {
        let h = home(
            "# mine\nmodel = 'opus' # the big one\n\n[plugins]\ndisabled = ['saver']\n\n[working]\nevery_s = 2\n",
        );
        set(
            h.path(),
            &["plugins", "discord", "client_id"],
            Some("123".into()),
            None,
        )
        .unwrap();
        set(h.path(), &["model"], Some("sonnet".into()), None).unwrap();
        assert_eq!(
            text(&h),
            "# mine\nmodel = \"sonnet\" # the big one\n\n[plugins]\ndisabled = ['saver']\n\n[plugins.discord]\nclient_id = \"123\"\n\n[working]\nevery_s = 2\n"
        );
        set(h.path(), &["plugins", "discord", "client_id"], None, None).unwrap();
        assert!(!text(&h).contains("client_id"));
        assert_eq!(
            get(h.path(), &["working", "every_s"]).unwrap(),
            Some(toml::Value::Integer(2))
        );
    }

    #[test]
    fn a_new_file_gets_only_the_table_it_needs() {
        let h = home("");
        set(
            h.path(),
            &["plugins", "working", "every_s"],
            Some(2.5.into()),
            None,
        )
        .unwrap();
        assert_eq!(text(&h), "[plugins.working]\nevery_s = 2.5\n");
    }

    #[test]
    fn a_stale_revision_is_refused() {
        let h = home("model = 'opus'\n");
        let first = rev(h.path()).unwrap();
        let second = set(h.path(), &["effort"], Some("high".into()), Some(&first)).unwrap();
        assert_ne!(first, second);
        let err = set(h.path(), &["effort"], Some("low".into()), Some(&first)).unwrap_err();
        assert!(
            matches!(err, ConfigError::Stale { ref current } if *current == second),
            "{err}"
        );
        assert!(text(&h).contains("high"));
        // A missing file has a revision too.
        let empty = home("");
        let r = rev(empty.path()).unwrap();
        set(empty.path(), &["model"], Some("opus".into()), Some(&r)).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_never_written() {
        let h = home("model = \n");
        assert!(matches!(
            set(h.path(), &["model"], Some("opus".into()), None),
            Err(ConfigError::Invalid(_))
        ));
        assert_eq!(text(&h), "model = \n");
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("model = 'opus'\n".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(h.path().join("config.toml"), &utf16).unwrap();
        assert!(set(h.path(), &["model"], Some("x".into()), None).is_err());
        assert_eq!(fs::read(h.path().join("config.toml")).unwrap(), utf16);
        // Through a value that is not a table.
        let h = home("plugins = 3\n");
        assert!(matches!(
            set(h.path(), &["plugins", "x", "y"], Some(1.into()), None),
            Err(ConfigError::NotATable(_))
        ));
        assert_eq!(text(&h), "plugins = 3\n");
    }

    #[test]
    fn reset_clears_new_renamed_and_legacy_keys_at_once() {
        let h = home(
            "[working]\nevery_s = 3\nwords = ['a']\n\n[plugins.working]\nevery_s = 2\nevery = 5\n",
        );
        let before = rev(h.path()).unwrap();
        reset(h.path(), "working", &["every_s", "every"], Some(&before)).unwrap();
        let after = text(&h);
        assert!(
            !after.contains("every_s") && !after.contains("every ="),
            "{after}"
        );
        assert!(after.contains("words"), "{after}");
    }

    #[test]
    fn command_line_values_and_keys() {
        assert_eq!(parse_value("2").as_integer(), Some(2));
        assert_eq!(parse_value(" true ").as_bool(), Some(true));
        assert_eq!(parse_value("hello world").as_str(), Some("hello world"));
        assert_eq!(parse_value("\"123\"").as_str(), Some("123"));
        assert_eq!(
            parse_value("[\"a\", 1]").as_array().map(|a| a.len()),
            Some(2)
        );
        assert_eq!(
            split_key("plugins.\"my.tool\".x").unwrap(),
            vec!["plugins", "my.tool", "x"]
        );
        assert!(split_key("a..b").is_none());
    }

    #[test]
    fn a_change_h7_would_refuse_is_not_written() {
        let h = home("model = 'opus'\n");
        let before = rev(h.path()).unwrap();
        for key in ["model", "claude", "effort", "permission_mode"] {
            let err = set(h.path(), &[key], Some(1.into()), None).unwrap_err();
            assert!(matches!(err, ConfigError::Invalid(_)), "{key}: {err}");
        }
        assert_eq!(rev(h.path()).unwrap(), before);
    }

    #[test]
    fn h7s_own_tables_are_not_a_plugins_to_reset() {
        let h = home("[plugins]\ndisabled = ['x']\n\n[plugins.allowed]\nx = ['bypass']\n");
        let before = text(&h);
        for name in ["allowed", "disabled", "plugins", "model"] {
            let err = reset(h.path(), name, &["x", "disabled"], None).unwrap_err();
            assert!(matches!(err, ConfigError::Reserved(_)), "{err}");
        }
        assert_eq!(text(&h), before);
    }

    #[test]
    fn inline_tables_are_tables() {
        let h = home("plugins = { working = { every_s = 2 } }\n");
        set(
            h.path(),
            &["plugins", "working", "every_s"],
            Some(3.into()),
            None,
        )
        .unwrap();
        assert_eq!(
            get(h.path(), &["plugins", "working", "every_s"]).unwrap(),
            Some(toml::Value::Integer(3))
        );
        reset(h.path(), "working", &["every_s"], None).unwrap();
        assert_eq!(
            get(h.path(), &["plugins", "working", "every_s"]).unwrap(),
            None
        );
    }

    #[test]
    fn nothing_changed_is_nothing_written() {
        let h = home("\u{feff}model = 'opus'");
        let before = rev(h.path()).unwrap();
        reset(h.path(), "working", &["every_s"], None).unwrap();
        set(h.path(), &["nope", "x"], None, None).unwrap();
        assert_eq!(rev(h.path()).unwrap(), before);
        // A real change keeps the byte order mark.
        set(h.path(), &["effort"], Some("high".into()), None).unwrap();
        assert!(
            text(&h).starts_with("\u{feff}model = 'opus'\neffort = \"high\"\n"),
            "{:?}",
            text(&h)
        );
    }

    #[test]
    fn writers_in_other_threads_wait_and_keep_each_others_changes() {
        let h = home("");
        let dir = h.path().to_path_buf();
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    set(
                        &dir,
                        &["plugins", "t", &format!("k{i}")],
                        Some(i.into()),
                        None,
                    )
                    .unwrap();
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let (table, _) = get_all(h.path()).unwrap();
        assert_eq!(table["plugins"]["t"].as_table().unwrap().len(), 8);
    }

    #[test]
    fn what_h7_reads_under_plugins_keeps_its_shape() {
        let h = home("[plugins]\ndisabled = ['saver', 'other']\n");
        let before = text(&h);
        for (key, value) in [
            (vec!["plugins", "disabled"], toml_edit::Value::from("saver")),
            (vec!["plugins", "registry_ref"], 123.into()),
            (vec!["plugins", "allowed", "x"], "model".into()),
            (vec!["plugins"], 3.into()),
        ] {
            let err = set(h.path(), &key, Some(value), None).unwrap_err();
            assert!(matches!(err, ConfigError::Invalid(_)), "{key:?}: {err}");
        }
        assert_eq!(text(&h), before);
    }

    #[test]
    fn the_same_value_written_differently_is_no_change() {
        let h = home("model = 'opus'\n");
        let before = rev(h.path()).unwrap();
        set(h.path(), &["model"], Some("opus".into()), None).unwrap();
        assert_eq!(rev(h.path()).unwrap(), before);
        assert_eq!(text(&h), "model = 'opus'\n");
        // A file H7 already refuses is not made "fine" by a no-op.
        let h = home("model = 1\n");
        assert!(set(h.path(), &["model"], Some(1.into()), None).is_err());
    }

    #[test]
    fn removing_a_key_keeps_the_comments_above_it() {
        let h = home(
            "# H7 home settings\n# Keep this file private\n\nmodel = 'opus'\neffort = 'high'\n",
        );
        set(h.path(), &["model"], None, None).unwrap();
        assert_eq!(
            text(&h),
            "# H7 home settings\n# Keep this file private\n\neffort = 'high'\n"
        );
    }

    #[test]
    fn a_writer_waits_for_the_lock_file_held_elsewhere() {
        let h = home("");
        let held = lock_file(h.path()).unwrap();
        let dir = h.path().to_path_buf();
        let writer = std::thread::spawn(move || set(&dir, &["model"], Some("opus".into()), None));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!writer.is_finished(), "the writer did not wait");
        drop(held);
        writer.join().unwrap().unwrap();
        assert_eq!(text(&h), "model = \"opus\"\n");
    }
}
