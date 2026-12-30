//! What is written and not sent, kept on disk: the next window has it when
//! this one was closed or did not end well. Only the user's account can
//! read it, and each draft is gone from there once it is sent or cleared.
//!
//! In H7's home, each window has a folder of its own under
//! `desktop/drafts`, which it holds by a lock on a file in it. A window
//! that starts takes over the drafts of those that hold theirs no more, so
//! no two windows ever have the same one.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use serde::Serialize;
use serde::de::IgnoredAny;

/// The longest draft: the TUI's 12 MB of text and images, and room for the
/// fields around them.
const MAX_DRAFT: usize = 12 * 1024 * 1024 + 64 * 1024;

/// The most drafts of one window, and the most bytes of them all: far more
/// than anyone writes, so that a page gone wrong cannot fill the disk.
const MAX_DRAFTS: usize = 200;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The longest name: a chat's id fits.
const MAX_NAME: usize = 128;

const LOCK: &str = "lock";
/// Before each draft's name: no name is then a device's on Windows.
const PREFIX: &str = "draft-";
const SUFFIX: &str = ".json";

/// A draft as it was kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub name: String,
    /// The page's own JSON.
    pub text: String,
}

/// This window's drafts.
#[derive(Default)]
pub struct Drafts {
    /// The home, once asked for; none in a smoke run, which keeps nothing.
    home: Option<PathBuf>,
    own: Mutex<Option<Own>>,
}

struct Own {
    folder: PathBuf,
    /// Locked as long as the app runs: the system lets go of it whatever
    /// became of the app.
    _lock: File,
}

impl Drafts {
    pub fn new(home: PathBuf) -> Drafts {
        Drafts {
            home: Some(home),
            own: Mutex::default(),
        }
    }

    /// Every draft this window has: its own, and those of windows that are
    /// gone.
    pub fn load(&self) -> io::Result<Vec<Draft>> {
        self.with(|own| {
            let mut drafts = Vec::new();
            for (name, path) in kept(&own.folder)? {
                // One that cannot be read stays, and takes no other's place.
                match fs::read_to_string(path) {
                    Ok(text) if is_draft(&text) => drafts.push(Draft { name, text }),
                    _ => eprintln!("h7-desktop: a draft kept on disk cannot be read"),
                }
            }
            Ok(drafts)
        })
        .map(Option::unwrap_or_default)
    }

    /// Keeps `text` as draft `name` in place of what it was; without a
    /// text, the draft goes.
    pub fn keep(&self, name: &str, text: Option<&str>) -> io::Result<()> {
        if !is_name(name) {
            return Err(no("no name for a draft"));
        }
        if text.is_some_and(|text| !is_draft(text)) {
            return Err(no("no draft, or one that is too large"));
        }
        self.with(|own| {
            let path = own.folder.join(format!("{PREFIX}{name}{SUFFIX}"));
            let Some(text) = text else {
                return match fs::remove_file(path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                };
            };
            let mut count = 1;
            let size = text.len() as u64;
            let (mut bytes, mut before) = (size, None);
            for (other, path) in kept(&own.folder)? {
                let kept = fs::metadata(path)?.len();
                if other != name {
                    count += 1;
                    bytes += kept;
                } else {
                    before = Some(kept);
                }
            }
            // One that takes no more than it did always goes.
            let grows = before.is_none_or(|before| size > before);
            if grows && (count > MAX_DRAFTS || bytes > MAX_BYTES) {
                return Err(no("too many drafts are kept already"));
            }
            write(&path, text)
        })
        .map(|_| ())
    }

    /// Runs `act` on this window's folder, made on the first call. One call
    /// at a time: the last one that came is what is kept.
    fn with<T>(&self, act: impl FnOnce(&Own) -> io::Result<T>) -> io::Result<Option<T>> {
        let Some(home) = &self.home else {
            return Ok(None);
        };
        let mut own = self.own.lock().unwrap_or_else(PoisonError::into_inner);
        let own = match &mut *own {
            Some(own) => own,
            none => none.insert(Own::open(home)?),
        };
        act(own).map(Some)
    }
}

