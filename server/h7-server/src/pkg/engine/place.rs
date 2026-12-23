//! Swapping plugin folders in and out, journaled so that a change killed
//! part-way is undone by the next one.
//!
//! The journal (`<home>/.installing/journal.json`) is written before the
//! first folder moves and removed once the lockfile is written. It names
//! each plugin the change touches, whether its folder was there, and the
//! hash its lockfile entry gets (none for a removal). The next change,
//! under the plugin lock, reads it: if `lock.json` already holds those
//! hashes the change finished and only the old folders are deleted;
//! otherwise every folder is put back as it was.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::seed::{self, Lock};

/// A build's files: (`/`-separated path, bytes).
pub type Files = [(String, Vec<u8>)];

/// One plugin folder to change: its new files, or `None` to remove it.
pub struct Change<'a> {
    pub name: &'a str,
    pub files: Option<&'a Files>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Journal {
    /// `install` or `remove`, for the notice.
    op: String,
    /// The folder under `.installing` that holds the old folders.
    work: String,
    plugins: Vec<Journaled>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Journaled {
    name: String,
    /// `scripts/<name>` was there before.
    had: bool,
    /// The lockfile hash once done; `None` when it is removed.
    hash: Option<String>,
}

fn installing(home: &Path) -> PathBuf {
    home.join(".installing")
}

fn journal_path(home: &Path) -> PathBuf {
    installing(home).join("journal.json")
}

fn old_folder(home: &Path, work: &str, name: &str) -> PathBuf {
    installing(home).join(work).join("old").join(name)
}

/// Writes each change's files into a fresh folder outside the plugin
/// folder, journals the change, then moves each `<home>/scripts/<name>`
/// aside and the new folder in, then runs `commit` (the lockfile write).
/// The old folders are kept until all of that succeeded: if any step fails
/// every folder is put back, so the plugin folder and `lock.json` never
/// disagree and the server never loads half a plugin. Run under the plugin
/// lock, after [`recover`].
pub fn place_all(
    home: &Path,
    op: &str,
    changes: &[Change],
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let work = std::process::id().to_string();
    let work_dir = installing(home).join(&work);
    let _ = fs::remove_dir_all(&work_dir);
    let journal = Journal {
        op: op.into(),
        work: work.clone(),
        plugins: (changes.iter())
            .map(|c| Journaled {
                name: c.name.into(),
                had: seed::plugins_dir(home).join(c.name).exists(),
                hash: c.files.map(seed::hash_files),
            })
            .collect(),
    };
    let result = (|| {
        for change in changes {
            if let Some(files) = change.files {
                stage(&work_dir.join("new").join(change.name), files)
                    .map_err(|e| format!("cannot {op} {}: {e}", change.name))?;
            }
        }
        fail_point("<staged>").map_err(|e| e.to_string())?;
        fs::create_dir_all(seed::plugins_dir(home)).map_err(|e| e.to_string())?;
        fs::create_dir_all(work_dir.join("old")).map_err(|e| e.to_string())?;
        let text = serde_json::to_vec_pretty(&journal).map_err(|e| e.to_string())?;
        h7_core::atomic::write(&journal_path(home), &text)
            .map_err(|e| format!("cannot write the install journal: {e}"))?;
        for change in changes {
            let staged = work_dir.join("new").join(change.name);
            swap(
                change.files.map(|_| staged.as_path()),
                &seed::plugins_dir(home).join(change.name),
                &old_folder(home, &work, change.name),
                change.name,
            )
            .map_err(|e| format!("cannot {op} {}: {e}", change.name))?;
        }
        commit()?;
        fail_point("<committed>").map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => {
            clean_up(home, &work);
            Ok(())
        }
        Err(e) => match undo(home, &journal) {
            Ok(()) => {
                clean_up(home, &work);
                Err(e)
            }
            // The journal stays: the next change tries again.
            Err(why) => Err(format!("{e}; putting the old folders back failed: {why}")),
        },
    }
}

fn stage(staged: &Path, files: &Files) -> io::Result<()> {
    fs::create_dir_all(staged)?;
    for (rel, bytes) in files {
        let path = staged.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
    }
    Ok(())
}

/// Moves `target` (if there) to `old`, then `staged` (if any) to `target`.
fn swap(staged: Option<&Path>, target: &Path, old: &Path, name: &str) -> io::Result<()> {
    if target.exists() {
        seed::rename(target, old)?;
    }
    fail_point(name)?;
    match staged {
        Some(staged) => seed::rename(staged, target),
        None => Ok(()),
    }
}

/// Puts every folder the journal names back as it was, the last first.
/// Each step reads the disk, so it is right wherever the change stopped.
/// A `scripts/<name>` is deleted only when it is this change's build (or,
/// for a removal, absent): one something else put there since (the Python
/// installer does not read this journal) is left as is, with its old
/// folder, and named in the error so the journal stays.
fn undo(home: &Path, journal: &Journal) -> io::Result<()> {
    let mut left = Vec::new();
    for plugin in journal.plugins.iter().rev() {
        let target = seed::plugins_dir(home).join(&plugin.name);
        let old = old_folder(home, &journal.work, &plugin.name);
        let ours = |target: &Path| -> io::Result<bool> {
            Ok(match &plugin.hash {
                Some(hash) => seed::hash_dir(target)? == *hash,
                None => false,
            })
        };
        if plugin.had {
            // No old folder: its swap had not begun.
            if old.exists() {
                if target.exists() {
                    if !ours(&target)? {
                        left.push(format!(
                            "{} (its old folder is {})",
                            target.display(),
                            old.display()
                        ));
                        continue;
                    }
                    fs::remove_dir_all(&target)?;
                }
                seed::rename(&old, &target)?;
            }
        } else if target.exists() && ours(&target)? {
            fs::remove_dir_all(&target)?;
        }
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "changed since, so left as is: {}. Put back what you need, then delete {}",
            left.join(", "),
            journal_path(home).display()
        )))
    }
}

