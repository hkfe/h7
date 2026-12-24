//! The default plugins: the `default = true` plugins of `plugins/`
//! (see `build.rs`). They ship inside `h7-server`, but H7 does not load
//! them from there: the server installs them into the user's plugin
//! folder, `<home>/scripts`, as ordinary plugins the user can edit or
//! remove (`<home>/scripts/<name>/`), and records them in the lockfile,
//! `<home>/scripts/lock.json`, which the Python install handler
//! (`tools/h7pkg`) shares.
//!
//! Seeding runs at every server start and never needs Python:
//! - a default the lockfile does not know is installed, unless the user
//!   has a plugin of that name (`<name>/` or `<name>.luau`): theirs wins;
//! - one the user removed (`h7 plugin remove`, or by deleting its folder)
//!   is listed under `removed` and never comes back;
//! - one the user edited (its files no longer match the lockfile's hash)
//!   is left alone;
//! - an unedited one that this version of H7 ships differently is
//!   updated.
//!
//! [`reset`] (`h7-server seed --reset`, `h7 plugin reset-defaults`,
//! `/plugin reset-defaults`) brings removed defaults back and replaces
//! outdated ones; edited ones only with `force`.
//!
//! A lockfile that does not parse is moved aside as `lock.json.bad` and
//! rebuilt: a folder that is a default as shipped is recorded as that
//! default again, and a default's folder without `init.luau` (emptied or
//! half removed) is repaired, not taken for an edit.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A default plugin, as `plugins/<name>/` has it: its name,
/// version, what it needs, and every file (`init.luau`, `plugin.toml`, any
/// others), byte for byte.
pub struct Default {
    pub name: &'static str,
    pub version: &'static str,
    pub requires: &'static [&'static str],
    pub files: &'static [(&'static str, &'static [u8])],
}

// `DEFAULTS`: every registry plugin whose `plugin.toml` says
// `default = true`, embedded by `build.rs`.
include!(concat!(env!("OUT_DIR"), "/defaults.rs"));

/// How long resets wait for a plugin command (`h7pkg`) that holds the
/// plugin folder.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long seeding at start waits: a client gives up on a server that
/// does not answer in 20 s. Seeding left undone is done once the folder
/// is free ([`retry_pending`]).
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Seeding was left undone at start.
static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Seeds at server start, waiting at most [`START_WAIT`] for a plugin
/// command; when it runs longer, seeding is left for [`retry_pending`].
pub fn seed_at_start(home: &Path) -> io::Result<Report> {
    match seed_waiting(home, START_WAIT) {
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(vec![
                "a plugin command holds the plugin folder: seeding waits for it".into(),
            ])
        }
        other => other,
    }
}

/// Seeds now if it was left undone at start and the folder is free.
pub fn retry_pending(home: &Path) {
    if !PENDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    match seed_waiting(home, std::time::Duration::ZERO) {
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
        done => {
            PENDING.store(false, std::sync::atomic::Ordering::Relaxed);
            match done {
                Ok(report) => (report.into_iter())
                    .for_each(|l| crate::log::write(format!("default plugins: {l}"))),
                Err(e) => crate::log::write(format!("cannot install the default plugins: {e}")),
            }
        }
    }
}

/// Where a lockfile entry came from.
pub const FROM_DEFAULTS: &str = "default";

/// `<home>/scripts/lock.json`: what is installed, and the defaults the
/// user removed.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Lock {
    #[serde(default = "lock_version")]
    pub version: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Entry>,
    /// Defaults the user removed: seeding never brings them back.
    #[serde(default)]
    pub removed: Vec<String>,
    /// Keys a newer H7 wrote, kept as they are.
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// A lockfile without `version` is the first format.
fn lock_version() -> u32 {
    1
}

/// The lockfile format this H7 writes. Version 2 adds optional fields per
/// entry (`explicit`, `installed_at`, `pinned`, `dependencies`, `commit`,
/// `api`, `registry`); a version-1 reader ignores them and keeps them.
pub const LOCK_VERSION: u32 = 2;

/// What a version-1 lock is read as: an installed plugin that is not a
/// default was asked for by the user (a version-1 lock cannot tell), at an
/// unknown time.
pub const UNKNOWN_TIME: &str = "1970-01-01T00:00:00Z";

/// Fields of an entry that describe where its files came from: they go
/// when the files are replaced (a `pinned` default is never replaced by
/// seeding; a reset unpins it).
const OF_THE_FILES: &[&str] = &["commit", "registry", "dependencies", "api", "pinned"];

impl Lock {
    /// A version-1 lock, as version 2.
    pub(crate) fn upgrade(&mut self) {
        if self.version >= LOCK_VERSION {
            return;
        }
        for entry in self.plugins.values_mut() {
            if entry.source != FROM_DEFAULTS {
                entry.other.entry("explicit".into()).or_insert(true.into());
            }
            (entry.other.entry("installed_at".into())).or_insert(UNKNOWN_TIME.into());
        }
        self.version = LOCK_VERSION;
    }

    /// Records `name` as `fresh` describes it, keeping what the old entry
    /// had that is not about its old files (fields a newer H7 wrote, say).
    pub fn record(&mut self, name: String, fresh: Entry) {
        let mut entry = fresh;
        let mut when = now_utc();
        if let Some(old) = self.plugins.remove(&name) {
            let mut kept = old.other;
            kept.retain(|k, _| !OF_THE_FILES.contains(&k.as_str()));
            kept.extend(std::mem::take(&mut entry.other));
            entry.other = kept;
            // Written by an older H7: when is unknown.
            when = UNKNOWN_TIME.into();
        }
        (entry.other.entry("installed_at".into())).or_insert(when.into());
        self.plugins.insert(name, entry);
    }
}

impl Entry {
    /// Kept at the version it has: seeding leaves it alone.
    pub fn pinned(&self) -> bool {
        self.other.get("pinned").and_then(|v| v.as_bool()) == Some(true)
    }
}

/// The time now as `2026-12-18T03:04:05Z`.
fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    utc(secs)
}

