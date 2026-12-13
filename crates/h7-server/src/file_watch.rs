//! Watching files for hot reload: the OS's change events, from the server's
//! one file watcher ([`crate::watch::Watcher`], over `notify`:
//! ReadDirectoryChangesW, inotify, FSEvents), gathered into batches.
//!
//! An editor's save is several events (a temp file, a rename, a write), and
//! a `git checkout` is hundreds. `Debounce` waits until the files have been
//! quiet for `DEBOUNCE`, but never longer than `MAX_DELAY` from the first
//! event, and hands over every path seen as one batch. It is pure (time is
//! passed in), so tests drive it without sleeping; `debounced` is the async
//! loop around it, fed by any channel of paths.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::NoticeLevel;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::plugins::{PluginError, PluginHost, ReloadMode};
use crate::ui::UiHub;
use crate::watch::{WatchHandle, WatchKind, WatchRequest, Watcher};

/// How long the files must be quiet before a batch goes out.
pub const DEBOUNCE: Duration = Duration::from_millis(100);

/// The longest a batch waits after its first event, however busy the files.
pub const MAX_DELAY: Duration = Duration::from_millis(500);

/// Paths gathered until they have been quiet for a while.
#[derive(Debug)]
pub struct Debounce {
    quiet: Duration,
    max_delay: Duration,
    pending: BTreeSet<PathBuf>,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Debounce {
    pub fn new(quiet: Duration, max_delay: Duration) -> Debounce {
        Debounce {
            quiet,
            max_delay,
            pending: BTreeSet::new(),
            first: None,
            last: None,
        }
    }

    /// Notes that `path` changed at `now`.
    pub fn push(&mut self, path: PathBuf, now: Instant) {
        self.pending.insert(path);
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// When the pending batch is due; `None` with nothing pending.
    pub fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        Some((last + self.quiet).min(first + self.max_delay))
    }

    /// The pending batch, if it is due at `now`.
    pub fn take(&mut self, now: Instant) -> Option<BTreeSet<PathBuf>> {
        if self.deadline()? > now {
            return None;
        }
        self.flush()
    }

    /// The pending batch, due or not.
    pub fn flush(&mut self) -> Option<BTreeSet<PathBuf>> {
        self.first = None;
        self.last = None;
        let batch = std::mem::take(&mut self.pending);
        (!batch.is_empty()).then_some(batch)
    }
}

/// Feeds `events` through a `Debounce` and runs `on_batch` for each batch,
/// one at a time (events that arrive meanwhile wait for the next batch).
/// Returns when `events` closes, after the last batch.
pub async fn debounced<F, Fut>(
    mut events: mpsc::UnboundedReceiver<PathBuf>,
    quiet: Duration,
    max_delay: Duration,
    mut on_batch: F,
) where
    F: FnMut(BTreeSet<PathBuf>) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut debounce = Debounce::new(quiet, max_delay);
    loop {
        let deadline = debounce.deadline();
        tokio::select! {
            event = events.recv() => match event {
                Some(path) => debounce.push(path, Instant::now()),
                None => {
                    if let Some(batch) = debounce.flush() {
                        on_batch(batch).await;
                    }
                    return;
                }
            },
            () = sleep_until(deadline) => {
                if let Some(batch) = debounce.take(Instant::now()) {
                    on_batch(batch).await;
                }
            }
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Watches files while it lives.
pub struct FileWatcher {
    _handles: Vec<WatchHandle>,
    _forwards: Vec<AbortOnDrop>,
}

/// Aborts a forwarding task when dropped.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The watcher's own window; `debounced` gathers its batches further.
const WATCH_WINDOW: Duration = Duration::from_millis(20);

/// Paths per watcher batch; more in one window is reported as the target itself.
const WATCH_BATCH: usize = 4096;

/// Starts watching each `(path, recursive)` target and sends every path a
/// change names to `tx` (both names of a rename; the target itself when the
/// watcher dropped events). A missing directory target is created first; a
/// file target must exist. Reads are not changes. Call it inside a tokio
/// runtime.
pub fn watch(
    targets: &[(PathBuf, bool)],
    tx: mpsc::UnboundedSender<PathBuf>,
) -> Result<FileWatcher, String> {
    let mut handles = Vec::new();
    let mut forwards = Vec::new();
    for (path, recursive) in targets {
        if path.extension().is_none() && !path.exists() {
            let _ = std::fs::create_dir_all(path);
        }
        let (handle, mut batches) = Watcher::start(WatchRequest {
            root: path.clone(),
            recursive: *recursive,
            ignore: Vec::new(),
            debounce: WATCH_WINDOW,
            max_batch: WATCH_BATCH,
        })
        .map_err(|error| error.to_string())?;
        let tx = tx.clone();
        let root = path.clone();
        let forward = tokio::spawn(async move {
            while let Some(batch) = batches.recv().await {
                if batch.overflow {
                    let _ = tx.send(root.clone());
                }
                for event in batch.events {
                    if let WatchKind::Renamed { from } = event.kind {
                        let _ = tx.send(from);
                    }
                    let _ = tx.send(event.path);
                }
            }
        });
        handles.push(handle);
        forwards.push(AbortOnDrop(forward.abort_handle()));
    }
    Ok(FileWatcher {
        _handles: handles,
        _forwards: forwards,
    })
}

/// `path` relative to `root`, also when one of them is spelled through a
/// symlink (macOS reports `/private/var/...` for `/var/...`).
fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    let root = std::fs::canonicalize(root).ok()?;
    let parent = path.parent()?;
    let parent = std::fs::canonicalize(parent).ok()?;
    let full = parent.join(path.file_name()?);
    full.strip_prefix(&root).ok().map(Path::to_path_buf)
}

/// The plugins whose code a batch of changed paths touches: a plugin
/// directory that appeared or went, or a `.luau` file or `plugin.toml`
/// anywhere in one. Other files (data a plugin writes next to its code,
/// editor swap files) are not code and reload nothing.
pub fn plugins_touched(plugins_dir: &Path, paths: &BTreeSet<PathBuf>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for path in paths {
        let Some(rel) = relative(plugins_dir, path) else {
            continue;
        };
        // The directory itself: the watcher dropped what changed (an
        // overflow), so every plugin in it may have.
        if rel.as_os_str().is_empty() {
            let dirs = std::fs::read_dir(plugins_dir)
                .into_iter()
                .flatten()
                .flatten();
            names.extend(
                dirs.filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
                    .filter_map(|d| d.file_name().to_str().map(str::to_owned))
                    .filter(|name| !name.starts_with('.')),
            );
            continue;
        }
        let mut parts = rel.components();
        let Some(Component::Normal(name)) = parts.next() else {
            continue;
        };
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let whole_dir = parts.next().is_none();
        let code = path.extension().is_some_and(|e| e == "luau" || e == "lua")
            || path.file_name().is_some_and(|f| f == "plugin.toml");
        if whole_dir || code {
            names.insert(name.to_owned());
        }
    }
    names
}

/// Reloads each plugin a batch touches, one after the other, and says so
/// in every window. A failed reload has already been announced by the
/// host (which keeps the running version).
pub async fn reload_touched(
    host: &Arc<dyn PluginHost>,
    hub: Option<&UiHub>,
    plugins_dir: &Path,
    batch: &BTreeSet<PathBuf>,
) -> Vec<(String, Result<(), PluginError>)> {
    let mut outcome = Vec::new();
    for name in plugins_touched(plugins_dir, batch) {
        // A busy plugin's reload waits for its tasks (the reload guard); the host says so.
        let result = host
            .reload_with(Some(&name), ReloadMode::WhenIdle)
            .await
            .map(|infos| infos.iter().any(|i| i.name == name && i.reload_pending));
        match &result {
            Ok(true) => tracing::info!(plugin = %name, "plugin reload waits for its tasks"),
            Ok(false) => {
                tracing::info!(plugin = %name, "plugin reloaded after a change");
                if let Some(hub) = hub {
                    hub.system_toast(format!("plugin {name} reloaded"), NoticeLevel::Info);
                }
            }
            // A directory with no plugin in it, or one that went.
            Err(PluginError::NotFound(_)) => {}
            Err(error) => tracing::warn!(plugin = %name, %error, "plugin reload failed"),
        }
        outcome.push((name, result.map(drop)));
    }
    outcome
}

/// Reloads plugins whose files change under `plugins_dir`, until the
/// returned future is dropped (or the watcher cannot start: then it logs
/// why and returns).
pub async fn watch_plugins(host: Arc<dyn PluginHost>, hub: Option<UiHub>, plugins_dir: PathBuf) {
    let (tx, rx) = mpsc::unbounded_channel();
    let _watcher = match watch(&[(plugins_dir.clone(), true)], tx) {
        Ok(watcher) => watcher,
        Err(error) => {
            tracing::warn!(%error, "cannot watch the plugins directory; no hot reload");
            return;
        }
    };
    tracing::info!(dir = %plugins_dir.display(), "watching plugins for changes");
    debounced(rx, DEBOUNCE, MAX_DELAY, |batch| {
        let host = Arc::clone(&host);
        let hub = hub.clone();
        let dir = plugins_dir.clone();
        async move {
            reload_touched(&host, hub.as_ref(), &dir, &batch).await;
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// When each batch went out (from the start) and what was in it.
    type Batches = Arc<Mutex<Vec<(Duration, BTreeSet<PathBuf>)>>>;

    #[tokio::test(start_paused = true)]
    async fn a_burst_becomes_one_batch_once_quiet() {
        let t0 = Instant::now();
        let mut d = Debounce::new(100 * MS, 500 * MS);
        assert_eq!(d.deadline(), None);
        assert_eq!(d.take(t0), None);
        d.push("a".into(), t0);
        d.push("b".into(), t0 + 30 * MS);
        d.push("a".into(), t0 + 60 * MS);
        assert_eq!(d.deadline(), Some(t0 + 160 * MS));
        assert_eq!(d.take(t0 + 159 * MS), None);
        let batch = d.take(t0 + 160 * MS).unwrap();
        assert_eq!(batch, BTreeSet::from(["a".into(), "b".into()]));
        assert_eq!(d.deadline(), None);
        assert_eq!(d.flush(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_steady_stream_still_goes_out_after_the_max_delay() {
        let t0 = Instant::now();
        let mut d = Debounce::new(100 * MS, 500 * MS);
        for i in 0..20 {
            d.push(format!("f{i}").into(), t0 + i * 50 * MS);
        }
        // Never quiet for 100 ms, but the first event was 500 ms ago.
        assert_eq!(d.deadline(), Some(t0 + 500 * MS));
        assert_eq!(d.take(t0 + 500 * MS).unwrap().len(), 20);
    }

    /// The loop, fed through a channel under tokio's paused clock: events
    /// are injected, no file system and no real waiting.
    #[tokio::test(start_paused = true)]
    async fn the_loop_batches_injected_events() {
        let (tx, rx) = mpsc::unbounded_channel();
        let batches: Batches = Arc::default();
        let seen = Arc::clone(&batches);
        let t0 = Instant::now();
        let task = tokio::spawn(debounced(rx, 100 * MS, 500 * MS, move |batch| {
            seen.lock().unwrap().push((t0.elapsed(), batch));
            async {}
        }));
        tx.send(PathBuf::from("x.luau")).unwrap();
        tokio::time::sleep(40 * MS).await;
        tx.send(PathBuf::from("y.luau")).unwrap();
        tokio::time::sleep(300 * MS).await;
        tx.send(PathBuf::from("z.luau")).unwrap();
        tokio::time::sleep(300 * MS).await;
        drop(tx);
        task.await.unwrap();
        let batches = batches.lock().unwrap();
        assert_eq!(batches.len(), 2, "{batches:?}");
        assert_eq!(batches[0].0, 140 * MS);
        assert_eq!(batches[0].1.len(), 2);
        assert_eq!(batches[1].0, 440 * MS);
        assert_eq!(batches[1].1, BTreeSet::from([PathBuf::from("z.luau")]));
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_pending_when_the_events_end_still_goes_out() {
        let (tx, rx) = mpsc::unbounded_channel();
        let count = Arc::new(Mutex::new(0));
        let seen = Arc::clone(&count);
        tx.send(PathBuf::from("a")).unwrap();
        drop(tx);
        debounced(rx, 100 * MS, 500 * MS, move |_| {
            *seen.lock().unwrap() += 1;
            async {}
        })
        .await;
        assert_eq!(*count.lock().unwrap(), 1);
    }

    #[test]
    fn only_code_and_plugin_directories_touch_a_plugin() {
        let root = Path::new(if cfg!(windows) {
            r"C:\h7\plugins"
        } else {
            "/h7/plugins"
        });
        let batch: BTreeSet<PathBuf> = [
            root.join("notes").join("init.luau"),
            root.join("git").join("lib").join("util.luau"),
            root.join("perm").join("plugin.toml"),
            root.join("fresh"),
            root.join("data").join("state.json"),
            root.join("swap").join(".init.luau.swp"),
            root.join(".hidden").join("init.luau"),
            root.parent().unwrap().join("config.toml"),
        ]
        .into_iter()
        .collect();
        let names: Vec<_> = plugins_touched(root, &batch).into_iter().collect();
        assert_eq!(names, ["fresh", "git", "notes", "perm"]);
    }

    /// An overflowed batch names the directory itself: every plugin in it.
    #[test]
    fn the_plugins_directory_itself_touches_every_plugin() {
        let root = tempfile::tempdir().unwrap();
        for dir in ["a", "b", ".hidden"] {
            std::fs::create_dir(root.path().join(dir)).unwrap();
        }
        std::fs::write(root.path().join("README.md"), "").unwrap();
        let batch: BTreeSet<PathBuf> = [root.path().to_path_buf()].into_iter().collect();
        let names: Vec<_> = plugins_touched(root.path(), &batch).into_iter().collect();
        assert_eq!(names, ["a", "b"]);
    }
}