/// Removes the journal, then the old folders.
fn clean_up(home: &Path, work: &str) {
    let _ = fs::remove_file(journal_path(home));
    let _ = fs::remove_dir_all(installing(home).join(work));
    let _ = fs::remove_dir(installing(home));
}

/// Deletes the work folders (named by a process id) of changes killed
/// before they wrote their journal: they hold only staged builds. Run
/// with no journal, under the plugin lock. Other entries (the Python
/// installer's `.installing/<name>` and `.txn-*`) are left alone.
fn clear_unjournaled(home: &Path) {
    let Ok(entries) = fs::read_dir(installing(home)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let digits = name
            .to_str()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if digits && entry.path().is_dir() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let _ = fs::remove_dir(installing(home));
}

/// Finishes or undoes a change that was killed part-way (its journal is
/// still there). Run under the plugin lock. Returns a notice, or nothing.
pub fn recover(home: &Path, lock: &Lock) -> Result<Vec<String>, String> {
    let path = journal_path(home);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            clear_unjournaled(home);
            return Ok(Vec::new());
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let unreadable = |why: String| {
        format!(
            "an earlier plugin change stopped part-way and its journal {} cannot be read ({why}); \
             the old plugins it kept are in {}. Put back what you need, then delete the journal",
            path.display(),
            installing(home).display()
        )
    };
    let journal: Journal = serde_json::from_str(&text).map_err(|e| unreadable(e.to_string()))?;
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    if !plain(&journal.work) || (journal.plugins.iter()).any(|p| !h7_manifest::valid_name(&p.name))
    {
        return Err(unreadable("it names a folder H7 does not use".into()));
    }
    let done = (journal.plugins.iter())
        .all(|p| lock.plugins.get(&p.name).map(|e| e.hash.as_str()) == p.hash.as_deref());
    if done {
        clean_up(home, &journal.work);
        return Ok(Vec::new());
    }
    undo(home, &journal)
        .map_err(|e| format!("cannot undo an earlier plugin change that stopped part-way: {e}"))?;
    clean_up(home, &journal.work);
    let names: Vec<&str> = journal.plugins.iter().map(|p| p.name.as_str()).collect();
    Ok(vec![format!(
        "h7/txn_recovered: an earlier {} stopped part-way; undone ({})",
        journal.op,
        names.join(", ")
    )])
}

/// How the tests make a step fail.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
pub enum Fail {
    /// The step returns an error.
    Error,
    /// The process dies there (a panic the test catches).
    Kill,
}

#[cfg(test)]
thread_local! {
    /// The step the tests make fail: a plugin name (between moving its old
    /// folder aside and its new one in), `<staged>`, `<lock>` or
    /// `<committed>`.
    pub static FAIL_AT: std::cell::RefCell<Option<(String, Fail)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn fail_point(at: &str) -> io::Result<()> {
    let fail = FAIL_AT.with(|f| {
        (f.borrow().as_ref())
            .filter(|(name, _)| name == at)
            .map(|(_, how)| *how)
    });
    match fail {
        Some(Fail::Error) => Err(io::Error::other("the test made it fail")),
        Some(Fail::Kill) => panic!("the test killed it at {at}"),
        None => Ok(()),
    }
}

#[cfg(not(test))]
pub fn fail_point(_: &str) -> io::Result<()> {
    Ok(())
}
