//! File watching for plugins (`h7.fs.watch`, Task 9) and plugin dev mode (Task 5).
//!
//! `notify` calls back on its own thread with each OS event. The callback scopes it to the
//! watched root, drops ignored paths, and merges it per path into the window's `Pending`. A
//! debounce task on the runtime waits for the first event, waits `debounce` more, waits for
//! the consumer to have room (meanwhile new events merge into the same batch), and only then
//! takes the batch. The receiver has room for one batch, so a slow consumer gets fewer,
//! bigger batches and never a backlog. Before a batch leaves, each event is checked against
//! the disk: something that no longer exists is `removed`, and a removed path that exists again
//! is `modified`. Events in a batch are in path order.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{RecursiveMode, Watcher as _};
use tokio::sync::{Notify, mpsc};

use crate::glob;

/// Ignored unless the caller says otherwise.
pub const DEFAULT_IGNORES: [&str; 2] = [".git", "target"];

#[derive(Debug, Clone)]
pub struct WatchRequest {
    /// A file or a directory; it must exist.
    pub root: PathBuf,
    pub recursive: bool,
    /// Globs relative to `root` (see `glob`); the caller adds `DEFAULT_IGNORES` if it wants them.
    pub ignore: Vec<String>,
    pub debounce: Duration,
    /// Paths per batch; more in one window are dropped and the batch says `overflow`.
    pub max_batch: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchKind {
    Created,
    Modified,
    Removed,
    Renamed { from: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEvent {
    pub kind: WatchKind,
    /// `WatchRequest::root` joined with the path below it.
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchBatch {
    pub events: Vec<WatchEvent>,
    pub overflow: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error("{}: no such file or directory", .0.display())]
    NotFound(PathBuf),
    #[error("cannot watch {}: {message}", .path.display())]
    Notify { path: PathBuf, message: String },
}

/// One OS event, scoped and rebased, before merging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Raw {
    Created(PathBuf),
    Modified(PathBuf),
    Removed(PathBuf),
    /// The old name of a rename whose new name may follow (Windows, Linux), with the OS's
    /// tracker for the pair when it gives one (inotify's cookie; Windows gives none).
    RenameFrom(PathBuf, Option<usize>),
    /// The new name of a rename, with its tracker.
    RenameTo(PathBuf, Option<usize>),
    /// A rename half whose path is outside the root or ignored: whatever `RenameFrom` waits
    /// for a partner, this was it, so it pairs with nothing.
    RenameElsewhere,
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
}

/// A `RenameFrom` already recorded as a removal, until its `RenameTo` turns it into a rename.
struct RenameSource {
    path: PathBuf,
    /// A `RenameTo` pairs with it only when the trackers agree.
    tracker: Option<usize>,
    /// What the tentative removal changed: each path with what it held before.
    undo: Vec<(PathBuf, Option<WatchKind>)>,
}

/// The events of one window, merged per path.
pub(crate) struct Pending {
    events: BTreeMap<PathBuf, WatchKind>,
    overflow: bool,
    /// The last `RenameFrom`, waiting for its `RenameTo`.
    last_from: Option<RenameSource>,
    max: usize,
    /// For logging only.
    root: PathBuf,
}

impl Pending {
    pub(crate) fn new(root: PathBuf, max: usize) -> Self {
        Pending {
            events: BTreeMap::new(),
            overflow: false,
            last_from: None,
            max: max.max(1),
            root,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty() && !self.overflow
    }

    fn put(&mut self, path: PathBuf, kind: WatchKind) {
        if self.events.len() >= self.max && !self.events.contains_key(&path) {
            if !self.overflow {
                tracing::debug!(root = %self.root.display(), "watch batch full; events dropped");
            }
            self.overflow = true;
            return;
        }
        self.events.insert(path, kind);
    }

    pub(crate) fn push(&mut self, raw: Raw) {
        match raw {
            Raw::Created(path) => {
                let kind = match self.events.get(&path) {
                    None => WatchKind::Created,
                    Some(WatchKind::Removed) => WatchKind::Modified,
                    Some(other) => other.clone(),
                };
                self.put(path, kind);
            }
            Raw::Modified(path) => {
                let kind = match self.events.get(&path) {
                    None | Some(WatchKind::Removed) => WatchKind::Modified,
                    Some(other) => other.clone(),
                };
                self.put(path, kind);
            }
            Raw::Removed(path) => match self.events.remove(&path) {
                // Moved here in this window, then removed: the original name is what is gone.
                Some(WatchKind::Renamed { from }) => self.put(from, WatchKind::Removed),
                _ => self.put(path, WatchKind::Removed),
            },
            Raw::RenameFrom(path, tracker) => {
                // The tentative removal touches the path and, for a path renamed earlier in
                // this window, its original name; both are put back if the `RenameTo` comes.
                let mut undo = vec![(path.clone(), self.events.get(&path).cloned())];
                if let Some(WatchKind::Renamed { from }) = self.events.get(&path) {
                    undo.push((from.clone(), self.events.get(from).cloned()));
                }
                self.push(Raw::Removed(path.clone()));
                self.last_from = Some(RenameSource {
                    path,
                    tracker,
                    undo,
                });
            }
            Raw::RenameTo(to, tracker) => match self.last_from.take() {
                // A move out of the root followed by an unrelated move in has two trackers.
                Some(source) if source.tracker == tracker => {
                    for (path, before) in source.undo.into_iter().rev() {
                        match before {
                            Some(kind) => {
                                self.events.insert(path, kind);
                            }
                            None => {
                                self.events.remove(&path);
                            }
                        }
                    }
                    self.push(Raw::Renamed {
                        from: source.path,
                        to,
                    });
                }
                _ => self.push(Raw::Created(to)),
            },
            Raw::RenameElsewhere => self.last_from = None,
            Raw::Renamed { from, to } => {
                if self
                    .last_from
                    .as_ref()
                    .is_some_and(|source| source.path == from)
                {
                    self.last_from = None;
                }
                let kind = match self.events.remove(&from) {
                    Some(WatchKind::Created) => WatchKind::Created,
                    Some(WatchKind::Renamed { from: original }) => {
                        WatchKind::Renamed { from: original }
                    }
                    _ => match self.events.get(&to) {
                        // Already recorded (From and To came first): the same rename again.
                        Some(WatchKind::Renamed { from: seen }) if *seen == from => return,
                        _ => WatchKind::Renamed { from },
                    },
                };
                self.put(to, kind);
            }
        }
    }

    /// The batch of this window, checked against the disk; the window starts again empty.
    pub(crate) fn take(&mut self, exists: impl Fn(&Path) -> bool) -> WatchBatch {
        let events = std::mem::take(&mut self.events)
            .into_iter()
            .map(|(path, kind)| {
                let kind = match kind {
                    WatchKind::Removed if exists(&path) => WatchKind::Modified,
                    WatchKind::Removed => WatchKind::Removed,
                    _ if !exists(&path) => WatchKind::Removed,
                    other => other,
                };
                WatchEvent { kind, path }
            })
            .collect();
        self.last_from = None;
        WatchBatch {
            events,
            overflow: std::mem::take(&mut self.overflow),
        }
    }
}

/// Scopes OS paths to the watched root and rebases them onto the spelling the caller gave.
struct Scope {
    canonical: PathBuf,
    given: PathBuf,
    ignore: Vec<String>,
}

impl Scope {
    /// `None` for the root itself, paths outside it, and ignored paths.
    fn rebase(&self, path: &Path) -> Option<PathBuf> {
        let relative = path.strip_prefix(&self.canonical).ok()?;
        if relative.as_os_str().is_empty() {
            // The root itself: a watched file reports changes to itself.
            return (!self.given.is_dir()).then(|| self.given.clone());
        }
        if glob::ignored(&self.ignore, relative) {
            return None;
        }
        Some(self.given.join(relative))
    }

    fn raw_events(&self, event: notify::Event) -> Vec<Raw> {
        let tracker = event.attrs.tracker();
        let paths: Vec<PathBuf> = event.paths;
        let each = |make: fn(PathBuf) -> Raw| -> Vec<Raw> {
            paths
                .iter()
                .filter_map(|p| self.rebase(p))
                .map(make)
                .collect()
        };
        match event.kind {
            EventKind::Access(_) => Vec::new(),
            EventKind::Create(_) => each(Raw::Created),
            EventKind::Remove(_) => each(Raw::Removed),
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if paths.len() == 2 => {
                match (self.rebase(&paths[0]), self.rebase(&paths[1])) {
                    (Some(from), Some(to)) => vec![Raw::Renamed { from, to }],
                    // Moved in from outside (or from an ignored path), or out of it.
                    (None, Some(to)) => vec![Raw::Created(to)],
                    (Some(from), None) => vec![Raw::Removed(from)],
                    (None, None) => Vec::new(),
                }
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => paths
                .iter()
                .map(|p| match self.rebase(p) {
                    Some(path) => Raw::RenameFrom(path, tracker),
                    None => Raw::RenameElsewhere,
                })
                .collect(),
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => paths
                .iter()
                .map(|p| match self.rebase(p) {
                    Some(path) => Raw::RenameTo(path, tracker),
                    None => Raw::RenameElsewhere,
                })
                .collect(),
            // A name change without a side (macOS): what the disk says now.
            EventKind::Modify(ModifyKind::Name(_)) => paths
                .iter()
                .filter_map(|p| {
                    let rebased = self.rebase(p)?;
                    Some(if p.symlink_metadata().is_ok() {
                        Raw::Created(rebased)
                    } else {
                        Raw::Removed(rebased)
                    })
                })
                .collect(),
            EventKind::Modify(_) | EventKind::Any | EventKind::Other => each(Raw::Modified),
        }
    }
}

struct Shared {
    pending: Mutex<Pending>,
    wake: Notify,
}

/// Stops the OS watch and the debounce task when dropped; the receiver then ends.
pub struct WatchHandle {
    _watcher: notify::RecommendedWatcher,
    task: tokio::task::AbortHandle,
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Watcher;

impl Watcher {
    /// Starts watching. Call it inside a tokio runtime: the debounce task runs on it.
    pub fn start(
        request: WatchRequest,
    ) -> Result<(WatchHandle, mpsc::Receiver<WatchBatch>), WatchError> {
        let canonical = std::fs::canonicalize(&request.root)
            .map_err(|_| WatchError::NotFound(request.root.clone()))?;
        let scope = Scope {
            canonical: canonical.clone(),
            given: request.root.clone(),
            ignore: request.ignore.clone(),
        };
        let shared = Arc::new(Shared {
            pending: Mutex::new(Pending::new(request.root.clone(), request.max_batch)),
            wake: Notify::new(),
        });
        let sink = Arc::clone(&shared);
        let failed = |error: notify::Error| WatchError::Notify {
            path: request.root.clone(),
            message: error.to_string(),
        };
        let mut watcher =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                let event = match result {
                    Ok(event) => event,
                    Err(error) => {
                        tracing::warn!(%error, "file watch error");
                        return;
                    }
                };
                let raws = scope.raw_events(event);
                if raws.is_empty() {
                    return;
                }
                let mut pending = sink.pending.lock().unwrap_or_else(PoisonError::into_inner);
                for raw in raws {
                    pending.push(raw);
                }
                drop(pending);
                sink.wake.notify_one();
            })
            .map_err(failed)?;
        let mode = if request.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher.watch(&canonical, mode).map_err(failed)?;
        let (tx, rx) = mpsc::channel(1);
        let task = tokio::spawn(debounce(shared, request.debounce, tx)).abort_handle();
        Ok((
            WatchHandle {
                _watcher: watcher,
                task,
            },
            rx,
        ))
    }
}

async fn debounce(shared: Arc<Shared>, window: Duration, tx: mpsc::Sender<WatchBatch>) {
    loop {
        shared.wake.notified().await;
        tokio::time::sleep(window).await;
        // Room first: while the consumer is busy, new events merge into this batch.
        let Ok(permit) = tx.reserve().await else {
            return;
        };
        let batch = {
            let mut pending = shared
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if pending.is_empty() {
                continue;
            }
            // A dangling symlink exists too: it is an entry, whatever it points to.
            pending.take(|path| path.symlink_metadata().is_ok())
        };
        permit.send(batch);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const WAIT: Duration = Duration::from_secs(15);

    fn p(name: &str) -> PathBuf {
        PathBuf::from("/w").join(name)
    }

    fn pending() -> Pending {
        Pending::new(PathBuf::from("/w"), 1000)
    }

    fn exists_none(_: &Path) -> bool {
        false
    }

    fn exists_all(_: &Path) -> bool {
        true
    }

    #[test]
    fn a_window_merges_by_path() {
        let mut w = pending();
        w.push(Raw::Created(p("a")));
        w.push(Raw::Modified(p("a")));
        w.push(Raw::Modified(p("b")));
        w.push(Raw::Modified(p("b")));
        w.push(Raw::Removed(p("c")));
        w.push(Raw::Created(p("c"))); // removed and back: changed
        let batch = w.take(exists_all);
        assert_eq!(
            batch.events,
            [
                WatchEvent {
                    kind: WatchKind::Created,
                    path: p("a")
                },
                WatchEvent {
                    kind: WatchKind::Modified,
                    path: p("b")
                },
                WatchEvent {
                    kind: WatchKind::Modified,
                    path: p("c")
                },
            ]
        );
        assert!(!batch.overflow);
        assert!(w.is_empty());
    }

    #[test]
    fn created_then_removed_is_removed() {
        // Not dropped: on macOS a file that existed before can arrive as "created" (FSEvents
        // flags are sticky), and losing its removal would be worse than a spare "removed".
        let mut w = pending();
        w.push(Raw::Created(p("a")));
        w.push(Raw::Removed(p("a")));
        assert_eq!(
            w.take(exists_none).events,
            [WatchEvent {
                kind: WatchKind::Removed,
                path: p("a")
            }]
        );
    }

    #[test]
    fn renames_pair_up() {
        // Both paths in one event (Linux gives this after From and To).
        let mut w = pending();
        w.push(Raw::Renamed {
            from: p("a"),
            to: p("b"),
        });
        assert_eq!(
            w.take(exists_all).events,
            [WatchEvent {
                kind: WatchKind::Renamed { from: p("a") },
                path: p("b")
            }]
        );
        // From then To (Windows), then Both again (Linux): one rename.
        let mut w = pending();
        w.push(Raw::RenameFrom(p("a"), None));
        w.push(Raw::RenameTo(p("b"), None));
        w.push(Raw::Renamed {
            from: p("a"),
            to: p("b"),
        });
        assert_eq!(
            w.take(exists_all).events,
            [WatchEvent {
                kind: WatchKind::Renamed { from: p("a") },
                path: p("b")
            }]
        );
        // A file created in this window and renamed is simply created under its new name.
        let mut w = pending();
        w.push(Raw::Created(p("a")));
        w.push(Raw::Renamed {
            from: p("a"),
            to: p("b"),
        });
        assert_eq!(
            w.take(exists_all).events,
            [WatchEvent {
                kind: WatchKind::Created,
                path: p("b")
            }]
        );
        // A To without a From: created. A From without a To: removed.
        let mut w = pending();
        w.push(Raw::RenameTo(p("x"), None));
        w.push(Raw::RenameFrom(p("y"), None));
        let events = w.take(|path| path == p("x"));
        assert_eq!(
            events.events,
            [
                WatchEvent {
                    kind: WatchKind::Created,
                    path: p("x")
                },
                WatchEvent {
                    kind: WatchKind::Removed,
                    path: p("y")
                },
            ]
        );
    }

    #[test]
    fn rename_halves_pair_only_with_the_same_tracker() {
        // inotify: `a` moved out of the root (cookie 1), then an unrelated `b` moved in (cookie 2).
        let mut w = pending();
        w.push(Raw::RenameFrom(p("a"), Some(1)));
        w.push(Raw::RenameTo(p("b"), Some(2)));
        assert_eq!(
            w.take(|path| path == p("b")).events,
            [
                WatchEvent {
                    kind: WatchKind::Removed,
                    path: p("a")
                },
                WatchEvent {
                    kind: WatchKind::Created,
                    path: p("b")
                },
            ]
        );
        // A half outside the root or ignored pairs with nothing (Windows has no trackers).
        let mut w = pending();
        w.push(Raw::RenameFrom(p("a"), None));
        w.push(Raw::RenameElsewhere);
        w.push(Raw::RenameTo(p("b"), None));
        assert_eq!(
            w.take(|path| path == p("b")).events,
            [
                WatchEvent {
                    kind: WatchKind::Removed,
                    path: p("a")
                },
                WatchEvent {
                    kind: WatchKind::Created,
                    path: p("b")
                },
            ]
        );
        // A chain a -> b -> c in one window is one rename.
        let mut w = pending();
        for (from, to) in [("a", "b"), ("b", "c")] {
            w.push(Raw::RenameFrom(p(from), None));
            w.push(Raw::RenameTo(p(to), None));
        }
        assert_eq!(
            w.take(|path| path == p("c")).events,
            [WatchEvent {
                kind: WatchKind::Renamed { from: p("a") },
                path: p("c")
            }]
        );
        // The same cookie on both halves: one rename.
        let mut w = pending();
        w.push(Raw::RenameFrom(p("a"), Some(7)));
        w.push(Raw::RenameTo(p("b"), Some(7)));
        assert_eq!(
            w.take(exists_all).events,
            [WatchEvent {
                kind: WatchKind::Renamed { from: p("a") },
                path: p("b")
            }]
        );
    }

    #[test]
    fn the_disk_has_the_last_word() {
        let mut w = pending();
        w.push(Raw::Modified(p("gone")));
        w.push(Raw::Removed(p("back")));
        let batch = w.take(|path| path == p("back"));
        assert_eq!(
            batch.events,
            [
                WatchEvent {
                    kind: WatchKind::Modified,
                    path: p("back")
                },
                WatchEvent {
                    kind: WatchKind::Removed,
                    path: p("gone")
                },
            ]
        );
    }

    #[test]
    fn too_many_paths_overflow() {
        let mut w = Pending::new(PathBuf::from("/w"), 2);
        for name in ["a", "b", "c", "d"] {
            w.push(Raw::Modified(p(name)));
        }
        w.push(Raw::Modified(p("a"))); // an existing path still merges
        let batch = w.take(exists_all);
        assert_eq!(batch.events.len(), 2);
        assert!(batch.overflow);
        assert!(
            !w.take(exists_all).overflow,
            "the flag is reset with each batch"
        );
    }

    // ---- against the real OS --------------------------------------------------

    fn request(root: &Path, recursive: bool) -> WatchRequest {
        WatchRequest {
            root: root.to_path_buf(),
            recursive,
            ignore: DEFAULT_IGNORES.iter().map(|s| (*s).to_owned()).collect(),
            debounce: Duration::from_millis(100),
            max_batch: 1000,
        }
    }

    /// FSEvents starts reporting a moment after the watch is set up.
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    /// Batches until one holds an event for `path`; that event.
    async fn event_for(rx: &mut mpsc::Receiver<WatchBatch>, path: &Path) -> WatchEvent {
        tokio::time::timeout(WAIT, async {
            loop {
                let batch = rx.recv().await.expect("the watcher is running");
                if let Some(event) = batch.events.into_iter().find(|e| e.path == path) {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no event for {}", path.display()))
    }

    /// Every event that arrives within `quiet`.
    async fn drain(rx: &mut mpsc::Receiver<WatchBatch>, quiet: Duration) -> Vec<WatchEvent> {
        let mut all = Vec::new();
        while let Ok(Some(batch)) = tokio::time::timeout(quiet, rx.recv()).await {
            all.extend(batch.events);
        }
        all
    }

    #[tokio::test]
    async fn created_modified_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (_handle, mut rx) = Watcher::start(request(dir.path(), true)).unwrap();
        settle().await;
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one").unwrap();
        assert_eq!(event_for(&mut rx, &file).await.kind, WatchKind::Created);
        settle().await;
        std::fs::write(&file, "two").unwrap();
        let kind = event_for(&mut rx, &file).await.kind;
        // macOS may repeat the sticky "created" flag for a later write.
        assert!(
            matches!(kind, WatchKind::Modified | WatchKind::Created),
            "{kind:?}"
        );
        settle().await;
        std::fs::remove_file(&file).unwrap();
        assert_eq!(event_for(&mut rx, &file).await.kind, WatchKind::Removed);
    }

    #[tokio::test]
    async fn renames() {
        let dir = tempfile::tempdir().unwrap();
        let (_handle, mut rx) = Watcher::start(request(dir.path(), true)).unwrap();
        settle().await;
        let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
        std::fs::write(&a, "x").unwrap();
        event_for(&mut rx, &a).await;
        settle().await;
        std::fs::rename(&a, &b).unwrap();
        let kind = event_for(&mut rx, &b).await.kind;
        // Paired where the OS pairs them (Linux, Windows); macOS reports two unrelated paths.
        assert!(
            kind == WatchKind::Renamed { from: a.clone() } || kind == WatchKind::Created,
            "{kind:?}"
        );
    }

    #[tokio::test]
    async fn ignores_and_debouncing() {
        let dir = tempfile::tempdir().unwrap();
        for sub in [".git", "target", "keep"] {
            std::fs::create_dir(dir.path().join(sub)).unwrap();
        }
        let (_handle, mut rx) = Watcher::start(request(dir.path(), true)).unwrap();
        settle().await;
        let kept = dir.path().join("keep").join("z.txt");
        for i in 0..10 {
            std::fs::write(dir.path().join(".git").join("x"), format!("{i}")).unwrap();
            std::fs::write(dir.path().join("target").join("y"), format!("{i}")).unwrap();
            std::fs::write(&kept, format!("{i}")).unwrap();
        }
        let mut all = vec![event_for(&mut rx, &kept).await];
        all.extend(drain(&mut rx, Duration::from_secs(1)).await);
        for event in &all {
            let inside = |sub: &str| event.path.starts_with(dir.path().join(sub));
            assert!(!inside(".git") && !inside("target"), "{event:?}");
        }
        // Ten writes within one window: one event, or two if the OS split them across windows.
        let count = all.iter().filter(|e| e.path == kept).count();
        assert!((1..=2).contains(&count), "{all:?}");
    }

    #[tokio::test]
    async fn a_non_recursive_watch_stays_at_the_top() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let (_handle, mut rx) = Watcher::start(request(dir.path(), false)).unwrap();
        settle().await;
        std::fs::write(dir.path().join("sub").join("x"), "x").unwrap();
        let top = dir.path().join("top.txt");
        std::fs::write(&top, "t").unwrap();
        let mut all = vec![event_for(&mut rx, &top).await];
        all.extend(drain(&mut rx, Duration::from_millis(500)).await);
        // The folder itself may be reported as changed; nothing inside it is.
        let inside = dir.path().join("sub").join("x");
        assert!(all.iter().all(|e| e.path != inside), "{all:?}");
    }

    #[tokio::test]
    async fn dropping_the_handle_ends_the_stream() {
        let dir = tempfile::tempdir().unwrap();
        let (handle, mut rx) = Watcher::start(request(dir.path(), true)).unwrap();
        drop(handle);
        let end = tokio::time::timeout(WAIT, async { while rx.recv().await.is_some() {} }).await;
        assert!(end.is_ok(), "the stream did not end");
    }

    #[tokio::test]
    async fn a_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert!(matches!(
            Watcher::start(request(&missing, true)),
            Err(WatchError::NotFound(path)) if path == missing
        ));
    }
}