/// Seconds since 1970 as an RFC 3339 time in UTC.
fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    #[serde(default)]
    pub version: String,
    /// [`hash_dir`] of the files as installed.
    #[serde(default)]
    pub hash: String,
    /// `default` (seeded from the binary) or `registry`.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// The user's plugin folder: loose scripts and plugin folders.
pub fn plugins_dir(home: &Path) -> PathBuf {
    home.join("scripts")
}

/// A plugin of the user's own with that name, as a folder or a file.
fn users_own(home: &Path, name: &str) -> bool {
    let dir = plugins_dir(home);
    dir.join(name).exists() || dir.join(format!("{name}.luau")).exists()
}

fn lock_path(home: &Path) -> PathBuf {
    plugins_dir(home).join("lock.json")
}

/// The lockfile; a missing one is empty.
/// A version-1 lock is read as version 2.
pub fn read_lock(home: &Path) -> io::Result<Lock> {
    match fs::read_to_string(lock_path(home)) {
        Ok(text) => {
            let mut lock: Lock = serde_json::from_str(&text).map_err(io::Error::other)?;
            lock.upgrade();
            Ok(lock)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        }),
        Err(e) => Err(e),
    }
}

/// The lockfile for seeding: one that does not parse is moved aside as
/// `lock.json.bad` and seeding starts from an empty one, with a line for
/// the report saying so.
fn read_lock_or_recover(home: &Path) -> io::Result<(Lock, Option<String>)> {
    match read_lock(home) {
        Ok(lock) => Ok((lock, None)),
        Err(e) if matches!(e.kind(), io::ErrorKind::Other | io::ErrorKind::InvalidData) => {
            let bad = plugins_dir(home).join("lock.json.bad");
            fs::rename(lock_path(home), &bad)?;
            let lock = Lock {
                version: LOCK_VERSION,
                ..Lock::default()
            };
            let note = format!(
                "lock.json could not be read ({e}): it is now lock.json.bad, and a new one was made"
            );
            Ok((lock, Some(note)))
        }
        Err(e) => Err(e),
    }
}

/// Writes the lockfile whole (see [`h7_core::atomic`]): a reader, or a
/// crash, never leaves half of it, and a full disk shows as for any
/// write. Called with the plugins lock held, so the temporary files of
/// lockfile writers killed before their rename are removed first.
pub fn write_lock(home: &Path, lock: &Lock) -> io::Result<()> {
    let path = lock_path(home);
    fs::create_dir_all(plugins_dir(home))?;
    remove_lock_temps(&plugins_dir(home));
    let mut text = serde_json::to_string_pretty(lock).map_err(io::Error::other)?;
    text.push('\n');
    h7_core::atomic::write(&path, text.as_bytes())
}

/// Removes the lockfile's temporary files in `dir` that killed writers
/// of this server left: `lock.json.<pid>-<n>.tmp`, and
/// `lock.json.<pid>.<n>.tmp` of earlier versions. No other file.
fn remove_lock_temps(dir: &Path) {
    h7_core::atomic::remove_temps(dir, |name| name == "lock.json");
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let earlier = (name.strip_prefix("lock.json."))
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(pid, n)| digits(pid) && digits(n));
        if earlier {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A default's folder that has no `init.luau`: emptied or half removed,
/// not edited. A folder with `src/init.luau` (the schema 3 layout: a
/// default the user ported in place, or one `h7 plugin migrate` moved) is
/// an edit, kept as the user's.
pub(crate) fn damaged(dir: &Path) -> bool {
    dir.is_dir() && !dir.join("init.luau").is_file() && !dir.join("src/init.luau").is_file()
}

/// A plugin's content hash: SHA-256 over its files, sorted by their path
/// relative to the plugin folder (`/`-separated). Each file adds
/// `<path>\0<sha256 of its bytes>\n`, with CRLF line ends read as LF so a
/// checkout's line ends do not count as an edit. The Python handler and
/// `scripts/registry.py` compute the same.
pub fn hash_files(files: &[(String, Vec<u8>)]) -> String {
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut all = Sha256::new();
    for (path, bytes) in sorted {
        let text = lf(bytes);
        all.update(path.as_bytes());
        all.update(b"\0");
        all.update(format!("{:x}", Sha256::digest(&text)).as_bytes());
        all.update(b"\n");
    }
    format!("{:x}", all.finalize())
}

fn lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Whether a file at `rel` (`/`-separated) is clutter, not plugin code:
/// under a hidden or generated folder, hidden itself (`.DS_Store`,
/// `.init.luau.swp`), `Thumbs.db`, `desktop.ini` or a backup
/// (`init.luau~`). The registry refuses such files, so no plugin has one;
/// one that appears later is not an edit. The Python handler skips the
/// same.
pub fn clutter(rel: &str) -> bool {
    rel.split('/').any(|part| {
        let lower = part.to_ascii_lowercase();
        part.starts_with('.')
            || part.ends_with('~')
            || matches!(lower.as_str(), "thumbs.db" | "desktop.ini" | "__pycache__")
    })
}

/// [`hash_files`] of every file under `dir`, clutter left out (see
/// [`clutter`]).
pub fn hash_dir(dir: &Path) -> io::Result<String> {
    let mut files = Vec::new();
    collect(dir, "", &mut files)?;
    Ok(hash_files(&files))
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}{name}");
        let kind = entry.file_type()?;
        if clutter(&rel) {
            continue;
        }
        if kind.is_dir() {
            collect(&entry.path(), &format!("{rel}/"), files)?;
        } else if kind.is_file() {
            files.push((rel, fs::read(entry.path())?));
        }
    }
    Ok(())
}

