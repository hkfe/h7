//! `<home>/plugins/lock.json`: what is installed from the registry, and
//! the default plugins the server installed (`source = "default"`, see
//! the server's `defaults.rs`). Ported from 0.5's
//! `server/h7-server/src/seed.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What a default plugin the server installed is recorded as (and what
/// 0.5 recorded its seeded defaults as).
pub const FROM_DEFAULTS: &str = "default";

/// What is installed, and the defaults the person removed.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Lock {
    #[serde(default = "lock_version")]
    pub version: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Entry>,
    /// Defaults the person removed: the server never installs them again.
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
/// Version 3 makes `pinned` the version held, not a bool (plugin API v3
/// 17.1), and a file replace keeps it.
pub const LOCK_VERSION: u32 = 3;

/// What a version-1 lock is read as: an installed plugin that is not a
/// default was asked for by the user (a version-1 lock cannot tell), at an
/// unknown time.
pub const UNKNOWN_TIME: &str = "1970-01-01T00:00:00Z";

/// Fields of an entry that describe where its files came from: they go
/// when the files are replaced. The pin is the person's, not the files':
/// it stays. `checks` is what the index checked of the build (the trust
/// card's, plugin API v3 17.3).
const OF_THE_FILES: &[&str] = &["commit", "registry", "dependencies", "api", "checks"];

/// The entry key of the pin (plugin API v3 17.1): the version the plugin
/// is held at, `pinned = "1.2.0"`. `update` passes over it.
pub const PINNED: &str = "pinned";

/// The entry key of the versions the host rolled back once after an
/// update (plugin API v3 17.1), `rolled_back = ["2.0.0"]`: a second failure
/// of one of them pins the old version. Like the pin, it is not the files':
/// it stays when they are replaced.
pub const ROLLED_BACK: &str = "rolled_back";

impl Lock {
    /// An older lock, as version 3.
    fn upgrade(&mut self) {
        if self.version >= LOCK_VERSION {
            return;
        }
        for entry in self.plugins.values_mut() {
            if self.version < 2 {
                if entry.source != FROM_DEFAULTS {
                    entry.other.entry("explicit".into()).or_insert(true.into());
                }
                (entry.other.entry("installed_at".into())).or_insert(UNKNOWN_TIME.into());
            }
            // A version 2 pin was a bool: it holds the version installed now.
            let pin = match entry.other.get(PINNED) {
                Some(serde_json::Value::Bool(true)) => Some(Some(entry.version.clone())),
                Some(serde_json::Value::String(_)) | None => None,
                Some(_) => Some(None),
            };
            if let Some(pin) = pin {
                entry.set_pin(pin.as_deref());
            }
        }
        self.version = LOCK_VERSION;
    }

