//! Reading and writing `config.toml` by key, for plugin settings and the
//! settings forms.
//!
//! Every write keeps the rest of the file as it is (comments, order,
//! formatting), never writes a file it could not read back, and replaces
//! the file whole (a reader never sees half of it). A write may name the
//! [`Rev`] of the file it was based on: when the file changed since, the
//! write is refused ([`ConfigError::Stale`]) instead of undoing the other
//! change (two windows' settings forms).
//!
//! In the server ([`keep_unwritten`]), an edit that finds the disk full is
//! kept in memory: read from there, and written once there is room
//! ([`write_unwritten`]), unless the file changed on disk meanwhile.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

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
            // A command's edit, told at once: kept nowhere else, it is
            // theirs to make again. (The server keeps its own.)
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

/// The file's bytes (an edit kept in memory for lack of room, if one
/// waits); none when it does not exist.
fn read(home: &Path) -> Result<Vec<u8>, ConfigError> {
    if let Some(waiting) = unwritten().get(&path(home)) {
        return Ok(waiting.bytes.clone());
    }
    read_disk(home)
}

/// The file's bytes on disk; none when it does not exist.
fn read_disk(home: &Path) -> Result<Vec<u8>, ConfigError> {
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

/// One writer of a home's config.toml at a time: in this process, a mutex
/// for each file (by its path, as [`unwritten`] keeps it), so a writer in
/// one home never waits for another home's; across processes (the server
/// and `h7-server config`), a lock on `<home>/config.toml.lock` held for
/// the whole read, change and write. Each mutex is made once and lives as
/// long as the process (a server has one home; tests a few hundred).
fn writing(home: &Path) -> &'static Mutex<()> {
    static WRITING: Mutex<BTreeMap<PathBuf, &'static Mutex<()>>> = Mutex::new(BTreeMap::new());
    let mut locks = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let made = || &*Box::leak(Box::new(Mutex::new(())));
    locks.entry(path(home)).or_insert_with(made)
}

/// Names no plugin may take: H7's own config tables and words. The same
/// list as `h7_manifest::RESERVED`; h7-server's plugins.rs tests check
/// they agree (h7-core depends on no manifest crate).
pub const PLUGIN_RESERVED: &[&str] = &[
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
];

/// Keys H7 itself reads at the top of `config.toml`, besides the names no
/// plugin may take ([`PLUGIN_RESERVED`], which has `[plugins]`'s own
/// `allowed` and `disabled`): a plugin's settings never live there.
const CONFIG_KEYS: &[&str] = &[
    "model",
    "permission_mode",
    "effort",
    "theme",
    "backends",
    "default_backend",
    "hooks",
    "approvals",
    "git",
    "registry_ref",
    "registry_repo",
];

/// Whether `name` is H7's, not a plugin's: a reserved plugin name or a
/// top-level key of `config.toml`.
pub fn reserved(name: &str) -> bool {
    PLUGIN_RESERVED.contains(&name) || CONFIG_KEYS.contains(&name)
}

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
    let keep = KEEP_UNWRITTEN.load(Ordering::Relaxed);
    edit_with(home, based_on, change, keep, lock_file)
}

/// [`edit`], keeping an edit that finds the disk full if `keep`, the
/// lock file taken with `lock`.
fn edit_with(
    home: &Path,
    based_on: Option<&Rev>,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), ConfigError>,
    keep: bool,
    lock: impl FnOnce(&Path) -> Result<fs::File, ConfigError>,
) -> Result<Rev, ConfigError> {
    let _one = writing(home).lock().unwrap_or_else(PoisonError::into_inner);
    // No room even for the lock file (made at the first edit): the edit
    // is kept as one that found the disk full, written once there is
    // room, the lock then taken. Nothing is written without it.
    let locked = (fs::create_dir_all(home).map_err(ConfigError::Io)).and_then(|()| lock(home));
    let (guard, no_room) = match locked {
        Ok(guard) => (Some(guard), None),
        Err(ConfigError::Io(e)) if keep && crate::atomic::is_disk_full(&e) => (None, Some(e)),
        Err(e) => return Err(e),
    };
    // An edit kept in memory that the file changed under gives way first:
    // this one builds on the file, never undoing that change.
    drop_stale(home)?;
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
    let written = match no_room {
        None => crate::home::write_replacing(&path(home), out.as_bytes()),
        Some(e) => {
            let failed = Err(e);
            crate::atomic::note(&path(home), &failed);
            failed
        }
    };
    // What is on disk: the file read, unless it was an edit still waiting.
    let on = (unwritten().get(&path(home)))
        .map(|waiting| waiting.on.clone())
        .unwrap_or(current);
    settle(home, out.as_bytes(), on, written, keep)?;
    drop(guard);
    Ok(Rev::of(out.as_bytes()))
}