impl Default {
    /// The files H7 installs for it, as the registry has them.
    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.to_string(), bytes.to_vec()))
            .collect()
    }

    fn entry(&self) -> Entry {
        Entry {
            version: self.version.into(),
            hash: hash_files(&self.files()),
            source: FROM_DEFAULTS.into(),
            requires: self.requires.iter().map(|r| r.to_string()).collect(),
            other: BTreeMap::new(),
        }
    }

    /// Replaces its folder with the shipped files. They are written into
    /// `<home>/.seeding` first and the folder is swapped in whole, so a
    /// failure or a kill midway leaves the old folder as it was, never a
    /// half one that later reads as edited by the user.
    fn install(&self, home: &Path) -> io::Result<()> {
        let dir = plugins_dir(home).join(self.name);
        let seeding = home.join(".seeding");
        let pid = std::process::id();
        let staged = seeding.join(format!("{}-{pid}", self.name));
        let old = seeding.join(format!("old-{}-{pid}", self.name));
        let _ = fs::remove_dir_all(&staged);
        let _ = fs::remove_dir_all(&old);
        let written = (|| {
            fs::create_dir_all(&staged)?;
            for (path, bytes) in self.files() {
                let path = staged.join(path);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(path, bytes)?;
            }
            fs::create_dir_all(plugins_dir(home))
        })();
        let swapped = written.and_then(|()| {
            if dir.exists() {
                rename(&dir, &old)?;
            }
            rename(&staged, &dir).inspect_err(|_| {
                if old.exists() {
                    let _ = rename(&old, &dir);
                }
            })
        });
        let _ = fs::remove_dir_all(&staged);
        if swapped.is_ok() {
            let _ = fs::remove_dir_all(&old);
        }
        let _ = fs::remove_dir(&seeding);
        swapped
    }
}

/// Renames `from` to `to`, trying again for a moment on Windows while
/// another program (a scanner, an indexer) has a file open.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if cfg!(windows) && tries < 10 && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether `<home>/scripts/<name>` is H7's default plugin `name` as this
/// H7 ships it: `lock.json` says it came from the defaults, and its files
/// hash as shipped. An edited one, or one of that name from a registry,
/// is not; nor is one a loose `<name>.luau` beside it shadows (that file is
/// what loads under the name).
pub fn default_intact(home: &Path, name: &str) -> bool {
    let Some(shipped) = DEFAULTS.iter().find(|d| d.name == name) else {
        return false;
    };
    if plugins_dir(home).join(format!("{name}.luau")).exists() {
        return false;
    }
    let Ok(lock) = read_lock(home) else {
        return false;
    };
    let from_defaults = (lock.plugins.get(name)).is_some_and(|e| e.source == FROM_DEFAULTS);
    from_defaults
        && hash_dir(&plugins_dir(home).join(name)).is_ok_and(|h| h == hash_files(&shipped.files()))
}

/// What seeding did, one line per plugin it touched.
pub type Report = Vec<String>;

/// Installs the defaults the user has not removed, and updates unedited
/// ones. Never overwrites an edit.
pub fn seed(home: &Path) -> io::Result<Report> {
    seed_waiting(home, LOCK_WAIT)
}

fn seed_waiting(home: &Path, wait: std::time::Duration) -> io::Result<Report> {
    seed_from(home, wait, DEFAULTS)
}

/// [`seed_waiting`] with `defaults` as the shipped ones (tests give
/// their own, as of a version whose defaults need others).
fn seed_from(home: &Path, wait: std::time::Duration, defaults: &[Default]) -> io::Result<Report> {
    let _one = h7_core::plugins_lock::exclusive(home, wait)?;
    let (mut lock, note) = read_lock_or_recover(home)?;
    let mut report: Report = note.into_iter().collect();
    // A plugin change killed part-way is undone first, so a folder it
    // moved aside is not taken for one the user deleted.
    report.extend(crate::pkg::engine::place::recover(home, &lock).map_err(io::Error::other)?);
    let mut changed = !lock_path(home).exists();
    let mut failed = None;
    for plugin in defaults {
        let name = plugin.name.to_string();
        if lock.removed.contains(&name) {
            continue;
        }
        let dir = plugins_dir(home).join(plugin.name);
        let shipped = plugin.entry();
        // A default it needs that the user removed stays removed: it is
        // not installed or updated without it.
        let missing = (plugin.requires.iter()).find(|r| lock.removed.iter().any(|n| n == *r));
        if lock.plugins.get(&name).is_some_and(Entry::pinned) && dir.exists() {
            // Kept at the version the user rolled back to (deleted, it
            // is a removal like any other).
            if damaged(&dir) {
                report.push(format!(
                    "{name} is pinned but has no init.luau: \
                     /plugin reset-defaults {name} restores it"
                ));
            }
            continue;
        }
        match lock.plugins.get(&name) {
            None if users_own(home, plugin.name) => {
                // The user's own plugin of that name, theirs to keep;
                // unless it is this default as shipped (its record lost).
                if dir.is_dir() && hash_dir(&dir).is_ok_and(|h| h == shipped.hash) {
                    lock.record(name.clone(), shipped);
                    report.push(format!("recorded {name} as a default again"));
                    changed = true;
                }
            }
            None if missing.is_some() => {
                let need = missing.copied().unwrap_or_default();
                report.push(format!(
                    "not installing {name}: it needs {need}, which was removed \
                     (/plugin reset-defaults {name} brings both)"
                ));
            }
            None => {
                if let Err(e) = plugin.install(home) {
                    failed = Some(e);
                    break;
                }
                lock.record(name.clone(), shipped);
                report.push(format!("installed {name}"));
                changed = true;
            }
            Some(entry) if entry.source != FROM_DEFAULTS => {}
            Some(_) if !dir.exists() => {
                // Deleted by hand: a removal like any other.
                lock.plugins.remove(&name);
                lock.removed.push(name.clone());
                report.push(format!("{name} was removed; it stays removed"));
                changed = true;
            }
            Some(_) if damaged(&dir) => {
                if let Err(e) = plugin.install(home) {
                    failed = Some(e);
                    break;
                }
                lock.record(name.clone(), shipped);
                report.push(format!("repaired {name}"));
                changed = true;
            }
            Some(entry) => {
                let on_disk = match hash_dir(&dir) {
                    Ok(hash) => hash,
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                };
                if on_disk != entry.hash {
                    continue;
                }
                if on_disk != shipped.hash
                    && let Some(need) = missing
                {
                    report.push(format!(
                        "not updating {name}: it now needs {need}, which was removed \
                         (/plugin reset-defaults {name} brings both)"
                    ));
                } else if on_disk != shipped.hash {
                    if let Err(e) = plugin.install(home) {
                        failed = Some(e);
                        break;
                    }
                    lock.record(name.clone(), shipped);
                    report.push(format!("updated {name}"));
                    changed = true;
                }
            }
        }
    }
    // What was installed is recorded even when a later one failed:
    // otherwise its new files would read as edited by the user.
    if changed {
        write_lock(home, &lock)?;
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(report),
    }
}

