//! The default plugins: the `default = true` plugins of `plugin-registry/`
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
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A default plugin, as `plugin-registry/<name>/` has it: its name,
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

fn lock_version() -> u32 {
    1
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
pub fn read_lock(home: &Path) -> io::Result<Lock> {
    match fs::read_to_string(lock_path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Lock {
            version: lock_version(),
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
                version: lock_version(),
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

/// Writes the lockfile through a temporary file, flushed to disk, so a
/// reader (or a crash) never leaves half of it. Each writer has its own
/// temporary file: another process, or thread, may be saving too.
pub fn write_lock(home: &Path, lock: &Lock) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = lock_path(home);
    fs::create_dir_all(plugins_dir(home))?;
    let mut text = serde_json::to_string_pretty(lock).map_err(io::Error::other)?;
    text.push('\n');
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("json.{}.{n}.tmp", std::process::id()));
    let written = (|| -> io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    })();
    if let Err(e) = written.and_then(|()| fs::rename(&temp, &path)) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

/// A default's folder that has no `init.luau`: emptied or half removed,
/// not edited.
fn damaged(dir: &Path) -> bool {
    dir.is_dir() && !dir.join("init.luau").is_file()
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
fn rename(from: &Path, to: &Path) -> io::Result<()> {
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
    let _one = h7_core::plugins_lock::exclusive(home, wait)?;
    let (mut lock, note) = read_lock_or_recover(home)?;
    let mut report: Report = note.into_iter().collect();
    let mut changed = !lock_path(home).exists();
    let mut failed = None;
    for plugin in DEFAULTS {
        let name = plugin.name.to_string();
        if lock.removed.contains(&name) {
            continue;
        }
        let dir = plugins_dir(home).join(plugin.name);
        let shipped = plugin.entry();
        // A default it needs that the user removed stays removed: it is
        // not installed or updated without it.
        let missing = (plugin.requires.iter()).find(|r| lock.removed.iter().any(|n| n == *r));
        match lock.plugins.get(&name) {
            None if users_own(home, plugin.name) => {
                // The user's own plugin of that name, theirs to keep;
                // unless it is this default as shipped (its record lost).
                if dir.is_dir() && hash_dir(&dir).is_ok_and(|h| h == shipped.hash) {
                    lock.plugins.insert(name.clone(), shipped);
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
                lock.plugins.insert(name.clone(), shipped);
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
                lock.plugins.insert(name.clone(), shipped);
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
                    lock.plugins.insert(name.clone(), shipped);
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
    for name in names {
        if !DEFAULTS.iter().any(|d| d.name == name) {
            let all: Vec<&str> = DEFAULTS.iter().map(|d| d.name).collect();
            return Err(io::Error::other(format!(
                "{name} is not a default plugin (they are {})",
                all.join(", ")
            )));
        }
    }
    let _one = h7_core::plugins_lock::exclusive(home, LOCK_WAIT)?;
    let (mut lock, note) = read_lock_or_recover(home)?;
    let mut report: Report = note.into_iter().collect();
    // The named ones (all with none), then the defaults the ones brought
    // back need, and so on.
    let mut wanted: Vec<String> = names.to_vec();
    let mut done: Vec<String> = Vec::new();
    loop {
        let mut needed = Vec::new();
        for plugin in DEFAULTS {
            let name = plugin.name.to_string();
            if done.contains(&name) || !(names.is_empty() || wanted.contains(&name)) {
                continue;
            }
            done.push(name);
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
            lock.plugins.insert(name, shipped);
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
    lock.plugins.insert(name.clone(), shipped);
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

    /// A default's `init.luau`, as shipped.
    fn code(name: &str) -> String {
        let plugin = DEFAULTS.iter().find(|d| d.name == name).unwrap();
        let (_, bytes) = plugin
            .files
            .iter()
            .find(|(p, _)| *p == "init.luau")
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn installed(home: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(plugins_dir(home))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().join("init.luau").is_file())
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
        assert_eq!(lock.plugins["saver"].requires, ["motion"]);
        let manifest =
            fs::read_to_string(plugins_dir(home.path()).join("saver/plugin.toml")).unwrap();
        assert!(manifest.contains("requires = [\"motion\"]"), "{manifest}");
        // Again: nothing to do.
        assert_eq!(seed(home.path()).unwrap(), Report::new());
    }

    #[test]
    fn seeding_again_keeps_edits_and_removals() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        let edited = plugins.join("themes/init.luau");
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

    // An update deleted the folder, then wrote file by file: a failure
    // midway left a half folder that every later start took for an edit.
    #[test]
    fn a_failed_update_leaves_the_old_folder_whole() {
        let home = home();
        seed(home.path()).unwrap();
        let all = installed(home.path());
        let plugins = plugins_dir(home.path());
        let mut lock = read_lock(home.path()).unwrap();
        fs::write(plugins.join("motion/init.luau"), "-- old\n").unwrap();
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
        let motion = fs::read_to_string(plugins.join("motion/init.luau")).unwrap();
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
        fs::write(plugins.join("themes/init.luau"), "-- mine\n").unwrap();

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
            fs::read_to_string(plugins.join("themes/init.luau")).unwrap(),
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
        // Status needs motion, which this home never had: it comes too.
        assert_eq!(
            report,
            [
                "moved status.luau to status.luau.bak",
                "restored status",
                "restored motion"
            ]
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
        fs::write(plugins.join("themes/init.luau"), "-- mine\n").unwrap();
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
            fs::read_to_string(plugins.join("themes/init.luau")).unwrap(),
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
        fs::remove_file(plugins.join("motion/init.luau")).unwrap();
        assert_eq!(seed(home.path()).unwrap(), ["repaired motion"]);
        assert_eq!(
            fs::read_to_string(plugins.join("motion/init.luau")).unwrap(),
            code("motion")
        );
        fs::remove_file(plugins.join("motion/init.luau")).unwrap();
        assert_eq!(
            reset(home.path(), &["motion".into()], false).unwrap(),
            ["restored motion"]
        );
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
        fs::write(motion.join("init.luau"), "-- old\n").unwrap();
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
            fs::read_to_string(motion.join("init.luau")).unwrap(),
            code("motion")
        );
        assert!(clutter("lib/.a.luau.swp") && clutter("__pycache__/x.pyc"));
        assert!(!clutter("lib/a.luau") && !clutter("plugin.toml"));
    }

    #[test]
    fn a_default_comes_back_with_the_defaults_it_needs() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        for name in ["motion", "saver"] {
            fs::remove_dir_all(plugins.join(name)).unwrap();
        }
        seed(home.path()).unwrap();
        let report = reset(home.path(), &["saver".into()], false).unwrap();
        assert_eq!(report, ["restored saver", "restored motion"]);
        let lock = read_lock(home.path()).unwrap();
        assert!(!lock.removed.iter().any(|r| r == "motion" || r == "saver"));
        assert!(plugins.join("motion/init.luau").is_file());
    }

    #[test]
    fn a_default_that_needs_a_removed_one_is_not_installed() {
        let home = home();
        seed(home.path()).unwrap();
        let plugins = plugins_dir(home.path());
        for name in ["motion", "saver"] {
            fs::remove_dir_all(plugins.join(name)).unwrap();
        }
        seed(home.path()).unwrap();
        // As if this H7 brought saver for the first time.
        let mut lock = read_lock(home.path()).unwrap();
        lock.removed.retain(|r| r != "saver");
        write_lock(home.path(), &lock).unwrap();
        let report = seed(home.path()).unwrap();
        assert_eq!(
            report,
            ["not installing saver: it needs motion, which was removed \
              (/plugin reset-defaults saver brings both)"]
        );
        assert!(!plugins.join("saver").exists());
        assert!(
            !read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("saver")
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
        let init = plugins_dir(home.path()).join("motion").join("init.luau");
        fs::write(&init, format!("{}\n-- mine\n", code("motion"))).unwrap();
        assert!(!default_intact(home.path(), "motion"));
    }
}