/// What a write of `bytes` comes to: one that failed for lack of room is
/// kept in memory if `keep`, with `on`, the revision on disk it replaces.
fn settle(
    home: &Path,
    bytes: &[u8],
    on: Rev,
    written: io::Result<()>,
    keep: bool,
) -> Result<(), ConfigError> {
    match written {
        Ok(()) => {
            unwritten().remove(&path(home));
            Ok(())
        }
        Err(e) if keep && crate::atomic::is_disk_full(&e) => {
            let waiting = Unwritten {
                on,
                bytes: bytes.to_vec(),
                at: SystemTime::now(),
            };
            unwritten().insert(path(home), waiting);
            // Tried again soon, even if the disk was full already.
            crate::atomic::nudge();
            Ok(())
        }
        Err(e) => Err(ConfigError::Io(e)),
    }
}

/// From now on, an edit that finds the disk full is kept in memory and
/// written later (see [`write_unwritten`]): for the server, which lives
/// on. A command that exits says the error instead.
pub fn keep_unwritten() {
    KEEP_UNWRITTEN.store(true, Ordering::Relaxed);
}

/// Writes the edit kept in memory for lack of room, if one waits. When
/// the file changed on disk since (by hand, or `h7-server config`), that
/// change wins: the edit is dropped, and the error is [`ConfigError::Stale`].
/// Any other error: it still waits.
pub fn write_unwritten(home: &Path) -> Result<(), ConfigError> {
    write_unwritten_with(home, lock_file)
}

/// [`write_unwritten`], the lock file taken with `lock`. Each try that
/// leaves the edit waiting says so ([`crate::atomic::still_waiting`]):
/// the disk is not reported to have room while it waits.
fn write_unwritten_with(
    home: &Path,
    lock: impl FnOnce(&Path) -> Result<fs::File, ConfigError>,
) -> Result<(), ConfigError> {
    let path = path(home);
    if !unwritten().contains_key(&path) {
        return Ok(());
    }
    let written = write_waiting(home, &path, lock);
    if written.is_err() && unwritten().contains_key(&path) {
        crate::atomic::still_waiting(&path);
    }
    written
}

fn write_waiting(
    home: &Path,
    path: &Path,
    lock: impl FnOnce(&Path) -> Result<fs::File, ConfigError>,
) -> Result<(), ConfigError> {
    let stale = || -> Result<(), ConfigError> {
        if drop_stale(home)? {
            return Err(ConfigError::Stale {
                current: Rev::of(&read_disk(home)?),
            });
        }
        Ok(())
    };
    // Bounded, as the lock file is: a writer stuck in this process must
    // not hold up the server's stop.
    let _one = writing_within(home, LOCK_WAIT)?;
    // Before the lock file too: a change on disk is seen even while there
    // is no room to make that file.
    stale()?;
    let _guard = lock(home)?;
    stale()?;
    let Some(waiting) = unwritten().get(path).cloned() else {
        return Ok(());
    };
    crate::home::write_replacing(path, &waiting.bytes).map_err(ConfigError::Io)?;
    unwritten().remove(path);
    Ok(())
}

/// Drops the edit kept in memory if the file on disk is no longer the
/// one it replaces (changed by hand, or by `h7-server config`): that
/// later change wins. True if one was dropped. Called with the locks.
fn drop_stale(home: &Path) -> Result<bool, ConfigError> {
    let path = path(home);
    let Some(on) = unwritten().get(&path).map(|waiting| waiting.on.clone()) else {
        return Ok(false);
    };
    if Rev::of(&read_disk(home)?) == on {
        return Ok(false);
    }
    unwritten().remove(&path);
    dropped().insert(path.clone());
    // No longer waits for room.
    crate::atomic::note(&path, &Ok(()));
    // The server tells the windows (see [`take_dropped`]).
    crate::atomic::nudge();
    Ok(true)
}

/// Whether an edit kept in memory for `home`'s config.toml was dropped
/// since the last call, the file having changed on disk meanwhile: the
/// server tells the windows, as the settings form had said it was saved.
pub fn take_dropped(home: &Path) -> bool {
    dropped().remove(&path(home))
}

/// The config.toml files whose kept edit was dropped (see [`drop_stale`]).
static DROPPED: Mutex<std::collections::BTreeSet<PathBuf>> =
    Mutex::new(std::collections::BTreeSet::new());

fn dropped() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<PathBuf>> {
    DROPPED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`writing`] for `home`, waiting at most `wait`.
fn writing_within(
    home: &Path,
    wait: std::time::Duration,
) -> Result<std::sync::MutexGuard<'static, ()>, ConfigError> {
    let lock = writing(home);
    let deadline = std::time::Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(held) => return Ok(held),
            Err(std::sync::TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(ConfigError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another edit of config.toml is still at work",
                )));
            }
        }
    }
}

/// When `config.toml` last changed: an edit kept in memory counts.
pub fn changed_at(home: &Path) -> Option<SystemTime> {
    if let Some(waiting) = unwritten().get(&path(home)) {
        return Some(waiting.at);
    }
    fs::metadata(path(home)).and_then(|m| m.modified()).ok()
}

