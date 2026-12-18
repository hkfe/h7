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
            ConfigError::Io(e) => write!(f, "config.toml: {e}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<ConfigError> for io::Error {
    fn from(e: ConfigError) -> io::Error {
        match e {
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
];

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
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("config.toml.lock"))
        .map_err(ConfigError::Io)?;
    guard.lock().map_err(ConfigError::Io)?;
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
    let before = doc.to_string();
    change(&mut doc)?;
    let mut out = doc.to_string();
    if out == before {
        return Ok(current);
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    // Never write a file H7 cannot read back, or one it would refuse.
    toml::from_str::<toml::Table>(&out).map_err(|e| {
        ConfigError::Invalid(format!("the change would not parse: {}", e.message()))
    })?;
    toml::from_str::<crate::home::Config>(&out).map_err(|e| {
        ConfigError::Invalid(format!("H7 would not accept the change: {}", e.message()))
    })?;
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
                    table.remove(last);
                }
            }
        }
        Ok(())
    })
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
                    table.remove(key);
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
}