impl Own {
    fn open(home: &Path) -> io::Result<Own> {
        let all = home.join("desktop").join("drafts");
        folder(&all, true)?;
        // One window at a time from here on: a folder just made has no lock
        // for a moment, and would look like one of a window that is gone.
        let turn = lock_file(&all.join(LOCK))?;
        turn.lock()?;
        let started = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        let own = all.join(format!("{}-{started}", std::process::id()));
        folder(&own, false)?;
        let lock = lock_file(&own.join(LOCK))?;
        lock.try_lock()?;
        // Without the drafts of the others this window still keeps its own.
        if let Err(e) = take_over(&all, &own) {
            eprintln!("h7-desktop: cannot take over the drafts of earlier windows: {e}");
        }
        Ok(Own {
            folder: own,
            _lock: lock,
        })
    }
}

/// Moves the drafts of windows that are gone into `own`, the newest of each
/// name, as many as one window may have. The others stay for a later
/// window: no words are lost.
fn take_over(all: &Path, own: &Path) -> io::Result<()> {
    let mut gone = Vec::new();
    let mut drafts = Vec::new();
    for entry in fs::read_dir(all)? {
        let folder = entry?.path();
        if folder == own || !folder.is_dir() {
            continue;
        }
        let Ok(lock) = lock_file(&folder.join(LOCK)) else {
            continue;
        };
        if lock.try_lock().is_err() {
            continue;
        }
        for (name, path) in kept(&folder)? {
            let file = fs::metadata(&path);
            let size = file.as_ref().map_or(0, fs::Metadata::len);
            let changed = file.and_then(|file| file.modified());
            drafts.push((changed.unwrap_or(SystemTime::UNIX_EPOCH), name, path, size));
        }
        gone.push((folder, lock));
    }
    drafts.sort_by_key(|draft| std::cmp::Reverse(draft.0));
    let (mut seen, mut count, mut bytes) = (HashSet::new(), 0, 0);
    for (_, name, path, size) in drafts {
        // An older one never comes in place of a newer that has no room.
        if !seen.insert(name.clone()) || count == MAX_DRAFTS || bytes + size > MAX_BYTES {
            continue;
        }
        fs::rename(&path, own.join(format!("{PREFIX}{name}{SUFFIX}")))?;
        count += 1;
        bytes += size;
    }
    for (folder, lock) in gone {
        if kept(&folder)?.is_empty() {
            // Windows removes no file that is open.
            drop(lock);
            fs::remove_dir_all(folder)?;
        }
    }
    Ok(())
}

/// The drafts in `folder`, by name.
fn kept(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut drafts = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let file = entry.file_name();
        let name = file.to_str().and_then(|file| {
            let name = file.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
            is_name(name).then(|| name.to_owned())
        });
        if let Some(name) = name {
            drafts.push((name, entry.path()));
        }
    }
    drafts.sort();
    Ok(drafts)
}

/// Whether `name` may be part of a file's name, on every system.
fn is_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !name.is_empty() && name.len() <= MAX_NAME && name.chars().all(plain)
}

fn is_draft(text: &str) -> bool {
    text.len() <= MAX_DRAFT
        && text.starts_with('{')
        && serde_json::from_str::<IgnoredAny>(text).is_ok()
}

