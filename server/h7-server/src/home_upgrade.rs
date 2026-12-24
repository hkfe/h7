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
//! `h7-server seed` upgrades first too: an update (h7up) runs the new
//! version's seed before its first start, and `h7 plugin` runs it before
//! each command. Seeding a 0.4 home that was not upgraded would put this
//! H7's defaults over 0.4's unedited ones, and could leave nothing to
//! tell it from a 0.5 home.
//!
//! Once looked at, the home gets the marker [`MARKER`] and is never looked
//! at again; a fresh home gets it on its first start (or seed). No 0.4 release
//! undoes the upgrade: 0.4 run on the home finds this H7's defaults in
//! `scripts/` and never reads `scripts.v1/`. Going back is by hand (the
//! migration guide says how): stop H7, move what is in `scripts.v1/` back to
//! `scripts/`, delete [`MARKER`].
//!
//! A `scripts/` that is a link (a symlink, or a junction on Windows,
//! into a dotfiles folder, say) is not emptied: the link itself becomes
//! `scripts.v1`, and a new `scripts/` folder takes the defaults. The
//! user's own schema 3 plugins are copied back from it.
//!
//! A `lock.json` that does not parse, or none at all, does not keep the
//! defaults away: the v1 folders named as a default of a released 0.2 to
//! 0.4 ([`OLD_DEFAULTS`]) are taken for 0.4's, and a notice says so.
//!
//! The notices wait in [`NOTICES`] until a window on a thread has them:
//! a server that stops before then says them at its next start.
//!
//! An upgrade that fails part way puts every entry back in `scripts/`,
//! and seeding waits for the next start, which tries again; the notice
//! says what to do from what failed. A server killed part way leaves
//! [`JOURNAL`], naming the
//! `scripts.v1*` folder: the next start puts that folder back first, then
//! upgrades again.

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

/// Written before the first move, naming the `scripts.v1*` folder the
/// plugins go to; removed once the upgrade is done or put back.
pub const JOURNAL: &str = "upgrade-in-progress";

/// 0.4's plugin folder.
const OLD: &str = "scripts";

/// Where 0.4's plugins go.
pub const V1_DIR: &str = "scripts.v1";

/// How long the upgrade waits for a plugin command that holds the plugin
/// folder; when it runs longer, the next start tries again.
const WAIT: Duration = Duration::from_secs(3);

