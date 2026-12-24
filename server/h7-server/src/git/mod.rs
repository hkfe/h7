//! Repository state, computed once per repository and shared by every
//! plugin (design spec 5, the Git service's primitive).
//!
//! - [`Git::status`] runs `git status --porcelain=v2 --branch -z` with
//!   optional locks off, so reading never rewrites the index (which would
//!   wake the watcher again), and `core.fsmonitor` off, so it never runs a
//!   program the repository names.
//! - git runs only in a repository whose root [`Git::trusting`] takes
//!   (none by default): its config can name programs (filters, hooks). The
//!   Git service trusts a repository a thread's folder is in, or one the
//!   user trusted. With `core.fsmonitor` off, status can still run
//!   `filter.<name>.clean` drivers; trust from a thread's folder accepts
//!   that. An untrusted repository has no status, and its watcher runs no
//!   git until it is trusted.
//! - [`Git::watch`] shares one watcher per repository (a worktree's root):
//!   it runs again when `HEAD`, the index or the refs change, when a turn
//!   ends in a thread there ([`Git::turn_ended`]), and every 30 s as a
//!   fallback, debounced at 300 ms (see [`watch`]). A folder with no
//!   repository yet is looked at again on those turn ends and polls.
//! - Without git on PATH, `watch` and `status` give None and
//!   [`Git::health`] says why.
//! - git runs through h7-core's `run`: no window, no prompt, a time limit,
//!   and the C locale, so its messages can be read.

// Wired to the hub and the Git service's glue once h7-api lands (M1.4).
#![allow(dead_code)]

pub mod layout;
pub mod status;
mod watch;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use h7_core::run::{self, Output, Run};
use tokio::sync::watch as live;

pub use self::layout::Layout;
pub use self::status::{GitStatus, Worktree};
pub use self::watch::Timing;

/// How long one `git status` may take.
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the other short commands may take.
pub const SHORT_TIMEOUT: Duration = Duration::from_secs(30);

/// Whether the user trusted a folder (the same as the Workspace
/// service's `Trust`).
pub type Trust = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// The git primitive: runs git and keeps the watchers.
#[derive(Clone)]
pub struct Git {
    program: Option<PathBuf>,
    timing: Timing,
    trust: Trust,
    inner: Arc<Mutex<watch::Watchers>>,
}

impl Git {
    /// git as `program`; None when it is not installed.
    pub fn new(program: Option<PathBuf>) -> Git {
        Git {
            program,
            timing: Timing::default(),
            trust: Arc::new(|_: &Path| false),
            inner: Arc::default(),
        }
    }

    /// git as found on the server's PATH.
    pub fn from_env() -> Git {
        Git::new(run::find("git", std::env::var_os("PATH")))
    }

    /// Other intervals (tests).
    pub fn with_timing(mut self, timing: Timing) -> Git {
        self.timing = timing;
        self
    }

    /// Which repositories git may run in: those whose root `trust` takes.
    pub fn trusting(mut self, trust: Trust) -> Git {
        self.trust = trust;
        self
    }

    /// Whether git may run in `layout`'s repository.
    pub fn trusted(&self, layout: &Layout) -> bool {
        (self.trust)(&layout.root)
    }

    fn lock(&self) -> MutexGuard<'_, watch::Watchers> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether git can run.
    pub fn available(&self) -> bool {
        self.program.is_some()
    }

    /// What health shows about git: why it cannot run, if so.
    pub fn health(&self) -> Option<String> {
        (self.program.is_none())
            .then(|| "git was not found on PATH: plugins see no git status".to_string())
    }

    /// Runs git with `args` in `dir`.
    pub fn run(&self, dir: &Path, args: &[&str], timeout: Duration) -> Result<Output, String> {
        let Some(program) = &self.program else {
            return Err("git was not found on PATH".to_string());
        };
        let spec = Run {
            cmd: "git".to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: dir.to_path_buf(),
            timeout,
            input: None,
        };
        // The C locale: messages in English, so callers can tell them apart.
        let env = [("LC_ALL".to_string(), "C".to_string())];
        run::run_with(program, &spec, &env)
            .map(|ran| ran.output)
            .map_err(|failed| failed.to_string())
    }

    /// Runs git and gives its output when it exits with 0, else its error.
    pub fn ok(&self, dir: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
        let out = self.run(dir, args, timeout)?;
        if out.code == Some(0) {
            Ok(out.stdout)
        } else {
            let why = out.stderr.trim();
            Err(if why.is_empty() {
                format!("git {} failed", args.first().copied().unwrap_or(""))
            } else {
                why.to_string()
            })
        }
    }