fn no(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// Makes `path`, for the user's account alone. On Windows it takes the
/// home's permissions, as the server's files do.
fn folder(path: &Path, parents: bool) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(parents);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn private() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn lock_file(path: &Path) -> io::Result<File> {
    private().truncate(false).open(path)
}

/// Whole or not at all: what was there stays until the new one is written.
fn write(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = private().truncate(true).open(&new)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_data());
    drop(file);
    let kept = written.and_then(|()| fs::rename(&new, path));
    if kept.is_err() {
        let _ = fs::remove_file(new);
    }
    kept
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const HI: &str = r#"{"text":"hi"}"#;

    fn draft(name: &str, text: &str) -> Draft {
        Draft {
            name: name.into(),
            text: text.into(),
        }
    }

    fn window(home: &Path) -> Drafts {
        Drafts::new(home.to_owned())
    }

    fn folders(home: &Path) -> usize {
        let all = fs::read_dir(home.join("desktop/drafts")).unwrap();
        all.filter(|entry| entry.as_ref().unwrap().path().is_dir())
            .count()
    }

    #[test]
    fn a_draft_is_there_for_the_next_window_until_it_is_sent() {
        let home = tempfile::tempdir().unwrap();
        let first = window(home.path());
        assert_eq!(first.load().unwrap(), []);
        first.keep("new", Some(HI)).unwrap();
        first.keep("c-1", Some(r#"{"text":"a"}"#)).unwrap();
        first.keep("c-1", Some(r#"{"text":"ab"}"#)).unwrap();
        // The page loaded again.
        let both = [draft("c-1", r#"{"text":"ab"}"#), draft("new", HI)];
        assert_eq!(first.load().unwrap(), both);
        drop(first);

        let next = window(home.path());
        assert_eq!(next.load().unwrap(), both);
        assert_eq!(folders(home.path()), 1);
        next.keep("c-1", None).unwrap();
        next.keep("c-1", None).unwrap();
        drop(next);
        assert_eq!(window(home.path()).load().unwrap(), [draft("new", HI)]);
    }

    #[test]
    fn windows_open_at_once_do_not_share_a_draft() {
        let home = tempfile::tempdir().unwrap();
        let (first, second) = (window(home.path()), window(home.path()));
        first.keep("new", Some(HI)).unwrap();
        assert_eq!(second.load().unwrap(), []);
        second.keep("new", Some(r#"{"text":"two"}"#)).unwrap();
        second.keep("new", None).unwrap();
        assert_eq!(first.load().unwrap(), [draft("new", HI)]);
    }

    #[test]
    fn of_two_drafts_for_a_chat_the_newest_comes_first_and_none_is_lost() {
        let home = tempfile::tempdir().unwrap();
        let (first, second) = (window(home.path()), window(home.path()));
        second.keep("c", Some(r#"{"text":"older"}"#)).unwrap();
        first.keep("c", Some(HI)).unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        let older = second.own.lock().unwrap().as_ref().unwrap().folder.clone();
        let older = older.join("draft-c.json");
        let file = OpenOptions::new().write(true).open(older).unwrap();
        file.set_modified(old).unwrap();
        drop((file, first, second));

        let next = window(home.path());
        assert_eq!(next.load().unwrap(), [draft("c", HI)]);
        next.keep("c", None).unwrap();
        drop(next);
        let last = window(home.path());
        assert_eq!(last.load().unwrap(), [draft("c", r#"{"text":"older"}"#)]);
        assert_eq!(folders(home.path()), 1);
    }

    #[test]
    fn many_windows_that_start_at_once_share_out_the_drafts() {
        let home = tempfile::tempdir().unwrap();
        for _ in 0..5 {
            let before = window(home.path());
            before.load().unwrap();
            for n in 0..20 {
                before.keep(&format!("c{n}"), Some(HI)).unwrap();
            }
            drop(before);
            let windows: Vec<_> = (0..8).map(|_| window(home.path())).collect();
            let found: usize = std::thread::scope(|scope| {
                let loads: Vec<_> = (windows.iter())
                    .map(|window| scope.spawn(|| window.load().unwrap().len()))
                    .collect();
                loads.into_iter().map(|load| load.join().unwrap()).sum()
            });
            assert_eq!(found, 20);
        }
    }

    #[test]
    fn only_a_draft_s_name_and_text_reach_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        for name in [
            "",
            "..",
            "../x",
            "a/b",
            r"a\b",
            "c:x",
            "a.b",
            "a b",
            "a\0",
            "\u{e9}",
            &"x".repeat(129),
        ] {
            assert!(drafts.keep(name, Some(HI)).is_err(), "{name}");
            assert!(drafts.keep(name, None).is_err(), "{name}");
        }
        let large = format!(r#"{{"text":"{}"}}"#, "x".repeat(MAX_DRAFT));
        for text in ["", "hi", "[1]", r#"{"text":"#, "{} {}", &large] {
            assert!(drafts.keep("c", Some(text)).is_err(), "{text:.20}");
        }
        assert_eq!(drafts.load().unwrap(), []);
    }

    #[test]
    fn a_page_gone_wrong_does_not_fill_the_disk() {
        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        for n in 0..MAX_DRAFTS {
            drafts.keep(&format!("c{n}"), Some(HI)).unwrap();
        }
        assert!(drafts.keep("more", Some(HI)).is_err());
        // One that is there may change.
        drafts.keep("c0", Some(r#"{"text":"new"}"#)).unwrap();

        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        let large = format!(r#"{{"text":"{}"}}"#, "x".repeat(MAX_DRAFT - 100));
        let took = (0..10).filter(|n| drafts.keep(&format!("c{n}"), Some(&large)).is_ok());
        assert_eq!(took.count(), 5);
    }

    #[test]
    fn a_window_takes_over_no_more_than_it_may_have_and_can_still_save() {
        let home = tempfile::tempdir().unwrap();
        let large = |c: &str| format!(r#"{{"text":"{}"}}"#, c.repeat(MAX_DRAFT - 100));
        // Two windows at once, each with less than the most.
        let (first, second) = (window(home.path()), window(home.path()));
        for n in 0..4 {
            first.keep(&format!("a{n}"), Some(&large("a"))).unwrap();
            second.keep(&format!("b{n}"), Some(&large("b"))).unwrap();
        }
        drop((first, second));
        let next = window(home.path());
        let took = next.load().unwrap();
        assert_eq!(took.len(), 5);
        assert!(next.keep("more", Some(&large("c"))).is_err());
        next.keep("more", Some(HI)).unwrap();
        // What had no room is there once there is some.
        for draft in &took {
            next.keep(&draft.name, None).unwrap();
        }
        drop(next);
        let last = window(home.path()).load().unwrap();
        assert_eq!(last.len(), 4);
        assert!(last.iter().all(|d| !took.contains(d)));
    }

    #[test]
    fn with_too_much_kept_a_draft_may_still_get_smaller() {
        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        drafts.keep("c", Some(r#"{"text":"long"}"#)).unwrap();
        // As a window of an earlier H7 may have left it.
        let own = drafts.own.lock().unwrap().as_ref().unwrap().folder.clone();
        let file = File::create(own.join("draft-old.json")).unwrap();
        file.set_len(MAX_BYTES).unwrap();
        assert!(drafts.keep("c", Some(r#"{"text":"longer"}"#)).is_err());
        assert!(drafts.keep("new", Some(HI)).is_err());
        drafts.keep("c", Some(HI)).unwrap();
        drafts.keep("old", Some(HI)).unwrap();
        drafts.keep("new", Some(HI)).unwrap();
    }

    #[test]
    fn a_smoke_run_keeps_nothing_and_a_damaged_file_stops_nothing() {
        let none = Drafts::default();
        none.keep("c", Some(HI)).unwrap();
        assert_eq!(none.load().unwrap(), []);

        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        drafts.keep("c", Some(HI)).unwrap();
        let own = drafts.own.lock().unwrap().as_ref().unwrap().folder.clone();
        fs::write(own.join("draft-bad.json"), "{").unwrap();
        fs::write(own.join("notes.txt"), "mine").unwrap();
        assert_eq!(drafts.load().unwrap(), [draft("c", HI)]);
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_a_draft() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let drafts = window(home.path());
        drafts.keep("c", Some(HI)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let own = drafts.own.lock().unwrap().as_ref().unwrap().folder.clone();
        for folder in [&home.path().join("desktop"), &own] {
            assert_eq!(mode(folder), 0o700);
        }
        assert_eq!(mode(&own.join("draft-c.json")), 0o600);
        assert_eq!(mode(&own.join(LOCK)), 0o600);
    }
}