/// Brings the defaults named (all with none) back as shipped: removed ones
/// return and outdated ones are replaced. An edited one, or a plugin of
/// the user's own with that name, is replaced only with `force`; a loose
/// `<name>.luau` of the user's own (which would load instead of the
/// default) is then moved aside to `<name>.luau.bak`. A damaged one (no
/// `init.luau`) is replaced always.
pub fn reset(home: &Path, names: &[String], force: bool) -> io::Result<Report> {
    reset_from(home, names, force, DEFAULTS)
}

/// [`reset`] with `defaults` as the shipped ones.
fn reset_from(
    home: &Path,
    names: &[String],
    force: bool,
    defaults: &[Default],
) -> io::Result<Report> {
    for name in names {
        if !defaults.iter().any(|d| d.name == name) {
            let all: Vec<&str> = defaults.iter().map(|d| d.name).collect();
            return Err(io::Error::other(format!(
                "{name} is not a default plugin (they are {})",
                all.join(", ")
            )));
        }
    }
    let _one = h7_core::plugins_lock::exclusive(home, LOCK_WAIT)?;
    let (mut lock, note) = read_lock_or_recover(home)?;
    let mut report: Report = note.into_iter().collect();
    // A plugin change killed part-way is undone first, so a folder it
    // moved aside is not taken for one the user deleted.
    report.extend(crate::pkg::engine::place::recover(home, &lock).map_err(io::Error::other)?);
    // The named ones (all with none), then the defaults the ones brought
    // back need, and so on.
    let mut wanted: Vec<String> = names.to_vec();
    let mut done: Vec<String> = Vec::new();
    loop {
        let mut needed = Vec::new();
        for plugin in defaults {
            let name = plugin.name.to_string();
            if done.contains(&name) || !(names.is_empty() || wanted.contains(&name)) {
                continue;
            }
            done.push(name.clone());
            let named = names.is_empty() || names.contains(&name);
            let dir = plugins_dir(home).join(plugin.name);
            if !named
                && lock.plugins.get(&name).is_some_and(Entry::pinned)
                && dir.exists()
                && !damaged(&dir)
            {
                // Needed by one brought back, and there: kept as pinned.
                needed.extend(plugin.requires.iter().map(|r| r.to_string()));
                continue;
            }
            if reset_one(home, plugin, &mut lock, &mut report, force)? {
                needed.extend(plugin.requires.iter().map(|r| r.to_string()));
            }
        }
        needed.retain(|n| !done.contains(n));
        if names.is_empty() || needed.is_empty() {
            break;
        }
        wanted = needed;
    }
    write_lock(home, &lock)?;
    if report.is_empty() {
        report.push("the default plugins are as shipped".into());
    }
    Ok(report)
}

/// [`reset`] for one default: true if it is now there as shipped, false
/// if the user's own files were kept.
fn reset_one(
    home: &Path,
    plugin: &Default,
    lock: &mut Lock,
    report: &mut Report,
    force: bool,
) -> io::Result<bool> {
    let name = plugin.name.to_string();
    let dir = plugins_dir(home).join(plugin.name);
    let shipped = plugin.entry();
    let loose = plugins_dir(home).join(format!("{name}.luau"));
    if loose.exists() {
        if !force {
            report.push(format!(
                "kept {name}: your {name}.luau loads instead of it (--force moves it aside)"
            ));
            return Ok(false);
        }
        let aside = set_aside(&loose)?;
        let aside = aside.file_name().unwrap_or_default().to_string_lossy();
        report.push(format!("moved {name}.luau to {aside}"));
    }
    if dir.exists() && !force && !damaged(&dir) {
        let on_disk = hash_dir(&dir)?;
        let known = lock.plugins.get(&name).map(|e| e.hash.as_str());
        if on_disk == shipped.hash {
            lock.removed.retain(|r| r != &name);
            lock.record(name, shipped);
            return Ok(true);
        }
        if known != Some(on_disk.as_str()) {
            report.push(format!(
                "kept {name}: its files were changed (--force replaces them)"
            ));
            return Ok(false);
        }
    }
    plugin.install(home)?;
    lock.removed.retain(|r| r != &name);
    lock.record(name.clone(), shipped);
    report.push(format!("restored {name}"));
    Ok(true)
}

