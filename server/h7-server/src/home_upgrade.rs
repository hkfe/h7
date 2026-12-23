//! The first start of 0.5.0 on a 0.4 home (design spec 20.1).
//!
//! - `<home>/scripts/` holds 0.4's plugins: the seeded defaults (maybe
//!   edited), the user's own, `lock.json`. They move to
//!   `<home>/scripts.v1/` untouched, and seeding then installs this H7's
//!   defaults afresh. The user's own schema 3 plugins (a nightly-v2 home
//!   has them) come back at once: they load in 0.5.0.
//! - A default the user had edited (its files no longer hash as
//!   `lock.json` recorded) gets a notice: "your edits to status are kept
//!   in scripts.v1/status; v2 replaced it". The user's own v1 plugins get
//!   one notice: they do not load until `h7 plugin migrate` ports them.
//! - The defaults the user removed stay removed.
//! - `trusted.json` loses what it kept for folder code (0.4's `allowed`);
//!   the folders trusted for their own Claude settings stay.
//!
//! v1 stores (`<home>/plugin-data/<name>/store.json`) and per-chat meta
//! (`chats.json`) stay where they are: each plugin takes them in on its
//! first load, through `Storage:Migrate(store, 0, fn)`
//! ([`crate::services::storage::book::HomeV1`]). The old chat index is
//! purged by [`crate::old_index`].
//!
//! A home is a 0.4 home when its `lock.json` records a default that 0.4
//! seeded: one whose folder is a v1 plugin, other than one of this H7's
//! defaults as it ships them. A home with only the user's own v1
//! plugins and no recorded default is not one (a plugin author's test
//! home, say): those still load while H7 runs v1 plugins.
//!
//! Once looked at, the home gets the marker [`MARKER`] and is never looked
//! at again; a fresh home gets it on its first start. Going back to 0.4
//! restores `scripts.v1/` and removes the marker.
//!
//! The notices wait in [`NOTICES`] until a window on a thread has them:
//! a server that stops before then says them at its next start.
//!
//! An upgrade that fails part way puts every entry back in `scripts/`,
//! and seeding waits for the next start, which tries again. So does a
//! `lock.json` that cannot be read: it is not taken for a home without
//! defaults.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::seed::{self, FROM_DEFAULTS, LOCK_VERSION, Lock};

/// Written once the home was looked at: it is a 0.5 home from then on.
pub const MARKER: &str = "v2-home";

/// The upgrade's notices that no window has had yet: a JSON list.
pub const NOTICES: &str = "upgrade-notices.json";

/// 0.4's plugin folder.
const OLD: &str = "scripts";

/// Where 0.4's plugins go.
pub const V1_DIR: &str = "scripts.v1";

/// How long the upgrade waits for a plugin command that holds the plugin
/// folder; when it runs longer, the next start tries again.
const WAIT: Duration = Duration::from_secs(3);

/// What the upgrade did: notices for the first window, lines for the log.
#[derive(Debug, Default, PartialEq)]
pub struct Upgraded {
    pub notices: Vec<String>,
    pub log: Vec<String>,
    /// The 0.4 home is still to be upgraded (at the next start): seeding
    /// waits, or the next start would take this H7's defaults for 0.4's.
    pub wait: bool,
}