    /// A fresh read of the repository containing `dir`: None outside one,
    /// in an untrusted one or without git. Watchers of that repository get
    /// it too.
    pub fn status(&self, dir: &Path) -> Result<Option<GitStatus>, String> {
        if !self.available() {
            return Ok(None);
        }
        let Some(layout) = Layout::find(dir).filter(|l| self.trusted(l)) else {
            return Ok(None);
        };
        let read_no = self.lock().start_read();
        let status = self.read(&layout)?;
        self.lock().publish(&layout, read_no, Some(status.clone()));
        Ok(Some(status))
    }

    /// Reads `layout`'s repository now.
    fn read(&self, layout: &Layout) -> Result<GitStatus, String> {
        let mut status = self.porcelain(&layout.root)?;
        status.root = layout.root.clone();
        status.operation = layout::operation(&layout.git_dir);
        status.main_root = (layout.main_root != layout.root).then(|| layout.main_root.clone());
        let remote = ["config", "--get", "remote.origin.url"];
        status.remote = (self.ok(&layout.root, &remote, SHORT_TIMEOUT).ok())
            .map(|url| status::scrub_remote(&url))
            .filter(|url| !url.is_empty());
        Ok(status)
    }

    /// `git status --porcelain=v2` in the worktree at `root`, read; the
    /// fields it does not give are left for the caller.
    fn porcelain(&self, root: &Path) -> Result<GitStatus, String> {
        let args = [
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
        ];
        let out = self.ok(root, &args, STATUS_TIMEOUT)?;
        Ok(status::parse_status(&out))
    }

    /// Fills each worktree's status fields with a read as `status` does,
    /// in a trusted repository: a sibling worktree no thread is in still
    /// gets its dirty marker and ahead/behind. A prunable one (its folder
    /// is gone), or one whose read fails, keeps None.
    pub fn fill_status(&self, list: &mut [Worktree]) {
        for tree in list.iter_mut().filter(|t| !t.prunable && t.path.is_dir()) {
            let Some(layout) = Layout::find(&tree.path).filter(|l| self.trusted(l)) else {
                continue;
            };
            let Ok(s) = self.porcelain(&layout.root) else {
                continue;
            };
            tree.changed = Some(s.changed);
            tree.dirty = Some(s.dirty);
            tree.upstream = s.upstream;
            tree.ahead = Some(s.ahead);
            tree.behind = Some(s.behind);
        }
    }

    /// Live status of the repository containing `dir`: one watcher per
    /// repository, shared, which stops when no one holds its value. None
    /// outside a repository, until a turn end or the poll finds one there;
    /// None for good without git or on a network share.
    pub fn watch(&self, dir: &Path) -> live::Receiver<Option<GitStatus>> {
        if !self.available() || !layout::local(dir) {
            return live::channel(None).1;
        }
        let found = Layout::find(dir);
        let key = watch::key_of(dir, found.as_ref());
        let dir = layout::resolve(dir);
        // The first fingerprint is taken without the lock, as the thread's are.
        let found = found.map(|l| {
            let print = l.fingerprint(None);
            (l, print)
        });
        let (value, start) = self.lock().watch(key, dir, found);
        if start {
            let git = self.clone();
            let spawned = std::thread::Builder::new()
                .name("h7-git-watch".to_string())
                .spawn(move || git.tick_until_unwatched());
            if spawned.is_err() {
                self.lock().ticking = false;
            }
        }
        value
    }

    /// A turn ended in a thread in `dir`: its repository's watcher runs
    /// again (debounced).
    pub fn turn_ended(&self, dir: &Path) {
        self.refresh(dir);
    }

    /// Something changed `dir`'s repository: its watcher runs again
    /// (debounced), and a watcher of `dir` waiting for a repository looks
    /// again. Nothing when no one watches it.
    pub fn refresh(&self, dir: &Path) {
        if !layout::local(dir) {
            return;
        }
        let debounce = self.timing.debounce;
        let found = Layout::find(dir);
        let key = layout::key(dir);
        let mut watchers = self.lock();
        if let Some(layout) = found {
            watchers.poke(&layout, debounce);
        }
        watchers.poke_waiting(&key, debounce);
    }

    /// `git worktree list` of the repository containing `dir`, the main
    /// worktree first.
    pub fn worktrees(&self, dir: &Path) -> Result<Vec<Worktree>, String> {
        let Some(layout) = Layout::find(dir) else {
            return Ok(Vec::new());
        };
        let args = ["worktree", "list", "--porcelain", "-z"];
        let out = self.ok(&layout.root, &args, SHORT_TIMEOUT)?;
        Ok(status::parse_worktrees(&out))
    }

    /// The repositories being watched (tests, debug).
    pub fn watched(&self) -> usize {
        self.lock().repos.len()
    }
}

/// Repositories by their root's key, for the watchers.
type Repos = HashMap<String, watch::Repo>;

#[cfg(test)]
pub mod testing;
#[cfg(test)]
mod tests;
