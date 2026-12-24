//! Workspace (apis/workspace, design spec 5): folders as H7 sees them.
//! One instance of a plugin serves every folder; this is how it tells
//! them apart, without each plugin tidying paths itself (groups' `M.tidy`,
//! worktrees' `folder_key`).
//!
//! - `Key` is h7-core's `folder_key` (resolved, no `\\?\`, lowercase on
//!   Windows); a folder that does not exist yet is resolved as far as it
//!   exists, its other `.` and `..` taken out by hand. The hub keys
//!   folders the same way.
//! - `Root` and `MainRoot` come from [`crate::git::Layout`], read from
//!   the disk without running git; `Trusted` from h7-core's trust.
//! - `Describe` caches each folder's facts for a few seconds: it is called
//!   often (every row a plugin draws) and must stay cheap.
//! - `Folders` is a live value (`tokio::sync::watch`, the stand-in for
//!   ReadValue until M3.3); the hub hands [`WorkspaceHost::threads`] the
//!   folder of every live thread when one opens, closes or moves.
//! - No scopes. A folder on a network share is never looked at: its key
//!   comes from its text, and it has no repository and no trust.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use h7_lua::error::H7Error;
use tokio::sync::watch;

use super::bad_argument;
use crate::git::{Layout, layout};

/// The service's key in plugin.toml.
pub const SERVICE: &str = "workspace";

/// How long `Describe` trusts what it found (a `git init` shows after).
const FRESH: Duration = Duration::from_secs(2);
/// The most folders whose facts are kept.
const CACHE_CAP: usize = 512;

/// `apis/workspace` `Folder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// The folder as threads report it (or as asked).
    pub path: PathBuf,
    pub key: String,
    /// The repository root containing it (a worktree's own root).
    pub root: Option<PathBuf>,
    /// The main repository's root for a linked worktree, else `root`.
    pub main_root: Option<PathBuf>,
    pub trusted: bool,
    /// Live threads in it.
    pub threads: usize,
}

/// Whether the user trusted a folder (h7-core's `Core::folder_trusted`).
pub type Trust = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// What `Describe` caches: everything but the thread count.
#[derive(Clone)]
struct Facts {
    seen: Instant,
    root: Option<PathBuf>,
    main_root: Option<PathBuf>,
    trusted: bool,
}

#[derive(Default)]
struct Inner {
    /// Live threads per folder key, and the path the first reported.
    threads: BTreeMap<String, (PathBuf, usize)>,
    cache: HashMap<String, Facts>,
}

/// The Workspace host.
#[derive(Clone)]
pub struct WorkspaceHost {
    folders: watch::Sender<Vec<Folder>>,
    trust: Trust,
    inner: Arc<Mutex<Inner>>,
}