/// The text an edit kept in memory gave `config.toml`, if one waits.
pub(crate) fn unwritten_text(home: &Path) -> Option<String> {
    let waiting = unwritten().get(&path(home))?.bytes.clone();
    let text = String::from_utf8(waiting).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// An edit that found the disk full: what the file is to hold, the
/// revision on disk it replaces, and when it was made.
#[derive(Clone)]
struct Unwritten {
    on: Rev,
    bytes: Vec<u8>,
    at: SystemTime,
}

static KEEP_UNWRITTEN: AtomicBool = AtomicBool::new(false);

/// Edits that found the disk full, by path.
static UNWRITTEN: Mutex<BTreeMap<PathBuf, Unwritten>> = Mutex::new(BTreeMap::new());

fn unwritten() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Unwritten>> {
    UNWRITTEN.lock().unwrap_or_else(PoisonError::into_inner)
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
    if reserved(plugin) {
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

/// Puts plugin folder `dir` in `plugins.dev` (`on`), or takes it out
/// (`h7 plugin dev`). `same` says whether two folders are one (case does
/// not matter on Windows); the rest of the file stays as it is. Whether
/// the list changed: `false` when `dir` was already in it, or was not
/// there to take out (then nothing is written).
pub fn set_dev(
    home: &Path,
    dir: &str,
    on: bool,
    same: impl Fn(&str, &str) -> bool,
) -> Result<bool, ConfigError> {
    let mut changed = false;
    edit(home, None, |doc| {
        let is = |v: &toml_edit::Value| v.as_str().is_some_and(|s| same(s, dir));
        if !on {
            let listed = doc.get("plugins").and_then(|p| p.get("dev"));
            let there = listed
                .and_then(Item::as_array)
                .is_some_and(|list| list.iter().any(is));
            if !there {
                return Ok(());
            }
        }
        let plugins = table_at(doc, &["plugins"])?;
        let item = plugins
            .entry("dev")
            .or_insert(Item::Value(toml_edit::Array::new().into()));
        let Some(list) = item.as_array_mut() else {
            return Err(ConfigError::NotATable("plugins.dev".into()));
        };
        let there = list.iter().any(is);
        if on && !there {
            list.push(dir);
            changed = true;
        } else if !on && there {
            list.retain(|v| !is(v));
            // The first item left would keep the space after `[`.
            list.fmt();
            changed = true;
        }
        Ok(())
    })?;
    Ok(changed)
}

/// Allows `plugin`'s read-only `tools` without asking, as the user agreed
/// in its install prompt: one entry per tool in `[approvals] allow`,
/// `{ rule = "mcp__h7__<plugin>_<tool>", by = "install:<plugin>" }`. They
/// are ordinary user rules, so narrowers still apply to them. An entry
/// already there is not doubled; a name no rule can be refuses them all.
/// A list written as `[[approvals.allow]]` tables gets a table each.
pub fn allow_install_rules(home: &Path, plugin: &str, tools: &[&str]) -> Result<(), ConfigError> {
    let by = crate::home::install_by(plugin);
    let mut wanted = Vec::with_capacity(tools.len());
    for tool in tools {
        let rule = format!("{}{plugin}_{tool}", crate::rules::H7_TOOLS);
        let mut entry = toml::Table::new();
        entry.insert("rule".into(), rule.clone().into());
        entry.insert("by".into(), by.clone().into());
        crate::home::allow_entry(&toml::Value::Table(entry)).map_err(ConfigError::Invalid)?;
        wanted.push(rule);
    }
    edit(home, None, |doc| {
        let approvals = table_at(doc, &["approvals"])?;
        let item = approvals
            .entry("allow")
            .or_insert(Item::Value(toml_edit::Array::new().into()));
        let has = |item: &Item, rule: &str| {
            entries(item).any(|(b, r)| b == Some(by.as_str()) && r == Some(rule))
        };
        for rule in wanted {
            if has(item, &rule) {
                continue;
            }
            match item {
                Item::ArrayOfTables(tables) => {
                    let mut entry = Table::new();
                    entry.insert("rule", toml_edit::value(rule));
                    entry.insert("by", toml_edit::value(by.as_str()));
                    tables.push(entry);
                }
                Item::Value(toml_edit::Value::Array(list)) => {
                    let mut entry = toml_edit::InlineTable::new();
                    entry.insert("rule", rule.into());
                    entry.insert("by", by.as_str().into());
                    list.push(entry);
                }
                _ => return Err(ConfigError::NotATable("approvals.allow".into())),
            }
        }
        Ok(())
    })
    .map(drop)
}

/// Takes back the rules written for `plugin`'s install: all of them when
/// the plugin is removed (`tool` None), or one tool's, from the plugin's
/// Permissions. The user's own entries, even for the same tools, stay.
/// Rules it finds but cannot take back are an error, never a quiet Ok.
pub fn revoke_install_rules(
    home: &Path,
    plugin: &str,
    tool: Option<&str>,
) -> Result<(), ConfigError> {
    let rule = tool.map(|t| format!("{}{plugin}_{t}", crate::rules::H7_TOOLS));
    let has = crate::home::install_rules(home, plugin);
    let wanted = |p: &str, r: &str| p == plugin && rule.as_deref().is_none_or(|w| w == r);
    if !has.iter().any(|r| wanted(plugin, r)) {
        return Ok(());
    }
    drop_install_rules(home, wanted)
}

/// Takes back every install rule that no longer holds: its plugin is
/// gone (removed from a shell, its folder deleted) or no longer declares
/// the tool `read_only` (an update). Run at server start and around each
/// `/plugin` command, so a later plugin of the same name starts with none.
/// The rules taken back. While the plugin handler is part-way through a
/// change (from the server or a shell: `.installing` or `pkg/txn.json`
/// is there), a plugin folder can be missing for a moment: nothing is
/// taken back then. Such rules allow nothing meanwhile all the same.
pub fn prune_install_rules(home: &Path) -> Result<Vec<String>, ConfigError> {
    if plugins_changing(home) {
        return Ok(Vec::new());
    }
    let stale = crate::home::stale_install_rules(home);
    if stale.is_empty() {
        return Ok(Vec::new());
    }
    drop_install_rules(home, |p, r| stale.iter().any(|(sp, sr)| sp == p && sr == r))?;
    Ok(stale.into_iter().map(|(_, rule)| rule).collect())
}

/// True while the plugin handler (h7pkg) is swapping plugin folders or
/// has an install to undo: its work folder or its journal is there.
fn plugins_changing(home: &Path) -> bool {
    home.join(".installing").exists() || home.join("pkg").join("txn.json").exists()
}

/// The tools whose rules `plugin`'s install wrote, as
/// `mcp__h7__<plugin>_<tool>`, for its Permissions.
pub fn install_rules(home: &Path, plugin: &str) -> Vec<String> {
    crate::home::install_rules(home, plugin)
}

/// Removes the `[approvals] allow` entries tagged `install:<plugin>` for
/// which `wanted(plugin, rule)`, written inline or as `[[approvals.allow]]`
/// tables. Finding none to remove while the file still holds one is an
/// error: it holds them in a form this cannot edit. Finding none left
/// (another prune or revoke took them first) is fine.
fn drop_install_rules(home: &Path, wanted: impl Fn(&str, &str) -> bool) -> Result<(), ConfigError> {
    let tagged = |by: Option<&str>, rule: Option<&str>| {
        let plugin = by.and_then(|b| b.strip_prefix("install:"));
        plugin.zip(rule).is_some_and(|(p, r)| wanted(p, r))
    };
    edit(home, None, |doc| {
        let item = (doc.get_mut("approvals")).and_then(|a| a.get_mut("allow"));
        let removed = match item {
            Some(Item::Value(toml_edit::Value::Array(list))) => {
                let before = list.len();
                list.retain(|v| !tagged(field(v, "by"), field(v, "rule")));
                before - list.len()
            }
            Some(Item::ArrayOfTables(tables)) => {
                let before = tables.len();
                let get = |t: &Table, key| t.get(key).and_then(Item::as_str).map(str::to_owned);
                tables.retain(|t| !tagged(get(t, "by").as_deref(), get(t, "rule").as_deref()));
                before - tables.len()
            }
            _ => 0,
        };
        if removed == 0 && still_tagged(doc, tagged) {
            return Err(ConfigError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "[approvals] allow holds install rules in a form H7 cannot edit; they still allow",
            )));
        }
        Ok(())
    })
    .map(drop)
}

/// True if `[approvals] allow` in `doc`, read as H7 reads it, still has
/// an entry for which `tagged(by, rule)`.
fn still_tagged(doc: &DocumentMut, tagged: impl Fn(Option<&str>, Option<&str>) -> bool) -> bool {
    let Ok(table) = toml::from_str::<toml::Table>(&doc.to_string()) else {
        return true;
    };
    let list = (table.get("approvals"))
        .and_then(|a| a.get("allow"))
        .and_then(toml::Value::as_array);
    (list.into_iter().flatten())
        .filter_map(toml::Value::as_table)
        .any(|t| {
            let get = |key| t.get(key).and_then(toml::Value::as_str);
            tagged(get("by"), get("rule"))
        })
}

/// The `by` and `rule` of each table in `[approvals] allow`.
fn entries(item: &Item) -> Box<dyn Iterator<Item = (Option<&str>, Option<&str>)> + '_> {
    match item {
        Item::Value(toml_edit::Value::Array(list)) => {
            Box::new(list.iter().map(|v| (field(v, "by"), field(v, "rule"))))
        }
        Item::ArrayOfTables(tables) => Box::new(tables.iter().map(|t| {
            let get = |key| t.get(key).and_then(Item::as_str);
            (get("by"), get("rule"))
        })),
        _ => Box::new(std::iter::empty()),
    }
}