/// Upgrades `home` if it is a 0.4 home that was never looked at. The
/// notices are this start's, or those of an earlier one that no window
/// had.
pub fn upgrade(home: &Path) -> io::Result<Upgraded> {
    let mut done = Upgraded::default();
    match h7_core::drop_folder_code_trust(home) {
        Ok(true) => done.log.push(
            "trusted.json: dropped the permissions of folder plugins (0.5.0 loads none)".into(),
        ),
        Ok(false) => {}
        Err(e) => done.log.push(format!("trusted.json left as it is: {e}")),
    }
    let marker = home.join(MARKER);
    if marker.exists() {
        done.notices = unheard(home);
        return Ok(done);
    }
    let lock = match lock_in(&home.join(OLD)) {
        Ok(lock) => lock,
        Err(e) => {
            done.wait = true;
            done.log.push(format!(
                "{OLD}/lock.json cannot be read ({e}): the home is looked at again at the next start"
            ));
            done.notices.push(format!(
                "{OLD}/lock.json cannot be read, so H7 cannot tell 0.4's default plugins from yours: \
                 fix or delete it and restart H7. The default plugins wait until then"
            ));
            return Ok(done);
        }
    };
    if is_04(home, &lock) {
        let held = h7_core::plugins_lock::exclusive(home, WAIT);
        let moved = match held {
            Ok(_held) => move_plugins(home, &mut done),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                done.wait = true;
                done.log.push(
                    "a plugin command holds the plugin folder: the 0.4 home is upgraded at the next start"
                        .into(),
                );
                return Ok(done);
            }
            Err(e) => Err(e),
        };
        if let Err(e) = moved {
            done.wait = true;
            done.log.push(format!(
                "cannot upgrade the 0.4 home ({e}): its plugins stay in {OLD}/; the next start tries again"
            ));
            done.notices.push(format!(
                "H7 cannot move 0.4's plugins out of {OLD}/ ({e}): close whatever uses a file \
                 there (an editor, say) and restart H7. The default plugins wait until then"
            ));
            return Ok(done);
        }
    }
    // A marker that cannot be written keeps this start's notices: the
    // next start looks again and says the saved ones.
    let marked = fault("marker").and_then(|()| {
        fs::write(
            &marker,
            "This H7 home is laid out for H7 0.5 (plugin API v2). \
             0.4's plugins, if it had any, are in scripts.v1.\n",
        )
    });
    if let Err(e) = marked {
        done.log.push(format!(
            "cannot write {MARKER} ({e}): the home is looked at again at the next start"
        ));
    }
    if done.notices.is_empty() {
        done.notices = unheard(home);
    }
    Ok(done)
}