impl WorkspaceHost {
    pub fn new(trust: Trust) -> WorkspaceHost {
        WorkspaceHost {
            folders: watch::channel(Vec::new()).0,
            trust,
            inner: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `Workspace.Folders`: folders with at least one thread, by key.
    pub fn folders(&self) -> watch::Receiver<Vec<Folder>> {
        self.folders.subscribe()
    }

    /// `Workspace:Describe(path)`.
    pub fn describe(&self, path: &str) -> Result<Folder, H7Error> {
        let path = full(path, "Workspace:Describe")?;
        Ok(self.folder(&path, key(&path)))
    }

    fn folder(&self, path: &Path, key: String) -> Folder {
        let now = Instant::now();
        let cached = (self.lock().cache.get(&key).cloned())
            .filter(|facts| now.duration_since(facts.seen) < FRESH);
        let facts = cached.unwrap_or_else(|| {
            let repo = Layout::find(path);
            let facts = Facts {
                seen: now,
                root: repo.as_ref().map(|r| r.root.clone()),
                main_root: repo.map(|r| r.main_root),
                // Trust reads the folder from the disk: never a share's.
                trusted: layout::local(path) && (self.trust)(path),
            };
            let mut inner = self.lock();
            if inner.cache.len() >= CACHE_CAP {
                inner
                    .cache
                    .retain(|_, f| now.duration_since(f.seen) < FRESH);
                if inner.cache.len() >= CACHE_CAP {
                    inner.cache.clear();
                }
            }
            inner.cache.insert(key.clone(), facts.clone());
            facts
        });
        let threads = (self.lock().threads.get(&key)).map_or(0, |(_, n)| *n);
        Folder {
            path: path.to_path_buf(),
            key,
            root: facts.root,
            main_root: facts.main_root,
            trusted: facts.trusted,
            threads,
        }
    }

    /// `Workspace:FindUp(dir, name)`: `dir/name`, else the same in each
    /// folder above, the nearest first. nil, before any file call, for a
    /// `dir` that is not a full path and for a `name` that is not one
    /// plain name ([`plain_name`]), as v1's `find_up`. Nothing on a
    /// network share.
    pub fn find_up(&self, dir: &str, name: &str) -> Option<PathBuf> {
        let dir = PathBuf::from(dir);
        if !dir.is_absolute() || !plain_name(name) || !layout::local(&dir) {
            return None;
        }
        // Only the folders really above it, whatever `..` it has.
        let dir = layout::resolve(&dir);
        (dir.ancestors())
            .filter(|d| !d.as_os_str().is_empty())
            .map(|d| d.join(name))
            .find(|candidate| std::fs::symlink_metadata(candidate).is_ok())
    }

    /// `Workspace:Inside(a, b)`: whether `a` is `b` or inside it, by key.
    pub fn inside(&self, a: &str, b: &str) -> Result<bool, H7Error> {
        let a = key(&full(a, "Workspace:Inside")?);
        let b = key(&full(b, "Workspace:Inside")?);
        Ok(super::git::inside(&a, &b))
    }

    /// The live threads' folders, one per thread (the hub's seam): the
    /// thread counts and `Folders` follow.
    pub fn threads(&self, folders: &[PathBuf]) {
        let mut counted: BTreeMap<String, (PathBuf, usize)> = BTreeMap::new();
        for folder in folders {
            let entry = counted.entry(key(folder));
            entry.or_insert_with(|| (folder.clone(), 0)).1 += 1;
        }
        self.lock().threads = counted.clone();
        let list: Vec<Folder> = (counted.into_iter())
            .map(|(key, (path, _))| self.folder(&path, key))
            .collect();
        self.folders.send_if_modified(|all| {
            let changed = *all != list;
            *all = list;
            changed
        });
    }

    /// The user trusted or stopped trusting a folder: facts are read again.
    pub fn forget(&self) {
        self.lock().cache.clear();
    }
}

/// `path` as a full path, or the method's `h7/bad_argument`.
fn full(path: &str, method: &str) -> Result<PathBuf, H7Error> {
    let p = PathBuf::from(path);
    if p.is_absolute() {
        Ok(p)
    } else {
        Err(bad_argument(format!(
            "{method} takes a full path, not {path:?}"
        )))
    }
}

/// Whether `name` is one plain name for `FindUp`, on every system: not
/// empty, `.` or `..`, and no `/`, `\` or `:` (a path, a drive or
/// network path, or on Windows an alternate data stream: `.git:x`).
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// Whether `path` is in `$workspace` (a thread folder or below it), by
/// key, as Fs.d.luau defines it: when `home` is false (a tier that may not
/// use `$home`), a thread folder that is `user_home` or holds it (a drive
/// root, `/`, `C:\Users`) adds nothing, or a thread at `~` would let
/// Describe and FindUp probe `~/.ssh`.
pub fn in_workspace(path: &Path, folders: &[PathBuf], user_home: &Path, home: bool) -> bool {
    let target = key(path);
    let user_home = (!home && user_home.is_absolute()).then(|| key(user_home));
    (folders.iter()).any(|folder| {
        let folder = key(folder);
        let holds_home = user_home
            .as_ref()
            .is_some_and(|h| super::git::inside(h, &folder));
        !holds_home && super::git::inside(&target, &folder)
    })
}

/// A folder's key: [`layout::key`].
pub fn key(path: &Path) -> String {
    layout::key(path)
}

#[cfg(test)]
mod tests;
