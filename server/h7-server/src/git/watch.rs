//! The per-repository watchers behind `Git:Watch`.
//!
//! One thread looks at every watched repository each tick. It takes each
//! one's [`Fingerprint`] (a few `stat`s of `HEAD`, the index, the branch
//! and its upstream's refs:
//! cheap, and it works on every platform and file system without a native
//! watcher) and runs `git status` when:
//! - the fingerprint changed, 300 ms after the change was seen, so a burst
//!   of writes (a commit, a rebase step) costs one run;
//! - a turn ended in a thread there, debounced the same way;
//! - 30 s passed since the last run, for what the fingerprint cannot see
//!   (edits to files) when no turn ends.
//!
//! A run happens off that thread, one at a time per repository; a change
//! seen during a run is run again after it. A failed run keeps the last
//! value. Reads are numbered as they start, and a value from a read
//! older than the one already published (by a run or `Git::status`) is
//! dropped. A repository no one holds a value of is dropped at the next
//! tick, and the thread ends with the last one.
//!
//! A folder that is not in a repository yet is watched too, with no
//! fingerprint: each turn end there and each poll look for a repository
//! again, and the first found is watched from then on.
//!
//! A repository the user did not trust is never read: its value is None
//! (see [`Git::trusting`]).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::sync::watch as live;

use super::layout::{self, Fingerprint, Layout};
use super::{Git, GitStatus, Repos};

/// The watchers' intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often fingerprints are taken.
    pub tick: Duration,
    /// How long after a change the run waits, gathering more.
    pub debounce: Duration,
    /// The longest time between two runs.
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            tick: Duration::from_millis(100),
            debounce: Duration::from_millis(300),
            poll: Duration::from_secs(30),
        }
    }
}

/// When a repository's next run is due.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedule {
    /// The earliest time a change asked for a run.
    due_at: Option<Instant>,
    /// When the last run started.
    last: Option<Instant>,
}

impl Schedule {
    /// A run is wanted at `at`, or sooner if one is already wanted.
    pub fn want(&mut self, at: Instant) {
        self.due_at = Some(self.due_at.map_or(at, |t| t.min(at)));
    }

    /// Whether a run is due at `now`: asked for, or `poll` since the last.
    pub fn due(&self, now: Instant, poll: Duration) -> bool {
        let asked = self.due_at.is_some_and(|t| now >= t);
        let stale = self.last.is_none_or(|last| now >= last + poll);
        asked || stale
    }

    /// A run started at `now`: what was asked so far is covered.
    pub fn ran(&mut self, now: Instant) {
        self.due_at = None;
        self.last = Some(now);
    }
}

/// One watched repository, or a folder waiting for one.
pub struct Repo {
    /// Where a repository is looked for while `layout` is None.
    dir: PathBuf,
    layout: Option<Layout>,
    value: live::Sender<Option<GitStatus>>,
    schedule: Schedule,
    fingerprint: Fingerprint,
    running: bool,
    /// The read the value came from (see [`Watchers::start_read`]).
    published: u64,
    /// Runs started (tests).
    runs: usize,
}

impl Repo {
    /// The upstream the last value named, for the fingerprint.
    fn upstream(&self) -> Option<String> {
        (self.value.borrow().as_ref()).and_then(|s| s.upstream.clone())
    }

    fn is(&self, layout: &Layout) -> bool {
        self.layout.as_ref().is_some_and(|l| l.root == layout.root)
    }
}

/// Every watched repository, and whether the thread runs.
#[derive(Default)]
pub struct Watchers {
    pub(super) repos: Repos,
    pub(super) ticking: bool,
    /// Reads started, by `Git::status` or a watcher run.
    reads: u64,
}

/// The key a watcher of `dir` is kept under: its repository's root, or
/// the folder itself while it has none. Reads the disk: not under the lock.
pub fn key_of(dir: &Path, layout: Option<&Layout>) -> String {
    match layout {
        Some(layout) => h7_core::folder_key(&layout.root),
        None => layout::key(dir),
    }
}

impl Watchers {
    /// A value of the repository `found` names (or of `dir`, not one yet),
    /// its watcher made if needed under `key` (see [`key_of`]); and whether
    /// the thread must start. `found` carries the layout's first
    /// fingerprint, taken by the caller without the lock.
    pub fn watch(
        &mut self,
        key: String,
        dir: PathBuf,
        found: Option<(Layout, Fingerprint)>,
    ) -> (live::Receiver<Option<GitStatus>>, bool) {
        let now = Instant::now();
        let repo = self.repos.entry(key).or_insert_with(|| Repo {
            dir: found.as_ref().map_or(dir, |(l, _)| l.root.clone()),
            layout: None,
            value: live::channel(None).0,
            schedule: Schedule::default(),
            fingerprint: Fingerprint::default(),
            running: false,
            published: 0,
            runs: 0,
        });
        if repo.layout.is_none() {
            // The first value as soon as the thread looks.
            repo.schedule.want(now);
            if let Some((layout, print)) = found {
                repo.fingerprint = print;
                repo.layout = Some(layout);
            }
        }
        let value = repo.value.subscribe();
        let start = !self.ticking;
        self.ticking = true;
        (value, start)
    }

    /// Whether `layout`'s watcher has seen the disk as it is now and has
    /// no run going or due: nothing but a turn end or the poll runs it.
    #[cfg(test)]
    pub fn settled(&self, layout: &Layout) -> bool {
        self.repos.values().filter(|r| r.is(layout)).all(|repo| {
            let now = layout.fingerprint(repo.upstream().as_deref());
            !repo.running && repo.schedule.due_at.is_none() && repo.fingerprint == now
        })
    }