/// The defaults a released 0.2 to 0.4 seeded (0.4.1 had them all): with
/// no `lock.json` to tell, a v1 folder by one of these names is 0.4's.
const OLD_DEFAULTS: &[&str] = &[
    "agents",
    "approvals",
    "autotitle",
    "chats",
    "discord",
    "fork",
    "git",
    "groups",
    "manager",
    "models",
    "motion",
    "notifications",
    "saver",
    "search",
    "status",
    "themes",
    "thinking",
    "working",
];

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
    if !put_back_interrupted(home, &mut done) {
        done.wait = true;
        return Ok(done);
    }
    let (lock, _) = old_lock(home, &mut done.log);
    if is_04(home, &lock) {
        let held = h7_core::plugins_lock::exclusive(home, WAIT);
        let moved = match held {
            // `h7-server seed` upgrades too: one that ran while this
            // waited for the lock has upgraded the home already. What
            // moves is looked at again, under the lock.
            Ok(_held) => match still_04(home) {
                Some((lock, guessed)) => move_plugins(home, &mut done, &lock, guessed),
                None => Ok(()),
            },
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
            done.notices.push(cannot_move(&e));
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

/// The lockfile of `scripts/` to tell 0.4's defaults by, and whether it
/// was guessed ([`guess_lock`]) because there is none, an empty one or
/// one that cannot be read.
fn old_lock(home: &Path, log: &mut Vec<String>) -> (Lock, bool) {
    match lock_in(&home.join(OLD)) {
        Ok(lock) if !lock.plugins.is_empty() => (lock, false),
        // None (or an empty one): 0.4 always wrote it, so a v1 folder
        // under a released default's name is 0.4's.
        Ok(lock) => {
            let guess = guess_lock(home);
            match guess.plugins.is_empty() {
                true => (lock, false),
                false => (guess, true),
            }
        }
        Err(e) => {
            log.push(format!(
                "{OLD}/lock.json cannot be read ({e}): the v1 folders named as 0.4's defaults are taken for them"
            ));
            (guess_lock(home), true)
        }
    }
}

/// The lockfile [`old_lock`] gives while the home is still a 0.4 home
/// to upgrade; None once another process (a server start, `h7-server
/// seed`) has upgraded it: it is marked, or `scripts/` no longer has
/// 0.4's defaults.
fn still_04(home: &Path) -> Option<(Lock, bool)> {
    if home.join(MARKER).exists() {
        return None;
    }
    let (lock, guessed) = old_lock(home, &mut Vec::new());
    is_04(home, &lock).then_some((lock, guessed))
}

/// Puts back an upgrade a stopped server left part way ([`JOURNAL`]), so
/// this start upgrades the home again. False when it could not: the
/// next start tries again.
fn put_back_interrupted(home: &Path, done: &mut Upgraded) -> bool {
    let journal = home.join(JOURNAL);
    let name = match fs::read_to_string(&journal) {
        Ok(name) => name.trim().to_string(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
        Err(e) => {
            done.log.push(format!(
                "{JOURNAL} cannot be read ({e}): the home is looked at again at the next start"
            ));
            return false;
        }
    };
    let numbered = (name.strip_prefix(V1_DIR).and_then(|n| n.strip_prefix('-')))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if name != V1_DIR && !numbered {
        done.log.push(format!(
            "{JOURNAL} names no {V1_DIR} folder ({name:?}): the home is looked at again at the next start"
        ));
        done.notices.push(format!(
            "an upgrade of 0.4's plugins stopped part way and {JOURNAL} in the H7 home is damaged: \
             move what is in {V1_DIR}*/ back to {OLD}/, delete {JOURNAL} and restart H7. \
             The default plugins wait until then"
        ));
        return false;
    }
    let _held = match h7_core::plugins_lock::exclusive(home, WAIT) {
        Ok(held) => held,
        Err(e) => {
            done.log.push(format!(
                "cannot take the plugin folder ({e}): the 0.4 home is upgraded at the next start"
            ));
            return false;
        }
    };
    let v1 = home.join(&name);
    if is_link(&v1) {
        put_back_link(&home.join(OLD), &v1);
    } else if v1.exists() {
        put_back(&home.join(OLD), &v1);
    }
    if v1.exists() || is_link(&v1) {
        done.log.push(format!(
            "an upgrade stopped part way and {name}/ cannot move back to {OLD}/: the next start tries again"
        ));
        done.notices.push(format!(
            "H7 cannot move 0.4's plugins back from {name}/ to {OLD}/: close whatever uses a file \
             there (an editor, say) and restart H7. The default plugins wait until then"
        ));
        return false;
    }
    // Its notices are said again by the upgrade that follows.
    let cleared = heard(home).and_then(|()| fs::remove_file(&journal));
    if let Err(e) = cleared {
        done.log.push(format!(
            "cannot remove {JOURNAL} ({e}): the home is looked at again at the next start"
        ));
        return false;
    }
    done.log.push(format!(
        "an upgrade stopped part way: 0.4's plugins went back from {name}/ to {OLD}/"
    ));
    true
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

/// What failed to move tells the user what to do.
fn cannot_move(e: &io::Error) -> String {
    let todo = match e.kind() {
        io::ErrorKind::PermissionDenied if cfg!(unix) => {
            format!("give your user write permission on {OLD}/ and the folders in it")
        }
        io::ErrorKind::CrossesDevices => format!(
            "{OLD}/ and the H7 home are on different drives: move the plugins in {OLD}/ \
             to {V1_DIR}/ in the H7 home yourself"
        ),
        _ => "close whatever uses a file there (an editor, say)".to_string(),
    };
    format!(
        "H7 cannot move 0.4's plugins out of {OLD}/ ({e}): {todo}, and restart H7. \
         The default plugins wait until then"
    )
}

/// A lockfile for a 0.4 home whose own cannot tell: each v1 folder in
/// `scripts/` named as a released default ([`OLD_DEFAULTS`]) is one, of
/// unknown hash (so none counts as edited).
fn guess_lock(home: &Path) -> Lock {
    let old = home.join(OLD);
    let plugins = (OLD_DEFAULTS.iter())
        .filter(|name| {
            let dir = old.join(name);
            dir.is_dir() && v1_plugin(&dir)
        })
        .map(|name| {
            let entry = seed::Entry {
                version: String::new(),
                hash: String::new(),
                source: FROM_DEFAULTS.into(),
                requires: Vec::new(),
                other: BTreeMap::new(),
            };
            (name.to_string(), entry)
        })
        .collect();
    Lock {
        version: LOCK_VERSION,
        plugins,
        removed: Vec::new(),
        other: BTreeMap::new(),
    }
}

/// A symlink, or a junction on Windows.
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
        || fs::read_link(path).is_ok()
}

/// Copies the folder `from` to `to` (which must not exist).
fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// The lockfile in `dir`, as version 2; empty when there is none, an
/// error when it cannot be read or does not parse.
fn lock_in(dir: &Path) -> io::Result<Lock> {
    let text = match fs::read_to_string(dir.join("lock.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Lock::default()),
        Err(e) => return Err(e),
    };
    let mut lock: Lock =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(io::Error::other)?;
    // A version-1 entry of the user's that is kept gets what version 2 has.
    lock.upgrade();
    Ok(lock)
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
///
/// A `scripts/` that is a link is renamed itself, and a new folder takes
/// its place: what it links to is left as it is.
fn move_plugins(home: &Path, done: &mut Upgraded, lock: &Lock, guessed: bool) -> io::Result<()> {
    let old = home.join(OLD);
    let v1 = free_v1_dir(home);
    let shown = v1
        .file_name()
        .map_or_else(|| V1_DIR.to_string(), |n| n.to_string_lossy().into_owned());
    let linked = is_link(&old);
    if !linked {
        fs::create_dir(&v1)?;
    }
    let journal = home.join(JOURNAL);
    if let Err(e) = h7_core::atomic::write(&journal, shown.as_bytes()) {
        if !linked {
            let _ = fs::remove_dir(&v1);
        }
        return Err(e);
    }
    // The new folder's lock file, held while the upgrade fills it (the
    // held one went with the link).
    let mut fresh_lock = None;
    let moved = match linked {
        true => move_link(home, &old, &v1).map(|file| fresh_lock = Some(file)),
        false => move_all(&old, &v1),
    };
    let how = How { linked, guessed };
    let sorted = moved.and_then(|()| sort_out(home, &v1, &shown, lock, how));
    drop(fresh_lock);
    match sorted {
        Ok((log, notices)) => {
            if let Err(e) = fs::remove_file(&journal) {
                done.log.push(format!("cannot remove {JOURNAL} ({e})"));
            }
            done.log.push(format!(
                "a 0.4 home: its plugins moved from {OLD}/ to {shown}/, untouched"
            ));
            if linked {
                done.log.push(format!(
                    "{OLD}/ was a link: the link is {shown} now, and {OLD}/ a new folder"
                ));
            }
            if guessed {
                done.log.push(format!(
                    "{OLD}/lock.json could not tell 0.4's defaults: the v1 folders named as one were taken for them"
                ));
            }
            done.log.extend(log);
            done.notices.extend(notices);
            Ok(())
        }
        Err(e) => {
            if linked {
                put_back_link(&old, &v1);
            } else {
                put_back(&old, &v1);
            }
            if !v1.exists() && !is_link(&v1) {
                let _ = fs::remove_file(&journal);
            }
            Err(e)
        }
    }
}

/// How the plugins moved.
#[derive(Clone, Copy)]
struct How {
    /// `scripts/` was a link, renamed itself.
    linked: bool,
    /// `lock.json` could not tell 0.4's defaults: [`guess_lock`] did.
    guessed: bool,
}

/// Renames the link `old` to `v1` and makes `old` a new folder. Its lock
/// file, locked: the caller holds it while it fills the folder.
fn move_link(home: &Path, old: &Path, v1: &Path) -> io::Result<fs::File> {
    seed::rename(old, v1)?;
    fault("fresh folder")?;
    fs::create_dir(old)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(h7_core::plugins_lock::path(home))?;
    // Nobody else knows the folder yet: this cannot wait.
    file.try_lock().map_err(io::Error::other)?;
    Ok(file)
}

/// Undoes [`move_link`]: the new `old` goes (it holds only copies and a
/// fresh lockfile) and the link `v1` is `old` again.
fn put_back_link(old: &Path, v1: &Path) {
    let fresh = old.exists() && !is_link(old);
    if fresh && fs::remove_dir_all(old).is_err() {
        return;
    }
    let _ = seed::rename(v1, old);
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
///
/// `lock` is 0.4's, or one [`guess_lock`] made (`how.guessed`); from a
/// link (`how.linked`) the schema 3 plugins are copied back, not moved.
fn sort_out(
    home: &Path,
    v1: &Path,
    shown: &str,
    lock: &Lock,
    how: How,
) -> io::Result<(Vec<String>, Vec<String>)> {
    let How { linked, guessed } = how;
    let old = home.join(OLD);
    let mut log = Vec::new();
    let mut edited = Vec::new();
    for (name, entry) in &lock.plugins {
        let dir = v1.join(name);
        if entry.source == FROM_DEFAULTS
            && !entry.hash.is_empty()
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
            match linked {
                true if path.is_dir() => copy_dir(&path, &old.join(&name))?,
                true => fs::copy(&path, old.join(&name)).map(|_| ())?,
                false => seed::rename(&path, &old.join(&name))?,
            }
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
    if guessed {
        notices.push(format!(
            "{OLD}/lock.json could not be read (or there was none), so the plugins named as \
             0.4's defaults were taken for them: they are in {shown}/, with any edits you made, \
             and v2 replaced them"
        ));
    }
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
        assert!(!home.path().join(JOURNAL).exists());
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
    fn a_version_1_lock_keeps_the_users_v2_plugins_as_version_2_entries() {
        let home = home_04();
        let path = home.path().join(OLD).join("lock.json");
        let mut lock: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        lock["version"] = json!(1);
        fs::write(&path, lock.to_string()).unwrap();
        upgrade(home.path()).unwrap();
        let fresh: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(fresh["version"], json!(LOCK_VERSION));
        let fancy = &fresh["plugins"]["fancy"];
        assert_eq!(fancy["explicit"], json!(true), "{fresh}");
        assert_eq!(fancy["installed_at"], json!(seed::UNKNOWN_TIME), "{fresh}");
        // 0.4's own lockfile is kept as it was.
        let kept = fs::read_to_string(home.path().join(V1_DIR).join("lock.json")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&kept).unwrap(), lock);
    }

    #[test]
    fn an_upgrade_done_by_another_process_meanwhile_is_seen() {
        let home = home_04();
        assert!(still_04(home.path()).is_some());
        upgrade(home.path()).unwrap();
        assert!(still_04(home.path()).is_none());
        // Even before the other process marked the home: its fresh
        // lockfile records no 0.4 default.
        fs::remove_file(home.path().join(MARKER)).unwrap();
        assert!(still_04(home.path()).is_none());
        // A lockfile that cannot be read: the v1 folders named as 0.4's
        // defaults still make it one.
        let other = home_04();
        fs::write(other.path().join(OLD).join("lock.json"), "{").unwrap();
        assert!(still_04(other.path()).is_some_and(|(_, guessed)| guessed));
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
            assert!(!home.path().join(JOURNAL).exists(), "{step}");
            // The next start upgrades it.
            let done = upgrade(home.path()).unwrap();
            assert!(!done.wait, "{step}: {done:?}");
            assert_eq!(done.notices.len(), 3, "{step}: {done:?}");
            assert!(home.path().join(V1_DIR).join("git/init.luau").is_file());
            assert!(home.path().join(MARKER).is_file());
        }
    }

    /// Moves `names` of `scripts/` into `scripts.v1/` and writes the
    /// journal, as a server killed part way through the moves leaves it.
    fn half_moved(home: &Path, names: &[&str]) {
        let v1 = home.join(V1_DIR);
        fs::create_dir(&v1).unwrap();
        fs::write(home.join(JOURNAL), V1_DIR).unwrap();
        for name in names {
            fs::rename(home.join(OLD).join(name), v1.join(name)).unwrap();
        }
    }

    #[test]
    fn a_server_killed_during_the_moves_is_upgraded_at_the_next_start() {
        let home = home_04();
        half_moved(home.path(), &["git", "lock.json", "mine"]);
        let done = upgrade(home.path()).unwrap();
        assert!(!done.wait, "{done:?}");
        assert_eq!(done.notices.len(), 3, "{done:?}");
        let v1 = home.path().join(V1_DIR);
        for rel in [
            "git/init.luau",
            "status/init.luau",
            "mine/init.luau",
            "lock.json",
        ] {
            assert!(v1.join(rel).is_file(), "{rel}");
        }
        assert!(!home.path().join("scripts.v1-2").exists());
        assert!(!home.path().join(JOURNAL).exists());
        assert!(home.path().join(MARKER).is_file());
        let lock: Value = serde_json::from_str(
            &fs::read_to_string(home.path().join(OLD).join("lock.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(lock["removed"], json!(["saver"]));
    }

    #[test]
    fn a_server_killed_before_the_notices_says_them_at_the_next_start() {
        let home = home_04();
        let names = [
            "status",
            "git",
            "search",
            "mine",
            "hello.luau",
            "fancy",
            "lock.json",
        ];
        half_moved(home.path(), &names);
        // sort_out brought fancy back and wrote the fresh lockfile.
        let scripts = home.path().join(OLD);
        fs::rename(
            home.path().join(V1_DIR).join("fancy"),
            scripts.join("fancy"),
        )
        .unwrap();
        let fresh = json!({"version": LOCK_VERSION, "plugins": {}, "removed": ["saver"]});
        fs::write(scripts.join("lock.json"), fresh.to_string()).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(!done.wait, "{done:?}");
        assert_eq!(done.notices.len(), 3, "{done:?}");
        assert_eq!(unheard(home.path()), done.notices);
        assert!(home.path().join(V1_DIR).join("git/init.luau").is_file());
        assert!(scripts.join("fancy/src/init.luau").is_file());
        assert!(!home.path().join(JOURNAL).exists());
    }

    #[test]
    fn a_damaged_journal_leaves_the_home_unmarked() {
        let home = home_04();
        fs::write(home.path().join(JOURNAL), "../elsewhere").unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(done.wait, "{done:?}");
        assert!(done.notices[0].contains("damaged"), "{done:?}");
        assert!(!home.path().join(MARKER).exists());
        assert!(home.path().join(OLD).join("git/init.luau").is_file());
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

    /// The upgrade of a 0.4 home whose `lock.json` could not tell: the
    /// folders named as 0.4's defaults move, and nothing counts as edited.
    fn assert_upgraded_by_name(home: &Path, done: &Upgraded) {
        assert!(!done.wait, "{done:?}");
        assert_eq!(done.notices.len(), 2, "{done:?}");
        assert!(
            done.notices[0].contains("lock.json could not be read (or there was none)"),
            "{done:?}"
        );
        assert!(
            done.notices[1].contains("your plugins hello, mine"),
            "{done:?}"
        );
        let v1 = home.join(V1_DIR);
        for rel in [
            "status/init.luau",
            "git/init.luau",
            "search/init.luau",
            "mine/init.luau",
        ] {
            assert!(v1.join(rel).is_file(), "{rel}");
        }
        let scripts = home.join(OLD);
        assert!(scripts.join("fancy/src/init.luau").is_file());
        assert!(!scripts.join("git").exists());
        assert!(home.join(MARKER).is_file());
        // Seeding then installs the defaults: none is the user's own.
        let lock = seed::read_lock(home).unwrap();
        assert!(!lock.plugins.contains_key("git"), "{lock:?}");
    }

    #[test]
    fn a_lockfile_that_does_not_parse_does_not_keep_the_defaults_away() {
        let home = home_04();
        let lock = home.path().join(OLD).join("lock.json");
        fs::write(&lock, "{not json").unwrap();
        let done = upgrade(home.path()).unwrap();
        assert_upgraded_by_name(home.path(), &done);
        assert!(
            done.log.iter().any(|l| l.contains("cannot be read")),
            "{done:?}"
        );
        // The bad lockfile moved with the rest, untouched.
        assert_eq!(
            fs::read_to_string(home.path().join(V1_DIR).join("lock.json")).unwrap(),
            "{not json"
        );
    }

    #[test]
    fn a_04_home_without_a_lockfile_is_upgraded_too() {
        let home = home_04();
        fs::remove_file(home.path().join(OLD).join("lock.json")).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert_upgraded_by_name(home.path(), &done);
    }

    #[test]
    fn the_notice_of_a_failed_move_says_what_to_do_from_the_error() {
        let crossed = io::Error::new(io::ErrorKind::CrossesDevices, "cross-device link");
        assert!(cannot_move(&crossed).contains("on different drives"));
        let busy = io::Error::other("in use");
        assert!(cannot_move(&busy).contains("close whatever uses a file there"));
        let denied = io::Error::new(io::ErrorKind::PermissionDenied, "denied");
        let said = cannot_move(&denied);
        if cfg!(unix) {
            assert!(said.contains("write permission on scripts/"), "{said}");
        } else {
            // On Windows a file held open says PermissionDenied.
            assert!(said.contains("close whatever uses a file there"), "{said}");
        }
    }

    /// A 0.4 home whose `scripts/` links to a dotfiles folder elsewhere.
    #[cfg(unix)]
    fn linked_home_04() -> (tempfile::TempDir, tempfile::TempDir) {
        let home = home_04();
        let dotfiles = tempfile::tempdir().unwrap();
        let target = dotfiles.path().join("h7-scripts");
        fs::rename(home.path().join(OLD), &target).unwrap();
        std::os::unix::fs::symlink(&target, home.path().join(OLD)).unwrap();
        (home, dotfiles)
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_scripts_folder_is_renamed_itself_and_what_it_links_to_kept() {
        let (home, dotfiles) = linked_home_04();
        let target = dotfiles.path().join("h7-scripts");
        let before = seed::hash_dir(&target).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(!done.wait, "{done:?}");
        assert_eq!(done.notices.len(), 3, "{done:?}");
        let v1 = home.path().join(V1_DIR);
        assert!(is_link(&v1));
        assert_eq!(fs::read_link(&v1).unwrap(), target);
        let scripts = home.path().join(OLD);
        assert!(!is_link(&scripts) && scripts.is_dir());
        // The user's schema 3 plugin is copied back; the folder it came
        // from keeps it, and everything else, as it was.
        assert!(scripts.join("fancy/src/init.luau").is_file());
        let _ = fs::remove_file(target.join(".lock"));
        assert_eq!(seed::hash_dir(&target).unwrap(), before);
        assert!(
            seed::read_lock(home.path())
                .unwrap()
                .plugins
                .contains_key("fancy")
        );
        assert!(home.path().join(MARKER).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_scripts_folder_that_fails_part_way_is_linked_again() {
        for step in ["fresh folder", "move back", "lock", "notices"] {
            let (home, dotfiles) = linked_home_04();
            let target = dotfiles.path().join("h7-scripts");
            let before = seed::hash_dir(&target).unwrap();
            FAIL_AT.with(|f| f.set(Some(step)));
            let done = upgrade(home.path()).unwrap();
            FAIL_AT.with(|f| f.set(None));
            assert!(done.wait, "{step}: {done:?}");
            let scripts = home.path().join(OLD);
            assert!(is_link(&scripts), "{step}");
            assert!(!is_link(&home.path().join(V1_DIR)), "{step}");
            assert!(!home.path().join(V1_DIR).exists(), "{step}");
            assert!(!home.path().join(JOURNAL).exists(), "{step}");
            let _ = fs::remove_file(target.join(".lock"));
            assert_eq!(seed::hash_dir(&target).unwrap(), before, "{step}");
            // The next start upgrades it.
            assert!(!upgrade(home.path()).unwrap().wait, "{step}");
            assert!(is_link(&home.path().join(V1_DIR)), "{step}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_server_killed_while_a_linked_folder_moved_links_it_again() {
        let (home, dotfiles) = linked_home_04();
        let target = dotfiles.path().join("h7-scripts");
        let scripts = home.path().join(OLD);
        // As a server killed right after the rename leaves it.
        fs::write(home.path().join(JOURNAL), V1_DIR).unwrap();
        fs::rename(&scripts, home.path().join(V1_DIR)).unwrap();
        fs::create_dir(&scripts).unwrap();
        let done = upgrade(home.path()).unwrap();
        assert!(!done.wait, "{done:?}");
        assert!(is_link(&home.path().join(V1_DIR)));
        assert_eq!(fs::read_link(home.path().join(V1_DIR)).unwrap(), target);
        assert!(scripts.join("fancy/src/init.luau").is_file());
        assert!(target.join("fancy/src/init.luau").is_file());
    }
}