/// The notices an earlier upgrade saved that no window has had.
pub fn unheard(home: &Path) -> Vec<String> {
    fs::read_to_string(home.join(NOTICES))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// A window has the notices: they are not said again.
pub fn heard(home: &Path) -> io::Result<()> {
    match fs::remove_file(home.join(NOTICES)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether `lock` (of `<home>/scripts/`) records a default whose folder
/// is a v1 plugin other than one of this H7's defaults as shipped.
fn is_04(home: &Path, lock: &Lock) -> bool {
    let old = home.join(OLD);
    (lock.plugins.iter()).any(|(name, entry)| {
        let dir = old.join(name);
        entry.source == FROM_DEFAULTS
            && dir.is_dir()
            && v1_plugin(&dir)
            && !seed::default_intact(home, name)
    })
}

/// The lockfile in `dir`; empty when there is none, an error when it
/// cannot be read or does not parse.
fn lock_in(dir: &Path) -> io::Result<Lock> {
    let text = match fs::read_to_string(dir.join("lock.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Lock::default()),
        Err(e) => return Err(e),
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(io::Error::other)
}

/// Fails at `step` when a test asks it to.
fn fault(step: &'static str) -> io::Result<()> {
    #[cfg(test)]
    if tests::FAIL_AT.with(std::cell::Cell::get) == Some(step) {
        return Err(io::Error::other(format!("failed at {step}")));
    }
    let _ = step;
    Ok(())
}

/// The plugin a `scripts/` entry is: a folder by its name, a loose script
/// by its file name without `.luau`. None for anything else (the
/// lockfile, its lock, clutter).
fn plugin_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if seed::clutter(name) {
        return None;
    }
    if path.is_dir() {
        let plugin = ["init.luau", "plugin.toml", "src/init.luau"]
            .iter()
            .any(|f| path.join(f).is_file());
        return plugin.then(|| name.to_string());
    }
    name.strip_suffix(".luau").map(str::to_string)
}

/// A loose script, or a folder that is not schema 3.
fn v1_plugin(path: &Path) -> bool {
    path.is_file() || !h7_lua::harness::is_v2_folder(path)
}

/// A folder name beside `scripts` that is free: `scripts.v1`, else
/// `scripts.v1-2`, and so on.
fn free_v1_dir(home: &Path) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 {
            V1_DIR.to_string()
        } else {
            format!("{V1_DIR}-{n}")
        };
        let dir = home.join(name);
        if !dir.exists() {
            return dir;
        }
        n += 1;
    }
}

/// Moves every entry of `scripts/` but its lock file into a new
/// `scripts.v1/`, brings the user's own schema 3 plugins back, and starts
/// a fresh lockfile that keeps the removed defaults removed. Called with
/// the plugin folder's lock held (so `.lock` stays: Windows cannot move
/// an open file). A step that fails puts every entry back.
fn move_plugins(home: &Path, done: &mut Upgraded) -> io::Result<()> {
    let old = home.join(OLD);
    let v1 = free_v1_dir(home);
    let shown = v1
        .file_name()
        .map_or_else(|| V1_DIR.to_string(), |n| n.to_string_lossy().into_owned());
    fs::create_dir(&v1)?;
    let sorted = move_all(&old, &v1).and_then(|()| sort_out(home, &v1, &shown));
    match sorted {
        Ok((log, notices)) => {
            done.log.push(format!(
                "a 0.4 home: its plugins moved from {OLD}/ to {shown}/, untouched"
            ));
            done.log.extend(log);
            done.notices.extend(notices);
            Ok(())
        }
        Err(e) => {
            put_back(&old, &v1);
            Err(e)
        }
    }
}

/// Moves every entry of `old` but `.lock` into `v1`.
fn move_all(old: &Path, v1: &Path) -> io::Result<()> {
    for entry in fs::read_dir(old)? {
        let name = entry?.file_name();
        if name != ".lock" {
            seed::rename(&old.join(&name), &v1.join(&name))?;
        }
    }
    Ok(())
}

/// Moves every entry of `v1` back to `old`, 0.4's `lock.json` over a
/// fresh one (a rename replaces it, so `old` always has a lockfile), and
/// removes `v1` (it stays if something could not move).
fn put_back(old: &Path, v1: &Path) {
    for entry in fs::read_dir(v1).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let _ = seed::rename(&entry.path(), &old.join(&name));
    }
    let _ = fs::remove_dir(v1);
}

/// After the move: the user's schema 3 plugins go back, the fresh
/// lockfile is written and the notices are saved. The log lines and the
/// notices.
fn sort_out(home: &Path, v1: &Path, shown: &str) -> io::Result<(Vec<String>, Vec<String>)> {
    let old = home.join(OLD);
    let mut log = Vec::new();
    let lock: Lock = lock_in(v1)?;
    let mut edited = Vec::new();
    for (name, entry) in &lock.plugins {
        let dir = v1.join(name);
        if entry.source == FROM_DEFAULTS
            && dir.is_dir()
            && !seed::damaged(&dir)
            && seed::hash_dir(&dir).is_ok_and(|hash| hash != entry.hash)
        {
            edited.push(name.clone());
        }
    }
    let mut own_v1 = Vec::new();
    let mut kept = BTreeMap::new();
    for path in fs::read_dir(v1)?.flatten().map(|e| e.path()) {
        let Some(name) = plugin_name(&path) else {
            continue;
        };
        let entry = lock.plugins.get(&name);
        if entry.is_some_and(|e| e.source == FROM_DEFAULTS) {
            continue;
        }
        if v1_plugin(&path) {
            own_v1.push(name);
        } else {
            fault("move back")?;
            seed::rename(&path, &old.join(&name))?;
            log.push(format!("{name} is a v2 plugin: it stays in {OLD}/"));
            if let Some(entry) = entry {
                kept.insert(name, entry.clone());
            }
        }
    }
    // A default deleted by hand is removed too: 0.4 noted it only at its
    // next seeding ("deleted by hand: a removal like any other").
    let by_hand = (lock.plugins.iter())
        .filter(|(name, e)| e.source == FROM_DEFAULTS && !v1.join(name).exists())
        .map(|(name, _)| name);
    let mut removed: Vec<String> = Vec::new();
    for name in lock.removed.iter().chain(by_hand) {
        if seed::DEFAULTS.iter().any(|d| d.name == name.as_str()) && !removed.contains(name) {
            removed.push(name.clone());
        }
    }
    let fresh = Lock {
        version: LOCK_VERSION,
        plugins: kept,
        removed,
        other: BTreeMap::new(),
    };
    fault("lock")?;
    seed::write_lock(home, &fresh)?;

    let mut notices = Vec::new();
    edited.sort();
    for name in edited {
        let fate = if seed::DEFAULTS.iter().any(|d| d.name == name) {
            "v2 replaced it"
        } else {
            "0.5.0 no longer has it"
        };
        notices.push(format!(
            "your edits to {name} are kept in {shown}/{name}; {fate}"
        ));
    }
    if !own_v1.is_empty() {
        own_v1.sort();
        let (them, are) = match own_v1.len() {
            1 => ("your plugin", "is"),
            _ => ("your plugins", "are"),
        };
        notices.push(format!(
            "{them} {} {are} kept in {shown}/: v1 plugins do not load in 0.5.0; \
             run `h7 plugin migrate <dir>` to port one",
            own_v1.join(", ")
        ));
    }
    // Last, so a failure here leaves nothing to undo but the moves.
    if !notices.is_empty() {
        fault("notices")?;
        let text = serde_json::to_string_pretty(&notices).map_err(io::Error::other)?;
        h7_core::atomic::write(&home.join(NOTICES), text.as_bytes())?;
    }
    Ok((log, notices))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::{Value, json};

    thread_local! {
        /// The step [`fault`] fails at, in this test's thread.
        pub(super) static FAIL_AT: std::cell::Cell<Option<&'static str>> =
            const { std::cell::Cell::new(None) };
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A 0.4 home: the defaults status (as seeded) and git (edited), saver
    /// removed, a cut default (search, edited), the user's own v1 plugins
    /// (a folder and a loose script) and a schema 3 one of theirs.
    fn home_04() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let scripts = home.path().join(OLD);
        write(&scripts.join("status/init.luau"), "-- v1 status\n");
        write(&scripts.join("status/plugin.toml"), "name = \"status\"\n");
        write(&scripts.join("git/init.luau"), "-- v1 git, edited\n");
        write(&scripts.join("search/init.luau"), "-- v1 search, edited\n");
        write(
            &scripts.join("mine/init.luau"),
            "h7.command(\"hi\", \"\", function() end)\n",
        );
        write(&scripts.join("hello.luau"), "-- a loose v1 script\n");
        write(
            &scripts.join("fancy/plugin.toml"),
            "schema = 3\nname = \"fancy\"\nversion = \"1.0.0\"\n",
        );
        write(&scripts.join("fancy/src/init.luau"), "--!strict\n");
        let status = seed::hash_dir(&scripts.join("status")).unwrap();
        let lock = json!({
            "version": 2,
            "plugins": {
                "status": {"version": "1.0.0", "hash": status, "source": "default"},
                "git": {"version": "1.0.0", "hash": "0000", "source": "default"},
                "search": {"version": "1.0.0", "hash": "0000", "source": "default"},
                "fancy": {"version": "1.0.0", "hash": "x", "source": "registry"},
            },
            "removed": ["saver", "timeline"],
        });
        write(&scripts.join("lock.json"), &lock.to_string());
        home
    }

    #[test]
    fn a_fresh_home_is_marked_and_left_alone() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(upgrade(home.path()).unwrap(), Upgraded::default());
        assert!(home.path().join(MARKER).is_file());
        assert!(!home.path().join(V1_DIR).exists());
    }

    #[test]
    fn a_04_homes_plugins_move_to_scripts_v1_untouched() {
        let home = home_04();
        let before = seed::hash_dir(&home.path().join(OLD)).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert_eq!(
            done.notices,
            [
                "your edits to git are kept in scripts.v1/git; v2 replaced it",
                "your edits to search are kept in scripts.v1/search; 0.5.0 no longer has it",
                "your plugins hello, mine are kept in scripts.v1/: v1 plugins do not load in \
                 0.5.0; run `h7 plugin migrate <dir>` to port one",
            ]
        );
        let v1 = home.path().join(V1_DIR);
        // All of it but the schema 3 plugin, byte for byte.
        for rel in [
            "status/init.luau",
            "git/init.luau",
            "mine/init.luau",
            "hello.luau",
        ] {
            assert!(v1.join(rel).is_file(), "{rel}");
        }
        let scripts = home.path().join(OLD);
        fs::rename(scripts.join("fancy"), v1.join("fancy")).unwrap();
        fs::remove_file(scripts.join("lock.json")).unwrap();
        // The lock file of the plugin folder stayed where it was.
        let _ = fs::remove_file(scripts.join(".lock"));
        assert_eq!(seed::hash_dir(&v1).unwrap(), before);
        assert!(home.path().join(MARKER).is_file());
    }

    #[test]
    fn the_new_lockfile_keeps_removed_defaults_and_the_users_v2_plugins() {
        let home = home_04();
        upgrade(home.path()).unwrap();
        let scripts = home.path().join(OLD);
        assert!(scripts.join("fancy/src/init.luau").is_file());
        let lock: Value =
            serde_json::from_str(&fs::read_to_string(scripts.join("lock.json")).unwrap()).unwrap();
        // timeline is no default any more.
        assert_eq!(lock["removed"], json!(["saver"]));
        assert_eq!(lock["plugins"]["fancy"]["source"], "registry");
        assert!(lock["plugins"].get("status").is_none());
        // Seeding then installs the defaults afresh, but not saver.
        seed::seed_at_start(home.path()).unwrap();
        assert!(scripts.join("status/plugin.toml").is_file());
        assert!(!scripts.join("saver").exists());
        assert!(!scripts.join("mine").exists());
    }

    #[test]
    fn a_default_deleted_by_hand_under_04_stays_removed() {
        let home = home_04();
        // Deleted by hand, with no 0.4 start since to note it.
        fs::remove_dir_all(home.path().join(OLD).join("status")).unwrap();
        upgrade(home.path()).unwrap();
        let scripts = home.path().join(OLD);
        let lock: Value =
            serde_json::from_str(&fs::read_to_string(scripts.join("lock.json")).unwrap()).unwrap();
        assert_eq!(lock["removed"], json!(["saver", "status"]));
        seed::seed_at_start(home.path()).unwrap();
        assert!(!scripts.join("status").exists());
        assert!(scripts.join("git/plugin.toml").is_file());
    }

    #[test]
    fn the_users_own_v1_plugins_alone_are_no_04_home() {
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join(OLD).join("mine/init.luau"), "-- v1\n");
        write(&home.path().join(OLD).join("hello.luau"), "-- v1\n");
        assert_eq!(upgrade(home.path()).unwrap(), Upgraded::default());
        assert!(home.path().join(OLD).join("mine/init.luau").is_file());
        assert!(!home.path().join(V1_DIR).exists());
    }

    #[test]
    fn the_upgrade_runs_once() {
        let home = home_04();
        upgrade(home.path()).unwrap();
        heard(home.path()).unwrap();
        // A v1 plugin dropped in later is no reason to move anything.
        write(&home.path().join(OLD).join("late.luau"), "-- v1\n");
        assert_eq!(upgrade(home.path()).unwrap(), Upgraded::default());
        assert!(home.path().join(OLD).join("late.luau").is_file());
        assert!(!home.path().join("scripts.v1-2").exists());
    }

    #[test]
    fn a_home_with_only_shipped_defaults_is_no_04_home() {
        let home = tempfile::tempdir().unwrap();
        seed::seed_at_start(home.path()).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(done.notices.is_empty(), "{done:?}");
        assert!(!home.path().join(V1_DIR).exists());
        assert!(home.path().join(MARKER).is_file());
    }

    #[test]
    fn an_existing_scripts_v1_is_never_written_over() {
        let home = home_04();
        write(&home.path().join(V1_DIR).join("old.txt"), "keep");
        let done = upgrade(home.path()).unwrap();
        assert!(done.notices[0].contains("scripts.v1-2/git"), "{done:?}");
        assert_eq!(
            fs::read_to_string(home.path().join(V1_DIR).join("old.txt")).unwrap(),
            "keep"
        );
        assert!(home.path().join("scripts.v1-2/git/init.luau").is_file());
    }

    #[test]
    fn folder_code_trust_goes_even_from_a_marked_home() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(MARKER), "").unwrap();
        let trusted = json!({"version": 1, "folders": ["/a"], "allowed": {"/a": {"x": ["http"]}}});
        fs::write(home.path().join("trusted.json"), trusted.to_string()).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert_eq!(done.log.len(), 1, "{done:?}");
        let now: Value =
            serde_json::from_str(&fs::read_to_string(home.path().join("trusted.json")).unwrap())
                .unwrap();
        assert_eq!(now, json!({"version": 1, "folders": ["/a"]}));
    }

    #[test]
    fn the_notices_wait_until_a_window_has_them() {
        let home = home_04();
        let first = upgrade(home.path()).unwrap().notices;
        assert_eq!(first.len(), 3, "{first:?}");
        // The server stopped before any window came: the next start says
        // them again.
        assert_eq!(upgrade(home.path()).unwrap().notices, first);
        heard(home.path()).unwrap();
        assert!(upgrade(home.path()).unwrap().notices.is_empty());
        assert!(!home.path().join(NOTICES).exists());
        heard(home.path()).unwrap();
    }

    #[test]
    fn a_failure_after_the_moves_puts_everything_back() {
        for step in ["move back", "lock", "notices"] {
            let home = home_04();
            let scripts = home.path().join(OLD);
            let before = seed::hash_dir(&scripts).unwrap();
            FAIL_AT.with(|f| f.set(Some(step)));
            let done = upgrade(home.path()).unwrap();
            FAIL_AT.with(|f| f.set(None));
            assert!(done.wait, "{step}: {done:?}");
            assert!(
                done.notices.len() == 1 && done.notices[0].contains("close whatever uses"),
                "{step}: {done:?}"
            );
            assert!(
                done.log
                    .iter()
                    .any(|l| l.contains(&format!("failed at {step}"))),
                "{step}: {done:?}"
            );
            let _ = fs::remove_file(scripts.join(".lock"));
            assert_eq!(seed::hash_dir(&scripts).unwrap(), before, "{step}");
            assert!(!home.path().join(V1_DIR).exists(), "{step}");
            assert!(!home.path().join(MARKER).exists(), "{step}");
            assert!(!home.path().join(NOTICES).exists(), "{step}");
            // The next start upgrades it.
            let done = upgrade(home.path()).unwrap();
            assert!(!done.wait, "{step}: {done:?}");
            assert_eq!(done.notices.len(), 3, "{step}: {done:?}");
            assert!(home.path().join(V1_DIR).join("git/init.luau").is_file());
            assert!(home.path().join(MARKER).is_file());
        }
    }

    #[test]
    fn a_marker_that_cannot_be_written_keeps_the_notices() {
        let home = home_04();
        FAIL_AT.with(|f| f.set(Some("marker")));
        let done = upgrade(home.path()).unwrap();
        FAIL_AT.with(|f| f.set(None));
        assert!(!done.wait, "{done:?}");
        assert_eq!(done.notices.len(), 3, "{done:?}");
        assert!(!home.path().join(MARKER).exists());
        // The next start finds no 0.4 home, marks it and says the saved
        // notices again.
        let next = upgrade(home.path()).unwrap();
        assert_eq!(next.notices, done.notices);
        assert!(home.path().join(MARKER).is_file());
    }

    #[test]
    fn a_lockfile_that_does_not_parse_leaves_the_home_unmarked() {
        let home = home_04();
        let lock = home.path().join(OLD).join("lock.json");
        let good = fs::read(&lock).unwrap();
        fs::write(&lock, "{not json").unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(done.wait, "{done:?}");
        assert!(
            done.notices[0].contains("lock.json cannot be read"),
            "{done:?}"
        );
        assert!(!home.path().join(MARKER).exists());
        assert!(!home.path().join(V1_DIR).exists());
        // Fixed, it is upgraded at the next start.
        fs::write(&lock, good).unwrap();
        assert!(!upgrade(home.path()).unwrap().wait);
        assert!(home.path().join(V1_DIR).exists());
    }
}