/// Renames `file` to `<file>.bak` (or `.bak2`, `.bak3`... if taken), so
/// it no longer loads; the new path.
fn set_aside(file: &Path) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let suffix = if n == 1 { String::new() } else { n.to_string() };
        let mut aside = file.as_os_str().to_owned();
        aside.push(format!(".bak{suffix}"));
        let aside = PathBuf::from(aside);
        if !aside.exists() {
            fs::rename(file, &aside)?;
            return Ok(aside);
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Where a default keeps its entry: `init.luau`, or `src/init.luau`
    /// for one on the plugin API v2 (schema 3).
    fn entry_file(name: &str) -> &'static str {
        let plugin = DEFAULTS.iter().find(|d| d.name == name).unwrap();
        if plugin.files.iter().any(|(p, _)| *p == "init.luau") {
            "init.luau"
        } else {
            "src/init.luau"
        }
    }

    /// A default's entry file, as shipped.
    fn code(name: &str) -> String {
        let plugin = DEFAULTS.iter().find(|d| d.name == name).unwrap();
        let (_, bytes) = plugin
            .files
            .iter()
            .find(|(p, _)| *p == entry_file(name))
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn installed(home: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(plugins_dir(home))
            .unwrap()
            .filter_map(|e| e.ok())
            // A ported default (schema 3) keeps its entry point in src/.
            .filter(|e| {
                let dir = e.path();
                dir.join("init.luau").is_file() || dir.join("src/init.luau").is_file()
            })
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_hash_ignores_line_ends_and_file_order() {
        // The same vector is in tools/h7pkg/tests: both sides must agree.
        let files = vec![
            ("init.luau".to_string(), b"return 1\n".to_vec()),
            ("lib/a.luau".to_string(), b"x\r\ny\n".to_vec()),
        ];
        let expected = "ed399986d0afd193f0244fbab6f99fc88b27bcbfb1304bf2e9a11257cc9a180d";
        let hash = hash_files(&files);
        let mut reversed = files.clone();
        reversed.reverse();
        reversed[0].1 = b"x\ny\n".to_vec();
        assert_eq!(hash, hash_files(&reversed));
        assert_eq!(hash, expected);
    }

    #[test]
    fn the_first_run_installs_every_default_and_records_it() {
        let home = home();
        let report = seed(home.path()).unwrap();
        assert_eq!(report.len(), DEFAULTS.len());
        let mut all: Vec<String> = DEFAULTS.iter().map(|d| d.name.to_string()).collect();
        all.sort();
        assert_eq!(installed(home.path()), all);
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.plugins.len(), DEFAULTS.len());
        let motion = &lock.plugins["motion"];
        assert_eq!(motion.source, "default");
        assert_eq!(
            motion.hash,
            hash_dir(&plugins_dir(home.path()).join("motion")).unwrap()
        );
        // What each needs (`requires`), as its manifest says.
        for d in DEFAULTS {
            assert_eq!(lock.plugins[d.name].requires, d.requires, "{}", d.name);
        }
        // Again: nothing to do.
        assert_eq!(seed(home.path()).unwrap(), Report::new());
    }

    #[test]
    fn seeding_again_keeps_edits_and_removals() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        let edited = plugins.join("themes").join(entry_file("themes"));
        fs::write(&edited, "-- mine\n").unwrap();
        fs::remove_dir_all(plugins.join("saver")).unwrap();
        let report = seed(home.path()).unwrap();
        assert_eq!(report, ["saver was removed; it stays removed"]);
        assert_eq!(fs::read_to_string(&edited).unwrap(), "-- mine\n");
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.removed, ["saver"]);
        assert!(!lock.plugins.contains_key("saver"));
        assert_eq!(seed(home.path()).unwrap(), Report::new());
        assert!(!plugins.join("saver").exists());
    }

    #[test]
    fn the_lockfile_is_written_whole_and_killed_writers_temps_go() {
        let home = home();
        let dir = plugins_dir(home.path());
        fs::create_dir_all(&dir).unwrap();
        // Left by writers killed before their rename, this version's and
        // an earlier one's; the others are not this server's.
        let ours = ["lock.json.41-0.tmp", "lock.json.42.7.tmp"];
        let theirs = [
            "lock.json.43-ab12cd34.tmp",
            "notes.json.44-0.tmp",
            "lock.json.x.1.tmp",
        ];
        for name in ours.iter().chain(&theirs) {
            fs::write(dir.join(name), "{").unwrap();
        }
        let lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        write_lock(home.path(), &lock).unwrap();
        assert_eq!(read_lock(home.path()).unwrap().version, LOCK_VERSION);
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        let mut want: Vec<String> = theirs.iter().map(|s| s.to_string()).collect();
        want.push("lock.json".into());
        want.sort();
        assert_eq!(left, want);
    }

    /// manager as H7 0.4 shipped it, in plugin API v1 (its fixture for
    /// `h7 plugin migrate`): init.luau, then plugin.toml.
    fn v1_manager() -> &'static [(&'static str, &'static [u8])] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/migrate-v1/manager");
        let read = |name: &str| -> &'static [u8] { fs::read(dir.join(name)).unwrap().leak() };
        vec![
            ("init.luau", read("init.luau")),
            ("plugin.toml", read("plugin.toml")),
        ]
        .leak()
    }

    /// The defaults with manager still a v1 one: every default ships as v2
    /// code now, but a home seeded by an older H7 still holds v1 ones.
    fn with_v1_manager() -> Vec<Default> {
        let v1 = v1_manager();
        (DEFAULTS.iter())
            .map(|d| Default {
                name: d.name,
                version: if d.name == "manager" {
                    "0.4.0"
                } else {
                    d.version
                },
                requires: d.requires,
                files: if d.name == "manager" { v1 } else { d.files },
            })
            .collect()
    }

    #[test]
    fn a_migrated_default_is_kept_by_the_next_seed() {
        let defaults = with_v1_manager();
        let seed = |home: &Path| seed_from(home, LOCK_WAIT, &defaults);
        let home = home();
        seed(home.path()).unwrap();
        // A v1 default (the v2 ones need no migrating).
        let dir = plugins_dir(home.path()).join("manager");
        let init = dir.join("init.luau");
        let shipped = String::from_utf8(v1_manager()[0].1.to_vec()).unwrap();
        let edited = format!("{shipped}\n-- mine\n");
        fs::write(&init, &edited).unwrap();
        crate::migrate::migrate(&dir, None).unwrap();
        assert!(!init.exists() && dir.join("src/init.luau").is_file());
        let migrated = fs::read_to_string(dir.join("src/init.luau")).unwrap();
        assert!(migrated.contains("-- mine"));

        assert_eq!(seed(home.path()).unwrap(), Report::new());
        assert!(!init.exists(), "not reinstalled");
        assert_eq!(
            fs::read_to_string(dir.join("src/init.luau")).unwrap(),
            migrated
        );
        // reset-defaults keeps it too, unless forced.
        let report = reset_from(home.path(), &["manager".to_string()], false, &defaults).unwrap();
        assert!(!init.exists(), "{report:?}");
    }

    // An update deleted the folder, then wrote file by file: a failure
    // midway left a half folder that every later start took for an edit.
    #[test]
    fn a_failed_update_leaves_the_old_folder_whole() {
        let home = home();
        seed(home.path()).unwrap();
        let all = installed(home.path());
        let plugins = plugins_dir(home.path());
        let mut lock = read_lock(home.path()).unwrap();
        fs::write(
            plugins.join("motion").join(entry_file("motion")),
            "-- old\n",
        )
        .unwrap();
        let old = hash_dir(&plugins.join("motion")).unwrap();
        lock.plugins.get_mut("motion").unwrap().hash = old.clone();
        write_lock(home.path(), &lock).unwrap();
        // Nothing can be staged: the update fails before the swap.
        fs::write(home.path().join(".seeding"), "").unwrap();
        seed(home.path()).unwrap_err();
        assert_eq!(hash_dir(&plugins.join("motion")).unwrap(), old);
        fs::remove_file(home.path().join(".seeding")).unwrap();
        assert_eq!(seed(home.path()).unwrap(), ["updated motion"]);
        assert_eq!(installed(home.path()), all);
        assert!(!home.path().join(".seeding").exists());
    }

    #[test]
    fn an_unedited_outdated_default_is_updated_and_an_edited_one_is_not() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        // As if an older H7 had installed both.
        let mut lock = read_lock(home.path()).unwrap();
        for name in ["motion", "agents"] {
            fs::write(plugins.join(name).join("init.luau"), "-- old\n").unwrap();
            let hash = hash_dir(&plugins.join(name)).unwrap();
            lock.plugins.get_mut(name).unwrap().hash = hash;
        }
        write_lock(home.path(), &lock).unwrap();
        fs::write(plugins.join("agents/init.luau"), "-- old, and mine\n").unwrap();
        assert_eq!(seed(home.path()).unwrap(), ["updated motion"]);
        let motion = fs::read_to_string(plugins.join("motion").join(entry_file("motion"))).unwrap();
        assert_eq!(motion, code("motion"));
        assert_eq!(
            fs::read_to_string(plugins.join("agents/init.luau")).unwrap(),
            "-- old, and mine\n"
        );
    }

    #[test]
    fn a_users_own_plugin_with_a_defaults_name_is_left_alone() {
        let home = home();
        let mine = plugins_dir(home.path()).join("themes");
        fs::create_dir_all(&mine).unwrap();
        fs::write(mine.join("init.luau"), "-- my themes\n").unwrap();
        let report = seed(home.path()).unwrap();
        assert!(!report.contains(&"installed themes".to_string()));
        assert_eq!(
            fs::read_to_string(mine.join("init.luau")).unwrap(),
            "-- my themes\n"
        );
        assert!(
            !read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("themes")
        );

        // A loose script of a default's name is the user's own too.
        let home = self::home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        fs::write(plugins_dir(home.path()).join("status.luau"), "-- mine\n").unwrap();
        seed(home.path()).unwrap();
        assert!(!plugins_dir(home.path()).join("status").exists());
        assert!(
            !read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("status")
        );
    }

    #[test]
    fn reset_brings_back_removed_defaults_and_replaces_edits_only_with_force() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        fs::remove_dir_all(plugins.join("saver")).unwrap();
        seed(home.path()).unwrap();
        fs::write(
            plugins.join("themes").join(entry_file("themes")),
            "-- mine\n",
        )
        .unwrap();

        let report = reset(home.path(), &[], false).unwrap();
        assert_eq!(
            report,
            [
                "restored saver",
                "kept themes: its files were changed (--force replaces them)"
            ]
        );
        let lock = read_lock(home.path()).unwrap();
        assert!(lock.removed.is_empty());
        assert!(lock.plugins.contains_key("saver"));

        let report = reset(home.path(), &["themes".into()], true).unwrap();
        assert_eq!(report, ["restored themes"]);
        assert_eq!(
            fs::read_to_string(plugins.join("themes").join(entry_file("themes"))).unwrap(),
            code("themes")
        );
        assert!(reset(home.path(), &["nope".into()], false).is_err());
        assert_eq!(
            reset(home.path(), &[], false).unwrap(),
            ["the default plugins are as shipped"]
        );
    }

    #[test]
    fn reset_keeps_a_loose_script_of_a_defaults_name_and_moves_it_aside_with_force() {
        let home = home();
        let plugins = plugins_dir(home.path());
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("status.luau"), "-- mine\n").unwrap();

        let report = reset(home.path(), &["status".into()], false).unwrap();
        assert_eq!(
            report,
            ["kept status: your status.luau loads instead of it (--force moves it aside)"]
        );
        assert!(!plugins.join("status").exists());
        assert!(
            !read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("status")
        );

        let report = reset(home.path(), &["status".into()], true).unwrap();
        // Status 0.5 (the plugin API v2) needs no other plugin.
        assert_eq!(
            report,
            ["moved status.luau to status.luau.bak", "restored status"]
        );
        assert!(!plugins.join("status.luau").exists());
        assert_eq!(
            fs::read_to_string(plugins.join("status.luau.bak")).unwrap(),
            "-- mine\n"
        );
        assert!(plugins.join("status").exists());
        assert!(
            read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("status")
        );
    }

    // A lock.json that did not parse stopped every seed and every reset
    // for good; deleting it made every default the user's own.
    #[test]
    fn a_lockfile_that_does_not_parse_is_set_aside_and_rebuilt() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        fs::write(
            plugins.join("themes").join(entry_file("themes")),
            "-- mine\n",
        )
        .unwrap();
        fs::write(lock_path(home.path()), "{\"plugins\": {").unwrap();
        let report = seed(home.path()).unwrap();
        assert!(
            report[0].starts_with("lock.json could not be read"),
            "{report:?}"
        );
        assert!(plugins.join("lock.json.bad").is_file());
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.plugins.len(), DEFAULTS.len() - 1);
        assert_eq!(lock.plugins["motion"].source, FROM_DEFAULTS);
        assert!(!lock.plugins.contains_key("themes"));
        assert_eq!(
            fs::read_to_string(plugins.join("themes").join(entry_file("themes"))).unwrap(),
            "-- mine\n"
        );
        assert_eq!(seed(home.path()).unwrap(), Report::new());

        // Deleted: the defaults on disk are recorded as defaults again.
        fs::remove_file(lock_path(home.path())).unwrap();
        seed(home.path()).unwrap();
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.plugins["saver"].source, FROM_DEFAULTS);
        assert!(!lock.plugins.contains_key("themes"));
    }

    #[test]
    fn an_entry_without_hash_or_source_still_reads() {
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        fs::write(
            lock_path(home.path()),
            r#"{"version":1,"plugins":{"mine":{"version":"1"}}}"#,
        )
        .unwrap();
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.plugins["mine"].source, "");
        seed(home.path()).unwrap();
        assert!(read_lock(home.path()).unwrap().plugins.contains_key("mine"));
    }

    // An emptied folder (a remove that stopped half way) counted as an
    // edit and was never updated again.
    #[test]
    fn a_default_without_its_init_is_repaired() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        fs::remove_file(plugins.join("motion").join(entry_file("motion"))).unwrap();
        assert_eq!(seed(home.path()).unwrap(), ["repaired motion"]);
        assert_eq!(
            fs::read_to_string(plugins.join("motion").join(entry_file("motion"))).unwrap(),
            code("motion")
        );
        fs::remove_file(plugins.join("motion").join(entry_file("motion"))).unwrap();
        assert_eq!(
            reset(home.path(), &["motion".into()], false).unwrap(),
            ["restored motion"]
        );
    }

    // A default ported in place to the schema 3 layout (src/init.luau)
    // was taken for damage: startup and reset-defaults wrote over it.
    #[test]
    fn a_default_ported_to_the_src_layout_is_kept() {
        let defaults = with_v1_manager();
        let seed = |home: &Path| seed_from(home, LOCK_WAIT, &defaults);
        let home = home();
        seed(home.path()).unwrap();
        // A v1 default, ported by hand.
        let manager = plugins_dir(home.path()).join("manager");
        fs::create_dir_all(manager.join("src")).unwrap();
        fs::rename(manager.join("init.luau"), manager.join("src/init.luau")).unwrap();
        fs::write(
            manager.join("plugin.toml"),
            "schema = 3\nname = \"manager\"\n",
        )
        .unwrap();
        let ported = hash_dir(&manager).unwrap();
        assert_eq!(seed(home.path()).unwrap(), Report::new());
        assert_eq!(
            reset_from(home.path(), &["manager".into()], false, &defaults).unwrap(),
            ["kept manager: its files were changed (--force replaces them)"]
        );
        assert_eq!(hash_dir(&manager).unwrap(), ported);
        assert!(!manager.join("init.luau").exists());
    }

    #[test]
    fn clutter_in_a_defaults_folder_does_not_stop_its_updates() {
        // A .DS_Store or Thumbs.db counted as an edit, so the default was
        // never updated again.
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        let motion = plugins.join("motion");
        let mut lock = read_lock(home.path()).unwrap();
        fs::write(motion.join(entry_file("motion")), "-- old\n").unwrap();
        lock.plugins.get_mut("motion").unwrap().hash = hash_dir(&motion).unwrap();
        write_lock(home.path(), &lock).unwrap();
        for junk in [
            ".DS_Store",
            "Thumbs.db",
            "desktop.ini",
            "init.luau~",
            ".git/HEAD",
        ] {
            let path = motion.join(junk);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "junk").unwrap();
        }
        assert_eq!(seed(home.path()).unwrap(), ["updated motion"]);
        assert_eq!(
            fs::read_to_string(motion.join(entry_file("motion"))).unwrap(),
            code("motion")
        );
        assert!(clutter("lib/.a.luau.swp") && clutter("__pycache__/x.pyc"));
        assert!(!clutter("lib/a.luau") && !clutter("plugin.toml"));
    }

    /// The defaults, with `name` needing `needs`: no default shipped now
    /// needs another (saver, working and thinking, which needed motion,
    /// are plugin API v2 ones), but a later one may.
    fn needing(name: &str, needs: &'static [&'static str]) -> Vec<Default> {
        assert!(DEFAULTS.iter().any(|d| d.name == name), "{name}");
        (DEFAULTS.iter())
            .map(|d| Default {
                name: d.name,
                version: d.version,
                requires: if d.name == name { needs } else { d.requires },
                files: d.files,
            })
            .collect()
    }

    #[test]
    fn a_default_comes_back_with_the_defaults_it_needs() {
        let defaults = needing("thinking", &["motion"]);
        let seed = |home: &Path| seed_from(home, LOCK_WAIT, &defaults);
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        for name in ["motion", "thinking"] {
            fs::remove_dir_all(plugins.join(name)).unwrap();
        }
        seed(home.path()).unwrap();
        let report = reset_from(home.path(), &["thinking".into()], false, &defaults).unwrap();
        assert_eq!(report, ["restored thinking", "restored motion"]);
        let lock = read_lock(home.path()).unwrap();
        assert!(
            !lock
                .removed
                .iter()
                .any(|r| r == "motion" || r == "thinking")
        );
        assert!(plugins.join("motion").join(entry_file("motion")).is_file());
    }

    #[test]
    fn a_default_that_needs_a_removed_one_is_not_installed() {
        let defaults = needing("thinking", &["motion"]);
        let seed = |home: &Path| seed_from(home, LOCK_WAIT, &defaults);
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        for name in ["motion", "thinking"] {
            fs::remove_dir_all(plugins.join(name)).unwrap();
        }
        seed(home.path()).unwrap();
        // As if this H7 brought thinking for the first time.
        let mut lock = read_lock(home.path()).unwrap();
        lock.removed.retain(|r| r != "thinking");
        write_lock(home.path(), &lock).unwrap();
        let report = seed(home.path()).unwrap();
        assert_eq!(
            report,
            [
                "not installing thinking: it needs motion, which was removed \
              (/plugin reset-defaults thinking brings both)"
            ]
        );
        assert!(!plugins.join("thinking").exists());
        assert!(
            !read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("thinking")
        );
    }

    #[test]
    fn an_unknown_key_in_the_lockfile_survives() {
        let home = home();
        seed(home.path()).unwrap();
        let path = lock_path(home.path());
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        value["registry"] = serde_json::json!("somewhere");
        value["plugins"]["motion"]["ref"] = serde_json::json!("master");
        fs::write(&path, value.to_string()).unwrap();
        fs::remove_dir_all(plugins_dir(home.path()).join("saver")).unwrap();
        seed(home.path()).unwrap();
        let after: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["registry"], "somewhere");
        assert_eq!(after["plugins"]["motion"]["ref"], "master");
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_797_564_645), "2026-12-18T03:30:45Z");
    }

    #[test]
    fn a_version_1_lock_reads_as_version_2() {
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        let v1 = r#"{"plugins": {
            "motion": {"version": "1.0.0", "hash": "x", "source": "default"},
            "mine": {"version": "0.1.0", "hash": "y", "source": "registry", "requires": []},
            "dep": {"version": "0.2.0", "hash": "z", "source": "registry", "explicit": false}
        }, "removed": []}"#;
        fs::write(lock_path(home.path()), v1).unwrap();
        let lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.version, 2);
        let mine = &lock.plugins["mine"].other;
        assert_eq!(mine["explicit"], true);
        assert_eq!(mine["installed_at"], UNKNOWN_TIME);
        assert!(!lock.plugins["motion"].other.contains_key("explicit"));
        // What a version-1 lock already said stays.
        assert_eq!(lock.plugins["dep"].other["explicit"], false);
    }

    #[test]
    fn seeding_keeps_fields_it_does_not_know_and_leaves_pinned_defaults() {
        let home = home();
        seed(home.path()).unwrap();
        let mut lock = read_lock(home.path()).unwrap();
        assert_eq!(lock.version, 2);
        let motion = lock.plugins.get_mut("motion").unwrap();
        assert!(
            motion.other["installed_at"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );
        motion
            .other
            .insert("future".into(), serde_json::json!({"a": 1}));
        motion.other.insert("commit".into(), "abc".into());
        motion.hash = "outdated".into();
        let themes = lock.plugins.get_mut("themes").unwrap();
        themes.other.insert("pinned".into(), true.into());
        themes.hash = "outdated".into();
        write_lock(home.path(), &lock).unwrap();
        // Outdated as far as the lock knows: motion is "edited" (its hash
        // differs), so make it look unedited but outdated instead.
        let init = plugins_dir(home.path())
            .join("motion")
            .join(entry_file("motion"));
        fs::write(&init, "-- old\n").unwrap();
        let mut lock = read_lock(home.path()).unwrap();
        lock.plugins.get_mut("motion").unwrap().hash =
            hash_dir(&plugins_dir(home.path()).join("motion")).unwrap();
        let themes_dir = plugins_dir(home.path()).join("themes");
        fs::write(themes_dir.join(entry_file("themes")), "-- rolled back\n").unwrap();
        lock.plugins.get_mut("themes").unwrap().hash = hash_dir(&themes_dir).unwrap();
        write_lock(home.path(), &lock).unwrap();

        let report = seed(home.path()).unwrap();
        assert!(report.contains(&"updated motion".to_string()), "{report:?}");
        let lock = read_lock(home.path()).unwrap();
        let motion = &lock.plugins["motion"].other;
        assert_eq!(motion["future"], serde_json::json!({"a": 1}));
        assert!(!motion.contains_key("commit"), "{motion:?}");
        // The pinned default is left as it is.
        assert_eq!(
            fs::read_to_string(themes_dir.join(entry_file("themes"))).unwrap(),
            "-- rolled back\n"
        );
        assert!(lock.plugins["themes"].pinned());
        // A reset brings it back as shipped, and unpins it.
        reset(home.path(), &["themes".to_string()], false).unwrap();
        let lock = read_lock(home.path()).unwrap();
        assert!(!lock.plugins["themes"].pinned());
        assert_eq!(
            fs::read_to_string(themes_dir.join(entry_file("themes"))).unwrap(),
            code("themes")
        );
    }

    #[test]
    fn restoring_a_default_leaves_a_pinned_one_it_needs() {
        let needing = DEFAULTS.iter().find(|d| !d.requires.is_empty());
        let Some(needing) = needing else {
            return;
        };
        let needed = needing.requires[0];
        let home = home();
        seed(home.path()).unwrap();
        // The needed one rolled back and pinned; the needing one removed.
        let dir = plugins_dir(home.path()).join(needed);
        fs::write(dir.join(entry_file(needed)), "-- rolled back\n").unwrap();
        let mut lock = read_lock(home.path()).unwrap();
        let entry = lock.plugins.get_mut(needed).unwrap();
        entry.hash = hash_dir(&dir).unwrap();
        entry.other.insert("pinned".into(), true.into());
        lock.plugins.remove(needing.name);
        lock.removed.push(needing.name.into());
        write_lock(home.path(), &lock).unwrap();
        fs::remove_dir_all(plugins_dir(home.path()).join(needing.name)).unwrap();

        reset(home.path(), &[needing.name.to_string()], false).unwrap();
        let lock = read_lock(home.path()).unwrap();
        assert!(lock.plugins[needed].pinned());
        assert_eq!(
            fs::read_to_string(dir.join(entry_file(needed))).unwrap(),
            "-- rolled back\n"
        );
        assert!(lock.plugins.contains_key(needing.name));
        // A pinned, rolled-back default is not H7's own: it asks.
        assert!(!default_intact(home.path(), needed));
        // Damaged while pinned: said, not repaired.
        fs::remove_file(dir.join(entry_file(needed))).unwrap();
        let report = seed(home.path()).unwrap();
        assert!(
            report
                .iter()
                .any(|l| l.contains("pinned but has no init.luau")),
            "{report:?}"
        );
    }

    #[test]
    fn a_default_is_intact_only_as_shipped_and_unshadowed() {
        let home = home();
        seed(home.path()).unwrap();
        assert!(default_intact(home.path(), "motion"));
        assert!(!default_intact(home.path(), "not-a-default"));
        // A loose script of the name loads instead of the folder.
        let loose = plugins_dir(home.path()).join("motion.luau");
        fs::write(&loose, code("motion")).unwrap();
        assert!(!default_intact(home.path(), "motion"));
        fs::remove_file(&loose).unwrap();
        assert!(default_intact(home.path(), "motion"));
        // An edit.
        let init = plugins_dir(home.path())
            .join("motion")
            .join(entry_file("motion"));
        fs::write(&init, format!("{}\n-- mine\n", code("motion"))).unwrap();
        assert!(!default_intact(home.path(), "motion"));
    }
}