    /// Records `name` as `fresh` describes it, keeping what the old entry
    /// had that is not about its old files (fields a newer H7 wrote, say).
    pub fn record(&mut self, name: String, fresh: Entry) {
        let mut entry = fresh;
        let mut when = now_rfc3339();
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    #[serde(default)]
    pub version: String,
    /// A hash of the files as installed; empty when none was taken.
    #[serde(default)]
    pub hash: String,
    /// `registry` (or `default`, in a lock 0.5 wrote).
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

/// The entry key of what the person agreed to (contract spec 7.4): each
/// scope's tool with the calls it held then,
/// `consented = { "git:write" = ["git.add_worktree", ...] }`.
pub const CONSENTED: &str = "consented";
/// The entry key of the scopes the person said no to when asked on first
/// use.
pub const REFUSED: &str = "refused";
/// The entry key of the presets the person agreed to run (plugin API v3
/// V2.8): each preset's id with the hash of its program and arguments,
/// `presets = { "kiro" = "<sha256>" }`. A preset whose hash differs is
/// asked again.
pub const PRESETS: &str = "presets";
/// The keys an H7 before 0.6's scope consent wrote (`workspace = "write"`,
/// `exec = "run"`, `git = "remote"`). Never read: a lock without
/// [`CONSENTED`] asks for every scope again.
pub const OLD_CONSENTS: &[&str] = &["workspace", "exec", "git"];

impl Entry {
    /// The version it is held at, when it is pinned.
    pub fn pinned(&self) -> Option<&str> {
        (self.other.get(PINNED))
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// Holds it at `version`, or lets it go with `None`.
    pub fn set_pin(&mut self, version: Option<&str>) {
        match version {
            Some(v) => self.other.insert(PINNED.into(), v.into()),
            None => self.other.remove(PINNED),
        };
    }

    /// The hash of the build its files came from, when the registry gave one.
    pub fn sha256(&self) -> Option<&str> {
        (self.other.get("sha256"))
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
    }

    /// The versions rolled back once after an update.
    pub fn rolled_back(&self) -> BTreeSet<String> {
        self.other.get(ROLLED_BACK).map(strings).unwrap_or_default()
    }

    /// Records that `version` was rolled back once.
    pub fn note_rolled_back(&mut self, version: &str) {
        let mut versions = self.rolled_back();
        versions.insert(version.to_string());
        self.other.insert(ROLLED_BACK.into(), array(&versions));
    }

    /// What the person agreed to: each scope's tool with its calls.
    pub fn consented(&self) -> BTreeMap<String, BTreeSet<String>> {
        let Some(scopes) = self.other.get(CONSENTED).and_then(|v| v.as_object()) else {
            return BTreeMap::new();
        };
        (scopes.iter())
            .map(|(tool, calls)| (tool.clone(), strings(calls)))
            .collect()
    }

    /// The scopes the person said no to.
    pub fn refused(&self) -> BTreeSet<String> {
        self.other.get(REFUSED).map(strings).unwrap_or_default()
    }

    /// Records what the person agreed to and said no to, in place of what
    /// the entry had.
    pub fn set_consents(
        &mut self,
        consented: &BTreeMap<String, BTreeSet<String>>,
        refused: &BTreeSet<String>,
    ) {
        self.clear_consents();
        if !consented.is_empty() {
            let scopes: serde_json::Map<String, serde_json::Value> = (consented.iter())
                .map(|(tool, calls)| (tool.clone(), array(calls)))
                .collect();
            self.other.insert(CONSENTED.into(), scopes.into());
        }
        if !refused.is_empty() {
            self.other.insert(REFUSED.into(), array(refused));
        }
    }

    /// Forgets every consent and refusal, old keys too. The presets
    /// agreed to are kept: [`Entry::set_presets`] writes them.
    pub fn clear_consents(&mut self) {
        for key in [CONSENTED, REFUSED].iter().chain(OLD_CONSENTS) {
            self.other.remove(*key);
        }
    }

    /// The presets the person agreed to run: id to hash.
    pub fn presets(&self) -> BTreeMap<String, String> {
        let Some(presets) = self.other.get(PRESETS).and_then(|v| v.as_object()) else {
            return BTreeMap::new();
        };
        (presets.iter())
            .filter_map(|(id, hash)| Some((id.clone(), hash.as_str()?.to_string())))
            .collect()
    }

    /// Records the presets the person agreed to run, in place of what the
    /// entry had.
    pub fn set_presets(&mut self, presets: &BTreeMap<String, String>) {
        if presets.is_empty() {
            self.other.remove(PRESETS);
            return;
        }
        let map: serde_json::Map<String, serde_json::Value> = (presets.iter())
            .map(|(id, hash)| (id.clone(), hash.clone().into()))
            .collect();
        self.other.insert(PRESETS.into(), map.into());
    }
}

/// The strings of a JSON array; nothing for anything else.
fn strings(v: &serde_json::Value) -> BTreeSet<String> {
    (v.as_array().into_iter().flatten())
        .filter_map(|s| s.as_str())
        .map(str::to_string)
        .collect()
}

fn array(items: &BTreeSet<String>) -> serde_json::Value {
    serde_json::Value::Array(items.iter().cloned().map(serde_json::Value::from).collect())
}

/// The time now as `2026-12-18T03:04:05Z`.
pub fn now_rfc3339() -> String {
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

/// `<home>/plugins`: installed plugins and `lock.json`; dot folders are
/// the installer's.
pub fn plugins_dir(home: &Path) -> PathBuf {
    home.join("plugins")
}

fn lock_path(home: &Path) -> PathBuf {
    plugins_dir(home).join("lock.json")
}

/// The lockfile; a missing one is empty.
/// An older lock is read as version 3.
pub fn read(home: &Path) -> io::Result<Lock> {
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

/// What the lock records of the installed plugin `name`, or `None` when
/// it does not name it (`h7 plugin fork` takes the version from here).
pub fn installed(home: &Path, name: &str) -> io::Result<Option<Entry>> {
    Ok(read(home)?.plugins.remove(name))
}

/// The lockfile, or a fresh one: one that does not parse is moved aside
/// as `lock.json.bad`, with a line saying so.
pub fn read_or_recover(home: &Path) -> io::Result<(Lock, Option<String>)> {
    match read(home) {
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

/// Writes the lockfile whole (see [`h7_store::atomic::write`]): a reader,
/// or a crash, never leaves half of it, and a full disk shows as for any
/// write. Called with the plugins lock held; taking it
/// ([`super::plugins_lock::exclusive`]) removes the temporary files of
/// lockfile writers killed before their rename, so this never touches
/// another live writer's.
pub fn write(home: &Path, lock: &Lock) -> io::Result<()> {
    let path = lock_path(home);
    fs::create_dir_all(plugins_dir(home))?;
    let mut text = serde_json::to_string_pretty(lock).map_err(io::Error::other)?;
    text.push('\n');
    h7_store::atomic::write(&path, text.as_bytes())
}

/// Removes the lockfile's temporary files in `dir` that killed writers
/// of this server left: `lock.json.<pid>-<n>.tmp`, and
/// `lock.json.<pid>.<n>.tmp` of earlier versions. No other file. Only
/// safe while no other writer is live: [`super::plugins_lock::exclusive`]
/// calls it once it holds the lock.
pub(super) fn remove_lock_temps(dir: &Path) {
    h7_store::atomic::remove_temps(dir, |name| name == "lock.json");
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn entry(version: &str) -> Entry {
        Entry {
            version: version.into(),
            hash: String::new(),
            source: "registry".into(),
            requires: Vec::new(),
            other: BTreeMap::new(),
        }
    }

    #[test]
    fn installed_is_the_entry_the_lock_names() {
        let home = home();
        assert_eq!(installed(home.path(), "git").unwrap(), None);
        let mut lock = read(home.path()).unwrap();
        lock.record("git".into(), entry("1.2.0"));
        write(home.path(), &lock).unwrap();
        let got = installed(home.path(), "git").unwrap().unwrap();
        assert_eq!(got.version, "1.2.0");
        assert_eq!(installed(home.path(), "other").unwrap(), None);
    }

    #[test]
    fn taking_the_lock_removes_killed_writers_temps_and_write_keeps_live_ones() {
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
        let left = || {
            let mut left: Vec<String> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != ".lock")
                .collect();
            left.sort();
            left
        };
        let lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        // A write alone may race a live writer, so it leaves every temp.
        write(home.path(), &lock).unwrap();
        assert_eq!(read(home.path()).unwrap().version, LOCK_VERSION);
        let mut all: Vec<String> = ours.iter().chain(&theirs).map(|s| s.to_string()).collect();
        all.push("lock.json".into());
        all.sort();
        assert_eq!(left(), all);
        // Holding the lock, no other writer is live: killed writers' go.
        let held = super::super::plugins_lock::exclusive(home.path(), Duration::ZERO).unwrap();
        let mut want: Vec<String> = theirs.iter().map(|s| s.to_string()).collect();
        want.push("lock.json".into());
        want.sort();
        assert_eq!(left(), want);
        drop(held);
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
        let lock = read(home.path()).unwrap();
        assert_eq!(lock.plugins["mine"].source, "");
        assert_eq!(lock.plugins["mine"].hash, "");
    }

    #[test]
    fn a_version_1_lock_reads_as_version_3() {
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        let v1 = r#"{"plugins": {
            "motion": {"version": "1.0.0", "hash": "x", "source": "default"},
            "mine": {"version": "0.1.0", "hash": "y", "source": "registry", "requires": []},
            "dep": {"version": "0.2.0", "hash": "z", "source": "registry", "explicit": false}
        }, "removed": []}"#;
        fs::write(lock_path(home.path()), v1).unwrap();
        let lock = read(home.path()).unwrap();
        assert_eq!(lock.version, LOCK_VERSION);
        let mine = &lock.plugins["mine"].other;
        assert_eq!(mine["explicit"], true);
        assert_eq!(mine["installed_at"], UNKNOWN_TIME);
        assert!(!lock.plugins["motion"].other.contains_key("explicit"));
        // What a version-1 lock already said stays.
        assert_eq!(lock.plugins["dep"].other["explicit"], false);
    }

    #[test]
    fn a_version_2_pin_holds_the_version_installed() {
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        let v2 = r#"{"version": 2, "plugins": {
            "git": {"version": "1.4.0", "source": "registry", "explicit": true, "pinned": true},
            "wt": {"version": "0.3.0", "source": "registry", "explicit": true, "pinned": false},
            "dep": {"version": "0.2.0", "source": "registry", "explicit": false}
        }}"#;
        fs::write(lock_path(home.path()), v2).unwrap();
        let lock = read(home.path()).unwrap();
        assert_eq!(lock.version, 3);
        assert_eq!(lock.plugins["git"].pinned(), Some("1.4.0"));
        assert_eq!(lock.plugins["git"].other["pinned"], "1.4.0");
        assert!(!lock.plugins["wt"].other.contains_key("pinned"));
        assert_eq!(lock.plugins["dep"].pinned(), None);
        // A version 2 lock is not read as version 1.
        assert_eq!(lock.plugins["dep"].other["explicit"], false);
        assert!(!lock.plugins["git"].other.contains_key("installed_at"));
    }

    #[test]
    fn the_pin_round_trips_through_the_lock() {
        let home = home();
        let mut e = entry("2.1.0");
        e.set_pin(Some("2.1.0"));
        let mut lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        lock.plugins.insert("git".into(), e);
        write(home.path(), &lock).unwrap();
        let text = fs::read_to_string(lock_path(home.path())).unwrap();
        assert!(text.contains(r#""pinned": "2.1.0""#), "{text}");
        assert!(text.contains(r#""version": 3"#), "{text}");
        let mut back = read(home.path()).unwrap();
        assert_eq!(back, lock);
        let git = back.plugins.get_mut("git").unwrap();
        assert_eq!(git.pinned(), Some("2.1.0"));
        git.set_pin(None);
        assert_eq!(git.pinned(), None);
        assert!(!git.other.contains_key("pinned"));
    }

    #[test]
    fn a_rolled_back_version_survives_a_file_replace() {
        let mut lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        let mut old = entry("1.0.0");
        old.other.insert("sha256".into(), "ab".into());
        old.note_rolled_back("1.1.0");
        old.note_rolled_back("1.1.0");
        lock.plugins.insert("git".into(), old);
        assert_eq!(lock.plugins["git"].sha256(), Some("ab"));
        lock.record("git".into(), entry("1.0.1"));
        let git = &lock.plugins["git"];
        assert_eq!(git.rolled_back(), BTreeSet::from(["1.1.0".to_string()]));
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_797_564_645), "2026-12-18T03:30:45Z");
    }

    #[test]
    fn an_unknown_key_in_the_lockfile_survives() {
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        let path = lock_path(home.path());
        fs::write(
            &path,
            r#"{"version": 2, "registry": "somewhere",
                "plugins": {"git": {"version": "1.0.0", "source": "registry", "ref": "master"}}}"#,
        )
        .unwrap();
        let lock = read(home.path()).unwrap();
        write(home.path(), &lock).unwrap();
        let after: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["registry"], "somewhere");
        assert_eq!(after["plugins"]["git"]["ref"], "master");
    }

    #[test]
    fn a_lockfile_that_does_not_parse_is_set_aside_and_a_new_one_made() {
        let home = home();
        let dir = plugins_dir(home.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(lock_path(home.path()), "{\"plugins\": {").unwrap();
        assert!(read(home.path()).is_err());
        let (lock, note) = read_or_recover(home.path()).unwrap();
        assert_eq!(
            lock,
            Lock {
                version: LOCK_VERSION,
                ..Lock::default()
            }
        );
        let note = note.unwrap();
        assert!(note.starts_with("lock.json could not be read"), "{note}");
        assert!(dir.join("lock.json.bad").is_file());
        assert!(!lock_path(home.path()).exists());
        // A good one reads with no note.
        write(home.path(), &lock).unwrap();
        assert_eq!(read_or_recover(home.path()).unwrap().1, None);
    }

    #[test]
    fn recording_keeps_unknown_fields_and_drops_those_of_the_old_files() {
        let mut lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        lock.record("fresh".into(), entry("1.0.0"));
        let when = lock.plugins["fresh"].other["installed_at"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(when, UNKNOWN_TIME);
        assert!(
            when.ends_with('Z') && when.len() == UNKNOWN_TIME.len(),
            "{when}"
        );

        let mut old = entry("1.0.0");
        old.other.insert("ref".into(), "master".into());
        old.other.insert("commit".into(), "abc".into());
        old.set_pin(Some("1.0.0"));
        old.other
            .insert("installed_at".into(), "2026-01-01T00:00:00Z".into());
        lock.plugins.insert("git".into(), old);
        assert_eq!(lock.plugins["git"].pinned(), Some("1.0.0"));
        let mut fresh = entry("2.0.0");
        fresh.other.insert("explicit".into(), true.into());
        lock.record("git".into(), fresh);
        let git = &lock.plugins["git"];
        assert_eq!(git.version, "2.0.0");
        assert_eq!(git.other["ref"], "master");
        assert_eq!(git.other["explicit"], true);
        assert_eq!(git.other["installed_at"], "2026-01-01T00:00:00Z");
        assert!(!git.other.contains_key("commit"));
        // The pin is the person's: replacing the files keeps it.
        assert_eq!(git.pinned(), Some("1.0.0"));

        // An old entry without a time is from an older H7: unknown.
        lock.plugins.insert("older".into(), entry("0.1.0"));
        lock.record("older".into(), entry("0.2.0"));
        assert_eq!(lock.plugins["older"].other["installed_at"], UNKNOWN_TIME);
    }

    #[test]
    fn the_plugins_folder_is_plugins_in_the_home() {
        let home = Path::new("h");
        assert_eq!(plugins_dir(home), home.join("plugins"));
        assert_eq!(lock_path(home), home.join("plugins").join("lock.json"));
    }

    #[test]
    fn consents_round_trip_through_the_lock() {
        let home = home();
        let mut e = entry("1.0.0");
        let consented = BTreeMap::from([(
            "git:write".to_string(),
            BTreeSet::from(["git.add_worktree".to_string(), "git.delete_branch".into()]),
        )]);
        let refused = BTreeSet::from(["git:remote".to_string()]);
        e.set_consents(&consented, &refused);
        let mut lock = Lock {
            version: LOCK_VERSION,
            ..Lock::default()
        };
        lock.plugins.insert("wt".into(), e);
        write(home.path(), &lock).unwrap();
        let text = fs::read_to_string(lock_path(home.path())).unwrap();
        assert!(text.contains(r#""consented""#), "{text}");
        let back = read(home.path()).unwrap();
        let e = &back.plugins["wt"];
        assert_eq!(e.consented(), consented);
        assert_eq!(e.refused(), refused);
    }

    #[test]
    fn a_lock_written_before_scope_consent_has_none() {
        // Its old keys are not read: every scope is asked again.
        let home = home();
        fs::create_dir_all(plugins_dir(home.path())).unwrap();
        fs::write(
            lock_path(home.path()),
            r#"{"version":2,"plugins":{"wt":{"version":"1","source":"default","workspace":"write","exec":"run","git":"refused"}}}"#,
        )
        .unwrap();
        let mut lock = read(home.path()).unwrap();
        let e = lock.plugins.get_mut("wt").unwrap();
        assert!(e.consented().is_empty());
        assert!(e.refused().is_empty());
        e.clear_consents();
        assert!(OLD_CONSENTS.iter().all(|k| !e.other.contains_key(*k)));
    }

    #[test]
    fn setting_no_consents_leaves_no_keys() {
        let mut e = entry("1.0.0");
        e.other
            .insert(CONSENTED.into(), serde_json::json!({"a:b": ["a.c"]}));
        e.set_consents(&BTreeMap::new(), &BTreeSet::new());
        assert!(!e.other.contains_key(CONSENTED) && !e.other.contains_key(REFUSED));
    }
}
