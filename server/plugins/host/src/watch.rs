//! Dev folders reload on change (plugin API v3 spec 16.1). The watcher
//! looks at each `[plugins] dev` folder every [`POLL`] and reloads its
//! plugin [`QUIET`] after the last change it saw.
//!
//! It polls file times and sizes: a dev folder is small, and polling
//! needs no platform watcher. Names that start with `.` (`.git`, editor
//! swap files) are skipped.
//!
//! A reload that finds the folder broken leaves the plugin stopped and
//! broken, with its coded notice, until the next change fixes it.
//!
//! Each reload writes to the plugin's own log which folder changed and
//! what `h7 plugin check` finds in it, so `h7 plugin dev` and
//! `/plugin log` show them beside the plugin's lines.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, Weak};
use std::time::{Duration, Instant};

use h7_plugins_runtime::faults::Level;
use tokio::task::JoinHandle;

use crate::actor::Origin;
use crate::host::{HostState, PluginHost};
use crate::manifest::{self, Severity};

/// How often each dev folder is looked at.
pub const POLL: Duration = Duration::from_millis(100);
/// How long a folder must stay unchanged before its plugin reloads.
pub const QUIET: Duration = Duration::from_millis(200);

/// One watched folder: what it looked like and when it last changed.
struct Folder {
    dir: PathBuf,
    seen: u64,
    changed: Option<Instant>,
}

/// Watches `dirs` until the host is gone, or the handle is aborted.
pub fn spawn(host: &PluginHost, dirs: Vec<PathBuf>) -> JoinHandle<()> {
    let weak = Arc::downgrade(&host.0);
    tokio::spawn(run(weak, dirs))
}

async fn run(host: Weak<HostState>, dirs: Vec<PathBuf>) {
    if dirs.is_empty() {
        return;
    }
    let Some(first) = look(dirs.clone()).await else {
        return;
    };
    let mut folders: Vec<Folder> = dirs
        .into_iter()
        .zip(first)
        .map(|(dir, seen)| Folder {
            dir,
            seen,
            changed: None,
        })
        .collect();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if host.strong_count() == 0 {
            return;
        }
        let dirs = folders.iter().map(|f| f.dir.clone()).collect();
        let Some(now) = look(dirs).await else { return };
        for (f, seen) in folders.iter_mut().zip(now) {
            if seen != f.seen {
                f.seen = seen;
                f.changed = Some(Instant::now());
                continue;
            }
            if f.changed.is_some_and(|at| at.elapsed() >= QUIET) {
                f.changed = None;
                let Some(state) = host.upgrade() else { return };
                reload(&PluginHost(state), &f.dir).await;
            }
        }
    }
}

/// Each folder's fingerprint, off the async workers. `None` when the
/// blocking pool is gone (the runtime is shutting down).
async fn look(dirs: Vec<PathBuf>) -> Option<Vec<u64>> {
    tokio::task::spawn_blocking(move || {
        dirs.iter()
            .map(|d| fingerprint(d.as_path()))
            .collect::<Vec<u64>>()
    })
    .await
    .ok()
}

/// Reloads the plugin read from `dir`, by the name the host knows it by.
async fn reload(host: &PluginHost, dir: &Path) {
    let Some(name) = host.0.dev_name(dir) else {
        tracing::warn!(dir = %dir.display(), "a dev folder changed but no plugin was read from it");
        return;
    };
    let line = format!("a file changed in {}: reloading", dir.display());
    host.0
        .shared
        .books
        .with(&name, |b| b.write(Level::Info, &line));
    if let Err(e) = host.reload(&name).await {
        tracing::warn!(plugin = %name, error = %e, "reloading a dev plugin failed");
        return;
    }
    write_check(&host.0, &name, dir).await;
    match host.0.broken_code(&name) {
        Some((code, message)) => {
            tracing::warn!(plugin = %name, %code, "a dev plugin is broken after a change: {message}");
        }
        None => tracing::info!(plugin = %name, "a dev plugin reloaded after a change"),
    }
}

/// Writes what `h7 plugin check` finds in `dir` to `name`'s log, a line
/// per problem.
pub(crate) async fn write_check(state: &HostState, name: &str, dir: &Path) {
    let at = dir.to_path_buf();
    let Ok(problems) = tokio::task::spawn_blocking(move || manifest::check_dir(&at)).await else {
        return;
    };
    state.shared.books.with(name, |b| {
        for p in &problems {
            let level = if p.level == Severity::Error {
                Level::Error
            } else {
                Level::Warn
            };
            b.write(level, &format!("check: {p}"));
        }
    });
}

/// A hash of every file's path, size and modified time under `dir`. A
/// missing folder has its own value, so creating it counts as a change.
pub fn fingerprint(dir: &Path) -> u64 {
    let mut h = DefaultHasher::new();
    dir.exists().hash(&mut h);
    let mut stack = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(at) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                files.push((entry.path(), meta.len(), meta.modified().ok()));
            }
        }
    }
    files.sort();
    files.hash(&mut h);
    h.finish()
}

impl HostState {
    /// The name of the dev plugin read from `dir`, running or broken.
    pub(crate) fn dev_name(&self, dir: &Path) -> Option<String> {
        let specs = read(&self.shared.specs);
        let spec = specs
            .values()
            .find(|s| s.origin == Origin::Dev && s.dir == dir);
        if let Some(spec) = spec {
            return Some(spec.name.clone());
        }
        drop(specs);
        read(&self.broken)
            .values()
            .find(|b| b.origin == Origin::Dev && b.dir == dir)
            .map(|b| b.name.clone())
    }

    /// `name`'s code and message when it is broken.
    pub(crate) fn broken_code(&self, name: &str) -> Option<(String, String)> {
        read(&self.broken)
            .get(name)
            .map(|b| (b.code.as_str().to_string(), b.message.clone()))
    }
}

fn read<T>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}