/// Text `key` of an inline-table entry.
fn field<'a>(value: &'a toml_edit::Value, key: &str) -> Option<&'a str> {
    (value.as_inline_table())
        .and_then(|t| t.get(key))
        .and_then(toml_edit::Value::as_str)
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
    let legacy = !reserved(plugin);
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

/// Binds key action `action` (`<plugin>.<name>`) to `keys` in `[keys]`,
/// written as one quoted key (`"git.panel" = ["ctrl+g"]`); an empty list
/// unbinds it. `None` removes the override, back to the plugin's
/// defaults. The same action written as a nested table
/// (`[keys.git] panel = ...`) goes too, so the file has one place for it.
pub fn set_key_override(
    home: &Path,
    action: &str,
    keys: Option<&[String]>,
) -> Result<Rev, ConfigError> {
    let parts: Vec<&str> = action.split('.').collect();
    edit(home, None, |doc| {
        if let Some(keys_table) = existing_table(doc, &["keys"]) {
            remove_keeping_comments(keys_table, action);
        }
        if let Some((last, parents)) = parts.split_last()
            && !parents.is_empty()
        {
            let mut at = vec!["keys"];
            at.extend_from_slice(parents);
            if let Some(nested) = existing_table(doc, &at) {
                remove_keeping_comments(nested, last);
            }
        }
        if let Some(keys) = keys {
            let mut list = toml_edit::Array::new();
            for key in keys {
                list.push(key.as_str());
            }
            table_at(doc, &["keys"])?.insert(action, Item::Value(list.into()));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_dev_folder_is_added_once_and_taken_out() {
        let home = home("model = \"opus\"\n");
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        set_dev(home.path(), "/code/Hello", true, same).unwrap();
        set_dev(home.path(), "/code/hello", true, same).unwrap();
        set_dev(home.path(), "/code/other", true, same).unwrap();
        assert_eq!(
            get(home.path(), &["plugins", "dev"]).unwrap().unwrap(),
            toml::Value::Array(vec!["/code/Hello".into(), "/code/other".into()])
        );
        assert!(!set_dev(home.path(), "/code/hello", true, same).unwrap());
        assert!(set_dev(home.path(), "/CODE/HELLO", false, same).unwrap());
        // Nothing to take out: it says so, and the file stays.
        assert!(!set_dev(home.path(), "/code/gone", false, same).unwrap());
        assert_eq!(
            text(&home),
            "model = \"opus\"\n\n[plugins]\ndev = [\"/code/other\"]\n"
        );
        // A `dev` that is no list is not replaced.
        let odd = self::home("[plugins]\ndev = 3\n");
        assert!(set_dev(odd.path(), "/code/x", true, same).is_err());
        assert_eq!(text(&odd), "[plugins]\ndev = 3\n");
    }

    #[test]
    fn read_only_tools_accepted_at_install_become_tagged_rules() {
        let h = home("# mine\n[approvals]\nallow = [\"Bash(cargo test)\"] # kept\n");
        manifest(&h, "git", &["status", "diff_summary"]);
        allow_install_rules(h.path(), "git", &["status", "diff_summary"]).unwrap();
        // Again: nothing doubles.
        allow_install_rules(h.path(), "git", &["status"]).unwrap();
        let (rules, errors) = crate::home::config_allow(h.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            rules,
            vec![
                crate::Rule::parse_spec("Bash(cargo test)").unwrap(),
                crate::Rule::Tool("mcp__h7__git_status".into()),
                crate::Rule::Tool("mcp__h7__git_diff_summary".into()),
            ]
        );
        let written = text(&h);
        assert!(written.starts_with("# mine\n"), "{written}");
        assert!(written.contains("# kept"), "{written}");
        assert!(written.contains("by = \"install:git\""), "{written}");
        // A name no rule can be is refused, and nothing is written.
        let before = text(&h);
        assert!(allow_install_rules(h.path(), "git", &["a b"]).is_err());
        assert!(allow_install_rules(h.path(), "g it", &["status"]).is_err());
        assert_eq!(text(&h), before);
    }

    #[test]
    fn removing_a_plugin_revokes_only_its_install_rules() {
        let h = home("[approvals]\nallow = [\"mcp__h7__git_status\", \"Bash(cargo test)\"]\n");
        manifest(&h, "git", &["status", "diff"]);
        manifest(&h, "gitx", &["status"]);
        allow_install_rules(h.path(), "git", &["status", "diff"]).unwrap();
        allow_install_rules(h.path(), "gitx", &["status"]).unwrap();
        // One tool, from the plugin's Permissions.
        revoke_install_rules(h.path(), "git", Some("diff")).unwrap();
        assert_eq!(
            install_rules(h.path(), "git"),
            vec!["mcp__h7__git_status".to_string()]
        );
        // The plugin removed: all of its own, never the user's own entry
        // for the same tool, nor another plugin's.
        revoke_install_rules(h.path(), "git", None).unwrap();
        assert!(install_rules(h.path(), "git").is_empty());
        let (rules, _) = crate::home::config_allow(h.path());
        assert_eq!(
            rules,
            vec![
                crate::Rule::Tool("mcp__h7__git_status".into()),
                crate::Rule::parse_spec("Bash(cargo test)").unwrap(),
                crate::Rule::Tool("mcp__h7__gitx_status".into()),
            ]
        );
        // Nothing to revoke, or no file: fine.
        revoke_install_rules(h.path(), "git", None).unwrap();
        let empty = tempfile::tempdir().unwrap();
        revoke_install_rules(empty.path(), "git", None).unwrap();
        assert!(!empty.path().join("config.toml").exists());
    }

    /// `plugin` installed in `h`, declaring `read_only` tools.
    fn manifest(h: &tempfile::TempDir, plugin: &str, read_only: &[&str]) {
        let dir = h.path().join("scripts").join(plugin);
        fs::create_dir_all(&dir).unwrap();
        let mut text = format!("schema = 2\nname = \"{plugin}\"\n");
        for tool in read_only {
            text.push_str(&format!("[tools.{tool}]\nread_only = true\n"));
        }
        fs::write(dir.join("plugin.toml"), text).unwrap();
    }

    // `[[approvals.allow]]` tables grant like the inline form, so they are
    // written to and taken back the same way.
    #[test]
    fn install_rules_written_as_tables_are_kept_and_revoked() {
        let h = home(
            "[[approvals.allow]]\nrule = \"mcp__h7__git_status\"\nby = \"install:git\"\n\n\
             [[approvals.allow]]\nrule = \"mcp__h7__git_status\"\n",
        );
        manifest(&h, "git", &["status", "diff"]);
        allow_install_rules(h.path(), "git", &["status", "diff"]).unwrap();
        assert_eq!(
            install_rules(h.path(), "git"),
            ["mcp__h7__git_status", "mcp__h7__git_diff"]
        );
        revoke_install_rules(h.path(), "git", None).unwrap();
        assert!(install_rules(h.path(), "git").is_empty());
        // The user's own entry for the same tool stays.
        let (rules, errors) = crate::home::config_allow(h.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(rules, vec![crate::Rule::Tool("mcp__h7__git_status".into())]);
    }

    // An update swaps the folder in two renames: between them, and while
    // a stopped install waits to be undone, the plugin looks gone. A prune
    // then took the user's rules for good.
    #[test]
    fn nothing_is_pruned_while_plugins_are_being_changed() {
        let h = home("");
        manifest(&h, "git", &["status"]);
        allow_install_rules(h.path(), "git", &["status"]).unwrap();
        let folder = h.path().join("scripts").join("git");
        fs::rename(&folder, h.path().join("git.old")).unwrap();
        for marker in [".installing", "pkg"] {
            fs::create_dir_all(h.path().join(marker)).unwrap();
            if marker == "pkg" {
                fs::write(h.path().join("pkg").join("txn.json"), "{}").unwrap();
            }
            assert!(prune_install_rules(h.path()).unwrap().is_empty());
            assert_eq!(install_rules(h.path(), "git"), ["mcp__h7__git_status"]);
            fs::remove_dir_all(h.path().join(marker)).unwrap();
        }
        fs::rename(h.path().join("git.old"), &folder).unwrap();
        assert!(prune_install_rules(h.path()).unwrap().is_empty());
        assert_eq!(install_rules(h.path(), "git"), ["mcp__h7__git_status"]);
    }

    // Two prunes (or a prune and a revoke) at once: the second found its
    // rules already gone and said the file held them in a form H7 cannot
    // edit.
    #[test]
    fn rules_another_prune_took_first_are_not_an_error() {
        let h = home("[approvals]\nallow = [\"Bash(cargo test)\"]\n");
        allow_install_rules(h.path(), "gone", &["status"]).unwrap();
        let stale = crate::home::stale_install_rules(h.path());
        assert_eq!(
            prune_install_rules(h.path()).unwrap(),
            ["mcp__h7__gone_status"]
        );
        // The second, with the stale set it read before the first wrote.
        drop_install_rules(h.path(), |p, r| {
            stale.iter().any(|(sp, sr)| sp == p && sr == r)
        })
        .unwrap();
        // A revoke that checked before the prune took them.
        drop_install_rules(h.path(), |p, _| p == "gone").unwrap();
    }

    #[test]
    fn rules_whose_plugin_is_gone_or_no_longer_read_only_are_pruned() {
        let h = home("[approvals]\nallow = [\"Bash(cargo test)\"]\n");
        manifest(&h, "git", &["status", "diff"]);
        manifest(&h, "gone", &["status"]);
        allow_install_rules(h.path(), "git", &["status", "diff"]).unwrap();
        allow_install_rules(h.path(), "gone", &["status"]).unwrap();
        assert!(prune_install_rules(h.path()).unwrap().is_empty());
        // Removed outside the server; git updated so diff now writes.
        fs::remove_dir_all(h.path().join("scripts").join("gone")).unwrap();
        manifest(&h, "git", &["status"]);
        assert_eq!(
            prune_install_rules(h.path()).unwrap(),
            ["mcp__h7__git_diff", "mcp__h7__gone_status"]
        );
        assert_eq!(install_rules(h.path(), "git"), ["mcp__h7__git_status"]);
        assert!(install_rules(h.path(), "gone").is_empty());
        // A later plugin of that name starts with none.
        manifest(&h, "gone", &["status"]);
        let (rules, _) = crate::home::config_allow(h.path());
        assert_eq!(
            rules,
            vec![
                crate::Rule::parse_spec("Bash(cargo test)").unwrap(),
                crate::Rule::Tool("mcp__h7__git_status".into()),
            ]
        );
    }

    #[test]
    fn an_edit_that_finds_the_disk_full_says_so_and_that_nothing_changed() {
        let full = || ConfigError::Io(io::ErrorKind::StorageFull.into());
        for said in [full().to_string(), io::Error::from(full()).to_string()] {
            assert!(said.contains("the disk is full"), "{said}");
            assert!(said.contains("it was not changed"), "{said}");
        }
        assert!(crate::atomic::is_disk_full(&io::Error::from(full())));
    }

    // The in-process lock on config.toml is one for each home: edits in
    // other homes (other tests, say) never hold up this one's writers,
    // while two writers of one home still take turns.
    #[test]
    fn an_edit_of_config_toml_waits_only_for_its_own_home() {
        let (a, b) = (home("model = \"opus\"\n"), home("model = \"opus\"\n"));
        assert!(std::ptr::eq(writing(a.path()), writing(a.path())));
        assert!(!std::ptr::eq(writing(a.path()), writing(b.path())));
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        let on = rev(b.path()).unwrap();
        settle(b.path(), b"model = \"sonnet\"\n", on, full(), true).unwrap();
        // Another thread is in the middle of an edit of a's config.toml.
        let held = writing(a.path()).lock().unwrap();
        // b's kept edit is written at once, and b's writers go ahead.
        write_unwritten(b.path()).unwrap();
        assert_eq!(text(&b), "model = \"sonnet\"\n");
        let (done, finished) = std::sync::mpsc::channel();
        let dir = b.path().to_path_buf();
        std::thread::spawn(move || {
            let edited = set(&dir, &["effort"], Some("high".into()), None);
            done.send(edited.is_ok()).unwrap();
        });
        let edited = finished.recv_timeout(std::time::Duration::from_secs(30));
        assert_eq!(edited, Ok(true), "an edit in b waited for a's lock");
        assert_eq!(text(&b), "model = \"sonnet\"\neffort = \"high\"\n");
        // a's own writer still waits its turn, and says so.
        let wait = std::time::Duration::from_millis(50);
        let busy = writing_within(a.path(), wait).map(drop).unwrap_err();
        assert!(matches!(busy, ConfigError::Io(e) if e.kind() == io::ErrorKind::TimedOut));
        drop(held);
        drop(writing_within(a.path(), wait).unwrap());
    }

    #[test]
    fn an_edit_kept_for_lack_of_room_is_read_from_memory_and_written_later() {
        let home = home("model = \"opus\"\n");
        let on = rev(home.path()).unwrap();
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        // A command is told.
        let new = b"model = \"sonnet\"\n";
        assert!(settle(home.path(), new, on.clone(), full(), false).is_err());
        assert!(text(&home).contains("opus"));
        // The server keeps it: read from memory, the old file kept.
        settle(home.path(), new, on, full(), true).unwrap();
        assert_eq!(
            get(home.path(), &["model"]).unwrap().unwrap().as_str(),
            Some("sonnet")
        );
        assert_eq!(rev(home.path()).unwrap(), Rev::of(new));
        assert!(text(&home).contains("opus"));
        assert!(changed_at(home.path()).is_some());
        write_unwritten(home.path()).unwrap();
        assert_eq!(text(&home), "model = \"sonnet\"\n");
        assert!(!unwritten().contains_key(&path(home.path())));
        // Nothing waits: nothing is written.
        write_unwritten(home.path()).unwrap();
        // A later edit builds on one that waits, and writes both.
        let on = rev(home.path()).unwrap();
        settle(home.path(), b"model = \"haiku\"\n", on, full(), true).unwrap();
        set(home.path(), &["effort"], Some("high".into()), None).unwrap();
        assert_eq!(text(&home), "model = \"haiku\"\neffort = \"high\"\n");
        assert!(!unwritten().contains_key(&path(home.path())));
    }

    #[test]
    fn an_edit_kept_for_lack_of_room_gives_way_to_a_change_made_meanwhile() {
        let home = home("[plugins.allowed]\nsaver = [\"model\"]\n");
        let on = rev(home.path()).unwrap();
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        let granted = b"[plugins.allowed]\nsaver = [\"model\", \"shell\"]\n";
        settle(home.path(), granted, on, full(), true).unwrap();
        // The user takes the permission away by hand meanwhile.
        fs::write(home.path().join("config.toml"), "[plugins.allowed]\n").unwrap();
        // An edit made now builds on the file, not on the kept one.
        set(home.path(), &["model"], Some("opus".into()), None).unwrap();
        let now = text(&home);
        assert!(
            now.contains("model = \"opus\"") && !now.contains("shell"),
            "{now}"
        );
        assert!(!unwritten().contains_key(&path(home.path())));
        // As does the retry, when no edit came between.
        let on = rev(home.path()).unwrap();
        settle(home.path(), granted, on, full(), true).unwrap();
        fs::write(home.path().join("config.toml"), "[plugins.allowed]\n").unwrap();
        let dropped = write_unwritten(home.path());
        assert!(
            matches!(dropped, Err(ConfigError::Stale { .. })),
            "{dropped:?}"
        );
        assert_eq!(text(&home), "[plugins.allowed]\n");
        assert!(!unwritten().contains_key(&path(home.path())));
        assert!(
            get(home.path(), &["plugins", "allowed", "saver"])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_edit_kept_for_lack_of_room_dropped_for_a_change_on_disk_is_told() {
        let home = home("model = \"opus\"\n");
        let on = rev(home.path()).unwrap();
        let full = || Err(io::Error::from(io::ErrorKind::StorageFull));
        settle(home.path(), b"model = \"sonnet\"\n", on, full(), true).unwrap();
        assert!(!take_dropped(home.path()));
        fs::write(home.path().join("config.toml"), "effort = \"high\"\n").unwrap();
        // The next edit builds on the file: the kept one is dropped, and
        // that is news once.
        set(home.path(), &["theme"], Some("dark".into()), None).unwrap();
        assert!(take_dropped(home.path()));
        assert!(!take_dropped(home.path()));
        assert!(!text(&home).contains("sonnet"));
    }

    #[test]
    fn an_edit_with_no_room_for_the_lock_file_is_kept_and_written_later() {
        let home = home("model = \"opus\"\n");
        let no_room = |_: &Path| Err(ConfigError::Io(io::ErrorKind::StorageFull.into()));
        let sonnet = |doc: &mut DocumentMut| {
            doc["model"] = toml_edit::value("sonnet");
            Ok(())
        };
        // A command is told.
        let told = edit_with(home.path(), None, sonnet, false, no_room);
        assert!(matches!(told, Err(ConfigError::Io(_))), "{told:?}");
        // The server keeps it, writes nothing without the lock, and
        // writes it once there is room.
        edit_with(home.path(), None, sonnet, true, no_room).unwrap();
        assert!(text(&home).contains("opus"));
        assert_eq!(
            get(home.path(), &["model"]).unwrap().unwrap().as_str(),
            Some("sonnet")
        );
        write_unwritten(home.path()).unwrap();
        assert_eq!(text(&home), "model = \"sonnet\"\n");
    }

    #[test]
    fn a_retry_that_cannot_make_the_lock_file_still_counts_the_disk_full() {
        let home = home("model = \"opus\"\n");
        let path = path(home.path());
        let no_room = |_: &Path| Err(ConfigError::Io(io::ErrorKind::StorageFull.into()));
        let sonnet = |doc: &mut DocumentMut| {
            doc["model"] = toml_edit::value("sonnet");
            Ok(())
        };
        edit_with(home.path(), None, sonnet, true, no_room).unwrap();
        let first = crate::atomic::failing_since(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        // Each failed retry is noted again, so the disk is not said to
        // have room once the first failure is old.
        let retried = write_unwritten_with(home.path(), no_room);
        assert!(matches!(retried, Err(ConfigError::Io(_))), "{retried:?}");
        assert!(crate::atomic::failing_since(&path).unwrap() > first);
        assert!(unwritten().contains_key(&path));
        write_unwritten(home.path()).unwrap();
        assert!(crate::atomic::failing_since(&path).is_none());
    }

    #[test]
    fn a_change_by_hand_is_seen_while_the_lock_file_cannot_be_made() {
        let home = home("[plugins.allowed]\nsaver = [\"model\"]\n");
        let no_room = |_: &Path| Err(ConfigError::Io(io::ErrorKind::StorageFull.into()));
        let grant = |doc: &mut DocumentMut| {
            doc["plugins"]["allowed"]["saver"] =
                toml_edit::value(toml_edit::Array::from_iter(["model", "shell"]));
            Ok(())
        };
        edit_with(home.path(), None, grant, true, no_room).unwrap();
        // The user takes the permission away by hand: the retry sees it,
        // though it still cannot make the lock file.
        fs::write(path(home.path()), "[plugins.allowed]\n").unwrap();
        let retried = write_unwritten_with(home.path(), no_room);
        assert!(
            matches!(retried, Err(ConfigError::Stale { .. })),
            "{retried:?}"
        );
        assert!(take_dropped(home.path()));
        assert!(
            get(home.path(), &["plugins", "allowed", "saver"])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_key_override_is_one_quoted_key_and_replaces_a_nested_one() {
        let home = home("[keys]\nleader = \"ctrl+a\"\n\n[keys.git]\npanel = \"ctrl+x\"\n");
        let keys = vec!["ctrl+g".to_string()];
        set_key_override(home.path(), "git.panel", Some(&keys)).unwrap();
        let written = text(&home);
        assert!(
            written.contains("\"git.panel\" = [\"ctrl+g\"]"),
            "{written}"
        );
        assert!(!written.contains("ctrl+x"), "{written}");
        assert!(written.contains("leader"), "{written}");
        set_key_override(home.path(), "git.panel", Some(&[])).unwrap();
        assert!(
            text(&home).contains("\"git.panel\" = []"),
            "{}",
            text(&home)
        );
        set_key_override(home.path(), "git.panel", None).unwrap();
        assert!(!text(&home).contains("git.panel"), "{}", text(&home));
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
        let h = home(
            "[plugins]\ndisabled = ['x']\n\n[plugins.allowed]\nx = ['bypass']\n\n[git]\ncoauthor = false\n",
        );
        let before = text(&h);
        let names = PLUGIN_RESERVED.iter().copied();
        for name in names.chain(["model", "registry_ref", "git"]) {
            let err = reset(h.path(), name, &["x", "disabled", "coauthor"], None).unwrap_err();
            assert!(matches!(err, ConfigError::Reserved(_)), "{err}");
        }
        assert_eq!(text(&h), before);
        // A plugin named git saves under [plugins.git], never in [git].
        let off = [SettingChange {
            key: "coauthor".into(),
            old_names: vec![],
            value: None,
        }];
        set_plugin_settings(h.path(), "git", &off, None).unwrap();
        let table: toml::Table = toml::from_str(&text(&h)).unwrap();
        assert_eq!(table["git"]["coauthor"].as_bool(), Some(false));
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