    /// How many runs `layout`'s watchers started (tests).
    #[cfg(test)]
    pub fn runs(&self, layout: &Layout) -> usize {
        self.repos
            .values()
            .filter(|r| r.is(layout))
            .map(|r| r.runs)
            .sum()
    }

    /// A read starts: its number, which orders what it publishes.
    pub fn start_read(&mut self) -> u64 {
        self.reads += 1;
        self.reads
    }

    /// `status`, from read number `read`, is `layout`'s now, if anyone
    /// watches it and no later read has published yet.
    pub fn publish(&mut self, layout: &Layout, read: u64, status: Option<GitStatus>) {
        for repo in self.repos.values_mut().filter(|r| r.is(layout)) {
            send(repo, read, status.clone());
        }
    }

    /// Something changed `layout`'s repository: a run after `debounce`.
    pub fn poke(&mut self, layout: &Layout, debounce: Duration) {
        let at = Instant::now() + debounce;
        for repo in self.repos.values_mut().filter(|r| r.is(layout)) {
            repo.schedule.want(at);
        }
    }

    /// A turn ended in the folder kept under `key`: if it waits for a
    /// repository, it looks again after `debounce`.
    pub fn poke_waiting(&mut self, key: &str, debounce: Duration) {
        if let Some(repo) = self.repos.get_mut(key).filter(|r| r.layout.is_none()) {
            repo.schedule.want(Instant::now() + debounce);
        }
    }
}

/// `status` from read number `read`, dropped when a later read already
/// published: that one saw the disk after this one did.
fn send(repo: &mut Repo, read: u64, status: Option<GitStatus>) {
    if read < repo.published {
        return;
    }
    repo.published = read;
    repo.value.send_if_modified(|value| {
        let changed = *value != status;
        *value = status;
        changed
    });
}

impl Git {
    /// The watchers' thread: ticks until no repository is watched.
    pub(super) fn tick_until_unwatched(&self) {
        let timing = self.timing;
        loop {
            std::thread::sleep(timing.tick);
            // Fingerprints are taken without the lock: a slow disk must not
            // hold up `watch` and `status`.
            let layouts: Vec<(String, Option<Layout>, Option<String>)> = {
                let mut watchers = self.lock();
                (watchers.repos).retain(|_, repo| repo.value.receiver_count() > 0);
                if watchers.repos.is_empty() {
                    watchers.ticking = false;
                    return;
                }
                (watchers.repos.iter())
                    .map(|(k, repo)| (k.clone(), repo.layout.clone(), repo.upstream()))
                    .collect()
            };
            let prints: Vec<(String, Option<Fingerprint>)> = (layouts.into_iter())
                .map(|(k, layout, upstream)| {
                    (k, layout.map(|l| l.fingerprint(upstream.as_deref())))
                })
                .collect();
            let now = Instant::now();
            let mut due = Vec::new();
            {
                let mut watchers = self.lock();
                for (k, print) in prints {
                    let Some(repo) = watchers.repos.get_mut(&k) else {
                        continue;
                    };
                    // Taken with another upstream: a run just learned it.
                    let same = |p: &Fingerprint| p.upstream() == repo.fingerprint.upstream();
                    if let Some(print) = print.filter(|p| same(p) && repo.fingerprint != *p) {
                        repo.fingerprint = print;
                        repo.schedule.want(now + timing.debounce);
                    }
                    if !repo.running && repo.schedule.due(now, timing.poll) {
                        repo.running = true;
                        repo.runs += 1;
                        repo.schedule.ran(now);
                        due.push(k);
                    }
                }
            }
            for k in due {
                let (git, moved) = (self.clone(), k.clone());
                let spawned = std::thread::Builder::new()
                    .name("h7-git-status".to_string())
                    .spawn(move || git.run_watcher(&moved));
                if spawned.is_err() {
                    // No thread to spare: run here, late rather than never.
                    self.run_watcher(&k);
                }
            }
        }
    }

    /// One run of the watcher kept under `key`: its value updates unless
    /// git failed. One waiting for a repository looks for it again.
    fn run_watcher(&self, key: &str) {
        let Some((dir, had, read_no)) = ({
            let mut watchers = self.lock();
            let read_no = watchers.start_read();
            (watchers.repos.get(key)).map(|r| (r.dir.clone(), r.layout.clone(), read_no))
        }) else {
            return;
        };
        let found = match &had {
            // The repository went (deleted, or no longer one): None.
            Some(layout) => Layout::find(&layout.root).filter(|f| f == layout),
            None => Layout::find(&dir),
        };
        // Untrusted: None, and no git run, until the user trusts it.
        let found = found.filter(|layout| self.trusted(layout));
        let read = match &found {
            Some(layout) => self.read(layout).map(Some),
            None => Ok(None),
        };
        // Taken after the run, with the upstream it named.
        let fresh = match (&found, &read) {
            (Some(layout), Ok(status)) => {
                let upstream = status.as_ref().and_then(|s| s.upstream.as_deref());
                Some(layout.fingerprint(upstream))
            }
            _ => None,
        };
        let mut watchers = self.lock();
        let Some(repo) = watchers.repos.get_mut(key) else {
            return;
        };
        repo.running = false;
        let Ok(status) = read else {
            return;
        };
        let upstream = status.as_ref().and_then(|s| s.upstream.clone());
        send(repo, read_no, status);
        match (had, found, fresh) {
            // Found at last: watched from now on.
            (None, Some(layout), Some(fresh)) => {
                repo.layout = Some(layout);
                repo.fingerprint = fresh;
            }
            // The fingerprint follows the upstream the value names, or
            // every tick would differ and run again.
            (Some(_), _, Some(fresh)) if repo.fingerprint.upstream() != upstream.as_deref() => {
                repo.fingerprint.take_upstream(&fresh);
            }
            _ => {}
        }
    }
}
